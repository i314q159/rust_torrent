//! LSD（BEP 14）本地 peer 发现。
//!
//! LSD 在 UDP 组播上发送 HTTP 风格的 `BT-SEARCH` 通告，同一局域网内的客户端
//! 据此发现彼此。本模块只实现协议本体与服务骨架，不依赖 Session：
//!
//! - [`build_announce`] / [`build_announce_multi`]：构造通告报文；
//! - [`parse_announce`]：解析通告（字段名大小写不敏感、支持多个 `Infohash`、
//!   单包硬上限 4 KiB，非法输入返回 [`LsdError`] 而不 panic）；
//! - [`LsdService`]：socket2 绑定组播组、周期发送（带抖动）、接收去重
//!   （同一 `(源地址, info hash)` 冷却 60 s）、cookie 自过滤与 [`LsdService::shutdown`]。
//!
//! 规范来源：BEP 14《Local Service Discovery》
//! <https://www.bittorrent.org/beps/bep_0014.html>。
//! 报文尾部（cookie 行之后两个空行，共 3 个 CRLF）与 BEP 14 示例及主流实现一致。
//!
//! 注意：BEP 14 规定对端联系地址以 UDP 源地址为准，`Host` 头仅表示所发往的
//! 组播组，不用于回连。

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use socket2::{Domain, Protocol, SockAddr, Socket, Type};

use crate::metainfo::InfoHash;

/// BEP 14 规定的 IPv4 组播组（org-local，239.192.152.143）。
pub const DEFAULT_GROUP: Ipv4Addr = Ipv4Addr::new(239, 192, 152, 143);
/// BEP 14 规定的组播端口（6771）。
pub const DEFAULT_PORT: u16 = 6771;
/// 默认通告周期：5 分钟（实际发送时叠加 ±10% 抖动，避免组播风暴）。
pub const DEFAULT_INTERVAL: Duration = Duration::from_secs(5 * 60);
/// 同一 `(源地址, info hash)` 的接收去重冷却时间（60 s）。
pub const ANNOUNCE_COOLDOWN: Duration = Duration::from_secs(60);
/// 单个 LSD 数据报硬上限：4 KiB（Global Constraints 中 DHT 报文同取 4 KiB）。
pub const MAX_PACKET_LEN: usize = 4096;
/// 接收缓冲长度：大于硬上限，以便识别并丢弃超长数据报。
const RECV_BUF_LEN: usize = 65535;
/// 接收超时：让 [`LsdService::run`] 循环能及时响应 shutdown。
const RECV_TIMEOUT: Duration = Duration::from_millis(200);
/// 周期抖动幅度（千分比，100 表示 ±10%）。
const JITTER_PERMILLE: i32 = 100;
/// 去重表超过该规模时清理过期条目，避免无限增长。
const DEDUP_PRUNE_THRESHOLD: usize = 4096;

/// LSD 服务配置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LsdConfig {
    /// 组播组地址（默认 239.192.152.143，可注入以便测试）。
    pub group: Ipv4Addr,
    /// 组播端口（默认 6771，可注入以便测试）。
    pub port: u16,
    /// 通告基础周期（默认 5 分钟，实际发送叠加 ±10% 抖动）。
    pub interval: Duration,
    /// 本机 cookie（BEP 14：用于过滤组播回环收到的自己的通告）。
    pub cookie: String,
}

impl Default for LsdConfig {
    fn default() -> Self {
        Self {
            group: DEFAULT_GROUP,
            port: DEFAULT_PORT,
            interval: DEFAULT_INTERVAL,
            cookie: random_cookie(),
        }
    }
}

/// 生成 16 字节随机 cookie 的十六进制表示（CSPRNG）。
fn random_cookie() -> String {
    let bytes: [u8; 16] = rand::random();
    hex::encode(bytes)
}

