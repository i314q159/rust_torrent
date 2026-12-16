//! Peer 握手与 peer wire 协议消息编解码（含扩展消息与扩展协议）。

#[cfg(test)]
mod tests;

pub mod ext;
pub mod mse;

pub const PROTOCOL_NAME: &[u8; 19] = b"BitTorrent protocol";
/// BEP 3 v1 握手总长：`pstr_len(1) + pstr(19) + reserved(8) + info_hash(20) + peer_id(20)` = 68。
pub const HANDSHAKE_LEN: usize = 68;
/// BEP 52 v2 握手总长：`pstr_len(1) + pstr(19) + reserved(8) + info_hash(32) + peer_id(20)` = 80。
pub const HANDSHAKE_LEN_V2: usize = 80;
/// v1 info hash 长度（BEP 3，SHA-1）。
pub const INFO_HASH_LEN_V1: usize = 20;
/// v2 info hash 长度（BEP 52，SHA-256）。
pub const INFO_HASH_LEN_V2: usize = 32;
pub const MAX_MESSAGE_LEN: usize = 4 * 1024 * 1024;
/// 保留位在握手中的起始偏移：1 字节长度 + 19 字节协议名 = 20（68/80 两种形态相同）。
pub const RESERVED_OFFSET: usize = 20;
/// 80 字节 v2 握手中 32 字节 info hash 的起始偏移：20（前缀）+ 8（reserved）= 28。
pub const V2_INFO_HASH_OFFSET: usize = RESERVED_OFFSET + 8;
/// 80 字节 v2 握手中 peer id 的起始偏移：28 + 32 = 60。
pub const V2_PEER_ID_OFFSET: usize = V2_INFO_HASH_OFFSET + INFO_HASH_LEN_V2;

// 握手保留位（reserved[8]）能力位索引与掩码。
// BEP 10（Extension Protocol）：第 6 字节（索引 5）的 bit 4（0x10）。
pub const RESERVED_EXTENDED_INDEX: usize = 5;
pub const RESERVED_EXTENDED_BIT: u8 = 0x10;
// BEP 6（Fast Extension）：第 8 字节（索引 7）的 bit 2（0x04）。
pub const RESERVED_FAST_INDEX: usize = 7;
pub const RESERVED_FAST_BIT: u8 = 0x04;
// BEP 5（DHT Protocol）：第 8 字节（索引 7）的 bit 0（0x01）。
pub const RESERVED_DHT_INDEX: usize = 7;
pub const RESERVED_DHT_BIT: u8 = 0x01;
// BEP 52（BitTorrent v2 / hybrid）：hybrid 任务发起方在 68 字节 v1 握手中置位
// reserved[7] 的第 4 高位（0x10），宣告本端支持 v2；对端可在响应中改用 32 字节
// v2 info hash（80 字节握手）完成升级。原文（BEP 52 "Upgrade Path"）：
// "set the 4th most significant bit in the last byte of the reserved bitfield ...
//  The remote peer may then respond with the new infohash to upgrade the connect"。
// libtorrent 2.x 同样使用 `*(ptr + 7) |= 0x10`（src/bt_peer_connection.cpp）。
pub const RESERVED_V2_INDEX: usize = 7;
pub const RESERVED_V2_BIT: u8 = 0x10;

const MSG_CHOKE: u8 = 0;
const MSG_UNCHOKE: u8 = 1;
const MSG_INTERESTED: u8 = 2;
const MSG_NOT_INTERESTED: u8 = 3;
const MSG_HAVE: u8 = 4;
const MSG_BITFIELD: u8 = 5;
const MSG_REQUEST: u8 = 6;
const MSG_PIECE: u8 = 7;
const MSG_CANCEL: u8 = 8;
const MSG_PORT: u8 = 9;
// BEP 6 Fast Extension 操作码（见 BEP 6 原文）：
// Suggest 0x0D、Have All 0x0E、Have None 0x0F、Reject 0x10、Allowed Fast 0x11。
const MSG_SUGGEST: u8 = 0x0D;
const MSG_HAVE_ALL: u8 = 0x0E;
const MSG_HAVE_NONE: u8 = 0x0F;
const MSG_REJECT: u8 = 0x10;
const MSG_ALLOWED_FAST: u8 = 0x11;
pub const MSG_EXTENDED: u8 = 20;

