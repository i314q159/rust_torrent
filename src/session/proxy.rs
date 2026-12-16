//! 出站代理客户端（SOCKS5 / HTTP CONNECT）。
//!
//! 仅负责把一条到目标 `SocketAddr` 的 TCP 连接经代理建立起来：
//! - SOCKS5：RFC 1928（方法协商、CONNECT、地址类型 IPv4/IPv6/域名），
//!   可选 RFC 1929 用户名/密码认证；
//! - HTTP CONNECT：RFC 7231 §4.3.6，可选 RFC 7235 `Proxy-Authorization: Basic`。
//!
//! 所有握手阶段（含到代理的 TCP 连接）都带 [`HANDSHAKE_TIMEOUT`] 超时；
//! 响应先校验版本/长度/字段再读取，畸形响应一律映射为 [`ProxyError`]，不 panic。
//!
//! 本模块只做 TCP 隧道与 reqwest 代理构造；UDP tracker / DHT / uTP / LSD
//! 在 M5 不走代理（见计划 Task 12）。

#![allow(dead_code)] // 公开 API 供后续 Session/tracker 集成任务接入，当前尚未被调用。

use std::net::SocketAddr;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// 代理握手总超时（含到代理的 TCP 连接）。
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// HTTP CONNECT 响应头硬上限（8 KiB），超过即视为畸形/异常响应。
const MAX_HTTP_HEADER_BYTES: usize = 8 * 1024;

// ---- SOCKS5 常量（RFC 1928 §3-§5；RFC 1929 §2） ----
const SOCKS5_VERSION: u8 = 0x05;
const SOCKS5_AUTH_NONE: u8 = 0x00;
const SOCKS5_AUTH_USERPASS: u8 = 0x02;
const SOCKS5_AUTH_NO_ACCEPTABLE: u8 = 0xFF;
const SOCKS5_CMD_CONNECT: u8 = 0x01;
const SOCKS5_ATYP_IPV4: u8 = 0x01;
const SOCKS5_ATYP_DOMAIN: u8 = 0x03;
const SOCKS5_ATYP_IPV6: u8 = 0x04;
const SOCKS5_REP_SUCCESS: u8 = 0x00;
const RFC1929_VERSION: u8 = 0x01;

/// 代理类型；`None` 表示直连（默认）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProxyKind {
    /// 不使用代理，直接连接目标。
    #[default]
    None,
    /// HTTP CONNECT 代理。
    Http,
    /// SOCKS5 代理（可选 RFC 1929 用户名密码认证）。
    Socks5,
}

/// 代理配置（可直接序列化进 config.toml 的 `[proxy]` 段）。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ProxyConfig {
    /// 代理类型，默认 [`ProxyKind::None`]。
    #[serde(default)]
    pub kind: ProxyKind,
    /// 代理主机名或 IP（`kind = None` 时忽略）。
    #[serde(default)]
    pub host: String,
    /// 代理端口（`kind = None` 时忽略）。
    #[serde(default)]
    pub port: u16,
    /// 可选用户名（SOCKS5 RFC 1929 / HTTP Basic）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    /// 可选密码。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
}

impl ProxyConfig {
    /// 是否启用了代理（`kind != None`）。
    pub fn is_enabled(&self) -> bool {
        !matches!(self.kind, ProxyKind::None)
    }

    /// 校验配置：启用代理时 host 非空、port 非 0、凭据长度符合协议上限。
    pub fn validate(&self) -> Result<(), ProxyError> {
        if self.kind == ProxyKind::None {
            return Ok(());
        }
        if self.host.is_empty() {
            return Err(ProxyError::Config("proxy host is empty".to_owned()));
        }
        if self.port == 0 {
            return Err(ProxyError::Config("proxy port must be non-zero".to_owned()));
        }
        if let Some(username) = &self.username {
            if username.len() > 255 {
                return Err(ProxyError::Config(
                    "proxy username must be at most 255 bytes".to_owned(),
                ));
            }
        }
        if let Some(password) = &self.password {
            if password.len() > 255 {
                return Err(ProxyError::Config(
                    "proxy password must be at most 255 bytes".to_owned(),
                ));
            }
        }
        Ok(())
    }

    /// 返回凭据对；仅在配置了用户名时存在，密码缺省为空串。
    fn credentials(&self) -> Option<(&str, &str)> {
        self.username
            .as_deref()
            .map(|username| (username, self.password.as_deref().unwrap_or("")))
    }
}

