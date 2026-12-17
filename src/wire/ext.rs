//! 扩展协议（BEP 10）、ut_metadata（BEP 9）与 ut_pex（BEP 11）编解码。

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use crate::bencode::{BencodeError, Value, decode, decode_prefix, encode};

pub const EXT_HANDSHAKE_ID: u8 = 0;
pub const UT_METADATA_ID: u8 = 1;
pub const UT_PEX_ID: u8 = 2;
pub const METADATA_PIECE_SIZE: usize = 16 * 1024;
pub const MAX_METADATA_SIZE: usize = 4 * 1024 * 1024;
/// 单条扩展消息负载的硬上限，用于把有界事件通道的内存占用限制在可预期范围内。
pub const MAX_EXTENDED_PAYLOAD: usize = 64 * 1024;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ExtError {
    #[error("bencode error: {0}")]
    Bencode(#[from] BencodeError),
    #[error("invalid extended message: {0}")]
    Invalid(&'static str),
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ExtendedHandshake {
    pub ut_metadata: Option<u8>,
    pub ut_pex: Option<u8>,
    pub listen_port: Option<u16>,
}

impl ExtendedHandshake {
    pub fn encode(&self) -> Vec<u8> {
        let mut root = BTreeMap::new();
        let mut m = BTreeMap::new();
        if let Some(id) = self.ut_metadata {
            m.insert(b"ut_metadata".to_vec(), Value::Int(i64::from(id)));
        }
        if let Some(id) = self.ut_pex {
            m.insert(b"ut_pex".to_vec(), Value::Int(i64::from(id)));
        }
        root.insert(b"m".to_vec(), Value::Dict(m));
        if let Some(port) = self.listen_port {
            root.insert(b"p".to_vec(), Value::Int(i64::from(port)));
        }
        root.insert(b"v".to_vec(), Value::Bytes(b"rust_torrent/0.1".to_vec()));
        encode(&Value::Dict(root))
    }

    pub fn decode(payload: &[u8]) -> Result<Self, ExtError> {
        // BF-BMW-03：解码入口统一强制扩展负载上限，避免新调用方漏检导致
        // 超大负载进入 bencode 解码（peer 分发处的检查不能替代入口校验）。
        if payload.len() > MAX_EXTENDED_PAYLOAD {
            return Err(ExtError::Invalid(
                "extended payload exceeds 64 KiB limit",
            ));
        }
        let value = decode(payload)?;
        let dict = value
            .as_dict()
            .ok_or(ExtError::Invalid("handshake is not a dictionary"))?;
        let m = dict.get(b"m".as_slice()).and_then(Value::as_dict);
        let get_id = |key: &[u8]| -> Option<u8> {
            m.and_then(|m| m.get(key))
                .and_then(Value::as_int)
                .and_then(|value| u8::try_from(value).ok())
        };
        let listen_port = dict
            .get(b"p".as_slice())
            .and_then(Value::as_int)
            .and_then(|value| u16::try_from(value).ok());
        Ok(Self {
            ut_metadata: get_id(b"ut_metadata"),
            ut_pex: get_id(b"ut_pex"),
            listen_port,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MetadataMessage {
    Request { piece: u32 },
    Data {
        piece: u32,
        total_size: u32,
        metadata: Vec<u8>,
    },
    Reject { piece: u32 },
}

impl MetadataMessage {
    pub fn encode(&self) -> Vec<u8> {
        let mut dict = BTreeMap::new();
        match self {
            MetadataMessage::Request { piece } => {
                dict.insert(b"msg_type".to_vec(), Value::Int(0));
                dict.insert(b"piece".to_vec(), Value::Int(i64::from(*piece)));
                encode(&Value::Dict(dict))
            }
            MetadataMessage::Reject { piece } => {
                dict.insert(b"msg_type".to_vec(), Value::Int(2));
                dict.insert(b"piece".to_vec(), Value::Int(i64::from(*piece)));
                encode(&Value::Dict(dict))
            }
            MetadataMessage::Data {
                piece,
                total_size,
                metadata,
            } => {
                dict.insert(b"msg_type".to_vec(), Value::Int(1));
                dict.insert(b"piece".to_vec(), Value::Int(i64::from(*piece)));
                dict.insert(b"total_size".to_vec(), Value::Int(i64::from(*total_size)));
                let mut out = encode(&Value::Dict(dict));
                out.extend_from_slice(metadata);
                out
            }
        }
    }

    pub fn decode(payload: &[u8]) -> Result<Self, ExtError> {
        // BF-BMW-03：解码入口统一强制扩展负载上限（含尾部 metadata 字节）。
        if payload.len() > MAX_EXTENDED_PAYLOAD {
            return Err(ExtError::Invalid(
                "extended payload exceeds 64 KiB limit",
            ));
        }
        let (value, consumed) = decode_prefix(payload)?;
        let dict = value
            .as_dict()
            .ok_or(ExtError::Invalid("metadata message is not a dictionary"))?;
        let msg_type = dict
            .get(b"msg_type".as_slice())
            .and_then(Value::as_int)
            .ok_or(ExtError::Invalid("missing msg_type"))?;
        let piece = dict
            .get(b"piece".as_slice())
            .and_then(Value::as_int)
            .and_then(|value| u32::try_from(value).ok())
            .ok_or(ExtError::Invalid("missing piece"))?;
        match msg_type {
            0 => {
                if consumed != payload.len() {
                    return Err(ExtError::Invalid("unexpected trailing data"));
                }
                Ok(MetadataMessage::Request { piece })
            }
            2 => {
                if consumed != payload.len() {
                    return Err(ExtError::Invalid("unexpected trailing data"));
                }
                Ok(MetadataMessage::Reject { piece })
            }
            1 => {
                let total_size = dict
                    .get(b"total_size".as_slice())
                    .and_then(Value::as_int)
                    .and_then(|value| u32::try_from(value).ok())
                    .ok_or(ExtError::Invalid("missing total_size"))?;
                if total_size as usize > MAX_METADATA_SIZE {
                    return Err(ExtError::Invalid("metadata too large"));
                }
                let metadata = payload[consumed..].to_vec();
                if metadata.is_empty() || metadata.len() > METADATA_PIECE_SIZE {
                    return Err(ExtError::Invalid("invalid metadata piece length"));
                }
                Ok(MetadataMessage::Data {
                    piece,
                    total_size,
                    metadata,
                })
            }
            _ => Err(ExtError::Invalid("unknown metadata message type")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PexMessage {
    pub added: Vec<SocketAddr>,
    pub dropped: Vec<SocketAddr>,
}

impl PexMessage {
    /// 编码 PEX 消息。M3 的 PEX 仅支持 IPv4 紧凑格式，IPv6 peer 不会被编码；
    /// `added.f` 的长度与实际编码的 IPv4 `added` 条目数保持一致。
    pub fn encode(&self) -> Vec<u8> {
        let added_v4: Vec<SocketAddr> = self
            .added
            .iter()
            .filter(|peer| peer.is_ipv4())
            .copied()
            .collect();
        let mut dict = BTreeMap::new();
        dict.insert(b"added".to_vec(), Value::Bytes(compact_peers(&added_v4)));
        dict.insert(
            b"dropped".to_vec(),
            Value::Bytes(compact_peers(&self.dropped)),
        );
        dict.insert(
            b"added.f".to_vec(),
            Value::Bytes(vec![0u8; added_v4.len()]),
        );
        encode(&Value::Dict(dict))
    }

    pub fn decode(payload: &[u8]) -> Result<Self, ExtError> {
        // BF-BMW-03：解码入口统一强制扩展负载上限。
        if payload.len() > MAX_EXTENDED_PAYLOAD {
            return Err(ExtError::Invalid(
                "extended payload exceeds 64 KiB limit",
            ));
        }
        let value = decode(payload)?;
        let dict = value
            .as_dict()
            .ok_or(ExtError::Invalid("pex message is not a dictionary"))?;
        let added = match dict.get(b"added".as_slice()) {
            Some(value) => {
                let bytes = value
                    .as_bytes()
                    .ok_or(ExtError::Invalid("added is not a byte string"))?;
                parse_compact(bytes)?
            }
            None => Vec::new(),
        };
        let dropped = match dict.get(b"dropped".as_slice()) {
            Some(value) => {
                let bytes = value
                    .as_bytes()
                    .ok_or(ExtError::Invalid("dropped is not a byte string"))?;
                parse_compact(bytes)?
            }
            None => Vec::new(),
        };
        if let Some(value) = dict.get(b"added.f".as_slice()) {
            let flags = value
                .as_bytes()
                .ok_or(ExtError::Invalid("added.f is not a byte string"))?;
            // BEP 11：`added.f` 是每个 `added` 条目的 1 字节标志数组，长度必须
            // 与解析出的 `added` 条目数一致；缺失 `added.f` 时仍容忍（兼容旧对端）。
            if flags.len() != added.len() {
                return Err(ExtError::Invalid(
                    "added.f length does not match added peer count",
                ));
            }
        }
        Ok(Self { added, dropped })
    }
}

fn compact_peers(peers: &[SocketAddr]) -> Vec<u8> {
    let mut out = Vec::new();
    for peer in peers {
        if let SocketAddr::V4(v4) = peer {
            out.extend_from_slice(&v4.ip().octets());
            out.extend_from_slice(&v4.port().to_be_bytes());
        }
    }
    out
}

fn parse_compact(bytes: &[u8]) -> Result<Vec<SocketAddr>, ExtError> {
    if bytes.len() % 6 != 0 {
        return Err(ExtError::Invalid("compact peers length is not a multiple of 6"));
    }
    let mut peers = Vec::with_capacity(bytes.len() / 6);
    for chunk in bytes.chunks_exact(6) {
        let ip = Ipv4Addr::new(chunk[0], chunk[1], chunk[2], chunk[3]);
        let port = u16::from_be_bytes([chunk[4], chunk[5]]);
        peers.push(SocketAddr::new(IpAddr::V4(ip), port));
    }
    Ok(peers)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn is_invalid_metadata(result: Result<MetadataMessage, ExtError>) -> bool {
        matches!(result, Err(ExtError::Invalid(_)) | Err(ExtError::Bencode(_)))
    }

    #[test]
    fn extended_handshake_roundtrip() {
        let handshake = ExtendedHandshake {
            ut_metadata: Some(3),
            ut_pex: Some(4),
            listen_port: Some(6881),
        };
        let encoded = handshake.encode();
        assert_eq!(ExtendedHandshake::decode(&encoded).unwrap(), handshake);
        let decoded = ExtendedHandshake::decode(b"d1:md11:ut_metadatai7ee1:pi1234ee").unwrap();
        assert_eq!(decoded.ut_metadata, Some(7));
        assert_eq!(decoded.ut_pex, None);
        assert_eq!(decoded.listen_port, Some(1234));
        assert!(ExtendedHandshake::decode(b"i1e").is_err());
    }

    #[test]
    fn metadata_messages_roundtrip_with_trailing_bytes() {
        let request = MetadataMessage::Request { piece: 2 };
        assert_eq!(MetadataMessage::decode(&request.encode()).unwrap(), request);
        let reject = MetadataMessage::Reject { piece: 5 };
        assert_eq!(MetadataMessage::decode(&reject.encode()).unwrap(), reject);

        let data = MetadataMessage::Data {
            piece: 0,
            total_size: 2048,
            metadata: vec![0xAB; 1024],
        };
        assert_eq!(MetadataMessage::decode(&data.encode()).unwrap(), data);

        let over_limit = MetadataMessage::Data {
            piece: 0,
            total_size: 4 * 1024 * 1024 + 1,
            metadata: vec![1],
        };
        assert!(is_invalid_metadata(MetadataMessage::decode(&over_limit.encode())));
        let oversized_piece = MetadataMessage::Data {
            piece: 0,
            total_size: 10,
            metadata: vec![1; 16 * 1024 + 1],
        };
        assert!(is_invalid_metadata(MetadataMessage::decode(
            &oversized_piece.encode()
        )));
        let empty_piece = MetadataMessage::Data {
            piece: 0,
            total_size: 10,
            metadata: Vec::new(),
        };
        assert!(is_invalid_metadata(MetadataMessage::decode(&empty_piece.encode())));
        assert!(is_invalid_metadata(MetadataMessage::decode(b"d1:ai1ee")));
    }

    #[test]
    fn pex_messages_roundtrip_and_validate() {
        let message = PexMessage {
            added: vec![
                "127.0.0.1:6881".parse().unwrap(),
                "10.0.0.2:80".parse().unwrap(),
            ],
            dropped: vec!["192.168.1.9:51413".parse().unwrap()],
        };
        let encoded = message.encode();
        assert_eq!(PexMessage::decode(&encoded).unwrap(), message);
        let decoded = PexMessage::decode(b"d5:added6:\x7f\x00\x00\x01\x1a\xe1e").unwrap();
        assert_eq!(decoded.added, vec!["127.0.0.1:6881".parse().unwrap()]);
        assert!(decoded.dropped.is_empty());
        assert!(matches!(
            PexMessage::decode(b"d5:added5:abcdee"),
            Err(ExtError::Invalid(_))
        ));
        assert!(matches!(PexMessage::decode(b"i1e"), Err(ExtError::Invalid(_))));
    }

    #[test]
    fn metadata_request_and_reject_reject_trailing_data() {
        let mut request = MetadataMessage::Request { piece: 0 }.encode();
        request.extend_from_slice(b"x");
        assert!(matches!(
            MetadataMessage::decode(&request),
            Err(ExtError::Invalid(_))
        ));
        let mut reject = MetadataMessage::Reject { piece: 3 }.encode();
        reject.extend_from_slice(b"x");
        assert!(matches!(
            MetadataMessage::decode(&reject),
            Err(ExtError::Invalid(_))
        ));
    }

    #[test]
    fn pex_encode_counts_only_ipv4_added_in_flags() {
        let message = PexMessage {
            added: vec![
                "127.0.0.1:6881".parse().unwrap(),
                "[::1]:6881".parse().unwrap(),
                "10.0.0.2:80".parse().unwrap(),
            ],
            dropped: vec![
                "192.168.1.9:51413".parse().unwrap(),
                "[2001:db8::1]:6881".parse().unwrap(),
            ],
        };
        let encoded = message.encode();
        let value = crate::bencode::decode(&encoded).unwrap();
        let dict = value.as_dict().unwrap();
        let added = dict
            .get(b"added".as_slice())
            .and_then(crate::bencode::Value::as_bytes)
            .unwrap();
        let added_f = dict
            .get(b"added.f".as_slice())
            .and_then(crate::bencode::Value::as_bytes)
            .unwrap();
        let dropped = dict
            .get(b"dropped".as_slice())
            .and_then(crate::bencode::Value::as_bytes)
            .unwrap();
        assert_eq!(added.len(), 12);
        assert_eq!(added_f.len(), 2);
        assert_eq!(dropped.len(), 6);

        let decoded = PexMessage::decode(&encoded).unwrap();
        assert_eq!(
            decoded.added,
            vec![
                "127.0.0.1:6881".parse().unwrap(),
                "10.0.0.2:80".parse().unwrap(),
            ]
        );
        assert_eq!(
            decoded.dropped,
            vec!["192.168.1.9:51413".parse().unwrap()]
        );
    }

    #[test]
    fn pex_decode_rejects_wrong_field_types() {
        assert!(matches!(
            PexMessage::decode(b"d5:addedi1ee"),
            Err(ExtError::Invalid(_))
        ));
        assert!(matches!(
            PexMessage::decode(b"d7:droppedi1ee"),
            Err(ExtError::Invalid(_))
        ));
        assert!(matches!(
            PexMessage::decode(b"d5:added0:7:added.fi1ee"),
            Err(ExtError::Invalid(_))
        ));
        assert_eq!(PexMessage::decode(b"de").unwrap(), PexMessage::default());
    }

    #[test]
    fn extended_decoders_reject_payload_over_64k() {
        // BF-BMW-03：三个扩展消息解码器入口都必须在解析前强制 64 KiB 负载上限；
        // 喂入 64 KiB + 1 字节（全零、非合法 bencode）时返回 Err 且不得 panic。
        let oversized = vec![0u8; MAX_EXTENDED_PAYLOAD + 1];
        assert!(matches!(
            ExtendedHandshake::decode(&oversized),
            Err(ExtError::Invalid(_))
        ));
        assert!(matches!(
            MetadataMessage::decode(&oversized),
            Err(ExtError::Invalid(_))
        ));
        assert!(matches!(
            PexMessage::decode(&oversized),
            Err(ExtError::Invalid(_))
        ));
    }

    #[test]
    fn pex_decode_rejects_added_f_length_mismatch() {
        // BF-BMW-04：存在 `added.f` 时，其长度必须等于 `added` 条目数（BEP 11）。
        let two_peers = vec![
            0x7f, 0x00, 0x00, 0x01, 0x1a, 0xe1, // 127.0.0.1:6881
            0x0a, 0x00, 0x00, 0x02, 0x1a, 0xe2, // 10.0.0.2:6882
        ];

        // 两个 added 条目（12 字节紧凑格式）但 added.f 只有 1 字节 → 拒绝。
        let mut mismatch = BTreeMap::new();
        mismatch.insert(b"added".to_vec(), Value::Bytes(two_peers));
        mismatch.insert(b"added.f".to_vec(), Value::Bytes(vec![0u8]));
        assert!(matches!(
            PexMessage::decode(&encode(&Value::Dict(mismatch))),
            Err(ExtError::Invalid(_))
        ));

        // 长度一致：1 个 added 条目 + 1 字节标志 → Ok。
        let mut consistent = BTreeMap::new();
        consistent.insert(
            b"added".to_vec(),
            Value::Bytes(vec![0x7f, 0x00, 0x00, 0x01, 0x1a, 0xe1]),
        );
        consistent.insert(b"added.f".to_vec(), Value::Bytes(vec![0u8]));
        let decoded = PexMessage::decode(&encode(&Value::Dict(consistent))).unwrap();
        assert_eq!(decoded.added.len(), 1);

        // 缺失 added.f 仍容忍 → Ok。
        let mut missing = BTreeMap::new();
        missing.insert(
            b"added".to_vec(),
            Value::Bytes(vec![0x7f, 0x00, 0x00, 0x01, 0x1a, 0xe1]),
        );
        let decoded = PexMessage::decode(&encode(&Value::Dict(missing))).unwrap();
        assert_eq!(decoded.added.len(), 1);
    }
}