/// LSD 报文解析错误。
#[derive(Debug, thiserror::Error)]
pub enum LsdError {
    /// 套接字 IO 错误。
    #[error("lsd socket error: {0}")]
    Io(#[from] std::io::Error),
    /// 数据报超过 4 KiB 硬上限。
    #[error("lsd packet too large: {len} bytes exceeds {max}")]
    PacketTooLarge {
        /// 实际长度。
        len: usize,
        /// 硬上限。
        max: usize,
    },
    /// 报文结构非法（非 UTF-8、请求行错误等）。
    #[error("invalid lsd packet: {0}")]
    InvalidPacket(String),
    /// `Infohash` 头不是 40 位十六进制。
    #[error("invalid infohash header: {0}")]
    InvalidInfoHash(String),
    /// `Port` 头不是合法 u16。
    #[error("invalid port header: {0}")]
    InvalidPort(String),
}

/// 解析后的 LSD 通告。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LsdAnnounce {
    /// `Host` 头原始值（通常为 `组播组:端口`，仅作记录；回连地址以 UDP 源为准）。
    pub host: Option<String>,
    /// `Port` 头：对端 BitTorrent 监听端口。
    pub port: Option<u16>,
    /// 一个或多个 `Infohash`（BEP 14 允许连续多个同名头）。
    pub info_hashes: Vec<InfoHash>,
    /// `cookie` 头（可选）。
    pub cookie: Option<String>,
}

/// 待通告的本地任务（BT 监听端口 + info hash）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LsdTarget {
    /// 本机 BitTorrent 监听端口。
    pub port: u16,
    /// 任务 info hash。
    pub info_hash: InfoHash,
}

impl LsdTarget {
    /// 构造一个待通告目标。
    pub fn new(port: u16, info_hash: InfoHash) -> Self {
        Self { port, info_hash }
    }
}

/// 构造单 `Infohash` 的 LSD 通告报文（BEP 14 线格式）。
///
/// 报文以 `BT-SEARCH * HTTP/1.1` 起始，每个头以 CRLF 结束，
/// cookie 行之后另有两个空行（共 3 个 CRLF）。
pub fn build_announce(host: &str, port: u16, info_hash: &InfoHash, cookie: &str) -> Vec<u8> {
    build_announce_multi(host, port, std::slice::from_ref(info_hash), cookie)
}

/// 构造多 `Infohash` 的 LSD 通告报文（连续多个 `Infohash` 头）。
pub fn build_announce_multi(
    host: &str,
    port: u16,
    info_hashes: &[InfoHash],
    cookie: &str,
) -> Vec<u8> {
    let mut out = String::with_capacity(192 + info_hashes.len() * 41);
    out.push_str("BT-SEARCH * HTTP/1.1\r\n");
    out.push_str("Host: ");
    out.push_str(host);
    out.push_str("\r\n");
    out.push_str("Port: ");
    out.push_str(&port.to_string());
    out.push_str("\r\n");
    for info_hash in info_hashes {
        out.push_str("Infohash: ");
        out.push_str(&info_hash.to_hex());
        out.push_str("\r\n");
    }
    out.push_str("cookie: ");
    out.push_str(cookie);
    // cookie 行自身的 CRLF + 两个空行的 CRLF（与 BEP 14 示例一致）。
    out.push_str("\r\n\r\n\r\n");
    out.into_bytes()
}