/// 代理连接错误。
#[derive(Debug, thiserror::Error)]
pub enum ProxyError {
    /// 配置非法（空 host、端口 0、凭据超长等）。
    #[error("proxy configuration error: {0}")]
    Config(String),
    /// 握手在 [`HANDSHAKE_TIMEOUT`] 内未完成。
    #[error("proxy handshake timed out after {0:?}")]
    Timeout(Duration),
    /// 底层 I/O 错误（连接被拒、对端关闭、读写失败等）。
    #[error("proxy I/O error: {0}")]
    Io(#[from] std::io::Error),
    /// 代理协议畸形（版本/字段/长度非法、响应截断等）。
    #[error("proxy protocol error: {0}")]
    Protocol(String),
    /// 认证失败（SOCKS5 方法被拒、RFC 1929 状态非 0、HTTP 407 等）。
    #[error("proxy authentication failed: {0}")]
    Auth(String),
    /// 代理明确拒绝连接（SOCKS5 REP 非 0、HTTP 403/其他非 2xx）。
    #[error("proxy refused the connection: {0}")]
    Refused(String),
    /// 当前构建/配置不支持的代理能力（如 reqwest 未启用 socks feature）。
    #[error("proxy feature unsupported: {0}")]
    Unsupported(String),
    /// reqwest 代理构造错误（如 URL scheme 不被支持）。
    #[error("reqwest proxy error: {0}")]
    Reqwest(#[from] reqwest::Error),
}

/// 经代理连接到 `target`，返回已完成握手、可直接读写的 TCP 流。
///
/// `ProxyKind::None` 时等价于直连 `target`。整个连接+握手过程受
/// [`HANDSHAKE_TIMEOUT`] 约束；超时返回 [`ProxyError::Timeout`]。
pub async fn connect_tcp(
    config: &ProxyConfig,
    target: SocketAddr,
) -> Result<TcpStream, ProxyError> {
    connect_tcp_target(config, ConnectTarget::Addr(target)).await
}

/// 同 [`connect_tcp`]，但目标以主机名 + 端口给出。
///
/// - SOCKS5：CONNECT 请求使用 ATYP=3（域名），由代理侧完成 DNS 解析；
/// - HTTP CONNECT：authority 使用 `host:port`（主机名原样传递）；
/// - [`ProxyKind::None`]：直接连接 `host:port`（由本机解析 DNS）。
pub async fn connect_tcp_host(
    config: &ProxyConfig,
    host: &str,
    port: u16,
) -> Result<TcpStream, ProxyError> {
    if host.is_empty() {
        return Err(ProxyError::Config(
            "target host must not be empty".to_owned(),
        ));
    }
    if port == 0 {
        return Err(ProxyError::Config("target port must not be zero".to_owned()));
    }
    connect_tcp_target(config, ConnectTarget::Name(host.to_owned(), port)).await
}

/// 连接目标：IP 地址或主机名（后者在 SOCKS5 CONNECT 中以 ATYP=3 传递）。
enum ConnectTarget {
    Addr(SocketAddr),
    Name(String, u16),
}

impl ConnectTarget {
    /// HTTP CONNECT authority 文本（IPv6 地址由 `SocketAddr::Display` 自动加方括号）。
    fn authority(&self) -> String {
        match self {
            ConnectTarget::Addr(addr) => addr.to_string(),
            ConnectTarget::Name(host, port) => format_authority(host, *port),
        }
    }
}

async fn connect_tcp_target(
    config: &ProxyConfig,
    target: ConnectTarget,
) -> Result<TcpStream, ProxyError> {
    config.validate()?;
    match tokio::time::timeout(HANDSHAKE_TIMEOUT, connect_tcp_inner(config, &target)).await {
        Ok(result) => result,
        Err(_) => Err(ProxyError::Timeout(HANDSHAKE_TIMEOUT)),
    }
}

async fn connect_tcp_inner(
    config: &ProxyConfig,
    target: &ConnectTarget,
) -> Result<TcpStream, ProxyError> {
    match config.kind {
        ProxyKind::None => {
            let stream = match target {
                ConnectTarget::Addr(addr) => TcpStream::connect(*addr).await?,
                ConnectTarget::Name(host, port) => {
                    TcpStream::connect((host.as_str(), *port)).await?
                }
            };
            Ok(stream)
        }
        ProxyKind::Http => {
            let mut stream = TcpStream::connect((config.host.as_str(), config.port)).await?;
            http_connect_handshake(&mut stream, config, target).await?;
            Ok(stream)
        }
        ProxyKind::Socks5 => {
            let mut stream = TcpStream::connect((config.host.as_str(), config.port)).await?;
            socks5_handshake(&mut stream, config, target).await?;
            Ok(stream)
        }
    }
}

/// 构造供 reqwest 使用的代理（`Proxy::all`，同时覆盖 http/https 目标）。
///
/// - `ProxyKind::None` → `Ok(None)`，调用方应直接使用默认 client；
/// - `ProxyKind::Http` → `http://host:port` + Basic 认证；
/// - `ProxyKind::Socks5` → `socks5://host:port`（凭据嵌入 userinfo）。
///
/// 注意：reqwest 的 SOCKS 支持需要启用其 `socks` feature；当前 Cargo.toml
/// 未启用，此时构造会返回 [`ProxyError::Unsupported`]（底层为 reqwest 的
/// "unknown proxy scheme"）。HTTP 代理不受影响。
pub fn reqwest_proxy(config: &ProxyConfig) -> Result<Option<reqwest::Proxy>, ProxyError> {
    match config.kind {
        ProxyKind::None => Ok(None),
        ProxyKind::Http => {
            config.validate()?;
            let authority = format_authority(&config.host, config.port);
            let mut proxy = reqwest::Proxy::all(format!("http://{authority}"))?;
            if let Some((username, password)) = config.credentials() {
                proxy = proxy.basic_auth(username, password);
            }
            Ok(Some(proxy))
        }
        ProxyKind::Socks5 => {
            config.validate()?;
            let url = socks_proxy_url(config);
            let proxy = reqwest::Proxy::all(url).map_err(|err| {
                ProxyError::Unsupported(format!(
                    "reqwest 无法构造 SOCKS5 代理（当前构建可能未启用 reqwest `socks` feature）: {err}"
                ))
            })?;
            Ok(Some(proxy))
        }
    }
}

/// 把 [`reqwest_proxy`] 的结果应用到 `ClientBuilder`；`None` 时原样返回。
pub fn apply_to_builder(
    builder: reqwest::ClientBuilder,
    config: &ProxyConfig,
) -> Result<reqwest::ClientBuilder, ProxyError> {
    match reqwest_proxy(config)? {
        Some(proxy) => Ok(builder.proxy(proxy)),
        None => Ok(builder),
    }
}

/// 格式化 `host:port`，IPv6 主机名按 RFC 3986 加方括号。
fn format_authority(host: &str, port: u16) -> String {
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

/// 构造带 userinfo（百分号编码）的 SOCKS5 代理 URL。
fn socks_proxy_url(config: &ProxyConfig) -> String {
    use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};

    let authority = format_authority(&config.host, config.port);
    match config.credentials() {
        Some((username, password)) => {
            let user = utf8_percent_encode(username, NON_ALPHANUMERIC).to_string();
            let pass = utf8_percent_encode(password, NON_ALPHANUMERIC).to_string();
            format!("socks5://{user}:{pass}@{authority}")
        }
        None => format!("socks5://{authority}"),
    }
}

// ============================ SOCKS5（RFC 1928 / RFC 1929） ============================

/// 构造方法协商报文：有凭据时同时提供 0x00（无认证）与 0x02（用户名密码）。
fn socks5_greeting(use_userpass: bool) -> Vec<u8> {
    if use_userpass {
        vec![SOCKS5_VERSION, 0x02, SOCKS5_AUTH_NONE, SOCKS5_AUTH_USERPASS]
    } else {
        vec![SOCKS5_VERSION, 0x01, SOCKS5_AUTH_NONE]
    }
}

/// 构造 RFC 1929 用户名/密码认证请求。
fn socks5_userpass_request(username: &str, password: &str) -> Result<Vec<u8>, ProxyError> {
    let user = username.as_bytes();
    let pass = password.as_bytes();
    if user.len() > 255 || pass.len() > 255 {
        return Err(ProxyError::Config(
            "SOCKS5 username/password must be at most 255 bytes".to_owned(),
        ));
    }
    let mut out = Vec::with_capacity(3 + user.len() + pass.len());
    out.push(RFC1929_VERSION);
    out.push(user.len() as u8);
    out.extend_from_slice(user);
    out.push(pass.len() as u8);
    out.extend_from_slice(pass);
    Ok(out)
}

/// 构造 SOCKS5 CONNECT 请求（目标为 IP 地址，ATYP=1/4）。
fn socks5_connect_request(target: SocketAddr) -> Vec<u8> {
    let mut out = Vec::with_capacity(22);
    out.extend_from_slice(&[SOCKS5_VERSION, SOCKS5_CMD_CONNECT, 0x00]);
    match target {
        SocketAddr::V4(v4) => {
            out.push(SOCKS5_ATYP_IPV4);
            out.extend_from_slice(&v4.ip().octets());
        }
        SocketAddr::V6(v6) => {
            out.push(SOCKS5_ATYP_IPV6);
            out.extend_from_slice(&v6.ip().octets());
        }
    }
    out.extend_from_slice(&target.port().to_be_bytes());
    out
}

/// 构造 SOCKS5 CONNECT 请求（目标为域名，ATYP=3）。供需要远端 DNS 的调用方使用。
fn socks5_connect_request_domain(host: &str, port: u16) -> Result<Vec<u8>, ProxyError> {
    let host_bytes = host.as_bytes();
    if host_bytes.is_empty() || host_bytes.len() > 255 {
        return Err(ProxyError::Config(
            "SOCKS5 domain target must be 1..=255 bytes".to_owned(),
        ));
    }
    let mut out = Vec::with_capacity(7 + host_bytes.len());
    out.extend_from_slice(&[
        SOCKS5_VERSION,
        SOCKS5_CMD_CONNECT,
        0x00,
        SOCKS5_ATYP_DOMAIN,
    ]);
    out.push(host_bytes.len() as u8);
    out.extend_from_slice(host_bytes);
    out.extend_from_slice(&port.to_be_bytes());
    Ok(out)
}

/// 校验 SOCKS5 回复前 4 字节（VER/REP/RSV/ATYP），返回 `(REP, ATYP)`。
/// 长度不足、版本/保留位错误或 ATYP 未知均返回 [`ProxyError::Protocol`]。
fn validate_socks5_reply_header(header: &[u8]) -> Result<(u8, u8), ProxyError> {
    if header.len() < 4 {
        return Err(ProxyError::Protocol(
            "short SOCKS5 reply header (need 4 bytes)".to_owned(),
        ));
    }
    if header[0] != SOCKS5_VERSION {
        return Err(ProxyError::Protocol(format!(
            "unexpected SOCKS5 version {:#04x}",
            header[0]
        )));
    }
    if header[2] != 0x00 {
        return Err(ProxyError::Protocol(format!(
            "invalid SOCKS5 reserved byte {:#04x}",
            header[2]
        )));
    }
    let atyp = header[3];
    match atyp {
        SOCKS5_ATYP_IPV4 | SOCKS5_ATYP_DOMAIN | SOCKS5_ATYP_IPV6 => Ok((header[1], atyp)),
        other => Err(ProxyError::Protocol(format!(
            "unsupported SOCKS5 address type {other:#04x}"
        ))),
    }
}

/// 把 SOCKS5 REP 码映射为可读错误（RFC 1928 §4）。
fn socks5_reply_error(rep: u8) -> ProxyError {
    let message = match rep {
        0x01 => "general SOCKS server failure",
        0x02 => "connection not allowed by ruleset",
        0x03 => "network unreachable",
        0x04 => "host unreachable",
        0x05 => "connection refused",
        0x06 => "TTL expired",
        0x07 => "command not supported",
        0x08 => "address type not supported",
        _ => "unknown SOCKS5 reply code",
    };
    ProxyError::Refused(format!("SOCKS5 reply {rep:#04x}: {message}"))
}

async fn socks5_handshake(
    stream: &mut TcpStream,
    config: &ProxyConfig,
    target: &ConnectTarget,
) -> Result<(), ProxyError> {
    let credentials = config.credentials();
    stream
        .write_all(&socks5_greeting(credentials.is_some()))
        .await?;

    // 方法协商：服务器选择 0x00（无认证）或 0x02（用户名密码），0xFF 表示无可用方法。
    let mut method_buf = [0u8; 2];
    stream.read_exact(&mut method_buf).await?;
    if method_buf[0] != SOCKS5_VERSION {
        return Err(ProxyError::Protocol(format!(
            "unexpected SOCKS5 version {:#04x} in method reply",
            method_buf[0]
        )));
    }
    match method_buf[1] {
        SOCKS5_AUTH_NONE => {}
        SOCKS5_AUTH_USERPASS => {
            let Some((username, password)) = credentials else {
                return Err(ProxyError::Protocol(
                    "server selected username/password auth but no credentials configured"
                        .to_owned(),
                ));
            };
            stream
                .write_all(&socks5_userpass_request(username, password)?)
                .await?;
            read_socks5_userpass_reply(stream).await?;
        }
        SOCKS5_AUTH_NO_ACCEPTABLE => {
            return Err(ProxyError::Unsupported(
                "SOCKS5 server rejected all offered authentication methods (0xFF)".to_owned(),
            ));
        }
        other => {
            return Err(ProxyError::Protocol(format!(
                "unsupported SOCKS5 authentication method {other:#04x}"
            )));
        }
    }

    // CONNECT 请求：IP 目标用 ATYP=1/4，域名目标用 ATYP=3（由代理侧解析）。
    let request = match target {
        ConnectTarget::Addr(addr) => socks5_connect_request(*addr),
        ConnectTarget::Name(host, port) => socks5_connect_request_domain(host, *port)?,
    };
    stream.write_all(&request).await?;
    read_socks5_connect_reply(stream).await
}

async fn read_socks5_userpass_reply(stream: &mut TcpStream) -> Result<(), ProxyError> {
    let mut buf = [0u8; 2];
    stream.read_exact(&mut buf).await?;
    if buf[0] != RFC1929_VERSION {
        return Err(ProxyError::Protocol(format!(
            "unexpected RFC 1929 version {:#04x}",
            buf[0]
        )));
    }
    if buf[1] != 0x00 {
        return Err(ProxyError::Auth(format!(
            "SOCKS5 username/password authentication failed (status {})",
            buf[1]
        )));
    }
    Ok(())
}

/// 读取并校验 SOCKS5 CONNECT 回复：先读 4 字节头并校验 ATYP，
/// 再按 ATYP 读取 BND.ADDR（域名先读 1 字节长度）与 2 字节 BND.PORT。
async fn read_socks5_connect_reply(stream: &mut TcpStream) -> Result<(), ProxyError> {
    let mut header = [0u8; 4];
    stream.read_exact(&mut header).await?;
    let (rep, atyp) = validate_socks5_reply_header(&header)?;

    let addr_len = match atyp {
        SOCKS5_ATYP_IPV4 => 4usize,
        SOCKS5_ATYP_IPV6 => 16usize,
        SOCKS5_ATYP_DOMAIN => {
            let mut len_buf = [0u8; 1];
            stream.read_exact(&mut len_buf).await?;
            len_buf[0] as usize
        }
        // validate_socks5_reply_header 已排除其他 ATYP。
        _ => {
            return Err(ProxyError::Protocol(format!(
                "unsupported SOCKS5 address type {atyp:#04x}"
            )));
        }
    };
    let mut bound_addr = vec![0u8; addr_len];
    stream.read_exact(&mut bound_addr).await?;
    let mut port_buf = [0u8; 2];
    stream.read_exact(&mut port_buf).await?;

    if rep != SOCKS5_REP_SUCCESS {
        return Err(socks5_reply_error(rep));
    }
    Ok(())
}

// ============================ HTTP CONNECT（RFC 7231 §4.3.6 / RFC 7235） ============================

/// 构造 HTTP CONNECT 请求报文。`authority` 为 `host:port`（IPv6 需带方括号）。
fn http_connect_request(authority: &str, credentials: Option<(&str, &str)>) -> Vec<u8> {
    let mut request = format!(
        "CONNECT {authority} HTTP/1.1\r\n\
         Host: {authority}\r\n\
         Proxy-Connection: keep-alive\r\n"
    );
    if let Some((username, password)) = credentials {
        let token = base64_encode(format!("{username}:{password}").as_bytes());
        request.push_str(&format!("Proxy-Authorization: Basic {token}\r\n"));
    }
    request.push_str("\r\n");
    request.into_bytes()
}

/// 标准 Base64 编码（无外部依赖；仅用于 HTTP Basic 代理认证）。
fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = chunk.get(1).copied().map_or(0, u32::from);
        let b2 = chunk.get(2).copied().map_or(0, u32::from);
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() >= 2 {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() >= 3 {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

/// 在响应头字节中查找 `\r\n\r\n`，返回其起始位置；未找到返回 `None`。
fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|window| window == b"\r\n\r\n")
}

/// 解析 HTTP 状态行并返回 3 位状态码；畸形输入返回 [`ProxyError::Protocol`]。
fn parse_http_status_line(header: &[u8]) -> Result<u16, ProxyError> {
    let first_line = header.split(|&byte| byte == b'\n').next().unwrap_or(header);
    let line = first_line.strip_suffix(b"\r").unwrap_or(first_line);
    let mut parts = line.split(|&byte| byte == b' ');
    let version = parts.next().unwrap_or(b"");
    if !version.starts_with(b"HTTP/") {
        return Err(ProxyError::Protocol(
            "malformed HTTP status line (missing HTTP/ version)".to_owned(),
        ));
    }
    let code_bytes = parts
        .next()
        .ok_or_else(|| ProxyError::Protocol("missing HTTP status code".to_owned()))?;
    if code_bytes.len() != 3 || !code_bytes.iter().all(|byte| byte.is_ascii_digit()) {
        return Err(ProxyError::Protocol(
            "invalid HTTP status code (expected 3 digits)".to_owned(),
        ));
    }
    let code_text = std::str::from_utf8(code_bytes)
        .map_err(|_| ProxyError::Protocol("non-UTF8 HTTP status code".to_owned()))?;
    code_text
        .parse::<u16>()
        .map_err(|_| ProxyError::Protocol("invalid HTTP status code".to_owned()))
}

async fn http_connect_handshake(
    stream: &mut TcpStream,
    config: &ProxyConfig,
    target: &ConnectTarget,
) -> Result<(), ProxyError> {
    // SocketAddr 的 Display 对 IPv6 已带方括号；域名目标原样使用主机名。
    let authority = target.authority();
    let request = http_connect_request(&authority, config.credentials());
    stream.write_all(&request).await?;
    read_http_connect_response(stream).await
}

/// 读取 HTTP CONNECT 响应。
///
/// 使用 `TcpStream::peek` 定位 `\r\n\r\n` 的精确长度后再 `read_exact` 恰好读取
/// 响应头，避免一次性 `read` 把隧道首批数据带入用户态缓冲而无法回推。
async fn read_http_connect_response(stream: &mut TcpStream) -> Result<(), ProxyError> {
    let mut peek_buf = [0u8; MAX_HTTP_HEADER_BYTES];
    let header_len = loop {
        let n = stream.peek(&mut peek_buf).await?;
        if n == 0 {
            return Err(ProxyError::Protocol(
                "proxy closed connection before HTTP CONNECT response".to_owned(),
            ));
        }
        if let Some(pos) = find_header_end(&peek_buf[..n]) {
            break pos + 4;
        }
        if n >= MAX_HTTP_HEADER_BYTES {
            return Err(ProxyError::Protocol(
                "HTTP CONNECT response header exceeds 8 KiB".to_owned(),
            ));
        }
        // 结束标记尚未到达，继续 peek 等待更多字节（外层 10 s 超时兜底）。
    };
    let mut header = vec![0u8; header_len];
    stream.read_exact(&mut header).await?;

    let status = parse_http_status_line(&header)?;
    match status {
        200..=299 => Ok(()),
        407 => Err(ProxyError::Auth(
            "proxy authentication required (HTTP 407 Proxy Authentication Required)".to_owned(),
        )),
        403 => Err(ProxyError::Auth(
            "proxy refused CONNECT (HTTP 403 Forbidden)".to_owned(),
        )),
        other => Err(ProxyError::Refused(format!(
            "proxy rejected CONNECT with HTTP {other}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    #![allow(dead_code)]

    use std::sync::{Arc, Mutex};

    use proptest::prelude::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt, copy_bidirectional};
    use tokio::net::{TcpListener, TcpStream};
    use tokio::time::timeout;

    use super::*;

    const TEST_TIMEOUT: Duration = Duration::from_secs(15);

    /// 每个异步测试整体包在 15 s 有界超时内，防止假代理/死锁挂起。
    async fn bounded<F, Fut>(future: F) -> Fut::Output
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future,
    {
        timeout(TEST_TIMEOUT, future())
            .await
            .expect("test exceeded 15 s bounded timeout")
    }

    // ---------- 配置与 serde ----------

    #[test]
    fn proxy_kind_defaults_to_none_and_serializes_lowercase() {
        assert_eq!(ProxyKind::default(), ProxyKind::None);
        assert_eq!(
            serde_json::to_string(&ProxyKind::None).unwrap(),
            "\"none\""
        );
        assert_eq!(serde_json::to_string(&ProxyKind::Http).unwrap(), "\"http\"");
        assert_eq!(
            serde_json::to_string(&ProxyKind::Socks5).unwrap(),
            "\"socks5\""
        );
        let parsed: ProxyKind = serde_json::from_str("\"socks5\"").unwrap();
        assert_eq!(parsed, ProxyKind::Socks5);
    }

    #[test]
    fn proxy_config_defaults_to_none_and_roundtrips() {
        let config = ProxyConfig::default();
        assert_eq!(config.kind, ProxyKind::None);
        assert!(!config.is_enabled());
        let json = serde_json::to_string(&config).unwrap();
        let parsed: ProxyConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, config);

        let toml_text = r#"
kind = "socks5"
host = "127.0.0.1"
port = 1080
username = "alice"
password = "secret"
"#;
        let parsed: ProxyConfig = toml::from_str(toml_text).unwrap();
        assert_eq!(parsed.kind, ProxyKind::Socks5);
        assert_eq!(parsed.host, "127.0.0.1");
        assert_eq!(parsed.port, 1080);
        assert_eq!(parsed.username.as_deref(), Some("alice"));
        assert_eq!(parsed.password.as_deref(), Some("secret"));
    }

    #[test]
    fn proxy_config_validate_rejects_bad_values() {
        assert!(ProxyConfig::default().validate().is_ok());
        let empty_host = ProxyConfig {
            kind: ProxyKind::Http,
            host: String::new(),
            port: 8080,
            ..Default::default()
        };
        assert!(matches!(empty_host.validate(), Err(ProxyError::Config(_))));

        let zero_port = ProxyConfig {
            kind: ProxyKind::Socks5,
            host: "127.0.0.1".to_owned(),
            port: 0,
            ..Default::default()
        };
        assert!(matches!(zero_port.validate(), Err(ProxyError::Config(_))));

        let long_user = ProxyConfig {
            kind: ProxyKind::Http,
            host: "127.0.0.1".to_owned(),
            port: 8080,
            username: Some("u".repeat(256)),
            ..Default::default()
        };
        assert!(matches!(long_user.validate(), Err(ProxyError::Config(_))));
    }

    #[test]
    fn reqwest_proxy_none_and_http_and_socks5_behavior() {
        assert!(reqwest_proxy(&ProxyConfig::default()).unwrap().is_none());

        let http = ProxyConfig {
            kind: ProxyKind::Http,
            host: "127.0.0.1".to_owned(),
            port: 8080,
            username: Some("u".to_owned()),
            password: Some("p".to_owned()),
        };
        assert!(reqwest_proxy(&http).unwrap().is_some());

        let bad = ProxyConfig {
            kind: ProxyKind::Http,
            host: String::new(),
            port: 0,
            ..Default::default()
        };
        assert!(reqwest_proxy(&bad).is_err());

        // 当前 Cargo.toml 未启用 reqwest `socks` feature：构造应返回明确错误；
        // 若未来启用该 feature，此分支应变为 Ok。
        let socks5 = ProxyConfig {
            kind: ProxyKind::Socks5,
            host: "127.0.0.1".to_owned(),
            port: 1080,
            ..Default::default()
        };
        match reqwest_proxy(&socks5) {
            Ok(_) => {}
            Err(ProxyError::Unsupported(_)) | Err(ProxyError::Reqwest(_)) => {}
            Err(other) => panic!("unexpected SOCKS5 reqwest error: {other}"),
        }
    }

    // ---------- SOCKS5 报文往返（纯函数） ----------

    #[test]
    fn socks5_greeting_bytes_match_rfc1928() {
        assert_eq!(socks5_greeting(false), vec![0x05, 0x01, 0x00]);
        assert_eq!(socks5_greeting(true), vec![0x05, 0x02, 0x00, 0x02]);
    }

    #[test]
    fn socks5_userpass_request_bytes_match_rfc1929() {
        let request = socks5_userpass_request("alice", "secret").unwrap();
        assert_eq!(
            request,
            vec![
                0x01,
                0x05,
                b'a', b'l', b'i', b'c', b'e',
                0x06,
                b's', b'e', b'c', b'r', b'e', b't',
            ]
        );
        assert!(socks5_userpass_request(&"u".repeat(256), "p").is_err());
    }

    #[test]
    fn socks5_connect_request_encodes_ipv4_ipv6_and_domain() {
        let v4: SocketAddr = "192.168.1.10:443".parse().unwrap();
        let request = socks5_connect_request(v4);
        assert_eq!(
            request,
            vec![
                0x05, 0x01, 0x00, 0x01, 192, 168, 1, 10, 0x01, 0xBB, // 443
            ]
        );

        let v6: SocketAddr = "[2001:db8::1]:8080".parse().unwrap();
        let request = socks5_connect_request(v6);
        assert_eq!(request[..4], [0x05, 0x01, 0x00, 0x04]);
        assert_eq!(
            &request[4..20],
            &[
                0x20, 0x01, 0x0d, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x01
            ]
        );
        assert_eq!(&request[20..22], &[0x1F, 0x90]); // 8080

        let domain = socks5_connect_request_domain("example.com", 443).unwrap();
        assert_eq!(domain[..4], [0x05, 0x01, 0x00, 0x03]);
        assert_eq!(domain[4], 11);
        assert_eq!(&domain[5..16], b"example.com");
        assert_eq!(&domain[16..18], &[0x01, 0xBB]);

        assert!(socks5_connect_request_domain("", 443).is_err());
        assert!(socks5_connect_request_domain(&"d".repeat(256), 443).is_err());
    }

    #[test]
    fn socks5_reply_header_validation() {
        // 成功 IPv4 回复头：VER=5 REP=0 RSV=0 ATYP=1。
        assert_eq!(
            validate_socks5_reply_header(&[0x05, 0x00, 0x00, 0x01]).unwrap(),
            (0x00, SOCKS5_ATYP_IPV4)
        );
        assert_eq!(
            validate_socks5_reply_header(&[0x05, 0x00, 0x00, 0x04]).unwrap(),
            (0x00, SOCKS5_ATYP_IPV6)
        );
        assert_eq!(
            validate_socks5_reply_header(&[0x05, 0x05, 0x00, 0x03]).unwrap(),
            (0x05, SOCKS5_ATYP_DOMAIN)
        );

        // 畸形：过短 / 版本错 / RSV 错 / ATYP 未知。
        assert!(validate_socks5_reply_header(&[0x05, 0x00, 0x00]).is_err());
        assert!(validate_socks5_reply_header(&[0x04, 0x00, 0x00, 0x01]).is_err());
        assert!(validate_socks5_reply_header(&[0x05, 0x00, 0x01, 0x01]).is_err());
        assert!(validate_socks5_reply_header(&[0x05, 0x00, 0x00, 0x09]).is_err());
    }

    #[test]
    fn socks5_reply_error_maps_known_codes() {
        assert!(matches!(
            socks5_reply_error(0x05),
            ProxyError::Refused(message) if message.contains("connection refused")
        ));
        assert!(matches!(
            socks5_reply_error(0x03),
            ProxyError::Refused(message) if message.contains("network unreachable")
        ));
        assert!(matches!(
            socks5_reply_error(0x99),
            ProxyError::Refused(message) if message.contains("unknown SOCKS5")
        ));
    }

    // ---------- HTTP CONNECT 报文（纯函数） ----------

    #[test]
    fn http_connect_request_contains_line_host_and_basic_auth() {
        let no_auth = http_connect_request("example.com:443", None);
        let text = String::from_utf8(no_auth).unwrap();
        assert!(text.starts_with("CONNECT example.com:443 HTTP/1.1\r\n"));
        assert!(text.contains("Host: example.com:443\r\n"));
        assert!(!text.contains("Proxy-Authorization"));
        assert!(text.ends_with("\r\n\r\n"));

        let with_auth = http_connect_request("127.0.0.1:8080", Some(("alice", "secret")));
        let text = String::from_utf8(with_auth).unwrap();
        // base64("alice:secret") = "YWxpY2U6c2VjcmV0"
        assert!(text.contains("Proxy-Authorization: Basic YWxpY2U6c2VjcmV0\r\n"));
    }

    #[test]
    fn base64_encode_known_vectors() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foob"), "Zm9vYg==");
        assert_eq!(base64_encode(b"fooba"), "Zm9vYmE=");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn http_status_line_parser_accepts_and_rejects() {
        assert_eq!(
            parse_http_status_line(b"HTTP/1.1 200 Connection established\r\n\r\n").unwrap(),
            200
        );
        assert_eq!(
            parse_http_status_line(
                b"HTTP/1.0 407 Proxy Authentication Required\r\n\r\n"
            )
            .unwrap(),
            407
        );
        assert_eq!(
            parse_http_status_line(b"HTTP/1.1 403 Forbidden\r\n\r\n").unwrap(),
            403
        );
        assert!(parse_http_status_line(b"GARBAGE\r\n\r\n").is_err());
        assert!(parse_http_status_line(b"HTTP/1.1 20\r\n\r\n").is_err());
        assert!(parse_http_status_line(b"HTTP/1.1 abc OK\r\n\r\n").is_err());
        assert!(parse_http_status_line(b"").is_err());
    }

    #[test]
    fn find_header_end_locates_terminator() {
        // "HTTP/1.1 200 OK" 为 15 字节，其后的 \r\n\r\n 起始下标为 15。
        assert_eq!(find_header_end(b"HTTP/1.1 200 OK\r\n\r\n"), Some(15));
        assert_eq!(find_header_end(b"no terminator yet"), None);
        assert_eq!(find_header_end(b"\r\n\r\n"), Some(0));
    }

    // ---------- proptest：随机畸形字节不 panic ----------

    proptest! {
        #[test]
        fn malformed_socks5_headers_never_panic(
            bytes in proptest::collection::vec(proptest::arbitrary::any::<u8>(), 0..=8)
        ) {
            let _ = validate_socks5_reply_header(&bytes);
        }

        #[test]
        fn malformed_http_responses_never_panic(
            bytes in proptest::collection::vec(proptest::arbitrary::any::<u8>(), 0..=128)
        ) {
            let _ = parse_http_status_line(&bytes);
            let _ = find_header_end(&bytes);
        }
    }

    // ---------- 回环假代理与 echo 目标 ----------

    /// 启动本地 TCP echo 服务器：原样回写收到的字节。
    async fn spawn_echo_server() -> (SocketAddr, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    loop {
                        match socket.read(&mut buf).await {
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                if socket.write_all(&buf[..n]).await.is_err() {
                                    break;
                                }
                            }
                        }
                    }
                });
            }
        });
        (addr, handle)
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Socks5FakeMode {
        /// 协商无认证，CONNECT 成功后转发到 target。
        NoAuth,
        /// 协商用户名密码，凭据正确时成功并转发。
        UserPass,
        /// 协商用户名密码但凭据错误，返回认证失败。
        WrongPassword,
        /// 回复 05 FF（无可用方法）。
        RejectMethods,
        /// CONNECT 回复 REP=0x05（连接被拒）。
        TargetUnreachable,
        /// 发送畸形回复后关闭。
        Malformed,
    }

    /// 启动假 SOCKS5 代理；`target` 为成功模式下转发的 echo 目标。
    async fn spawn_fake_socks5_proxy(
        mode: Socks5FakeMode,
        target: Option<SocketAddr>,
        expected_user: &'static str,
        expected_pass: &'static str,
    ) -> (SocketAddr, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut client, _)) = listener.accept().await else {
                    break;
                };
                let target = target;
                tokio::spawn(async move {
                    serve_fake_socks5(&mut client, mode, target, expected_user, expected_pass).await;
                });
            }
        });
        (addr, handle)
    }

    async fn read_exact_or_return(stream: &mut TcpStream, buf: &mut [u8]) -> bool {
        stream.read_exact(buf).await.is_ok()
    }

    async fn serve_fake_socks5(
        client: &mut TcpStream,
        mode: Socks5FakeMode,
        target: Option<SocketAddr>,
        expected_user: &str,
        expected_pass: &str,
    ) {
        // 方法协商报文：VER + NMETHODS + METHODS。
        let mut head = [0u8; 2];
        if !read_exact_or_return(client, &mut head).await || head[0] != SOCKS5_VERSION {
            return;
        }
        let mut methods = vec![0u8; head[1] as usize];
        if !read_exact_or_return(client, &mut methods).await {
            return;
        }

        match mode {
            Socks5FakeMode::RejectMethods => {
                let _ = client
                    .write_all(&[SOCKS5_VERSION, SOCKS5_AUTH_NO_ACCEPTABLE])
                    .await;
                return;
            }
            Socks5FakeMode::Malformed => {
                // 未知 ATYP=0x09，客户端校验头时即报错。
                let _ = client
                    .write_all(&[SOCKS5_VERSION, 0x00, 0x00, 0x09])
                    .await;
                return;
            }
            // TargetUnreachable 也走无认证协商，在 CONNECT 阶段再回失败。
            Socks5FakeMode::NoAuth | Socks5FakeMode::TargetUnreachable => {
                if client
                    .write_all(&[SOCKS5_VERSION, SOCKS5_AUTH_NONE])
                    .await
                    .is_err()
                {
                    return;
                }
            }
            Socks5FakeMode::UserPass | Socks5FakeMode::WrongPassword => {
                if !methods.contains(&SOCKS5_AUTH_USERPASS) {
                    let _ = client
                        .write_all(&[SOCKS5_VERSION, SOCKS5_AUTH_NO_ACCEPTABLE])
                        .await;
                    return;
                }
                if client
                    .write_all(&[SOCKS5_VERSION, SOCKS5_AUTH_USERPASS])
                    .await
                    .is_err()
                {
                    return;
                }
                // RFC 1929 请求：VER + ULEN + UNAME + PLEN + PASSWD。
                let mut ver_len = [0u8; 2];
                if !read_exact_or_return(client, &mut ver_len).await
                    || ver_len[0] != RFC1929_VERSION
                {
                    return;
                }
                let mut username = vec![0u8; ver_len[1] as usize];
                if !read_exact_or_return(client, &mut username).await {
                    return;
                }
                let mut plen_buf = [0u8; 1];
                if !read_exact_or_return(client, &mut plen_buf).await {
                    return;
                }
                let mut password = vec![0u8; plen_buf[0] as usize];
                if !read_exact_or_return(client, &mut password).await {
                    return;
                }
                let credentials_ok = mode == Socks5FakeMode::UserPass
                    && username == expected_user.as_bytes()
                    && password == expected_pass.as_bytes();
                let status = if credentials_ok { 0u8 } else { 1u8 };
                if client
                    .write_all(&[RFC1929_VERSION, status])
                    .await
                    .is_err()
                {
                    return;
                }
                if !credentials_ok {
                    return;
                }
            }
        }

        // CONNECT 请求：VER + CMD + RSV + ATYP + DST.ADDR + DST.PORT。
        let mut req_head = [0u8; 4];
        if !read_exact_or_return(client, &mut req_head).await
            || req_head[0] != SOCKS5_VERSION
            || req_head[1] != SOCKS5_CMD_CONNECT
        {
            return;
        }
        let addr_len = match req_head[3] {
            SOCKS5_ATYP_IPV4 => 4usize,
            SOCKS5_ATYP_IPV6 => 16usize,
            SOCKS5_ATYP_DOMAIN => {
                let mut len_buf = [0u8; 1];
                if !read_exact_or_return(client, &mut len_buf).await {
                    return;
                }
                len_buf[0] as usize
            }
            _ => return,
        };
        let mut dst_addr = vec![0u8; addr_len];
        if !read_exact_or_return(client, &mut dst_addr).await {
            return;
        }
        let mut port_buf = [0u8; 2];
        if !read_exact_or_return(client, &mut port_buf).await {
            return;
        }

        if mode == Socks5FakeMode::TargetUnreachable {
            // REP=0x05 connection refused，BND.ADDR/PORT 填 0。
            let _ = client
                .write_all(&[
                    SOCKS5_VERSION, 0x05, 0x00, SOCKS5_ATYP_IPV4, 0, 0, 0, 0, 0, 0,
                ])
                .await;
            return;
        }

        let Some(target) = target else {
            return;
        };
        let Ok(mut upstream) = TcpStream::connect(target).await else {
            let _ = client
                .write_all(&[
                    SOCKS5_VERSION, 0x05, 0x00, SOCKS5_ATYP_IPV4, 0, 0, 0, 0, 0, 0,
                ])
                .await;
            return;
        };
        // 成功回复：BND.ADDR=0.0.0.0，BND.PORT=0。
        if client
            .write_all(&[
                SOCKS5_VERSION,
                SOCKS5_REP_SUCCESS,
                0x00,
                SOCKS5_ATYP_IPV4,
                0, 0, 0, 0,
                0, 0,
            ])
            .await
            .is_err()
        {
            return;
        }
        let _ = copy_bidirectional(client, &mut upstream).await;
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum HttpFakeMode {
        /// 无认证，200 后转发。
        Ok,
        /// 校验 Basic 凭据，错误/缺失时回 407；正确时 200 转发。
        RequireAuth,
        /// 固定回 407。
        ProxyAuthRequired,
        /// 固定回 403。
        Forbidden,
        /// 发送畸形响应后关闭。
        Malformed,
    }

    /// 启动假 HTTP CONNECT 代理；`request_log` 记录收到的完整请求文本。
    async fn spawn_fake_http_proxy(
        mode: HttpFakeMode,
        target: Option<SocketAddr>,
        expected_user: &'static str,
        expected_pass: &'static str,
        request_log: Arc<Mutex<Vec<String>>>,
    ) -> (SocketAddr, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut client, _)) = listener.accept().await else {
                    break;
                };
                let target = target;
                let request_log = Arc::clone(&request_log);
                tokio::spawn(async move {
                    serve_fake_http(
                        &mut client,
                        mode,
                        target,
                        expected_user,
                        expected_pass,
                        &request_log,
                    )
                    .await;
                });
            }
        });
        (addr, handle)
    }

    async fn serve_fake_http(
        client: &mut TcpStream,
        mode: HttpFakeMode,
        target: Option<SocketAddr>,
        expected_user: &str,
        expected_pass: &str,
        request_log: &Arc<Mutex<Vec<String>>>,
    ) {
        // 读取请求头至 \r\n\r\n（上限 8 KiB）。
        let mut request = Vec::new();
        let mut chunk = [0u8; 1024];
        loop {
            match client.read(&mut chunk).await {
                Ok(0) | Err(_) => return,
                Ok(n) => {
                    request.extend_from_slice(&chunk[..n]);
                    if request.windows(4).any(|window| window == b"\r\n\r\n") {
                        break;
                    }
                    if request.len() > MAX_HTTP_HEADER_BYTES {
                        return;
                    }
                }
            }
        }
        let request_text = String::from_utf8_lossy(&request).into_owned();
        if let Ok(mut log) = request_log.lock() {
            log.push(request_text.clone());
        }

        match mode {
            HttpFakeMode::Malformed => {
                let _ = client
                    .write_all(b"THIS IS NOT AN HTTP RESPONSE\r\n\r\n")
                    .await;
                return;
            }
            HttpFakeMode::ProxyAuthRequired => {
                let _ = client
                    .write_all(
                        b"HTTP/1.1 407 Proxy Authentication Required\r\n\
                          Proxy-Authenticate: Basic realm=\"test\"\r\n\
                          Content-Length: 0\r\nConnection: close\r\n\r\n",
                    )
                    .await;
                return;
            }
            HttpFakeMode::Forbidden => {
                let _ = client
                    .write_all(
                        b"HTTP/1.1 403 Forbidden\r\n\
                          Content-Length: 0\r\nConnection: close\r\n\r\n",
                    )
                    .await;
                return;
            }
            HttpFakeMode::Ok | HttpFakeMode::RequireAuth => {}
        }

        if mode == HttpFakeMode::RequireAuth {
            let expected_token =
                base64_encode(format!("{expected_user}:{expected_pass}").as_bytes());
            let authorized = request_text.lines().any(|line| {
                line.trim_start()
                    .starts_with("Proxy-Authorization: Basic ")
                    && line.contains(expected_token.as_str())
            });
            if !authorized {
                let _ = client
                    .write_all(
                        b"HTTP/1.1 407 Proxy Authentication Required\r\n\
                          Proxy-Authenticate: Basic realm=\"test\"\r\n\
                          Content-Length: 0\r\nConnection: close\r\n\r\n",
                    )
                    .await;
                return;
            }
        }

        let Some(target) = target else {
            return;
        };
        let Ok(mut upstream) = TcpStream::connect(target).await else {
            let _ = client
                .write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n")
                .await;
            return;
        };
        if client
            .write_all(
                b"HTTP/1.1 200 Connection established\r\n\
                  Content-Length: 0\r\n\r\n",
            )
            .await
            .is_err()
        {
            return;
        }
        let _ = copy_bidirectional(client, &mut upstream).await;
    }

    /// 在已建立的代理隧道上双向发送两段载荷并校验回显一致。
    async fn assert_echo_on_stream(mut stream: TcpStream) {
        let payload_a = b"hello-through-proxy-0001";
        stream.write_all(payload_a).await.unwrap();
        let mut buf = [0u8; 128];
        let n = stream.read(&mut buf).await.unwrap();
        assert_eq!(&buf[..n], payload_a);

        let payload_b = b"second-direction-0002-abcdef";
        stream.write_all(payload_b).await.unwrap();
        let n = stream.read(&mut buf).await.unwrap();
        assert_eq!(&buf[..n], payload_b);
    }

    /// 经代理连接 echo 目标后，双向发送两段载荷并校验回显一致。
    async fn assert_echo_through_proxy(proxy_config: &ProxyConfig, target: SocketAddr) {
        let stream = connect_tcp(proxy_config, target).await.unwrap();
        assert_echo_on_stream(stream).await;
    }

    // ---------- SOCKS5 回环集成测试 ----------

    #[tokio::test]
    async fn socks5_no_auth_proxy_relays_echo_bidirectionally() {
        bounded(|| async {
            let (target, _echo) = spawn_echo_server().await;
            let (proxy_addr, _proxy) =
                spawn_fake_socks5_proxy(Socks5FakeMode::NoAuth, Some(target), "", "").await;
            let config = ProxyConfig {
                kind: ProxyKind::Socks5,
                host: "127.0.0.1".to_owned(),
                port: proxy_addr.port(),
                ..Default::default()
            };
            assert_echo_through_proxy(&config, target).await;
        })
        .await;
    }

    #[tokio::test]
    async fn socks5_userpass_proxy_relays_echo_bidirectionally() {
        bounded(|| async {
            let (target, _echo) = spawn_echo_server().await;
            let (proxy_addr, _proxy) = spawn_fake_socks5_proxy(
                Socks5FakeMode::UserPass,
                Some(target),
                "alice",
                "secret",
            )
            .await;
            let config = ProxyConfig {
                kind: ProxyKind::Socks5,
                host: "127.0.0.1".to_owned(),
                port: proxy_addr.port(),
                username: Some("alice".to_owned()),
                password: Some("secret".to_owned()),
            };
            assert_echo_through_proxy(&config, target).await;
        })
        .await;
    }

    #[tokio::test]
    async fn socks5_wrong_password_is_reported_as_auth_error() {
        bounded(|| async {
            let (target, _echo) = spawn_echo_server().await;
            let (proxy_addr, _proxy) = spawn_fake_socks5_proxy(
                Socks5FakeMode::WrongPassword,
                Some(target),
                "alice",
                "secret",
            )
            .await;
            let config = ProxyConfig {
                kind: ProxyKind::Socks5,
                host: "127.0.0.1".to_owned(),
                port: proxy_addr.port(),
                username: Some("alice".to_owned()),
                password: Some("wrong".to_owned()),
            };
            let err = connect_tcp(&config, target).await.unwrap_err();
            assert!(matches!(err, ProxyError::Auth(_)), "got {err:?}");
        })
        .await;
    }

    #[tokio::test]
    async fn socks5_method_unsupported_is_reported() {
        bounded(|| async {
            let (target, _echo) = spawn_echo_server().await;
            let (proxy_addr, _proxy) =
                spawn_fake_socks5_proxy(Socks5FakeMode::RejectMethods, Some(target), "", "")
                    .await;
            let config = ProxyConfig {
                kind: ProxyKind::Socks5,
                host: "127.0.0.1".to_owned(),
                port: proxy_addr.port(),
                ..Default::default()
            };
            let err = connect_tcp(&config, target).await.unwrap_err();
            assert!(
                matches!(err, ProxyError::Unsupported(_) | ProxyError::Auth(_)),
                "got {err:?}"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn socks5_target_unreachable_is_reported() {
        bounded(|| async {
            let target: SocketAddr = "127.0.0.1:1".parse().unwrap();
            let (proxy_addr, _proxy) = spawn_fake_socks5_proxy(
                Socks5FakeMode::TargetUnreachable,
                Some(target),
                "",
                "",
            )
            .await;
            let config = ProxyConfig {
                kind: ProxyKind::Socks5,
                host: "127.0.0.1".to_owned(),
                port: proxy_addr.port(),
                ..Default::default()
            };
            let err = connect_tcp(&config, target).await.unwrap_err();
            assert!(matches!(err, ProxyError::Refused(_)), "got {err:?}");
        })
        .await;
    }

    #[tokio::test]
    async fn socks5_malformed_reply_does_not_panic() {
        bounded(|| async {
            let target: SocketAddr = "127.0.0.1:1".parse().unwrap();
            let (proxy_addr, _proxy) =
                spawn_fake_socks5_proxy(Socks5FakeMode::Malformed, Some(target), "", "").await;
            let config = ProxyConfig {
                kind: ProxyKind::Socks5,
                host: "127.0.0.1".to_owned(),
                port: proxy_addr.port(),
                ..Default::default()
            };
            let result = connect_tcp(&config, target).await;
            assert!(result.is_err());
        })
        .await;
    }

    #[tokio::test]
    async fn socks5_domain_target_uses_atyp3_and_relays_echo() {
        bounded(|| async {
            let (target, _echo) = spawn_echo_server().await;
            let (proxy_addr, _proxy) =
                spawn_fake_socks5_proxy(Socks5FakeMode::NoAuth, Some(target), "", "").await;
            let config = ProxyConfig {
                kind: ProxyKind::Socks5,
                host: "127.0.0.1".to_owned(),
                port: proxy_addr.port(),
                ..Default::default()
            };
            // 目标以域名传递：客户端发 ATYP=3，假代理忽略域名并转发到本地 echo。
            let stream = connect_tcp_host(&config, "echo.test", target.port())
                .await
                .unwrap();
            assert_echo_on_stream(stream).await;
        })
        .await;
    }

    // ---------- HTTP CONNECT 回环集成测试 ----------

    #[tokio::test]
    async fn http_connect_proxy_relays_echo_bidirectionally() {
        bounded(|| async {
            let (target, _echo) = spawn_echo_server().await;
            let log = Arc::new(Mutex::new(Vec::new()));
            let (proxy_addr, _proxy) = spawn_fake_http_proxy(
                HttpFakeMode::Ok,
                Some(target),
                "",
                "",
                Arc::clone(&log),
            )
            .await;
            let config = ProxyConfig {
                kind: ProxyKind::Http,
                host: "127.0.0.1".to_owned(),
                port: proxy_addr.port(),
                ..Default::default()
            };
            assert_echo_through_proxy(&config, target).await;

            let requests = log.lock().unwrap();
            assert!(requests[0].starts_with("CONNECT 127.0.0.1:"));
            assert!(requests[0].contains("Host: 127.0.0.1:"));
            assert!(!requests[0].contains("Proxy-Authorization"));
        })
        .await;
    }

    #[tokio::test]
    async fn http_connect_proxy_with_basic_auth_relays_echo() {
        bounded(|| async {
            let (target, _echo) = spawn_echo_server().await;
            let log = Arc::new(Mutex::new(Vec::new()));
            let (proxy_addr, _proxy) = spawn_fake_http_proxy(
                HttpFakeMode::RequireAuth,
                Some(target),
                "alice",
                "secret",
                Arc::clone(&log),
            )
            .await;
            let config = ProxyConfig {
                kind: ProxyKind::Http,
                host: "127.0.0.1".to_owned(),
                port: proxy_addr.port(),
                username: Some("alice".to_owned()),
                password: Some("secret".to_owned()),
            };
            assert_echo_through_proxy(&config, target).await;

            let requests = log.lock().unwrap();
            assert!(requests[0].contains("Proxy-Authorization: Basic YWxpY2U6c2VjcmV0"));
        })
        .await;
    }

    #[tokio::test]
    async fn http_connect_wrong_credentials_get_407() {
        bounded(|| async {
            let (target, _echo) = spawn_echo_server().await;
            let log = Arc::new(Mutex::new(Vec::new()));
            let (proxy_addr, _proxy) = spawn_fake_http_proxy(
                HttpFakeMode::RequireAuth,
                Some(target),
                "alice",
                "secret",
                Arc::clone(&log),
            )
            .await;
            let config = ProxyConfig {
                kind: ProxyKind::Http,
                host: "127.0.0.1".to_owned(),
                port: proxy_addr.port(),
                username: Some("alice".to_owned()),
                password: Some("wrong".to_owned()),
            };
            let err = connect_tcp(&config, target).await.unwrap_err();
            assert!(matches!(err, ProxyError::Auth(_)), "got {err:?}");
        })
        .await;
    }

    #[tokio::test]
    async fn http_connect_407_is_reported_as_auth_error() {
        bounded(|| async {
            let target: SocketAddr = "127.0.0.1:1".parse().unwrap();
            let log = Arc::new(Mutex::new(Vec::new()));
            let (proxy_addr, _proxy) = spawn_fake_http_proxy(
                HttpFakeMode::ProxyAuthRequired,
                Some(target),
                "",
                "",
                log,
            )
            .await;
            let config = ProxyConfig {
                kind: ProxyKind::Http,
                host: "127.0.0.1".to_owned(),
                port: proxy_addr.port(),
                ..Default::default()
            };
            let err = connect_tcp(&config, target).await.unwrap_err();
            assert!(matches!(err, ProxyError::Auth(_)), "got {err:?}");
        })
        .await;
    }

    #[tokio::test]
    async fn http_connect_403_is_reported_as_auth_error() {
        bounded(|| async {
            let target: SocketAddr = "127.0.0.1:1".parse().unwrap();
            let log = Arc::new(Mutex::new(Vec::new()));
            let (proxy_addr, _proxy) =
                spawn_fake_http_proxy(HttpFakeMode::Forbidden, Some(target), "", "", log).await;
            let config = ProxyConfig {
                kind: ProxyKind::Http,
                host: "127.0.0.1".to_owned(),
                port: proxy_addr.port(),
                ..Default::default()
            };
            let err = connect_tcp(&config, target).await.unwrap_err();
            assert!(matches!(err, ProxyError::Auth(_)), "got {err:?}");
        })
        .await;
    }

    #[tokio::test]
    async fn http_connect_malformed_response_does_not_panic() {
        bounded(|| async {
            let target: SocketAddr = "127.0.0.1:1".parse().unwrap();
            let log = Arc::new(Mutex::new(Vec::new()));
            let (proxy_addr, _proxy) =
                spawn_fake_http_proxy(HttpFakeMode::Malformed, Some(target), "", "", log).await;
            let config = ProxyConfig {
                kind: ProxyKind::Http,
                host: "127.0.0.1".to_owned(),
                port: proxy_addr.port(),
                ..Default::default()
            };
            let result = connect_tcp(&config, target).await;
            assert!(result.is_err());
        })
        .await;
    }

    #[tokio::test]
    async fn http_connect_hostname_authority_relays_echo() {
        bounded(|| async {
            let (target, _echo) = spawn_echo_server().await;
            let log = Arc::new(Mutex::new(Vec::new()));
            let (proxy_addr, _proxy) = spawn_fake_http_proxy(
                HttpFakeMode::Ok,
                Some(target),
                "",
                "",
                Arc::clone(&log),
            )
            .await;
            let config = ProxyConfig {
                kind: ProxyKind::Http,
                host: "127.0.0.1".to_owned(),
                port: proxy_addr.port(),
                ..Default::default()
            };
            // 域名目标：CONNECT authority 原样携带主机名，假代理转发到本地 echo。
            let stream = connect_tcp_host(&config, "echo.local", target.port())
                .await
                .unwrap();
            assert_echo_on_stream(stream).await;

            let requests = log.lock().unwrap();
            assert!(requests[0].starts_with("CONNECT echo.local:"));
            assert!(requests[0].contains("Host: echo.local:"));
        })
        .await;
    }

    #[tokio::test]
    async fn connect_tcp_host_rejects_empty_host_and_zero_port() {
        let config = ProxyConfig::default();
        assert!(matches!(
            connect_tcp_host(&config, "", 8080).await,
            Err(ProxyError::Config(_))
        ));
        assert!(matches!(
            connect_tcp_host(&config, "example.com", 0).await,
            Err(ProxyError::Config(_))
        ));
    }

    // ---------- 直连与超时 ----------

    #[tokio::test]
    async fn none_config_connects_directly_to_echo() {
        bounded(|| async {
            let (target, _echo) = spawn_echo_server().await;
            let config = ProxyConfig::default();
            assert_echo_through_proxy(&config, target).await;
        })
        .await;
    }

    #[tokio::test]
    async fn connect_tcp_times_out_when_proxy_never_responds() {
        // 绑定但不 accept：TCP 握手由内核 backlog 完成，应用层握手永远无响应，
        // 应在 10 s 后返回 Timeout（外层 15 s 有界超时兜底）。
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy_addr = listener.local_addr().unwrap();
        let target: SocketAddr = "127.0.0.1:1".parse().unwrap();
        let config = ProxyConfig {
            kind: ProxyKind::Socks5,
            host: "127.0.0.1".to_owned(),
            port: proxy_addr.port(),
            ..Default::default()
        };
        let started = std::time::Instant::now();
        let result = timeout(TEST_TIMEOUT, connect_tcp(&config, target)).await;
        let elapsed = started.elapsed();
        let err = result
            .expect("test exceeded 15 s bounded timeout")
            .expect_err("expected timeout error");
        assert!(matches!(err, ProxyError::Timeout(_)), "got {err:?}");
        assert!(
            elapsed >= Duration::from_secs(9),
            "timeout fired too early: {elapsed:?}"
        );
        assert!(elapsed < TEST_TIMEOUT, "timeout took too long: {elapsed:?}");
        drop(listener);
    }
}
