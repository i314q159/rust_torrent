//! uTP 报文头、扩展链与负载的编解码（BEP 29）。
//!
//! 线格式（全部大端，固定 20 字节头）：
//!
//! ```text
//! 0 4 8 16 24 32
//! +-------+-------+---------------+---------------+---------------+
//! | type | ver | extension | connection_id |
//! +-------+-------+---------------+---------------+---------------+
//! | timestamp_microseconds |
//! +---------------+---------------+---------------+---------------+
//! | timestamp_difference_microseconds |
//! +---------------+---------------+---------------+---------------+
//! | wnd_size |
//! +---------------+---------------+---------------+---------------+
//! | seq_nr | ack_nr |
//! +---------------+---------------+---------------+---------------+
//! ```
//!
//! 扩展链：主头 `extension` 给出第一个扩展类型；随后每个 TLV 为
//! `next_extension(u8) | len(u8) | data[len]`，其中 `next_extension` 是
//! 下一个扩展的类型，`0` 表示链结束。未知扩展按 `len` 跳过。
//!
//! 来源：
//! - BEP 29 <https://www.bittorrent.org/beps/bep_0029.html>（header format、
//!   extension chain、Selective ACK 位序、类型常量、长度上限）。
//! - libtorrent RC_2_0 `src/utp_stream.cpp`（扩展链解析与 SACK 位序实现）。

use std::fmt;

/// 固定报文头长度（字节）。
pub const HEADER_LEN: usize = 20;
/// BEP 29 当前协议版本。
pub const PROTOCOL_VERSION: u8 = 1;
/// 单包 payload 硬上限（BEP 29：packet sizes 150..=1400）。
pub const MAX_PAYLOAD_LEN: usize = 1400;
/// 扩展链（20 字节头之后的全部 TLV 字节）硬上限。
pub const MAX_EXTENSION_CHAIN_LEN: usize = 256;
/// Selective ACK 扩展类型号（BEP 29：当前唯一扩展）。
pub const EXT_SELECTIVE_ACK: u8 = 1;

/// uTP 报文类型（BEP 29 `type` 字段，4 bit，取值 0..=4）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum PacketType {
    /// 常规数据报文（必有 payload）。
    Data = 0,
    /// 结束连接（最后一个报文，占用一个序号，记录为 eof_pkt）。
    Fin = 1,
    /// 纯 ACK（无 payload，不占用序号）。
    State = 2,
    /// 强制终止。
    Reset = 3,
    /// 连接建立 SYN。
    Syn = 4,
}

impl PacketType {
    /// 从线上字节解析类型；非法值返回 `None`。
    pub fn from_u8(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::Data),
            1 => Some(Self::Fin),
            2 => Some(Self::State),
            3 => Some(Self::Reset),
            4 => Some(Self::Syn),
            _ => None,
        }
    }

    /// 线上字节值。
    pub fn as_u8(self) -> u8 {
        self as u8
    }
}

impl fmt::Display for PacketType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            Self::Data => "ST_DATA",
            Self::Fin => "ST_FIN",
            Self::State => "ST_STATE",
            Self::Reset => "ST_RESET",
            Self::Syn => "ST_SYN",
        };
        f.write_str(name)
    }
}

/// 20 字节 uTP 报文头。字段名与计划 Interfaces 保持一致。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UtpHeader {
    /// 报文类型原始值（0..=4），可用 [`PacketType::from_u8`] 解释。
    pub type_: u8,
    /// 协议版本，必须为 1。
    pub version: u8,
    /// 第一个扩展的类型号，0 表示无扩展。
    pub extension: u8,
    /// 连接 ID（16 bit）。
    pub connection_id: u16,
    /// 发送方单调时钟微秒时间戳（线上为 u32，约 71.6 分钟回绕）。
    pub timestamp_microseconds: u32,
    /// 发送方最近一次测得的反向单向延迟（微秒），无样本时为 0。
    pub timestamp_difference_microseconds: u32,
    /// 接收方通告窗口（字节）。
    pub wnd_size: u32,
    /// 本报文序号（以包为单位）。
    pub seq_nr: u16,
    /// 累计确认号（以包为单位）。
    pub ack_nr: u16,
}

