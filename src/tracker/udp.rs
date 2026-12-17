use std::net::SocketAddr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use tokio::net::UdpSocket;
use tokio::time::timeout;

use super::{
    AnnounceEvent, AnnounceRequest, AnnounceResponse, TrackerError, parse_compact_peers_v4,
};

pub(super) const PROTOCOL_ID: u64 = 0x0000_0417_2710_1980;
pub(super) const ACTION_CONNECT: u32 = 0;
pub(super) const ACTION_ANNOUNCE: u32 = 1;
const ACTION_ERROR: u32 = 3;
const UDP_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_ATTEMPTS: usize = 2;

/// 单次地址尝试的有界参数；测试可缩短超时以避免长时间等待。
#[derive(Clone, Copy)]
pub(super) struct UdpConfig {
    pub(super) timeout: Duration,
    pub(super) max_attempts: usize,
}

impl Default for UdpConfig {
    fn default() -> Self {
        Self {
            timeout: UDP_TIMEOUT,
            max_attempts: MAX_ATTEMPTS,
        }
    }
}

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
    let addresses = resolve_udp_url(url).await?;
    announce_to_addresses(&addresses, request, UdpConfig::default()).await
}

/// 遍历 DNS 解析出的全部地址逐个尝试（BF-TD-03）：按地址族建 socket，
/// 任一地址成功即返回；全部失败时返回最后一个错误。
pub(super) async fn announce_to_addresses(
    addresses: &[SocketAddr],
    request: &AnnounceRequest,
    config: UdpConfig,
) -> Result<AnnounceResponse, TrackerError> {
    let mut last_error = None;
    for address in addresses {
        match announce_on_address(*address, request, config).await {
            Ok(response) => return Ok(response),
            Err(error) => last_error = Some(error),
        }
    }
    Err(last_error.unwrap_or_else(|| {
        TrackerError::InvalidUrl("udp tracker resolved to no addresses".to_owned())
    }))
}

async fn announce_on_address(
    address: SocketAddr,
    request: &AnnounceRequest,
    config: UdpConfig,
) -> Result<AnnounceResponse, TrackerError> {
    let socket = bind_and_connect(address).await?;
    let mut connection_id = connect_exchange(&socket, config).await?;
    // BF-TD-05：announce key 在整个会话（含连接 ID 失效后的重连重试）中只生成一次。
    let key = next_transaction_id();
    let mut reconnected = false;
    loop {
        match announce_exchange(&socket, connection_id, request, key, config).await {
            Ok(response) => return Ok(response),
            Err(AnnounceFailure::InvalidConnectionId(_message)) if !reconnected => {
                // BF-TD-02：连接 ID 失效类错误时重新 connect 一次，限 1 次避免循环。
                reconnected = true;
                connection_id = connect_exchange(&socket, config).await?;
            }
            Err(AnnounceFailure::InvalidConnectionId(message)) => {
                return Err(TrackerError::Udp(message));
            }
            Err(AnnounceFailure::Fatal(error)) => return Err(error),
        }
    }
}

/// 按目标地址族选择通配绑定地址：IPv4 目标用 `0.0.0.0`，IPv6 目标用 `[::]`，
/// 避免 IPv4-only socket 无法访问 IPv6 地址（BF-TD-03）。
pub(super) async fn bind_and_connect(address: SocketAddr) -> Result<UdpSocket, TrackerError> {
    let bind_addr = match address {
        SocketAddr::V4(_) => "0.0.0.0:0",
        SocketAddr::V6(_) => "[::]:0",
    };
    let socket = UdpSocket::bind(bind_addr).await?;
    socket.connect(address).await?;
    Ok(socket)
}