/// 本端在握手保留位中宣告的能力（BEP 5/6/10）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HandshakeFlags {
    /// BEP 10 扩展协议（reserved[5] |= 0x10）。
    pub extended: bool,
    /// BEP 6 fast extension（reserved[7] |= 0x04）。
    pub fast: bool,
    /// BEP 5 DHT（reserved[7] |= 0x01）。
    pub dht: bool,
}

impl HandshakeFlags {
    /// 宣告全部已实现能力。
    pub fn all() -> Self {
        Self {
            extended: true,
            fast: true,
            dht: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Handshake {
    pub reserved: [u8; 8],
    /// 68 字节 v1 形态的 20 字节 SHA-1 info hash（BEP 3）。
    /// 80 字节 v2 形态不携带 v1 哈希，该字段以全 0 占位；v2 哈希见 [`Self::info_hash_v2`]。
    pub info_hash: [u8; 20],
    pub peer_id: [u8; 20],
    /// BEP 52 的 32 字节 SHA-256 v2 info hash；仅 80 字节形态（v2-only 或 hybrid
    /// 升级响应）为 `Some`，68 字节 v1 形态恒为 `None`。
    pub info_hash_v2: Option<[u8; 32]>,
}

impl Handshake {
    /// 全 0 保留位握手（兼容既有测试与不宣告能力的场景）。
    /// 生产出站连接应使用 [`Handshake::with_flags`] 宣告实际支持的能力。
    pub fn new(info_hash: [u8; 20], peer_id: [u8; 20]) -> Self {
        Self::with_flags(info_hash, peer_id, HandshakeFlags::default())
    }

    /// 按能力标志构造握手保留位（68 字节 v1 形态，`info_hash_v2` 为 `None`）。
    pub fn with_flags(
        info_hash: [u8; 20],
        peer_id: [u8; 20],
        flags: HandshakeFlags,
    ) -> Self {
        let mut reserved = [0u8; 8];
        if flags.extended {
            reserved[RESERVED_EXTENDED_INDEX] |= RESERVED_EXTENDED_BIT;
        }
        if flags.fast {
            reserved[RESERVED_FAST_INDEX] |= RESERVED_FAST_BIT;
        }
        if flags.dht {
            reserved[RESERVED_DHT_INDEX] |= RESERVED_DHT_BIT;
        }
        Self {
            reserved,
            info_hash,
            peer_id,
            info_hash_v2: None,
        }
    }

    /// 构造 BEP 52 的 80 字节 v2 形态握手（32 字节 SHA-256 info hash）。
    ///
    /// 用于 v2-only 任务，或 hybrid 连接升级后对端返回的新 info hash 响应。
    /// 该形态不携带 v1 SHA-1 哈希，[`Handshake::info_hash`] 以全 0 占位；
    /// 编码必须使用 [`Handshake::encode_v2`]（[`Handshake::encode`] 仅编码 68 字节 v1 形态）。
    pub fn with_info_hash_v2(
        info_hash_v2: [u8; INFO_HASH_LEN_V2],
        peer_id: [u8; 20],
        flags: HandshakeFlags,
    ) -> Self {
        let mut handshake =
            Self::with_flags([0u8; INFO_HASH_LEN_V1], peer_id, flags);
        handshake.info_hash_v2 = Some(info_hash_v2);
        handshake
    }

    /// 置位 BEP 52 hybrid 升级保留位 `reserved[7] |= 0x10`（builder 风格）。
    ///
    /// 用于 hybrid 任务在 68 字节 v1 握手中宣告"本端也支持 v2"。
    pub fn with_v2_upgrade_bit(mut self) -> Self {
        self.reserved[RESERVED_V2_INDEX] |= RESERVED_V2_BIT;
        self
    }

    /// 对端是否宣告 BEP 10 扩展协议。
    pub fn supports_extended(&self) -> bool {
        self.reserved[RESERVED_EXTENDED_INDEX] & RESERVED_EXTENDED_BIT != 0
    }

    /// 对端是否宣告 BEP 6 fast extension。
    pub fn supports_fast(&self) -> bool {
        self.reserved[RESERVED_FAST_INDEX] & RESERVED_FAST_BIT != 0
    }

    /// 对端是否宣告 BEP 5 DHT。
    pub fn supports_dht(&self) -> bool {
        self.reserved[RESERVED_DHT_INDEX] & RESERVED_DHT_BIT != 0
    }

    /// 对端是否在保留位中宣告 BEP 52 v2/hybrid 升级能力（`reserved[7] & 0x10`）。
    pub fn supports_v2(&self) -> bool {
        self.reserved[RESERVED_V2_INDEX] & RESERVED_V2_BIT != 0
    }

    /// 编码为 68 字节 BEP 3 v1 握手（固定长度数组，保持既有调用点不变）。
    ///
    /// 仅适用于 [`Handshake::info_hash_v2`] 为 `None` 的 v1 形态；v2 形态请用
    /// [`Handshake::encode_v2`]。
    pub fn encode(&self) -> [u8; HANDSHAKE_LEN] {
        let mut out = [0u8; HANDSHAKE_LEN];
        out[0] = 19;
        out[1..RESERVED_OFFSET].copy_from_slice(PROTOCOL_NAME);
        out[RESERVED_OFFSET..RESERVED_OFFSET + 8].copy_from_slice(&self.reserved);
        out[RESERVED_OFFSET + 8..RESERVED_OFFSET + 28].copy_from_slice(&self.info_hash);
        out[RESERVED_OFFSET + 28..HANDSHAKE_LEN].copy_from_slice(&self.peer_id);
        out
    }

    /// 编码为 80 字节 BEP 52 v2 握手；仅当 [`Handshake::info_hash_v2`] 为 `Some` 时成功。
    ///
    /// 布局：`pstr_len(1) + pstr(19) + reserved(8) + info_hash(32) + peer_id(20)`。
    pub fn encode_v2(&self) -> Option<[u8; HANDSHAKE_LEN_V2]> {
        let info_hash = self.info_hash_v2?;
        let mut out = [0u8; HANDSHAKE_LEN_V2];
        out[0] = 19;
        out[1..RESERVED_OFFSET].copy_from_slice(PROTOCOL_NAME);
        out[RESERVED_OFFSET..RESERVED_OFFSET + 8].copy_from_slice(&self.reserved);
        out[V2_INFO_HASH_OFFSET..V2_INFO_HASH_OFFSET + INFO_HASH_LEN_V2]
            .copy_from_slice(&info_hash);
        out[V2_PEER_ID_OFFSET..HANDSHAKE_LEN_V2].copy_from_slice(&self.peer_id);
        Some(out)
    }

    /// 解码握手，依据首字节 `pstr_len` 与总长度判定 68 字节 v1 / 80 字节 v2 形态。
    ///
    /// 任何长度误判（空输入、`pstr_len` 非 19、总长度既非 68 也非 80、协议名不匹配）
    /// 都返回 [`WireError::InvalidHandshake`]，且在读取切片前先校验长度，绝不 panic。
    pub fn decode(bytes: &[u8]) -> Result<Self, WireError> {
        if bytes.is_empty() {
            return Err(WireError::InvalidHandshake("empty handshake"));
        }
        let pstr_len = bytes[0] as usize;
        // BEP 3/BEP 52：pstr 固定为 19 字节 "BitTorrent protocol"。
        if pstr_len != PROTOCOL_NAME.len() {
            return Err(WireError::InvalidHandshake("unsupported protocol header"));
        }
        // 由 pstr_len 推导两种合法总长度：1 + pstr_len + 8 + hash_len + 20。
        let expected_v1 = 1 + pstr_len + 8 + INFO_HASH_LEN_V1 + 20;
        let expected_v2 = 1 + pstr_len + 8 + INFO_HASH_LEN_V2 + 20;
        let (info_hash_len, total_len) = if bytes.len() == expected_v1 {
            (INFO_HASH_LEN_V1, HANDSHAKE_LEN)
        } else if bytes.len() == expected_v2 {
            (INFO_HASH_LEN_V2, HANDSHAKE_LEN_V2)
        } else {
            return Err(WireError::InvalidHandshake(
                "handshake length must be 68 (v1) or 80 (v2)",
            ));
        };
        // 长度已保证切片在界内；校验协议名。
        if &bytes[1..1 + pstr_len] != PROTOCOL_NAME {
            return Err(WireError::InvalidHandshake("unsupported protocol header"));
        }

        let reserved_start = 1 + pstr_len; // 20
        let info_hash_start = reserved_start + 8; // 28
        let peer_id_start = info_hash_start + info_hash_len;

        let mut reserved = [0u8; 8];
        reserved.copy_from_slice(&bytes[reserved_start..reserved_start + 8]);
        let mut peer_id = [0u8; 20];
        peer_id.copy_from_slice(&bytes[peer_id_start..peer_id_start + 20]);

        if total_len == HANDSHAKE_LEN {
            let mut info_hash = [0u8; INFO_HASH_LEN_V1];
            info_hash
                .copy_from_slice(&bytes[info_hash_start..info_hash_start + INFO_HASH_LEN_V1]);
            Ok(Self {
                reserved,
                info_hash,
                peer_id,
                info_hash_v2: None,
            })
        } else {
            let mut info_hash_v2 = [0u8; INFO_HASH_LEN_V2];
            info_hash_v2.copy_from_slice(
                &bytes[info_hash_start..info_hash_start + INFO_HASH_LEN_V2],
            );
            // 80 字节形态不携带 v1 SHA-1 哈希：info_hash 以全 0 占位，
            // 真实 v2 哈希通过 info_hash_v2 访问。
            Ok(Self {
                reserved,
                info_hash: [0u8; INFO_HASH_LEN_V1],
                peer_id,
                info_hash_v2: Some(info_hash_v2),
            })
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    KeepAlive,
    Choke,
    Unchoke,
    Interested,
    NotInterested,
    Have(u32),
    Bitfield(Vec<u8>),
    Request {
        index: u32,
        begin: u32,
        length: u32,
    },
    Piece {
        index: u32,
        begin: u32,
        data: Vec<u8>,
    },
    Cancel {
        index: u32,
        begin: u32,
        length: u32,
    },
    Extended {
        id: u8,
        payload: Vec<u8>,
    },
    Port(u16),
    /// BEP 6 Suggest（op 0x0D）：建议对端请求的分片。
    Suggest(u32),
    /// BEP 6 Have All（op 0x0E）：对端拥有全部分片（替代 Bitfield）。
    HaveAll,
    /// BEP 6 Have None（op 0x0F）：对端不拥有任何分片（替代 Bitfield）。
    HaveNone,
    /// BEP 6 Reject（op 0x10）：拒绝一个 fast extension 请求。
    Reject {
        index: u32,
        begin: u32,
        length: u32,
    },
    /// BEP 6 Allowed Fast（op 0x11）：允许对端快速请求该分片。
    AllowedFast(u32),
    Unknown {
        id: u8,
        payload: Vec<u8>,
    },
}

impl Message {
    /// 编码为带 4 字节长度前缀的完整消息。
    pub fn encode(&self) -> Vec<u8> {
        let body = match self {
            Message::KeepAlive => return vec![0, 0, 0, 0],
            Message::Choke => vec![MSG_CHOKE],
            Message::Unchoke => vec![MSG_UNCHOKE],
            Message::Interested => vec![MSG_INTERESTED],
            Message::NotInterested => vec![MSG_NOT_INTERESTED],
            Message::Have(index) => {
                let mut body = vec![MSG_HAVE];
                body.extend_from_slice(&index.to_be_bytes());
                body
            }
            Message::Bitfield(bytes) => {
                let mut body = Vec::with_capacity(1 + bytes.len());
                body.push(MSG_BITFIELD);
                body.extend_from_slice(bytes);
                body
            }
            Message::Request {
                index,
                begin,
                length,
            } => {
                let mut body = vec![MSG_REQUEST];
                body.extend_from_slice(&index.to_be_bytes());
                body.extend_from_slice(&begin.to_be_bytes());
                body.extend_from_slice(&length.to_be_bytes());
                body
            }
            Message::Piece {
                index,
                begin,
                data,
            } => {
                let mut body = Vec::with_capacity(9 + data.len());
                body.push(MSG_PIECE);
                body.extend_from_slice(&index.to_be_bytes());
                body.extend_from_slice(&begin.to_be_bytes());
                body.extend_from_slice(data);
                body
            }
            Message::Cancel {
                index,
                begin,
                length,
            } => {
                let mut body = vec![MSG_CANCEL];
                body.extend_from_slice(&index.to_be_bytes());
                body.extend_from_slice(&begin.to_be_bytes());
                body.extend_from_slice(&length.to_be_bytes());
                body
            }
            Message::Extended { id, payload } => {
                let mut body = Vec::with_capacity(2 + payload.len());
                body.push(MSG_EXTENDED);
                body.push(*id);
                body.extend_from_slice(payload);
                body
            }
            Message::Port(port) => {
                let mut body = vec![MSG_PORT];
                body.extend_from_slice(&port.to_be_bytes());
                body
            }
            // BEP 6 fast extension 编码。
            Message::Suggest(piece) => {
                let mut body = vec![MSG_SUGGEST];
                body.extend_from_slice(&piece.to_be_bytes());
                body
            }
            Message::HaveAll => vec![MSG_HAVE_ALL],
            Message::HaveNone => vec![MSG_HAVE_NONE],
            Message::Reject {
                index,
                begin,
                length,
            } => {
                let mut body = vec![MSG_REJECT];
                body.extend_from_slice(&index.to_be_bytes());
                body.extend_from_slice(&begin.to_be_bytes());
                body.extend_from_slice(&length.to_be_bytes());
                body
            }
            Message::AllowedFast(piece) => {
                let mut body = vec![MSG_ALLOWED_FAST];
                body.extend_from_slice(&piece.to_be_bytes());
                body
            }
            Message::Unknown { id, payload } => {
                let mut body = Vec::with_capacity(1 + payload.len());
                body.push(*id);
                body.extend_from_slice(payload);
                body
            }
        };
        let mut out = Vec::with_capacity(4 + body.len());
        out.extend_from_slice(&(body.len() as u32).to_be_bytes());
        out.extend_from_slice(&body);
        out
    }

    /// 解码不带长度前缀的消息体（id + payload）；空体表示 keep-alive。
    pub fn decode(body: &[u8]) -> Result<Self, WireError> {
        if body.len() > MAX_MESSAGE_LEN {
            return Err(WireError::MessageTooLarge(body.len()));
        }
        let Some(&id) = body.first() else {
            return Ok(Message::KeepAlive);
        };
        let payload = &body[1..];
        match id {
            MSG_CHOKE => expect_empty(id, payload).map(|_| Message::Choke),
            MSG_UNCHOKE => expect_empty(id, payload).map(|_| Message::Unchoke),
            MSG_INTERESTED => expect_empty(id, payload).map(|_| Message::Interested),
            MSG_NOT_INTERESTED => expect_empty(id, payload).map(|_| Message::NotInterested),
            MSG_HAVE => {
                if payload.len() != 4 {
                    return Err(WireError::InvalidMessageLength {
                        id,
                        len: payload.len(),
                    });
                }
                Ok(Message::Have(read_u32(payload, 0)))
            }
            MSG_BITFIELD => Ok(Message::Bitfield(payload.to_vec())),
            MSG_REQUEST => {
                if payload.len() != 12 {
                    return Err(WireError::InvalidMessageLength {
                        id,
                        len: payload.len(),
                    });
                }
                Ok(Message::Request {
                    index: read_u32(payload, 0),
                    begin: read_u32(payload, 4),
                    length: read_u32(payload, 8),
                })
            }
            MSG_PIECE => {
                if payload.len() < 8 {
                    return Err(WireError::InvalidMessageLength {
                        id,
                        len: payload.len(),
                    });
                }
                Ok(Message::Piece {
                    index: read_u32(payload, 0),
                    begin: read_u32(payload, 4),
                    data: payload[8..].to_vec(),
                })
            }
            MSG_CANCEL => {
                if payload.len() != 12 {
                    return Err(WireError::InvalidMessageLength {
                        id,
                        len: payload.len(),
                    });
                }
                Ok(Message::Cancel {
                    index: read_u32(payload, 0),
                    begin: read_u32(payload, 4),
                    length: read_u32(payload, 8),
                })
            }
            MSG_PORT => {
                if payload.len() != 2 {
                    return Err(WireError::InvalidMessageLength {
                        id,
                        len: payload.len(),
                    });
                }
                Ok(Message::Port(u16::from_be_bytes([payload[0], payload[1]])))
            }
            // BEP 6 fast extension：长度校验以 body（含 id）计：
            // Suggest/AllowedFast 必须 5 字节（id + 4），Reject 必须 13 字节（id + 12），
            // HaveAll/HaveNone 必须 1 字节（仅 id）。
            MSG_SUGGEST => {
                if payload.len() != 4 {
                    return Err(WireError::InvalidMessageLength {
                        id,
                        len: payload.len(),
                    });
                }
                Ok(Message::Suggest(read_u32(payload, 0)))
            }
            MSG_HAVE_ALL => expect_empty(id, payload).map(|_| Message::HaveAll),
            MSG_HAVE_NONE => expect_empty(id, payload).map(|_| Message::HaveNone),
            MSG_REJECT => {
                if payload.len() != 12 {
                    return Err(WireError::InvalidMessageLength {
                        id,
                        len: payload.len(),
                    });
                }
                Ok(Message::Reject {
                    index: read_u32(payload, 0),
                    begin: read_u32(payload, 4),
                    length: read_u32(payload, 8),
                })
            }
            MSG_ALLOWED_FAST => {
                if payload.len() != 4 {
                    return Err(WireError::InvalidMessageLength {
                        id,
                        len: payload.len(),
                    });
                }
                Ok(Message::AllowedFast(read_u32(payload, 0)))
            }
            MSG_EXTENDED => {
                if payload.is_empty() {
                    return Err(WireError::InvalidMessageLength { id, len: 0 });
                }
                Ok(Message::Extended {
                    id: payload[0],
                    payload: payload[1..].to_vec(),
                })
            }
            _ => Ok(Message::Unknown {
                id,
                payload: payload.to_vec(),
            }),
        }
    }
}

fn expect_empty(id: u8, payload: &[u8]) -> Result<(), WireError> {
    if payload.is_empty() {
        Ok(())
    } else {
        Err(WireError::InvalidMessageLength {
            id,
            len: payload.len(),
        })
    }
}

fn read_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_be_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WireError {
    #[error("invalid handshake: {0}")]
    InvalidHandshake(&'static str),
    #[error("message too large: {0} bytes")]
    MessageTooLarge(usize),
    #[error("invalid message length for id {id}: {len}")]
    InvalidMessageLength { id: u8, len: usize },
}