/// 解析 LSD 通告报文。
///
/// - 长度超过 [`MAX_PACKET_LEN`] 返回 [`LsdError::PacketTooLarge`]；
/// - 头字段名大小写不敏感；未知头按 BEP 14 前向兼容要求忽略；
/// - 允许连续多个 `Infohash` 头，按出现顺序收集；
/// - 任何非法输入都返回 `Err`，不会 panic。
pub fn parse_announce(bytes: &[u8]) -> Result<LsdAnnounce, LsdError> {
    if bytes.len() > MAX_PACKET_LEN {
        return Err(LsdError::PacketTooLarge {
            len: bytes.len(),
            max: MAX_PACKET_LEN,
        });
    }
    let text = std::str::from_utf8(bytes)
        .map_err(|e| LsdError::InvalidPacket(format!("non-UTF-8 payload: {e}")))?;

    let mut announce = LsdAnnounce::default();
    let mut first_line = true;
    for raw_line in text.split('\n') {
        let line = match raw_line.strip_suffix('\r') {
            Some(stripped) => stripped,
            None => raw_line,
        };

        if first_line {
            first_line = false;
            let trimmed = line.trim();
            let mut tokens = trimmed.split_whitespace();
            let Some(method) = tokens.next() else {
                return Err(LsdError::InvalidPacket(format!(
                    "missing request line: {trimmed:?}"
                )));
            };
            // 请求行形如 `BT-SEARCH * HTTP/1.1`：第二个 token 是 request-target
            // （BEP 14 固定为 `*`），第三个才是 HTTP 版本。
            let Some(_target) = tokens.next() else {
                return Err(LsdError::InvalidPacket(format!(
                    "missing request target in request line: {trimmed:?}"
                )));
            };
            let Some(version) = tokens.next() else {
                return Err(LsdError::InvalidPacket(format!(
                    "missing HTTP version in request line: {trimmed:?}"
                )));
            };
            if !method.eq_ignore_ascii_case("BT-SEARCH")
                || !version.to_ascii_uppercase().starts_with("HTTP/1.")
            {
                return Err(LsdError::InvalidPacket(format!(
                    "unexpected request line: {trimmed:?}"
                )));
            }
            continue;
        }

        // 第一个空行标志头部结束，其后内容（若有）忽略。
        if line.is_empty() {
            break;
        }

        let Some((name, value)) = line.split_once(':') else {
            // 无冒号的行（如 HTTP 折叠续行）按前向兼容忽略。
            continue;
        };
        let name = name.trim().to_ascii_lowercase();
        let value = value.trim();

        match name.as_str() {
            "host" => announce.host = Some(value.to_string()),
            "port" => {
                let port = value
                    .parse::<u16>()
                    .map_err(|_| LsdError::InvalidPort(value.to_string()))?;
                announce.port = Some(port);
            }
            "infohash" => {
                let info_hash = InfoHash::from_hex(value).ok_or_else(|| {
                    LsdError::InvalidInfoHash(value.to_string())
                })?;
                announce.info_hashes.push(info_hash);
            }
            "cookie" => {
                if !value.is_empty() {
                    announce.cookie = Some(value.to_string());
                }
            }
            // 未知头忽略（BEP 14：为前向兼容，不理解的头应忽略）。
            _ => {}
        }
    }

    Ok(announce)
}

/// 给基础周期叠加 ±`jitter_permille`（千分比）抖动，结果至少 1 ms。
///
/// 纯函数，便于单测；`jitter_permille` 取 100 即 ±10%。
pub fn jittered_interval(base: Duration, jitter_permille: i32) -> Duration {
    let base_ms = base.as_millis() as i64;
    let delta = base_ms * i64::from(jitter_permille) / 1000;
    let ms = (base_ms + delta).max(1) as u64;
    Duration::from_millis(ms)
}

/// 接收去重表：同一 `(源地址, info hash)` 在冷却期内只上报一次。
#[derive(Debug)]
struct DedupTable {
    cooldown: Duration,
    seen: HashMap<(SocketAddr, InfoHash), Instant>,
    /// 累计处理的数据报数，用于周期性清理。
    packets: u64,
}

impl DedupTable {
    fn new(cooldown: Duration) -> Self {
        Self {
            cooldown,
            seen: HashMap::new(),
            packets: 0,
        }
    }

    /// 若 key 在冷却期内首次出现则记录并返回 `true`；重复返回 `false`。
    fn check(&mut self, key: (SocketAddr, InfoHash), now: Instant) -> bool {
        if let Some(last) = self.seen.get(&key) {
            if now.duration_since(*last) < self.cooldown {
                return false;
            }
        }
        self.seen.insert(key, now);
        true
    }

    /// 清理已过冷却期的条目。
    fn prune(&mut self, now: Instant) {
        self.seen
            .retain(|_, ts| now.duration_since(*ts) >= self.cooldown);
    }