impl UtpHeader {
    /// 构造一个版本为 1、无扩展的头部。
    pub fn new(type_: PacketType, connection_id: u16) -> Self {
        Self {
            type_: type_.as_u8(),
            version: PROTOCOL_VERSION,
            extension: 0,
            connection_id,
            timestamp_microseconds: 0,
            timestamp_difference_microseconds: 0,
            wnd_size: 0,
            seq_nr: 0,
            ack_nr: 0,
        }
    }

    /// 类型的强类型视图；`type_` 非法时返回 `None`。
    pub fn packet_type(&self) -> Option<PacketType> {
        PacketType::from_u8(self.type_)
    }

    /// 编码为 20 字节大端头部。
    pub fn encode(&self) -> [u8; HEADER_LEN] {
        let mut out = [0u8; HEADER_LEN];
        out[0] = (self.type_ << 4) | (self.version & 0x0f);
        out[1] = self.extension;
        out[2..4].copy_from_slice(&self.connection_id.to_be_bytes());
        out[4..8].copy_from_slice(&self.timestamp_microseconds.to_be_bytes());
        out[8..12].copy_from_slice(&self.timestamp_difference_microseconds.to_be_bytes());
        out[12..16].copy_from_slice(&self.wnd_size.to_be_bytes());
        out[16..18].copy_from_slice(&self.seq_nr.to_be_bytes());
        out[18..20].copy_from_slice(&self.ack_nr.to_be_bytes());
        out
    }

    /// 从至少 20 字节的切片解码头部；不校验版本/类型（由 [`UtpPacket::decode`] 校验）。
    pub fn decode(buf: &[u8]) -> Result<Self, UtpError> {
        if buf.len() < HEADER_LEN {
            return Err(UtpError::TooShort(buf.len()));
        }
        Ok(Self {
            type_: buf[0] >> 4,
            version: buf[0] & 0x0f,
            extension: buf[1],
            connection_id: u16::from_be_bytes([buf[2], buf[3]]),
            timestamp_microseconds: u32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]),
            timestamp_difference_microseconds: u32::from_be_bytes([
                buf[8], buf[9], buf[10], buf[11],
            ]),
            wnd_size: u32::from_be_bytes([buf[12], buf[13], buf[14], buf[15]]),
            seq_nr: u16::from_be_bytes([buf[16], buf[17]]),
            ack_nr: u16::from_be_bytes([buf[18], buf[19]]),
        })
    }
}

/// 已解析的扩展。
///
/// 未知扩展在解码时按 `len` 直接跳过（不保留），符合 BEP 29
/// “Unknown extensions can be skipped by simply advancing len bytes”。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Extension {
    /// 扩展类型 1：选择性 ACK。`mask` 为线上原始位掩码（逆字节序：
    /// 第 0 字节最低位对应 `ack_nr + 2`）。
    SelectiveAck { mask: Vec<u8> },
}

impl Extension {
    /// 扩展类型号。
    pub fn kind(&self) -> u8 {
        match self {
            Self::SelectiveAck { .. } => EXT_SELECTIVE_ACK,
        }
    }

    /// 扩展负载字节数（不含 2 字节 TLV 头）。
    pub fn payload_len(&self) -> usize {
        match self {
            Self::SelectiveAck { mask } => mask.len(),
        }
    }
}

/// 完整 uTP 报文：头部 + 扩展链 + 负载。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UtpPacket {
    pub header: UtpHeader,
    pub extensions: Vec<Extension>,
    pub payload: Vec<u8>,
}

impl UtpPacket {
    /// 构造无扩展、无负载的报文。
    pub fn new(header: UtpHeader) -> Self {
        Self {
            header,
            extensions: Vec::new(),
            payload: Vec::new(),
        }
    }

