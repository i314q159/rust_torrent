//! Tracker 客户端（HTTP(S) / UDP announce）。

mod http;
mod udp;

#[cfg(test)]
mod tests;

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;

use crate::bencode::{BencodeError, Value, decode};

/// Tracker announce 事件。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnnounceEvent {
    Started,
    Stopped,
    Completed,
    None,
}

impl AnnounceEvent {
    pub fn as_str(self) -> Option<&'static str> {
        match self {
            AnnounceEvent::Started => Some("started"),
            AnnounceEvent::Stopped => Some("stopped"),
            AnnounceEvent::Completed => Some("completed"),
            AnnounceEvent::None => None,
        }
    }
}

/// 一次 announce 请求的参数（BEP 3 / BEP 15，20 字节 v1 info hash）。
#[derive(Debug, Clone)]
pub struct AnnounceRequest {
    pub info_hash: [u8; 20],
    pub peer_id: [u8; 20],
    pub port: u16,
    pub uploaded: u64,
    pub downloaded: u64,
    pub left: u64,
    pub event: AnnounceEvent,
    /// tracker 下发的 tracker id（BEP 3），首次 announce 为 `None`，
    /// 后续 announce 需原样回传（BF-TD-04）。
    pub tracker_id: Option<String>,
}

/// v2-only 任务的一次 announce 请求参数（BEP 52，32 字节 SHA-256 v2 info hash）。
///
/// 与 [`AnnounceRequest`] 的唯一差异是 `info_hash` 为 32 字节。`downloaded`/`left`
/// 仍按 BEP 3/BEP 52 语义表示**实际载荷字节数**：`left` 是本端尚需下载的字节数，
/// 不能由 `downloaded` 与文件长度直接推导（可能是断点续传、已下载数据校验失败需重下）；
/// v2 按文件对齐产生的 padding 间隙（BEP 52）不计入载荷字节。这些值由 session 层计算，
/// tracker 层只做十进制编码，不做换算。
#[derive(Debug, Clone)]
pub struct AnnounceRequestV2 {
    pub info_hash: [u8; 32],
    pub peer_id: [u8; 20],
    pub port: u16,
    pub uploaded: u64,
    pub downloaded: u64,
    pub left: u64,
    pub event: AnnounceEvent,
    /// tracker 下发的 tracker id（BEP 3），首次 announce 为 `None`，
    /// 后续 announce 需原样回传（BF-TD-04）。
    pub tracker_id: Option<String>,
}