    /// 数据报计数并在表过大时触发清理。
    fn maybe_prune(&mut self, now: Instant) {
        self.packets = self.packets.saturating_add(1);
        if self.seen.len() > DEDUP_PRUNE_THRESHOLD {
            self.prune(now);
        }
    }
}

/// 处理一个已收到的数据报：解析、过滤自身 cookie、按 `(源, hash)` 冷却去重。
///
/// 返回本次新发现的 `(源地址, info hash)` 列表；非法报文与自身回环返回空列表。
fn ingest_datagram(
    dedup: &mut DedupTable,
    own_cookie: &str,
    source: SocketAddr,
    bytes: &[u8],
    now: Instant,
) -> Vec<(SocketAddr, InfoHash)> {
    let Ok(announce) = parse_announce(bytes) else {
        return Vec::new();
    };

    // BEP 14：cookie 允许发送方过滤组播回环收到的自己的通告。
    if let Some(cookie) = announce.cookie.as_deref() {
        if !cookie.is_empty() && cookie == own_cookie {
            return Vec::new();
        }
    }

    let mut fresh = Vec::new();
    for info_hash in announce.info_hashes {
        let key = (source, info_hash);
        if dedup.check(key, now) {
            fresh.push((source, info_hash));
        }
    }
    dedup.maybe_prune(now);
    fresh
}

/// LSD 组播服务。
///
/// 内部使用阻塞 UDP socket（读超时 200 ms），[`LsdService::run`] 应放在独立
/// 线程或 `spawn_blocking` 中执行；通过 [`LsdService::shutdown`] 通知退出。
pub struct LsdService {
    socket: UdpSocket,
    config: LsdConfig,
    dedup: DedupTable,
    shutdown: Arc<AtomicBool>,
}

impl LsdService {
    /// 绑定默认接口上的组播端口并加入 [`LsdConfig::group`] 组播组。
    pub fn bind(config: LsdConfig) -> Result<Self, LsdError> {
        Self::bind_on(&config, Ipv4Addr::UNSPECIFIED)
    }