    /// 报文类型。
    pub fn packet_type(&self) -> Option<PacketType> {
        self.header.packet_type()
    }

    /// 若存在选择性 ACK 扩展，返回其原始位掩码。
    pub fn sack_mask(&self) -> Option<&[u8]> {
        self.extensions.iter().find_map(|ext| match ext {
            Extension::SelectiveAck { mask } => Some(mask.as_slice()),
        })
    }

    /// 编码为大端字节流。
    ///
    /// 校验：版本必须为 1、类型 0..=4、payload ≤ 1400、扩展链总长 ≤ 256。
    pub fn encode(&self) -> Result<Vec<u8>, UtpError> {
        if self.header.version != PROTOCOL_VERSION {
            return Err(UtpError::BadVersion(self.header.version));
        }
        if PacketType::from_u8(self.header.type_).is_none() {
            return Err(UtpError::BadType(self.header.type_));
        }
        if self.payload.len() > MAX_PAYLOAD_LEN {
            return Err(UtpError::PayloadTooLarge(self.payload.len()));
        }

        // 扩展链总长 = 每个扩展的 2 字节 TLV 头 + 负载。
        let mut chain_len = 0usize;
        for ext in &self.extensions {
            let payload_len = ext.payload_len();
            if payload_len > u8::MAX as usize {
                return Err(UtpError::ExtensionTooLong(payload_len));
            }
            chain_len = chain_len.saturating_add(2).saturating_add(payload_len);
        }
        if chain_len > MAX_EXTENSION_CHAIN_LEN {
            return Err(UtpError::ExtensionsTooLarge(chain_len));
        }

        let mut out = Vec::with_capacity(HEADER_LEN + chain_len + self.payload.len());
        out.extend_from_slice(&self.header.encode());

        // 主头 extension 字段指向第一个扩展；无扩展时为 0。
        if let Some(first) = self.extensions.first() {
            out[1] = first.kind();
        }

        let last_index = self.extensions.len().saturating_sub(1);
        for (index, ext) in self.extensions.iter().enumerate() {
            // TLV 首字节是“下一个”扩展的类型；最后一个写 0 终止链。
            let next_kind = if index == last_index {
                0
            } else {
                self.extensions[index + 1].kind()
            };
            let mask = match ext {
                Extension::SelectiveAck { mask } => mask.as_slice(),
            };
            out.push(next_kind);
            out.push(mask.len() as u8);
            out.extend_from_slice(mask);
        }

        out.extend_from_slice(&self.payload);
        Ok(out)
    }

    /// 从字节流解码；任何畸形输入都返回 [`UtpError`] 而不 panic。
    pub fn decode(buf: &[u8]) -> Result<Self, UtpError> {
        let header = UtpHeader::decode(buf)?;
        if header.version != PROTOCOL_VERSION {
            return Err(UtpError::BadVersion(header.version));
        }
        if PacketType::from_u8(header.type_).is_none() {
            return Err(UtpError::BadType(header.type_));
        }

        let mut extensions = Vec::new();
        let mut pos = HEADER_LEN;
        let mut kind = header.extension;
        let mut chain_len = 0usize;

        while kind != 0 {
            // 至少需要 2 字节 TLV 头。
            if pos + 2 > buf.len() {
                return Err(UtpError::TruncatedExtension);
            }
            let next_kind = buf[pos];
            let len = buf[pos + 1] as usize;
            pos += 2;
            chain_len = chain_len.saturating_add(2);

            if pos + len > buf.len() {
                return Err(UtpError::TruncatedExtension);
            }
            chain_len = chain_len.saturating_add(len);
            if chain_len > MAX_EXTENSION_CHAIN_LEN {
                return Err(UtpError::ExtensionsTooLarge(chain_len));
            }

            let data = &buf[pos..pos + len];
            match kind {
                EXT_SELECTIVE_ACK => {
                    // BEP 29 建议 len ≥ 4 且为 4 的倍数；对不可信输入保持宽容：
                    // 只要长度自洽就保留原始位掩码，位迭代器对短掩码安全。
                    extensions.push(Extension::SelectiveAck {
                        mask: data.to_vec(),
                    });
                }
                _ => {
                    // 未知扩展：按 len 跳过，不保留。
                }
            }

            pos += len;
            kind = next_kind;
        }

        let payload = buf.get(pos..).unwrap_or_default().to_vec();
        if payload.len() > MAX_PAYLOAD_LEN {
            return Err(UtpError::PayloadTooLarge(payload.len()));
        }

        Ok(Self {
            header,
            extensions,
            payload,
        })
    }
}