/// 解析后的 announce 响应。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnnounceResponse {
    pub peers: Vec<SocketAddr>,
    pub interval: Duration,
    pub min_interval: Option<Duration>,
    pub seeders: Option<u32>,
    pub leechers: Option<u32>,
    pub warning: Option<String>,
    /// tracker id（BEP 3 `tracker id`），需在后续 announce 的 URL 中回传。
    pub tracker_id: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum TrackerError {
    #[error("unsupported tracker scheme: {0}")]
    UnsupportedScheme(String),
    #[error("invalid tracker url: {0}")]
    InvalidUrl(String),
    #[error("http error: {0}")]
    Http(String),
    #[error("udp tracker error: {0}")]
    Udp(String),
    /// v2-only 任务不能使用 UDP tracker：BEP 15 的 announce 包固定 98 字节，
    /// `info_hash` 字段仅 20 字节（offset 16），无法承载 BEP 52 的 32 字节 SHA-256 哈希。
    /// 调用方应捕获该错误并跳过此 UDP tracker（HTTP(S) tracker 仍可使用全 32 字节哈希）。
    #[error("UDP tracker does not support BEP 52 v2 info hash (32 bytes); skip tracker: {0}")]
    V2UdpUnsupported(String),
    #[error("bencode error: {0}")]
    Bencode(#[from] BencodeError),
    #[error("invalid tracker response: {0}")]
    InvalidResponse(String),
    #[error("tracker failure: {0}")]
    Failure(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

/// 根据 URL scheme 选择 HTTP(S) 或 UDP tracker 并发送一次 announce（v1，20 字节 info hash）。
pub async fn announce(url: &str, request: &AnnounceRequest) -> Result<AnnounceResponse, TrackerError> {
    let lower = url.to_ascii_lowercase();
    if lower.starts_with("udp://") {
        udp::announce(url, request).await
    } else if lower.starts_with("http://") || lower.starts_with("https://") {
        http::announce(url, request).await
    } else {
        Err(TrackerError::UnsupportedScheme(url.to_owned()))
    }
}

/// 为 v2-only 任务发送一次 announce（BEP 52，32 字节 SHA-256 info hash）。
///
/// - HTTP(S) tracker：`info_hash` 参数使用完整 32 字节 v2 info hash（percent-encoded）。
/// - UDP tracker（BEP 15）：固定 98 字节 announce 包的 `info_hash` 字段只有 20 字节，
///   无法承载 32 字节哈希；这里在发起任何网络 I/O 之前直接返回
///   [`TrackerError::V2UdpUnsupported`]，由调用方跳过该 UDP tracker 并记录原因。
///
/// hybrid 任务（同时具备 v1/v2 哈希）应使用 [`announce`] 以 20 字节 v1 info hash announce。
pub async fn announce_v2(
    url: &str,
    request: &AnnounceRequestV2,
) -> Result<AnnounceResponse, TrackerError> {
    let lower = url.to_ascii_lowercase();
    if lower.starts_with("udp://") {
        return Err(TrackerError::V2UdpUnsupported(url.to_owned()));
    }
    if lower.starts_with("http://") || lower.starts_with("https://") {
        http::announce_v2(url, request).await
    } else {
        Err(TrackerError::UnsupportedScheme(url.to_owned()))
    }
}

pub(super) fn percent_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 3);
    for &byte in bytes {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

pub(super) fn parse_announce_response(data: &[u8]) -> Result<AnnounceResponse, TrackerError> {
    let value = decode(data)?;
    let dict = value
        .as_dict()
        .ok_or_else(|| TrackerError::InvalidResponse("response is not a dictionary".into()))?;

    if let Some(failure) = dict.get(b"failure reason".as_slice()) {
        let text = failure
            .as_bytes()
            .map(|bytes| String::from_utf8_lossy(bytes).into_owned())
            .unwrap_or_else(|| "unknown failure".to_owned());
        return Err(TrackerError::Failure(text));
    }

    let interval = dict
        .get(b"interval".as_slice())
        .and_then(Value::as_int)
        .filter(|value| *value > 0)
        .ok_or_else(|| TrackerError::InvalidResponse("missing or invalid interval".into()))?;
    let min_interval = dict
        .get(b"min interval".as_slice())
        .and_then(Value::as_int)
        .filter(|value| *value > 0)
        .map(|value| Duration::from_secs(value as u64));
    let seeders = dict
        .get(b"complete".as_slice())
        .and_then(Value::as_int)
        .filter(|value| *value >= 0)
        .map(|value| value as u32);
    let leechers = dict
        .get(b"incomplete".as_slice())
        .and_then(Value::as_int)
        .filter(|value| *value >= 0)
        .map(|value| value as u32);
    let warning = dict
        .get(b"warning message".as_slice())
        .and_then(Value::as_bytes)
        .map(|bytes| String::from_utf8_lossy(bytes).into_owned());
    let tracker_id = dict
        .get(b"tracker id".as_slice())
        .and_then(Value::as_bytes)
        .map(|bytes| String::from_utf8_lossy(bytes).into_owned());

    let mut peers = Vec::new();
    if let Some(value) = dict.get(b"peers".as_slice()) {
        peers.extend(parse_peers_field(value, false)?);
    }
    if let Some(value) = dict.get(b"peers6".as_slice()) {
        peers.extend(parse_peers_field(value, true)?);
    }

    Ok(AnnounceResponse {
        peers,
        interval: Duration::from_secs(interval as u64),
        min_interval,
        seeders,
        leechers,
        warning,
        tracker_id,
    })
}

/// 解析 `peers` / `peers6` 字段，兼容两种形态（BEP 3）：
/// - 紧凑字节串：v4 为 6 字节/条，v6 为 18 字节/条，长度非法时整体报错（保持既有行为）；
/// - 字典列表：逐项解析 `ip`（4/16 字节）与 `port`，坏条目跳过，不 panic（BF-TD-01）。
fn parse_peers_field(value: &Value, ipv6: bool) -> Result<Vec<SocketAddr>, TrackerError> {
    match value {
        Value::Bytes(bytes) => {
            if ipv6 {
                parse_compact_peers_v6(bytes)
            } else {
                parse_compact_peers_v4(bytes)
            }
        }
        Value::List(items) => Ok(items
            .iter()
            .filter_map(|item| parse_peer_dict_entry(item))
            .collect()),
        // 其它类型（整数/字典等）按“无 peer”处理，与历史行为一致。
        _ => Ok(Vec::new()),
    }
}

/// 解析字典形态的单个 peer 条目；任何字段缺失/类型错误/地址长度非法都返回 `None` 跳过。
fn parse_peer_dict_entry(value: &Value) -> Option<SocketAddr> {
    let dict = value.as_dict()?;
    let ip = dict.get(b"ip".as_slice())?.as_bytes()?;
    let port = dict.get(b"port".as_slice())?.as_int()?;
    if !(0..=65535).contains(&port) {
        return None;
    }
    let port = port as u16;
    match ip.len() {
        4 => {
            let octets: [u8; 4] = ip.try_into().ok()?;
            Some(SocketAddr::new(
                IpAddr::V4(Ipv4Addr::from(octets)),
                port,
            ))
        }
        16 => {
            let octets: [u8; 16] = ip.try_into().ok()?;
            Some(SocketAddr::new(
                IpAddr::V6(Ipv6Addr::from(octets)),
                port,
            ))
        }
        _ => None,
    }
}

pub(super) fn parse_compact_peers_v4(bytes: &[u8]) -> Result<Vec<SocketAddr>, TrackerError> {
    if bytes.len() % 6 != 0 {
        return Err(TrackerError::InvalidResponse(
            "compact IPv4 peers length is not a multiple of 6".into(),
        ));
    }
    let mut out = Vec::with_capacity(bytes.len() / 6);
    for chunk in bytes.chunks_exact(6) {
        let ip = Ipv4Addr::new(chunk[0], chunk[1], chunk[2], chunk[3]);
        let port = u16::from_be_bytes([chunk[4], chunk[5]]);
        out.push(SocketAddr::new(IpAddr::V4(ip), port));
    }
    Ok(out)
}

pub(super) fn parse_compact_peers_v6(bytes: &[u8]) -> Result<Vec<SocketAddr>, TrackerError> {
    if bytes.len() % 18 != 0 {
        return Err(TrackerError::InvalidResponse(
            "compact IPv6 peers length is not a multiple of 18".into(),
        ));
    }
    let mut out = Vec::with_capacity(bytes.len() / 18);
    for chunk in bytes.chunks_exact(18) {
        let mut octets = [0u8; 16];
        octets.copy_from_slice(&chunk[..16]);
        let ip = Ipv6Addr::from(octets);
        let port = u16::from_be_bytes([chunk[16], chunk[17]]);
        out.push(SocketAddr::new(IpAddr::V6(ip), port));
    }
    Ok(out)
}