    /// 绑定并加入组播组，`interface` 可注入（回环测试可传 `127.0.0.1`）。
    pub fn bind_on(config: &LsdConfig, interface: Ipv4Addr) -> Result<Self, LsdError> {
        let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;

        // SO_REUSEADDR：允许同一端口被多个套接字绑定（组播共享接收），
        // 也允许服务重启后立即重新绑定。
        //
        // 关于 SO_REUSEPORT：socket2 0.5 仅在启用其 `all` feature 时暴露
        // `set_reuse_port`，而本项目 Cargo.toml 固定为 `socket2 = "0.5"`
        // （未启用该 feature，且本任务禁止修改 Cargo.toml）；Windows 平台本身
        // 也没有 SO_REUSEPORT 选项。对 UDP 组播而言 SO_REUSEADDR 已满足
        // 多套接字共享端口的需求，故此处不调用 set_reuse_port。
        socket.set_reuse_address(true)?;

        let bind_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), config.port);
        socket.bind(&SockAddr::from(bind_addr))?;
        socket.join_multicast_v4(&config.group, &interface)?;
        // 显式指定接口（如回环测试的 127.0.0.1）时同步设置发送出口；
        // UNSPECIFIED 时不设置，交由系统选择默认接口（避免部分平台拒绝 INADDR_ANY）。
        if interface != Ipv4Addr::UNSPECIFIED {
            socket.set_multicast_if_v4(&interface)?;
        }
        // 开启组播回环，使本机其他 LSD 实例（及测试）能收到通告。
        socket.set_multicast_loop_v4(true)?;
        // TTL=1：通告不离开本地网络（BEP 14 实现说明允许在需要时调高）。
        socket.set_multicast_ttl_v4(1)?;
        socket.set_read_timeout(Some(RECV_TIMEOUT))?;

        let std_socket: UdpSocket = socket.into();
        Ok(Self {
            socket: std_socket,
            config: config.clone(),
            dedup: DedupTable::new(ANNOUNCE_COOLDOWN),
            shutdown: Arc::new(AtomicBool::new(false)),
        })
    }

    /// 当前配置。
    pub fn config(&self) -> &LsdConfig {
        &self.config
    }

    /// 实际绑定的本地地址（端口可能为 0 时用于测试取端口）。
    pub fn local_addr(&self) -> Result<SocketAddr, LsdError> {
        Ok(self.socket.local_addr()?)
    }

    /// 请求服务退出（[`LsdService::run`] 会在一个接收超时周期内返回）。
    pub fn shutdown(&self) {
        self.shutdown.store(true, Ordering::Relaxed);
    }

    /// 取得 shutdown 标志的共享句柄，便于在另一线程中触发退出。
    pub fn shutdown_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.shutdown)
    }

    /// 是否已请求退出。
    pub fn is_shutdown(&self) -> bool {
        self.shutdown.load(Ordering::Relaxed)
    }

    /// 发送一条单 `Infohash` 通告到配置的组播组。
    pub fn announce(&self, listen_port: u16, info_hash: &InfoHash) -> Result<(), LsdError> {
        self.announce_multi(listen_port, std::slice::from_ref(info_hash))
    }

    /// 发送一条多 `Infohash` 通告到配置的组播组。
    pub fn announce_multi(
        &self,
        listen_port: u16,
        info_hashes: &[InfoHash],
    ) -> Result<(), LsdError> {
        let host = format!("{}:{}", self.config.group, self.config.port);
        let packet = build_announce_multi(
            &host,
            listen_port,
            info_hashes,
            &self.config.cookie,
        );
        let dest = SocketAddr::new(IpAddr::V4(self.config.group), self.config.port);
        self.socket.send_to(&packet, dest)?;
        Ok(())
    }

    /// 接收一个数据报并完成解析/去重；超时无数据时返回空 Vec。
    pub fn poll_recv(&mut self) -> Result<Vec<(SocketAddr, InfoHash)>, LsdError> {
        let mut buf = [0u8; RECV_BUF_LEN];
        match self.socket.recv_from(&mut buf) {
            Ok((n, source)) => {
                if n > MAX_PACKET_LEN {
                    return Ok(Vec::new());
                }
                let now = Instant::now();
                Ok(ingest_datagram(
                    &mut self.dedup,
                    &self.config.cookie,
                    source,
                    &buf[..n],
                    now,
                ))
            }
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                Ok(Vec::new())
            }
            Err(e) => Err(LsdError::Io(e)),
        }
    }

    /// 阻塞运行 LSD 服务，直到 [`LsdService::shutdown`] 被调用。
    ///
    /// - `provide_targets`：每个发送周期被调用，返回当前需要通告的任务列表；
    /// - `on_peer`：每发现一个冷却期内的新对端 `(源地址, info hash)` 时同步回调。
    ///
    /// 回调在服务线程上执行，集成方应避免在其中阻塞过久（例如用
    /// `tokio::sync::mpsc::Sender::blocking_send` 转投异步运行时）。
    pub fn run<TP, FP>(
        &mut self,
        mut provide_targets: TP,
        mut on_peer: FP,
    ) -> Result<(), LsdError>
    where
        TP: FnMut() -> Vec<LsdTarget>,
        FP: FnMut(SocketAddr, InfoHash),
    {
        // 启动后立即发送一次，之后按抖动周期发送。
        let mut next_send = Instant::now();

        while !self.is_shutdown() {
            match self.poll_recv() {
                Ok(peers) => {
                    for (source, info_hash) in peers {
                        on_peer(source, info_hash);
                    }
                }
                Err(e) => {
                    // 单个数据报接收错误不终止服务，下一轮继续。
                    let _ = e;
                }
            }

            if Instant::now() >= next_send {
                let targets = provide_targets();
                for target in targets {
                    // 发送失败（如当前无可用网络）不致命，下个周期重试。
                    let _ = self.announce(target.port, &target.info_hash);
                }
                let jitter = rand::random_range(-JITTER_PERMILLE..=JITTER_PERMILLE);
                let delay = jittered_interval(self.config.interval, jitter);
                next_send = Instant::now() + delay;
            }
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests;