/// 遍历 SACK 位掩码中所有置位对应的序号。
///
/// 位序（BEP 29）：第 0 字节最低位表示 `ack_nr + 2`，其后依次递增；
/// 字节内从 LSB 到 MSB，字节间按顺序拼接。
pub fn sack_acked_seq(ack_nr: u16, mask: &[u8]) -> impl Iterator<Item = u16> + '_ {
    let base = ack_nr.wrapping_add(2);
    mask.iter().enumerate().flat_map(move |(byte_idx, &byte)| {
        (0..8).filter_map(move |bit| {
            if byte & (1u8 << bit) != 0 {
                let offset = (byte_idx * 8 + bit) as u16;
                Some(base.wrapping_add(offset))
            } else {
                None
            }
        })
    })
}

/// 由一组已收到的乱序序号构造 SACK 位掩码（逆字节序，补齐到 4 字节倍数）。
///
/// `ack_nr` 为当前累计确认号；序号 `ack_nr + 1` 被假定缺失，因此掩码从
/// `ack_nr + 2` 开始。`max_bytes` 限制掩码长度（扩展链上限内）。
pub fn build_sack_mask(
    ack_nr: u16,
    seqs: impl IntoIterator<Item = u16>,
    max_bytes: usize,
) -> Vec<u8> {
    let max_bytes = max_bytes.min(MAX_EXTENSION_CHAIN_LEN.saturating_sub(2));
    let mut bits: Vec<u16> = Vec::new();
    let mut max_index = 0usize;
    for seq in seqs {
        // 相对 ack_nr+2 的偏移（u16 回绕安全；发送窗口远小于 32768）。
        let offset = seq.wrapping_sub(ack_nr).wrapping_sub(2) as usize;
        if offset >= max_bytes.saturating_mul(8) {
            continue;
        }
        bits.push(offset as u16);
        max_index = max_index.max(offset);
    }

    if bits.is_empty() {
        return Vec::new();
    }

    // 至少覆盖到最高置位，并补齐到 4 字节倍数（BEP 29 要求 len 为 4 的倍数）。
    let needed_bytes = (max_index / 8) + 1;
    let len = ((needed_bytes + 3) / 4) * 4;
    let len = len.min(max_bytes);
    let mut mask = vec![0u8; len];
    for offset in bits {
        let offset = offset as usize;
        let byte = offset / 8;
        let bit = offset % 8;
        if byte < mask.len() {
            mask[byte] |= 1u8 << bit;
        }
    }
    mask
}