async fn resolve_udp_url(url: &str) -> Result<Vec<SocketAddr>, TrackerError> {
    let rest = url
        .get(6..)
        .ok_or_else(|| TrackerError::InvalidUrl(url.to_owned()))?;
    let authority = rest.split('/').next().unwrap_or(rest);
    if authority.is_empty() || !authority.contains(':') {
        return Err(TrackerError::InvalidUrl(url.to_owned()));
    }
    let mut addresses = Vec::new();
    let mut resolved = tokio::net::lookup_host(authority)
        .await
        .map_err(|_| TrackerError::InvalidUrl(url.to_owned()))?;
    while let Some(address) = resolved.next() {
        if !addresses.contains(&address) {
            addresses.push(address);
        }
    }
    if addresses.is_empty() {
        return Err(TrackerError::InvalidUrl(url.to_owned()));
    }
    Ok(addresses)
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

/// 解析 action=3 错误响应中的错误文本（BEP 15：action + txid 之后为 UTF-8 消息）。
fn parse_udp_error_message(buf: &[u8], size: usize) -> String {
    if size > 8 {
        String::from_utf8_lossy(&buf[8..size]).into_owned()
    } else {
        "tracker error".to_owned()
    }
}

/// 判断错误文本是否属于“连接 ID 失效”类，用于决定是否重连一次（BF-TD-02）。
fn is_invalid_connection_id_message(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("connection id")
        && (lower.contains("invalid")
            || lower.contains("expired")
            || lower.contains("unknown")
            || lower.contains("not valid")
            || lower.contains("stale"))
}

async fn connect_exchange(
    socket: &UdpSocket,
    config: UdpConfig,
) -> Result<u64, TrackerError> {
    for _ in 0..config.max_attempts {
        let transaction_id = next_transaction_id();
        let mut packet = [0u8; 16];
        packet[0..8].copy_from_slice(&PROTOCOL_ID.to_be_bytes());
        packet[8..12].copy_from_slice(&ACTION_CONNECT.to_be_bytes());
        packet[12..16].copy_from_slice(&transaction_id.to_be_bytes());
        socket.send(&packet).await?;

        let deadline = Instant::now() + config.timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            let mut buf = [0u8; 2048];
            match timeout(remaining, socket.recv(&mut buf)).await {
                Ok(Ok(size)) => {
                    if size < 8 {
                        continue;
                    }
                    let action = read_u32(&buf[..size], 0);
                    let reply_tx = read_u32(&buf[..size], 4);
                    // BF-TD-05：事务 ID 不匹配的迟到包忽略，继续等待本次响应。
                    if reply_tx != transaction_id {
                        continue;
                    }
                    if action == ACTION_ERROR {
                        return Err(TrackerError::Udp(parse_udp_error_message(&buf, size)));
                    }
                    if action != ACTION_CONNECT {
                        return Err(TrackerError::Udp(format!(
                            "unexpected connect action {action}"
                        )));
                    }
                    if size < 16 {
                        return Err(TrackerError::Udp("connect response too short".into()));
                    }
                    let mut connection_id = [0u8; 8];
                    connection_id.copy_from_slice(&buf[8..16]);
                    return Ok(u64::from_be_bytes(connection_id));
                }
                Ok(Err(err)) => return Err(TrackerError::Io(err)),
                Err(_) => break,
            }
        }
    }
    Err(TrackerError::Udp("connect timed out".into()))
}

/// announce 交换的内部错误：连接 ID 失效可触发一次重连，其余为致命错误。
enum AnnounceFailure {
    InvalidConnectionId(String),
    Fatal(TrackerError),
}

async fn announce_exchange(
    socket: &UdpSocket,
    connection_id: u64,
    request: &AnnounceRequest,
    key: u32,
    config: UdpConfig,
) -> Result<AnnounceResponse, AnnounceFailure> {
    let event_code = match request.event {
        AnnounceEvent::None => 0u32,
        AnnounceEvent::Completed => 1,
        AnnounceEvent::Started => 2,
        AnnounceEvent::Stopped => 3,
    };
    for _ in 0..config.max_attempts {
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
        // packet[84..88] ip_address 保持 0，表示使用 UDP 源地址。
        packet[88..92].copy_from_slice(&key.to_be_bytes());
        packet[92..96].copy_from_slice(&(-1i32).to_be_bytes());
        packet[96..98].copy_from_slice(&request.port.to_be_bytes());
        socket
            .send(&packet)
            .await
            .map_err(|err| AnnounceFailure::Fatal(TrackerError::Io(err)))?;

        let deadline = Instant::now() + config.timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            let mut buf = [0u8; 4096];
            match timeout(remaining, socket.recv(&mut buf)).await {
                Ok(Ok(size)) => {
                    if size < 8 {
                        continue;
                    }
                    let action = read_u32(&buf[..size], 0);
                    let reply_tx = read_u32(&buf[..size], 4);
                    // BF-TD-05：事务 ID 不匹配的迟到包忽略，继续等待本次响应。
                    if reply_tx != transaction_id {
                        continue;
                    }
                    if action == ACTION_ERROR {
                        let message = parse_udp_error_message(&buf, size);
                        if is_invalid_connection_id_message(&message) {
                            return Err(AnnounceFailure::InvalidConnectionId(message));
                        }
                        return Err(AnnounceFailure::Fatal(TrackerError::Udp(message)));
                    }
                    if action != ACTION_ANNOUNCE {
                        return Err(AnnounceFailure::Fatal(TrackerError::Udp(format!(
                            "unexpected announce action {action}"
                        ))));
                    }
                    if size < 20 {
                        return Err(AnnounceFailure::Fatal(TrackerError::Udp(
                            "announce response too short".into(),
                        )));
                    }
                    let interval = read_u32(&buf[..size], 8);
                    if interval == 0 {
                        return Err(AnnounceFailure::Fatal(TrackerError::Udp(
                            "zero announce interval".into(),
                        )));
                    }
                    let leechers = read_u32(&buf[..size], 12);
                    let seeders = read_u32(&buf[..size], 16);
                    let peers = parse_compact_peers_v4(&buf[20..size])
                        .map_err(AnnounceFailure::Fatal)?;
                    return Ok(AnnounceResponse {
                        peers,
                        interval: Duration::from_secs(u64::from(interval)),
                        min_interval: None,
                        seeders: Some(seeders),
                        leechers: Some(leechers),
                        warning: None,
                        tracker_id: None,
                    });
                }
                Ok(Err(err)) => {
                    return Err(AnnounceFailure::Fatal(TrackerError::Io(err)));
                }
                Err(_) => break,
            }
        }
    }
    Err(AnnounceFailure::Fatal(TrackerError::Udp(
        "announce timed out".into(),
    )))
}
