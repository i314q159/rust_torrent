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

/// 一次 announce 请求的参数。
#[derive(Debug, Clone)]
pub struct AnnounceRequest {
    pub info_hash: [u8; 20],
    pub peer_id: [u8; 20],
    pub port: u16,
    pub uploaded: u64,
    pub downloaded: u64,
    pub left: u64,
    pub event: AnnounceEvent,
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
    #[error("bencode error: {0}")]
    Bencode(#[from] BencodeError),
    #[error("invalid tracker response: {0}")]
    InvalidResponse(String),
    #[error("tracker failure: {0}")]
    Failure(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

/// 根据 URL scheme 选择 HTTP(S) 或 UDP tracker 并发送一次 announce。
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

    let mut peers = Vec::new();
    if let Some(bytes) = dict.get(b"peers".as_slice()).and_then(Value::as_bytes) {
        peers.extend(parse_compact_peers_v4(bytes)?);
    }
    if let Some(bytes) = dict.get(b"peers6".as_slice()).and_then(Value::as_bytes) {
        peers.extend(parse_compact_peers_v6(bytes)?);
    }

    Ok(AnnounceResponse {
        peers,
        interval: Duration::from_secs(interval as u64),
        min_interval,
        seeders,
        leechers,
        warning,
    })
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