/// uTP 模块错误。
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum UtpError {
    /// 报文不足 20 字节。
    #[error("uTP packet too short: {0} bytes")]
    TooShort(usize),
    /// 协议版本不是 1。
    #[error("unsupported uTP version: {0}")]
    BadVersion(u8),
    /// 报文类型不在 0..=4。
    #[error("invalid uTP packet type: {0}")]
    BadType(u8),
    /// payload 超过 1400 字节。
    #[error("uTP payload too large: {0} bytes (max {MAX_PAYLOAD_LEN})")]
    PayloadTooLarge(usize),
    /// 扩展链总长超过 256 字节。
    #[error("uTP extension chain too large: {0} bytes (max {MAX_EXTENSION_CHAIN_LEN})")]
    ExtensionsTooLarge(usize),
    /// 单个扩展负载超过 u8 长度字段。
    #[error("uTP extension payload too long: {0} bytes")]
    ExtensionTooLong(usize),
    /// 扩展链被截断。
    #[error("truncated uTP extension chain")]
    TruncatedExtension,
    /// 连接已被对端重置。
    #[error("uTP connection reset by peer")]
    Reset,
    /// 连接已关闭。
    #[error("uTP connection closed")]
    Closed,
    /// 连接建立超时。
    #[error("uTP connection timed out")]
    ConnectTimeout,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_roundtrip_all_fields() {
        let header = UtpHeader {
            type_: PacketType::Data.as_u8(),
            version: 1,
            extension: 0,
            connection_id: 0x1234,
            timestamp_microseconds: 0xdead_beef,
            timestamp_difference_microseconds: 0x0102_0304,
            wnd_size: 0x0010_0000,
            seq_nr: 0xabcd,
            ack_nr: 0x5678,
        };
        let bytes = header.encode();
        assert_eq!(bytes.len(), HEADER_LEN);
        let decoded = UtpHeader::decode(&bytes).expect("header decode");
        assert_eq!(decoded, header);
    }

    #[test]
    fn reject_bad_version_and_type() {
        let mut pkt = UtpPacket::new(UtpHeader::new(PacketType::Data, 1));
        pkt.header.version = 2;
        assert_eq!(pkt.encode().unwrap_err(), UtpError::BadVersion(2));

        let mut pkt = UtpPacket::new(UtpHeader::new(PacketType::Data, 1));
        pkt.header.type_ = 9;
        assert_eq!(pkt.encode().unwrap_err(), UtpError::BadType(9));

        let mut raw = UtpHeader::new(PacketType::Data, 1).encode();
        raw[0] = (9 << 4) | 1;
        assert_eq!(UtpPacket::decode(&raw).unwrap_err(), UtpError::BadType(9));

        let mut raw = UtpHeader::new(PacketType::Data, 1).encode();
        raw[0] = (0 << 4) | 2;
        assert_eq!(UtpPacket::decode(&raw).unwrap_err(), UtpError::BadVersion(2));
    }

    #[test]
    fn reject_oversized_payload_and_chain() {
        let pkt = UtpPacket {
            header: UtpHeader::new(PacketType::Data, 1),
            extensions: Vec::new(),
            payload: vec![0u8; MAX_PAYLOAD_LEN + 1],
        };
        assert_eq!(
            pkt.encode().unwrap_err(),
            UtpError::PayloadTooLarge(MAX_PAYLOAD_LEN + 1)
        );

        // 构造超过 256 字节的扩展链（多个 SACK 扩展）。
        let mut pkt = UtpPacket::new(UtpHeader::new(PacketType::State, 1));
        for _ in 0..20 {
            pkt.extensions
                .push(Extension::SelectiveAck { mask: vec![0u8; 16] });
        }
        assert!(matches!(
            pkt.encode().unwrap_err(),
            UtpError::ExtensionsTooLarge(_)
        ));
    }

    #[test]
    fn decode_truncated_extension_does_not_panic() {
        // 主头声明有扩展，但没有 TLV 字节。
        let mut raw = UtpHeader::new(PacketType::State, 1).encode().to_vec();
        raw[1] = EXT_SELECTIVE_ACK;
        assert_eq!(
            UtpPacket::decode(&raw).unwrap_err(),
            UtpError::TruncatedExtension
        );

        // TLV 声明 len=10 但数据不足。
        let mut raw = UtpHeader::new(PacketType::State, 1).encode().to_vec();
        raw[1] = EXT_SELECTIVE_ACK;
        raw.extend_from_slice(&[0, 10, 1, 2]);
        assert_eq!(
            UtpPacket::decode(&raw).unwrap_err(),
            UtpError::TruncatedExtension
        );
    }
}
