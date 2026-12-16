use std::net::SocketAddr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::net::UdpSocket;
use tokio::time::timeout;

use super::{
    AnnounceEvent, AnnounceRequest, AnnounceResponse, TrackerError, parse_compact_peers_v4,
};

pub(super) const PROTOCOL_ID: u64 = 0x0000_0417_2710_1980;
pub(super) const ACTION_CONNECT: u32 = 0;
pub(super) const ACTION_ANNOUNCE: u32 = 1;
const UDP_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_ATTEMPTS: usize = 2;
static TRANSACTION_COUNTER: AtomicU32 = AtomicU32::new(0x5A17_0000);

/// UDP tracker announce（BEP 15）。
///
/// 仅支持 v1 的 20 字节 info hash：BEP 15 的 IPv4 announce 包固定 98 字节，
/// `info_hash` 位于 offset 16、长度 20（见 `announce_exchange`），没有承载
/// BEP 52 32 字节 v2 哈希的扩展位。v2-only 任务由 [`super::announce_v2`]
/// 在调用本函数前以 [`super::TrackerError::V2UdpUnsupported`] 跳过。
pub(super) async fn announce(
    url: &str,
    request: &AnnounceRequest,
) -> Result<AnnounceResponse, TrackerError> {
    let address = parse_udp_url(url).await?;
    let socket = UdpSocket::bind("0.0.0.0:0").await?;
    socket.connect(address).await?;
    let connection_id = connect_exchange(&socket).await?;
    announce_exchange(&socket, connection_id, request).await
}

async fn parse_udp_url(url: &str) -> Result<SocketAddr, TrackerError> {
    let rest = url
        .get(6..)
        .ok_or_else(|| TrackerError::InvalidUrl(url.to_owned()))?;
    let authority = rest.split('/').next().unwrap_or(rest);
    if authority.is_empty() || !authority.contains(':') {
        return Err(TrackerError::InvalidUrl(url.to_owned()));
    }
    let mut addresses = tokio::net::lookup_host(authority)
        .await
        .map_err(|_| TrackerError::InvalidUrl(url.to_owned()))?;
    addresses
        .next()
        .ok_or_else(|| TrackerError::InvalidUrl(url.to_owned()))
}

fn next_transaction_id() -> u32 {
    let counter = TRANSACTION_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos() as u32)
        .unwrap_or(0);
    counter ^ nanos.rotate_left(13)
}

fn read_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_be_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

async fn connect_exchange(socket: &UdpSocket) -> Result<u64, TrackerError> {
    for _ in 0..MAX_ATTEMPTS {
        let transaction_id = next_transaction_id();
        let mut packet = [0u8; 16];
        packet[0..8].copy_from_slice(&PROTOCOL_ID.to_be_bytes());
        packet[8..12].copy_from_slice(&ACTION_CONNECT.to_be_bytes());
        packet[12..16].copy_from_slice(&transaction_id.to_be_bytes());
        socket.send(&packet).await?;

        let mut buf = [0u8; 2048];
        match timeout(UDP_TIMEOUT, socket.recv(&mut buf)).await {
            Ok(Ok(size)) => {
                if size < 16 {
                    return Err(TrackerError::Udp("connect response too short".into()));
                }
                let action = read_u32(&buf[..size], 0);
                let reply_tx = read_u32(&buf[..size], 4);
                if action != ACTION_CONNECT {
                    return Err(TrackerError::Udp(format!(
                        "unexpected connect action {action}"
                    )));
                }
                if reply_tx != transaction_id {
                    return Err(TrackerError::Udp("transaction id mismatch".into()));
                }
                let mut connection_id = [0u8; 8];
                connection_id.copy_from_slice(&buf[8..16]);
                return Ok(u64::from_be_bytes(connection_id));
            }
            Ok(Err(err)) => return Err(TrackerError::Io(err)),
            Err(_) => continue,
        }
    }
    Err(TrackerError::Udp("connect timed out".into()))
}

async fn announce_exchange(
    socket: &UdpSocket,
    connection_id: u64,
    request: &AnnounceRequest,
) -> Result<AnnounceResponse, TrackerError> {
    let event_code = match request.event {
        AnnounceEvent::None => 0u32,
        AnnounceEvent::Completed => 1,
        AnnounceEvent::Started => 2,
        AnnounceEvent::Stopped => 3,
    };
    for _ in 0..MAX_ATTEMPTS {
        let transaction_id = next_transaction_id();
        let mut packet = [0u8; 98];
        packet[0..8].copy_from_slice(&connection_id.to_be_bytes());
        packet[8..12].copy_from_slice(&ACTION_ANNOUNCE.to_be_bytes());
        packet[12..16].copy_from_slice(&transaction_id.to_be_bytes());
        packet[16..36].copy_from_slice(&request.info_hash);
        packet[36..56].copy_from_slice(&request.peer_id);
        packet[56..64].copy_from_slice(&request.downloaded.to_be_bytes());
        packet[64..72].copy_from_slice(&request.left.to_be_bytes());
        packet[72..80].copy_from_slice(&request.uploaded.to_be_bytes());
        packet[80..84].copy_from_slice(&event_code.to_be_bytes());
        packet[88..92].copy_from_slice(&next_transaction_id().to_be_bytes());
        packet[92..96].copy_from_slice(&(-1i32).to_be_bytes());
        packet[96..98].copy_from_slice(&request.port.to_be_bytes());
        socket.send(&packet).await?;

        let mut buf = [0u8; 4096];
        match timeout(UDP_TIMEOUT, socket.recv(&mut buf)).await {
            Ok(Ok(size)) => {
                if size < 20 {
                    return Err(TrackerError::Udp("announce response too short".into()));
                }
                let action = read_u32(&buf[..size], 0);
                let reply_tx = read_u32(&buf[..size], 4);
                if action != ACTION_ANNOUNCE {
                    return Err(TrackerError::Udp(format!(
                        "unexpected announce action {action}"
                    )));
                }
                if reply_tx != transaction_id {
                    return Err(TrackerError::Udp("transaction id mismatch".into()));
                }
                let interval = read_u32(&buf[..size], 8);
                if interval == 0 {
                    return Err(TrackerError::Udp("zero announce interval".into()));
                }
                let leechers = read_u32(&buf[..size], 12);
                let seeders = read_u32(&buf[..size], 16);
                let peers = parse_compact_peers_v4(&buf[20..size])?;
                return Ok(AnnounceResponse {
                    peers,
                    interval: Duration::from_secs(u64::from(interval)),
                    min_interval: None,
                    seeders: Some(seeders),
                    leechers: Some(leechers),
                    warning: None,
                });
            }
            Ok(Err(err)) => return Err(TrackerError::Io(err)),
            Err(_) => continue,
        }
    }
    Err(TrackerError::Udp("announce timed out".into()))
}
