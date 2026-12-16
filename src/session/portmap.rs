//! 端口映射（NAT-PMP RFC 6886 / UPnP IGD）协议本体与生命周期 API。
//!
//! 本模块只实现协议与映射句柄，不依赖 [`crate::session::Session`]；Session 集成
//! （把 [`MappingResult`] 写入 `SessionSnapshot`、端口变化时重新映射、到期续约任务）
//! 由后续任务完成。所有不可信输入（UDP 响应、SSDP 响应、设备描述 XML、SOAP 响应）
//! 都先校验长度与结构，畸形输入返回 [`PortMapError`] 而不是 panic。
//!
//! 真实路由器 / 真实组播交互仅作为手动验收项；自动化测试只连接 `127.0.0.1` 回环。
//!
//! 规范来源：
//! - NAT-PMP：RFC 6886（外部地址查询 opcode 1、UDP 映射 opcode 2、TCP 映射 opcode 3；
//!   请求 12 字节、映射响应 16 字节；result code 见 §3.5；重传 250 ms 起指数退避）。
//! - UPnP IGD：UPnP InternetGatewayDevice v1（SSDP M-SEARCH、设备描述、
//!   WANIPConnection/WANPPPConnection、AddPortMapping/GetExternalIPAddress/DeletePortMapping）。

#![allow(dead_code)] // 模块本体先于 Session 集成落地，部分公开 API 暂未被 crate 内其他代码调用。

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Mutex;
use std::time::Duration;

use quick_xml::events::Event;
use quick_xml::Reader;
use reqwest::Client as HttpClient;
use tokio::net::UdpSocket;

// ---------- 常量 ----------

/// NAT-PMP 协议版本（RFC 6886 §3.1，固定为 0）。
const NAT_PMP_VERSION: u8 = 0;
/// NAT-PMP 服务端口（RFC 6886 §3.1，UDP 5351）。
const NAT_PMP_PORT: u16 = 5351;
/// 外部地址查询 opcode（RFC 6886 §3.2.1）。
const NAT_PMP_OP_EXTERNAL_ADDRESS: u8 = 1;
/// UDP 端口映射 opcode（RFC 6886 §3.3.1）。
const NAT_PMP_OP_MAP_UDP: u8 = 2;
/// TCP 端口映射 opcode（RFC 6886 §3.3.1）。
const NAT_PMP_OP_MAP_TCP: u8 = 3;
/// 响应 opcode 置位位（RFC 6886 §3.2.2：响应 opcode = 请求 opcode | 0x80）。
const NAT_PMP_RESPONSE_FLAG: u8 = 0x80;
/// 映射租约：7200 秒（计划 Task 13 规定）。
const NAT_PMP_LIFETIME: Duration = Duration::from_secs(7200);
/// 到期前 600 秒续约。
const NAT_PMP_RENEW_BEFORE: Duration = Duration::from_secs(600);
/// 重传初始超时 250 ms（RFC 6886 §3.3）。
const NAT_PMP_BASE_RETRY_DELAY: Duration = Duration::from_millis(250);
/// 最多尝试 9 次（计划 Task 13 规定）。
const NAT_PMP_MAX_ATTEMPTS: u32 = 9;
/// 指数退避上限 60 秒（RFC 6886 §3.3）。
const NAT_PMP_MAX_BACKOFF: Duration = Duration::from_secs(60);
/// 单次请求等待响应的超时。
const NAT_PMP_REQUEST_TIMEOUT: Duration = Duration::from_secs(2);

/// SSDP 组播地址（UPnP 设备发现）。
const SSDP_MULTICAST_ADDR: Ipv4Addr = Ipv4Addr::new(239, 255, 255, 250);
/// SSDP 端口。
const SSDP_PORT: u16 = 1900;
/// 搜索目标：InternetGatewayDevice v1。
const SSDP_ST: &str = "urn:schemas-upnp-org:device:InternetGatewayDevice:1";
/// M-SEARCH 的 MX 字段（秒）。
const SSDP_MX: u8 = 2;
/// 等待 SSDP 响应的总时长。
const SSDP_DISCOVERY_TIMEOUT: Duration = Duration::from_secs(3);
/// 最多收集的 SSDP LOCATION 数量。
const SSDP_MAX_RESPONSES: usize = 8;

/// 设备描述大小硬上限 1 MiB（计划 Task 13 规定）。
const UPNP_MAX_DESC_BYTES: usize = 1024 * 1024;
/// SOAP 响应大小硬上限 1 MiB（不可信输入）。
const UPNP_MAX_SOAP_BYTES: usize = 1024 * 1024;
/// HTTP 整体超时（含响应体读取）。
const UPNP_HTTP_TIMEOUT: Duration = Duration::from_secs(5);
/// UPnP 映射租约（秒），与 NAT-PMP 对齐为 7200。
const UPNP_LEASE_SECONDS: u32 = 7200;
/// UPnP 到期前续约提前量。
const UPNP_RENEW_BEFORE: Duration = Duration::from_secs(600);
/// 映射描述（写入 NewPortMappingDescription）。
const UPNP_DESCRIPTION: &str = "rust_torrent";
/// XML 单个文本字段的长度上限（防止畸形输入撑爆内存）。
const MAX_XML_FIELD_BYTES: usize = 8192;

// ---------- 公开类型 ----------

/// 端口映射模式（`SessionConfig.port_mapping` 的取值，默认 [`Self::Disabled`]）。
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum PortMappingMode {
    /// 不做任何端口映射。
    #[default]
    Disabled,
    /// 仅使用 NAT-PMP（RFC 6886）。
    NatPmp,
    /// 仅使用 UPnP IGD。
    Upnp,
    /// 同时尝试 NAT-PMP 与 UPnP（各自独立，成功的后端都会产生映射）。
    Both,
}

impl PortMappingMode {
    /// 是否启用 NAT-PMP 后端。
    pub fn enables_natpmp(self) -> bool {
        matches!(self, Self::NatPmp | Self::Both)
    }

    /// 是否启用 UPnP 后端。
    pub fn enables_upnp(self) -> bool {
        matches!(self, Self::Upnp | Self::Both)
    }
}

/// 映射的传输协议。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MappingProtocol {
    /// TCP（监听端口）。
    Tcp,
    /// UDP（uTP / DHT 端口）。
    Udp,
}

impl MappingProtocol {
    /// UPnP `NewProtocol` / 展示用大写字符串。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tcp => "TCP",
            Self::Udp => "UDP",
        }
    }

    /// NAT-PMP 映射 opcode（UDP=2，TCP=3）。
    fn natpmp_opcode(self) -> u8 {
        match self {
            Self::Udp => NAT_PMP_OP_MAP_UDP,
            Self::Tcp => NAT_PMP_OP_MAP_TCP,
        }
    }
}

/// 一次成功映射的结果（供 Session 写入 `SessionSnapshot.port_mappings`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MappingResult {
    /// 协议名：`"TCP"` 或 `"UDP"`（`&'static str`）。
    pub protocol: &'static str,
    /// 内网监听端口。
    pub internal_port: u16,
    /// 网关分配的外部端口。
    pub external_port: u16,
    /// 外部 IPv4 地址（查询失败时为 `None`，映射本身仍可能成功）。
    pub external_ip: Option<IpAddr>,
    /// 租约时长（NAT-PMP 取响应 lifetime；UPnP 取请求的 7200 s）。
    pub lease: Duration,
}

/// 端口映射模块错误。
#[derive(Debug, thiserror::Error)]
pub enum PortMapError {
    /// 端口映射被配置为禁用。
    #[error("port mapping is disabled")]
    Disabled,
    /// 默认网关发现失败（调用方应跳过 NAT-PMP 并记录原因，不得 panic）。
    #[error("default gateway unavailable: {0}")]
    GatewayUnavailable(String),
    /// NAT-PMP 协议层错误（报文畸形 / 版本或 opcode 不符等）。
    #[error("nat-pmp protocol error: {0}")]
    NatPmp(String),
    /// NAT-PMP 响应携带非零 result code（RFC 6886 §3.5）。
    #[error("nat-pmp result code {code}: {message}")]
    NatPmpResult {
        /// 原始 result code。
        code: u16,
        /// 人类可读说明。
        message: &'static str,
    },
    /// UPnP 协议层错误（发现 / 描述 / SOAP）。
    #[error("upnp error: {0}")]
    Upnp(String),
    /// 响应内容畸形（长度不足、XML/SSDP/SOAP 解析失败、超过大小上限）。
    #[error("invalid response: {0}")]
    InvalidResponse(String),
    /// 等待响应超时。
    #[error("network timeout: {0}")]
    Timeout(String),
    /// 底层 I/O 错误。
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

/// 重试策略（生产默认 250 ms 起、最多 9 次；测试可注入快速参数）。
#[derive(Debug, Clone)]
pub struct RetryConfig {
    /// 首次重传等待（指数退避基数）。
    pub base_delay: Duration,
    /// 最大尝试次数（含首次）。
    pub max_attempts: u32,
    /// 单次请求等待响应的超时。
    pub request_timeout: Duration,
}

impl Default for RetryConfig {
    fn default() -> Self {
        Self {
            base_delay: NAT_PMP_BASE_RETRY_DELAY,
            max_attempts: NAT_PMP_MAX_ATTEMPTS,
            request_timeout: NAT_PMP_REQUEST_TIMEOUT,
        }
    }
}

/// 建议的续约等待时长：在租约到期前 `renew_before` 续约；租约短于提前量时返回 `None`。
pub fn renewal_delay(lease: Duration, renew_before: Duration) -> Option<Duration> {
    lease.checked_sub(renew_before)
}

// ---------- NAT-PMP 编解码（纯函数，可单测） ----------

/// NAT-PMP result code 到人类可读说明（RFC 6886 §3.5）。
pub fn natpmp_result_message(code: u16) -> &'static str {
    match code {
        0 => "success",
        1 => "unsupported version",
        2 => "not authorized/refused",
        3 => "network failure",
        4 => "no resources",
        5 => "unsupported opcode",
        _ => "unknown result code",
    }
}

/// 外部地址查询请求（RFC 6886 §3.2.1）：2 字节 `[version, opcode=1]`。
///
/// 注意：计划中“请求 12 字节、响应 16 字节”针对的是映射报文（§3.3）；
/// 外部地址查询按 RFC 为 2 字节请求 / 12 字节响应。
pub fn encode_external_address_request() -> [u8; 2] {
    [NAT_PMP_VERSION, NAT_PMP_OP_EXTERNAL_ADDRESS]
}

/// 映射请求（RFC 6886 §3.3.1）：固定 12 字节。
///
/// 布局：`version(1) opcode(1) reserved(2) internal_port(2) external_port(2) lifetime(4)`，
/// 所有多字节整数均为大端（网络字节序）。
pub fn encode_mapping_request(
    opcode: u8,
    internal_port: u16,
    external_port: u16,
    lifetime_seconds: u32,
) -> [u8; 12] {
    let mut request = [0u8; 12];
    request[0] = NAT_PMP_VERSION;
    request[1] = opcode;
    // request[2..4] 保留为 0。
    request[4..6].copy_from_slice(&internal_port.to_be_bytes());
    request[6..8].copy_from_slice(&external_port.to_be_bytes());
    request[8..12].copy_from_slice(&lifetime_seconds.to_be_bytes());
    request
}

/// 解析后的 NAT-PMP 映射响应（16 字节）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NatPmpMappingResponse {
    /// result code（0 成功）。
    pub result_code: u16,
    /// 内网端口。
    pub internal_port: u16,
    /// 外部端口（网关可能改写请求值）。
    pub external_port: u16,
    /// 网关授予的租约秒数。
    pub lifetime: u32,
}

/// 解析外部地址查询响应（RFC 6886 §3.2.2，至少 12 字节）。
pub fn parse_external_address_response(response: &[u8]) -> Result<Ipv4Addr, PortMapError> {
    if response.len() < 12 {
        return Err(PortMapError::InvalidResponse(format!(
            "external address response too short: {} bytes (need >= 12)",
            response.len()
        )));
    }
    if response[0] != NAT_PMP_VERSION {
        return Err(PortMapError::NatPmp(format!(
            "unsupported NAT-PMP version {}",
            response[0]
        )));
    }
    if response[1] != NAT_PMP_OP_EXTERNAL_ADDRESS | NAT_PMP_RESPONSE_FLAG {
        return Err(PortMapError::NatPmp(format!(
            "unexpected external-address response opcode 0x{:02x}",
            response[1]
        )));
    }
    let result_code = u16::from_be_bytes([response[2], response[3]]);
    if result_code != 0 {
        return Err(PortMapError::NatPmpResult {
            code: result_code,
            message: natpmp_result_message(result_code),
        });
    }
    // response[4..8] 为网关启动以来的秒数，本模块不使用。
    Ok(Ipv4Addr::new(
        response[8],
        response[9],
        response[10],
        response[11],
    ))
}

/// 解析映射响应（RFC 6886 §3.3.2，固定 16 字节），并校验 opcode 与 result code。
pub fn parse_mapping_response(
    response: &[u8],
    expected_opcode: u8,
) -> Result<NatPmpMappingResponse, PortMapError> {
    if response.len() < 16 {
        return Err(PortMapError::InvalidResponse(format!(
            "mapping response too short: {} bytes (need >= 16)",
            response.len()
        )));
    }
    if response[0] != NAT_PMP_VERSION {
        return Err(PortMapError::NatPmp(format!(
            "unsupported NAT-PMP version {}",
            response[0]
        )));
    }
    let expected_response_opcode = expected_opcode | NAT_PMP_RESPONSE_FLAG;
    if response[1] != expected_response_opcode {
        return Err(PortMapError::NatPmp(format!(
            "unexpected mapping response opcode 0x{:02x}, expected 0x{expected_response_opcode:02x}",
            response[1]
        )));
    }
    let result_code = u16::from_be_bytes([response[2], response[3]]);
    if result_code != 0 {
        return Err(PortMapError::NatPmpResult {
            code: result_code,
            message: natpmp_result_message(result_code),
        });
    }
    let internal_port = u16::from_be_bytes([response[8], response[9]]);
    let external_port = u16::from_be_bytes([response[10], response[11]]);
    let lifetime = u32::from_be_bytes([
        response[12],
        response[13],
        response[14],
        response[15],
    ]);
    Ok(NatPmpMappingResponse {
        result_code,
        internal_port,
        external_port,
        lifetime,
    })
}

// ---------- 默认网关发现 ----------

/// 发现默认 IPv4 网关；失败返回原因字符串（调用方应跳过 NAT-PMP 并记录，不得 panic）。
pub fn discover_default_gateway() -> Result<Ipv4Addr, String> {
    #[cfg(windows)]
    {
        windows_default_gateway()
    }
    #[cfg(unix)]
    {
        proc_route_default_gateway()
    }
    #[cfg(not(any(windows, unix)))]
    {
        Err("default gateway discovery is not supported on this platform".to_owned())
    }
}

/// Windows：通过 `GetBestRoute`（iphlpapi.dll）查询到 0.0.0.0 的最佳路由下一跳。
#[cfg(windows)]
fn windows_default_gateway() -> Result<Ipv4Addr, String> {
    use windows_sys::Win32::NetworkManagement::IpHelper::{GetBestRoute, MIB_IPFORWARDROW};

    let mut row = MIB_IPFORWARDROW::default();
    // SAFETY: `row` 是零初始化的有效 `MIB_IPFORWARDROW`，`GetBestRoute` 只写入该结构。
    let status = unsafe { GetBestRoute(0, 0, &mut row) };
    if status != 0 {
        return Err(format!("GetBestRoute failed with Win32 error {status}"));
    }
    let raw_next_hop = row.dwForwardNextHop;
    if raw_next_hop == 0 {
        return Err("GetBestRoute returned zero next-hop".to_owned());
    }
    // MIB_IPFORWARDROW 的地址字段为网络字节序（Win32 文档）；先转主机序再构造 Ipv4Addr。
    let gateway = Ipv4Addr::from(u32::from_be(raw_next_hop));
    if gateway.is_unspecified() {
        return Err("GetBestRoute returned unspecified gateway".to_owned());
    }
    Ok(gateway)
}

/// Unix/Linux：读取 `/proc/net/route` 并解析默认路由。
#[cfg(unix)]
fn proc_route_default_gateway() -> Result<Ipv4Addr, String> {
    let content = std::fs::read_to_string("/proc/net/route")
        .map_err(|err| format!("read /proc/net/route failed: {err}"))?;
    parse_proc_route(&content)
        .ok_or_else(|| "no default route (Destination 00000000) in /proc/net/route".to_owned())
}

/// 解析 `/proc/net/route` 文本，返回 metric 最小的默认路由网关。
///
/// 该函数不依赖平台 API，便于在 Windows 上做单元测试。地址列为小端十六进制
/// （例如 `0101A8C0` 表示 `192.168.1.1`），解析时先按十六进制得到 u32，再
/// `from_be` 转为主机序。畸形行被跳过而不是中断解析。
pub fn parse_proc_route(content: &str) -> Option<Ipv4Addr> {
    let mut best: Option<(u32, Ipv4Addr)> = None;
    for line in content.lines().skip(1) {
        let fields: Vec<&str> = line.split_whitespace().collect();
        // Iface Destination Gateway Flags RefCnt Use Metric Mask MTU Window IRTT
        if fields.len() < 11 {
            continue;
        }
        let Ok(destination) = u32::from_str_radix(fields[1], 16) else {
            continue;
        };
        let Ok(mask) = u32::from_str_radix(fields[7], 16) else {
            continue;
        };
        if destination != 0 || mask != 0 {
            continue;
        }
        let Ok(metric) = u32::from_str_radix(fields[6], 10) else {
            continue;
        };
        let Ok(gateway_raw) = u32::from_str_radix(fields[2], 16) else {
            continue;
        };
        if gateway_raw == 0 {
            continue;
        }
        let gateway = Ipv4Addr::from(u32::from_be(gateway_raw));
        if gateway.is_unspecified() {
            continue;
        }
        match best {
            None => best = Some((metric, gateway)),
            Some((best_metric, _)) if metric < best_metric => {
                best = Some((metric, gateway));
            }
            _ => {}
        }
    }
    best.map(|(_, gateway)| gateway)
}

// ---------- NAT-PMP 客户端 ----------

/// NAT-PMP UDP 客户端：向指定网关发送请求并按 [`RetryConfig`] 重试。
#[derive(Debug, Clone)]
pub struct NatPmpClient {
    gateway: SocketAddr,
    retry: RetryConfig,
}

impl NatPmpClient {
    /// 以默认重试策略创建客户端。
    pub fn new(gateway: SocketAddr) -> Self {
        Self {
            gateway,
            retry: RetryConfig::default(),
        }
    }

    /// 注入自定义重试策略（测试用）。
    pub fn with_retry(gateway: SocketAddr, retry: RetryConfig) -> Self {
        Self { gateway, retry }
    }

    /// 网关地址。
    pub fn gateway(&self) -> SocketAddr {
        self.gateway
    }

    /// 查询外部 IPv4 地址（opcode 1）。
    pub async fn external_address(&self) -> Result<Ipv4Addr, PortMapError> {
        let request = encode_external_address_request();
        let response = self.exchange(&request).await?;
        parse_external_address_response(&response)
    }

    /// 创建映射（opcode 2/3），返回网关授予的外部端口与租约。
    pub async fn add_mapping(
        &self,
        protocol: MappingProtocol,
        internal_port: u16,
        external_port: u16,
        lifetime: Duration,
    ) -> Result<NatPmpMappingResponse, PortMapError> {
        let opcode = protocol.natpmp_opcode();
        let lifetime_seconds = u32::try_from(lifetime.as_secs()).unwrap_or(u32::MAX);
        let request = encode_mapping_request(opcode, internal_port, external_port, lifetime_seconds);
        let response = self.exchange(&request).await?;
        parse_mapping_response(&response, opcode)
    }

    /// 删除映射：以 lifetime 0 重发同一映射请求（RFC 6886 §3.3.3）。
    pub async fn delete_mapping(
        &self,
        protocol: MappingProtocol,
        internal_port: u16,
        external_port: u16,
    ) -> Result<(), PortMapError> {
        let opcode = protocol.natpmp_opcode();
        let request = encode_mapping_request(opcode, internal_port, external_port, 0);
        let response = self.exchange(&request).await?;
        parse_mapping_response(&response, opcode)?;
        Ok(())
    }

    /// 带指数退避的请求/响应交换。
    async fn exchange(&self, request: &[u8]) -> Result<Vec<u8>, PortMapError> {
        let mut delay = self.retry.base_delay;
        let mut last_error: Option<PortMapError> = None;
        let attempts = self.retry.max_attempts.max(1);
        for attempt in 0..attempts {
            match self.exchange_once(request).await {
                Ok(response) => return Ok(response),
                Err(error) => {
                    // 确定性错误（result code 非零、响应畸形）不重试；仅超时/I/O 重试。
                    let retryable = matches!(error, PortMapError::Timeout(_) | PortMapError::Io(_));
                    if !retryable {
                        return Err(error);
                    }
                    last_error = Some(error);
                    if attempt + 1 < attempts {
                        tokio::time::sleep(delay).await;
                        delay = delay.saturating_mul(2).min(NAT_PMP_MAX_BACKOFF);
                    }
                }
            }
        }
        Err(last_error
            .unwrap_or_else(|| PortMapError::Timeout("nat-pmp request failed".to_owned())))
    }

    /// 单次 UDP 交换：每次尝试使用新 socket，避免残留状态。
    async fn exchange_once(&self, request: &[u8]) -> Result<Vec<u8>, PortMapError> {
        let socket = UdpSocket::bind("0.0.0.0:0").await?;
        socket.connect(self.gateway).await?;
        socket.send(request).await?;
        let mut buffer = vec![0u8; 1500];
        let receive = tokio::time::timeout(self.retry.request_timeout, socket.recv(&mut buffer)).await;
        let received = match receive {
            Ok(Ok(n)) => n,
            Ok(Err(err)) => return Err(PortMapError::Io(err)),
            Err(_) => {
                return Err(PortMapError::Timeout(format!(
                    "nat-pmp response timeout after {:?}",
                    self.retry.request_timeout
                )));
            }
        };
        buffer.truncate(received);
        Ok(buffer)
    }
}

// ---------- SSDP 发现 ----------

/// 构造 SSDP M-SEARCH 报文（固定搜索 IGD v1，MX=2）。
pub fn build_ssdp_msearch() -> Vec<u8> {
    format!(
        "M-SEARCH * HTTP/1.1\r\n\
         HOST: {multicast}:{port}\r\n\
         MAN: \"ssdp:discover\"\r\n\
         MX: {mx}\r\n\
         ST: {st}\r\n\
         \r\n",
        multicast = SSDP_MULTICAST_ADDR,
        port = SSDP_PORT,
        mx = SSDP_MX,
        st = SSDP_ST,
    )
    .into_bytes()
}

/// 大小写不敏感地读取 HTTP 头字段值（值已 trim）。
fn header_value<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    let wanted = name.to_ascii_lowercase();
    for line in text.split('\n') {
        let line = line.trim_end_matches('\r');
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        if key.trim().to_ascii_lowercase() == wanted {
            return Some(value.trim());
        }
    }
    None
}

/// 解析 SSDP 响应，提取 `LOCATION` 头；畸形响应返回错误（不 panic）。
pub fn parse_ssdp_location(response: &[u8]) -> Result<String, PortMapError> {
    let text = String::from_utf8_lossy(response);
    let status_line = text.split('\n').next().unwrap_or("").trim_end_matches('\r');
    if !status_line.starts_with("HTTP/1.") {
        return Err(PortMapError::InvalidResponse(
            "SSDP response is not an HTTP status line".to_owned(),
        ));
    }
    let status_code = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse::<u16>().ok())
        .unwrap_or(0);
    if !(200..300).contains(&status_code) {
        return Err(PortMapError::InvalidResponse(format!(
            "SSDP response status code {status_code}"
        )));
    }
    let location = header_value(&text, "location").ok_or_else(|| {
        PortMapError::InvalidResponse("SSDP response missing LOCATION header".to_owned())
    })?;
    if location.is_empty() {
        return Err(PortMapError::InvalidResponse(
            "SSDP LOCATION header is empty".to_owned(),
        ));
    }
    Ok(location.to_owned())
}

// ---------- UPnP 设备描述解析与 URL 解析 ----------

/// 设备描述中的一个服务（serviceType + 绝对 controlURL）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpnpService {
    /// 服务类型 URN，例如 `urn:schemas-upnp-org:service:WANIPConnection:1`。
    pub service_type: String,
    /// 已解析为绝对 URL 的控制地址。
    pub control_url: String,
}

/// 发现到的 IGD 设备（选中的 WANIP/WANPPP 服务）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IgdDevice {
    /// 选中服务的 controlURL（绝对地址）。
    pub control_url: String,
    /// 选中服务的 serviceType URN。
    pub service_type: String,
    /// 设备描述 URL（LOCATION）。
    pub location: String,
}

/// 取 XML 限定名的本地名（去掉 `prefix:`）。
fn local_name_bytes<'a>(qname: &quick_xml::name::QName<'a>) -> &'a [u8] {
    let full = qname.into_inner();
    match full.iter().position(|byte| *byte == b':') {
        Some(index) => &full[index + 1..],
        None => full,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CaptureField {
    ServiceType,
    ControlUrl,
}

/// 解析设备描述 XML，收集所有 `<service>` 的 serviceType 与 controlURL。
///
/// `base_url` 为设备描述的 LOCATION，用于把相对 controlURL 解析为绝对地址。
/// 解析全程流式进行，畸形 XML 返回错误而不是 panic。
pub fn parse_device_description(
    xml: &str,
    base_url: &str,
) -> Result<Vec<UpnpService>, PortMapError> {
    let mut reader = Reader::from_str(xml);
    let mut buffer = Vec::new();
    let mut services = Vec::new();

    let mut in_service = false;
    let mut service_type = String::new();
    let mut control_url = String::new();
    let mut capture: Option<CaptureField> = None;
    let mut text_buffer = String::new();

    loop {
        let event = reader
            .read_event_into(&mut buffer)
            .map_err(|err| PortMapError::InvalidResponse(format!("device XML parse error: {err}")))?;
        match event {
            Event::Start(start) => {
                let name = local_name_bytes(&start.name());
                if name == b"service" {
                    in_service = true;
                    service_type.clear();
                    control_url.clear();
                    capture = None;
                } else if in_service && name == b"serviceType" {
                    capture = Some(CaptureField::ServiceType);
                    text_buffer.clear();
                } else if in_service && name == b"controlURL" {
                    capture = Some(CaptureField::ControlUrl);
                    text_buffer.clear();
                }
            }
            Event::Text(text) => {
                if capture.is_some() {
                    let value = text.unescape().map_err(|err| {
                        PortMapError::InvalidResponse(format!("device XML entity error: {err}"))
                    })?;
                    append_capped(&mut text_buffer, &value)?;
                }
            }
            Event::CData(text) => {
                if capture.is_some() {
                    let value = text.decode().map_err(|err| {
                        PortMapError::InvalidResponse(format!("device XML CDATA error: {err}"))
                    })?;
                    append_capped(&mut text_buffer, &value)?;
                }
            }
            Event::End(end) => {
                let name = local_name_bytes(&end.name());
                match name {
                    b"serviceType" if capture == Some(CaptureField::ServiceType) => {
                        service_type = text_buffer.trim().to_owned();
                        capture = None;
                    }
                    b"controlURL" if capture == Some(CaptureField::ControlUrl) => {
                        control_url = text_buffer.trim().to_owned();
                        capture = None;
                    }
                    b"service" if in_service => {
                        if !service_type.is_empty() && !control_url.is_empty() {
                            let resolved = resolve_url(base_url, &control_url)?;
                            services.push(UpnpService {
                                service_type: service_type.clone(),
                                control_url: resolved,
                            });
                        }
                        in_service = false;
                        service_type.clear();
                        control_url.clear();
                        capture = None;
                    }
                    _ => {}
                }
            }
            Event::Eof => break,
            _ => {}
        }
        buffer.clear();
    }
    Ok(services)
}

/// 向字段缓冲追加文本，超过上限返回错误。
fn append_capped(buffer: &mut String, value: &str) -> Result<(), PortMapError> {
    if buffer.len().saturating_add(value.len()) > MAX_XML_FIELD_BYTES {
        return Err(PortMapError::InvalidResponse(
            "XML field exceeds size limit".to_owned(),
        ));
    }
    buffer.push_str(value);
    Ok(())
}

/// 从服务列表中选择 IGD 连接服务：优先 WANIPConnection，其次 WANPPPConnection。
pub fn select_igd_service(services: &[UpnpService]) -> Option<&UpnpService> {
    services
        .iter()
        .find(|service| service.service_type.contains("WANIPConnection"))
        .or_else(|| {
            services
                .iter()
                .find(|service| service.service_type.contains("WANPPPConnection"))
        })
}

/// 把相对/绝对 controlURL 解析为绝对 URL（支持 `/path`、`path`、`//host`、`http(s)://`）。
pub fn resolve_url(base: &str, reference: &str) -> Result<String, PortMapError> {
    let reference = reference.trim();
    if reference.is_empty() {
        return Err(PortMapError::InvalidResponse(
            "empty control URL".to_owned(),
        ));
    }
    let lower = reference.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        let authority = reference
            .split_once("://")
            .map(|(_, rest)| rest)
            .unwrap_or("")
            .split('/')
            .next()
            .unwrap_or("");
        if authority.is_empty() {
            return Err(PortMapError::InvalidResponse(format!(
                "invalid absolute URL: {reference}"
            )));
        }
        return Ok(reference.to_owned());
    }

    let (scheme, rest) = base.split_once("://").ok_or_else(|| {
        PortMapError::InvalidResponse(format!("invalid base URL: {base}"))
    })?;
    let authority = rest.split('/').next().unwrap_or("");
    if authority.is_empty() {
        return Err(PortMapError::InvalidResponse(format!(
            "base URL missing authority: {base}"
        )));
    }

    // 协议相对 URL：//host/path?query —— 直接补 scheme 即可。
    if reference.starts_with("//") {
        return Ok(format!("{scheme}:{reference}"));
    }

    let (ref_path, ref_query) = match reference.split_once('?') {
        Some((path, query)) => (path, Some(query)),
        None => (reference, None),
    };

    let path = if ref_path.starts_with('/') {
        ref_path.to_owned()
    } else {
        let base_path = rest.find('/').map(|index| &rest[index..]).unwrap_or("/");
        let base_path = base_path.split('?').next().unwrap_or("/");
        let directory = base_path.rsplit_once('/').map(|(dir, _)| dir).unwrap_or("");
        if directory.is_empty() {
            format!("/{ref_path}")
        } else {
            format!("{directory}/{ref_path}")
        }
    };

    let mut resolved = normalize_path(&format!("{scheme}://{authority}{path}"));
    if let Some(query) = ref_query {
        resolved.push('?');
        resolved.push_str(query);
    }
    Ok(resolved)
}

/// 规范化 URL 路径中的 `.` / `..` 段（保留 scheme://authority 与 query 之外的部分）。
fn normalize_path(url: &str) -> String {
    let Some((prefix, rest)) = url.split_once("://") else {
        return url.to_owned();
    };
    let Some(slash) = rest.find('/') else {
        return url.to_owned();
    };
    let authority = &rest[..slash];
    let path_part = &rest[slash..];
    let mut stack: Vec<&str> = Vec::new();
    for segment in path_part.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                stack.pop();
            }
            other => stack.push(other),
        }
    }
    let normalized = if stack.is_empty() {
        "/".to_owned()
    } else {
        format!("/{}", stack.join("/"))
    };
    format!("{prefix}://{authority}{normalized}")
}

// ---------- SOAP 构造与解析 ----------

/// XML 文本转义（用于不可信的描述字段）。
pub fn xml_escape(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    for character in input.chars() {
        match character {
            '&' => output.push_str("&amp;"),
            '<' => output.push_str("&lt;"),
            '>' => output.push_str("&gt;"),
            '"' => output.push_str("&quot;"),
            '\'' => output.push_str("&apos;"),
            other => output.push(other),
        }
    }
    output
}

/// 构造 AddPortMapping SOAP 请求体。
#[allow(clippy::too_many_arguments)]
pub fn build_add_port_mapping_body(
    service_type: &str,
    protocol: MappingProtocol,
    internal_port: u16,
    external_port: u16,
    internal_client: Option<IpAddr>,
    lease_seconds: u32,
    description: &str,
) -> String {
    let client = internal_client
        .map(|ip| ip.to_string())
        .unwrap_or_default();
    let service = xml_escape(service_type);
    let description = xml_escape(description);
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/" s:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/">
  <s:Body>
    <u:AddPortMapping xmlns:u="{service}">
      <NewRemoteHost></NewRemoteHost>
      <NewExternalPort>{external_port}</NewExternalPort>
      <NewProtocol>{protocol}</NewProtocol>
      <NewInternalPort>{internal_port}</NewInternalPort>
      <NewInternalClient>{client}</NewInternalClient>
      <NewEnabled>1</NewEnabled>
      <NewPortMappingDescription>{description}</NewPortMappingDescription>
      <NewLeaseDuration>{lease_seconds}</NewLeaseDuration>
    </u:AddPortMapping>
  </s:Body>
</s:Envelope>"#,
        protocol = protocol.as_str(),
    )
}

/// 构造 DeletePortMapping SOAP 请求体。
pub fn build_delete_port_mapping_body(
    service_type: &str,
    protocol: MappingProtocol,
    external_port: u16,
) -> String {
    let service = xml_escape(service_type);
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/" s:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/">
  <s:Body>
    <u:DeletePortMapping xmlns:u="{service}">
      <NewRemoteHost></NewRemoteHost>
      <NewExternalPort>{external_port}</NewExternalPort>
      <NewProtocol>{protocol}</NewProtocol>
    </u:DeletePortMapping>
  </s:Body>
</s:Envelope>"#,
        protocol = protocol.as_str(),
    )
}

/// 构造 GetExternalIPAddress SOAP 请求体。
pub fn build_get_external_ip_body(service_type: &str) -> String {
    let service = xml_escape(service_type);
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/" s:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/">
  <s:Body>
    <u:GetExternalIPAddress xmlns:u="{service}"></u:GetExternalIPAddress>
  </s:Body>
</s:Envelope>"#
    )
}

/// SOAP 响应解析结果。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SoapResponse {
    /// SOAP faultcode（存在 fault 时）。
    pub fault_code: Option<String>,
    /// SOAP faultstring（存在 fault 时）。
    pub fault_string: Option<String>,
    /// GetExternalIPAddress 返回的外部 IP 字符串。
    pub external_ip: Option<String>,
}

/// 解析 SOAP 响应：提取 faultcode/faultstring 与 NewExternalIPAddress。
pub fn parse_soap_response(body: &[u8]) -> Result<SoapResponse, PortMapError> {
    let text = String::from_utf8_lossy(body);
    let mut reader = Reader::from_str(&text);
    let mut buffer = Vec::new();
    let mut result = SoapResponse::default();
    let mut capture: Option<&'static str> = None;
    let mut value = String::new();

    loop {
        let event = reader
            .read_event_into(&mut buffer)
            .map_err(|err| PortMapError::InvalidResponse(format!("SOAP XML parse error: {err}")))?;
        match event {
            Event::Start(start) => {
                let name = local_name_bytes(&start.name());
                capture = match name {
                    b"faultcode" => Some("faultcode"),
                    b"faultstring" => Some("faultstring"),
                    b"NewExternalIPAddress" => Some("external_ip"),
                    _ => None,
                };
                if capture.is_some() {
                    value.clear();
                }
            }
            Event::Text(text_event) => {
                if capture.is_some() {
                    let piece = text_event.unescape().map_err(|err| {
                        PortMapError::InvalidResponse(format!("SOAP entity error: {err}"))
                    })?;
                    append_capped(&mut value, &piece)?;
                }
            }
            Event::CData(text_event) => {
                if capture.is_some() {
                    let piece = text_event.decode().map_err(|err| {
                        PortMapError::InvalidResponse(format!("SOAP CDATA error: {err}"))
                    })?;
                    append_capped(&mut value, &piece)?;
                }
            }
            Event::End(end) => {
                let name = local_name_bytes(&end.name());
                if let Some(field) = capture {
                    let matches_field = matches!(
                        name,
                        b"faultcode" | b"faultstring" | b"NewExternalIPAddress"
                    );
                    if matches_field {
                        let trimmed = value.trim().to_owned();
                        match field {
                            "faultcode" => result.fault_code = Some(trimmed),
                            "faultstring" => result.fault_string = Some(trimmed),
                            _ => result.external_ip = Some(trimmed),
                        }
                        capture = None;
                    }
                }
            }
            Event::Eof => break,
            _ => {}
        }
        buffer.clear();
    }
    Ok(result)
}

// ---------- UPnP 客户端 ----------

/// UPnP IGD 客户端：SSDP 发现、设备描述获取、SOAP 调用。
#[derive(Debug, Clone)]
pub struct UpnpClient {
    http: HttpClient,
    discovery_timeout: Duration,
}

impl UpnpClient {
    /// 以生产默认超时创建客户端（强制 `no_proxy`，避免本机代理拦截路由器流量）。
    pub fn new() -> Result<Self, PortMapError> {
        Self::with_timeouts(SSDP_DISCOVERY_TIMEOUT, UPNP_HTTP_TIMEOUT)
    }

    /// 注入超时（测试用快速超时）。
    pub fn with_timeouts(
        discovery_timeout: Duration,
        http_timeout: Duration,
    ) -> Result<Self, PortMapError> {
        let http = HttpClient::builder()
            .no_proxy()
            .timeout(http_timeout)
            .build()
            .map_err(|err| PortMapError::Upnp(format!("build HTTP client: {err}")))?;
        Ok(Self {
            http,
            discovery_timeout,
        })
    }

    /// 向 `target` 发送 M-SEARCH 并收集 LOCATION（生产 target 为组播地址，测试为回环假服务器）。
    pub async fn discover_locations(
        &self,
        target: SocketAddr,
    ) -> Result<Vec<String>, PortMapError> {
        let socket = UdpSocket::bind("0.0.0.0:0")
            .await
            .map_err(|err| PortMapError::Upnp(format!("bind SSDP socket: {err}")))?;
        socket
            .send_to(&build_ssdp_msearch(), target)
            .await
            .map_err(|err| PortMapError::Upnp(format!("send M-SEARCH: {err}")))?;

        let mut locations = Vec::new();
        let mut buffer = vec![0u8; 4096];
        let deadline = tokio::time::Instant::now() + self.discovery_timeout;
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                break;
            }
            let receive = tokio::time::timeout(remaining, socket.recv_from(&mut buffer)).await;
            let (received, _peer) = match receive {
                Ok(Ok(value)) => value,
                Ok(Err(err)) => return Err(PortMapError::Io(err)),
                Err(_) => break,
            };
            if let Ok(location) = parse_ssdp_location(&buffer[..received]) {
                if !locations.contains(&location) {
                    locations.push(location);
                }
            }
            if locations.len() >= SSDP_MAX_RESPONSES {
                break;
            }
        }
        if locations.is_empty() {
            return Err(PortMapError::Upnp("no SSDP response received".to_owned()));
        }
        Ok(locations)
    }

    /// 发现并选中一个可用 IGD（SSDP → 逐个 GET 描述 → 选择 WANIP/WANPPP 服务）。
    pub async fn discover_igd(&self, target: SocketAddr) -> Result<IgdDevice, PortMapError> {
        let locations = self.discover_locations(target).await?;
        let mut last_error: Option<PortMapError> = None;
        for location in &locations {
            match self.fetch_device_description(location).await {
                Ok(services) => {
                    if let Some(service) = select_igd_service(&services) {
                        return Ok(IgdDevice {
                            control_url: service.control_url.clone(),
                            service_type: service.service_type.clone(),
                            location: location.clone(),
                        });
                    }
                    last_error = Some(PortMapError::Upnp(
                        "device description contains no WANIPConnection/WANPPPConnection service"
                            .to_owned(),
                    ));
                }
                Err(err) => last_error = Some(err),
            }
        }
        Err(last_error.unwrap_or_else(|| {
            PortMapError::Upnp("no usable IGD device found".to_owned())
        }))
    }

    /// GET 设备描述并解析服务列表（响应体上限 1 MiB）。
    pub async fn fetch_device_description(
        &self,
        location: &str,
    ) -> Result<Vec<UpnpService>, PortMapError> {
        let response = self
            .http
            .get(location)
            .send()
            .await
            .map_err(|err| PortMapError::Upnp(format!("GET device description {location}: {err}")))?;
        if !response.status().is_success() {
            return Err(PortMapError::Upnp(format!(
                "GET device description {location} returned HTTP {}",
                response.status().as_u16()
            )));
        }
        let body = self.read_capped(response, UPNP_MAX_DESC_BYTES).await?;
        let xml = String::from_utf8(body)
            .map_err(|err| PortMapError::InvalidResponse(format!("description is not UTF-8: {err}")))?;
        parse_device_description(&xml, location)
    }

    /// AddPortMapping。
    pub async fn add_port_mapping(
        &self,
        control_url: &str,
        service_type: &str,
        protocol: MappingProtocol,
        internal_port: u16,
        external_port: u16,
        internal_client: Option<IpAddr>,
        lease_seconds: u32,
        description: &str,
    ) -> Result<(), PortMapError> {
        let body = build_add_port_mapping_body(
            service_type,
            protocol,
            internal_port,
            external_port,
            internal_client,
            lease_seconds,
            description,
        );
        self.soap_call(control_url, service_type, "AddPortMapping", &body)
            .await?;
        Ok(())
    }

    /// GetExternalIPAddress；响应缺少地址时返回 `Ok(None)`。
    pub async fn get_external_ip(
        &self,
        control_url: &str,
        service_type: &str,
    ) -> Result<Option<IpAddr>, PortMapError> {
        let body = build_get_external_ip_body(service_type);
        let bytes = self
            .soap_call(control_url, service_type, "GetExternalIPAddress", &body)
            .await?;
        let parsed = parse_soap_response(&bytes)?;
        match parsed.external_ip {
            Some(text) if !text.is_empty() => text
                .parse::<IpAddr>()
                .map(Some)
                .map_err(|err| {
                    PortMapError::InvalidResponse(format!("invalid external IP {text:?}: {err}"))
                }),
            _ => Ok(None),
        }
    }

    /// DeletePortMapping。
    pub async fn delete_port_mapping(
        &self,
        control_url: &str,
        service_type: &str,
        protocol: MappingProtocol,
        external_port: u16,
    ) -> Result<(), PortMapError> {
        let body = build_delete_port_mapping_body(service_type, protocol, external_port);
        self.soap_call(control_url, service_type, "DeletePortMapping", &body)
            .await?;
        Ok(())
    }

    /// 发送 SOAP POST 并校验 HTTP 状态与 SOAP fault，返回响应体。
    async fn soap_call(
        &self,
        control_url: &str,
        service_type: &str,
        action: &str,
        body: &str,
    ) -> Result<Vec<u8>, PortMapError> {
        let soap_action = format!("\"{service_type}#{action}\"");
        let response = self
            .http
            .post(control_url)
            .header("Content-Type", "text/xml; charset=\"utf-8\"")
            .header("SOAPAction", soap_action)
            .body(body.to_owned())
            .send()
            .await
            .map_err(|err| PortMapError::Upnp(format!("SOAP {action} request failed: {err}")))?;
        let status = response.status();
        let bytes = self.read_capped(response, UPNP_MAX_SOAP_BYTES).await?;
        let parsed = parse_soap_response(&bytes)?;
        if let Some(code) = parsed.fault_code {
            let message = parsed.fault_string.unwrap_or_default();
            return Err(PortMapError::Upnp(format!(
                "SOAP fault {code}: {message}"
            )));
        }
        if !status.is_success() {
            let text = String::from_utf8_lossy(&bytes);
            return Err(PortMapError::Upnp(format!(
                "SOAP {action} returned HTTP {}: {}",
                status.as_u16(),
                text.trim()
            )));
        }
        Ok(bytes)
    }

    /// 读取响应体并强制大小上限（先看 Content-Length，再逐块累计）。
    async fn read_capped(
        &self,
        response: reqwest::Response,
        max_bytes: usize,
    ) -> Result<Vec<u8>, PortMapError> {
        if let Some(length) = response.content_length() {
            if length > max_bytes as u64 {
                return Err(PortMapError::InvalidResponse(format!(
                    "response Content-Length {length} exceeds {max_bytes} bytes"
                )));
            }
        }
        let mut response = response;
        let mut body = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|err| PortMapError::Upnp(format!("read response body: {err}")))?
        {
            if body.len().saturating_add(chunk.len()) > max_bytes {
                return Err(PortMapError::InvalidResponse(format!(
                    "response body exceeds {max_bytes} bytes"
                )));
            }
            body.extend_from_slice(&chunk);
        }
        Ok(body)
    }
}

/// 从 controlURL 解析 host:port，用于探测本机到 IGD 的源 IP（NewInternalClient）。
async fn source_ip_for_url(url: &str) -> Option<IpAddr> {
    let (host, port) = parse_host_port(url)?;
    let mut addresses = tokio::net::lookup_host((host.as_str(), port)).await.ok()?;
    let address = addresses.next()?;
    let socket = UdpSocket::bind("0.0.0.0:0").await.ok()?;
    socket.connect(address).await.ok()?;
    socket.local_addr().ok().map(|local| local.ip())
}

/// 从 URL 中提取 `(host, port)`；缺省端口按 scheme 推断（http=80，https=443）。
fn parse_host_port(url: &str) -> Option<(String, u16)> {
    let (scheme, rest) = url.split_once("://")?;
    let authority = rest.split('/').next()?.split('?').next()?;
    let authority = authority.rsplit('@').next().unwrap_or(authority);
    if let Some((host, port_text)) = authority.rsplit_once(':') {
        if let Some(host) = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
            let port = port_text.parse().ok()?;
            return Some((host.to_owned(), port));
        }
        let port = port_text.parse().ok()?;
        Some((host.to_owned(), port))
    } else {
        let port = if scheme.eq_ignore_ascii_case("https") {
            443
        } else {
            80
        };
        Some((authority.to_owned(), port))
    }
}

// ---------- 生命周期：PortMapper / PortMapping ----------

/// 映射句柄后端（保存续约/删除所需的全部信息）。
#[derive(Debug, Clone)]
enum MappingBackend {
    NatPmp {
        gateway: SocketAddr,
        protocol: MappingProtocol,
    },
    Upnp {
        client: UpnpClient,
        control_url: String,
        service_type: String,
        protocol: MappingProtocol,
        internal_client: Option<IpAddr>,
    },
}

/// 一次已建立的端口映射句柄；Session 持有它用于续约与删除。
#[derive(Debug, Clone)]
pub struct PortMapping {
    result: MappingResult,
    backend: MappingBackend,
}

impl PortMapping {
    /// 映射结果快照。
    pub fn result(&self) -> &MappingResult {
        &self.result
    }

    /// 协议名（`"TCP"` / `"UDP"`）。
    pub fn protocol(&self) -> &'static str {
        self.result.protocol
    }

    /// 内网端口。
    pub fn internal_port(&self) -> u16 {
        self.result.internal_port
    }

    /// 外部端口。
    pub fn external_port(&self) -> u16 {
        self.result.external_port
    }

    /// 外部 IP（可能为 `None`）。
    pub fn external_ip(&self) -> Option<IpAddr> {
        self.result.external_ip
    }

    /// 租约时长。
    pub fn lease(&self) -> Duration {
        self.result.lease
    }

    /// 续约：NAT-PMP 重发同参数映射请求；UPnP 重新 AddPortMapping。
    pub async fn renew(&self) -> Result<MappingResult, PortMapError> {
        match &self.backend {
            MappingBackend::NatPmp { gateway, protocol } => {
                let client = NatPmpClient::new(*gateway);
                let response = client
                    .add_mapping(
                        *protocol,
                        self.result.internal_port,
                        self.result.external_port,
                        self.result.lease,
                    )
                    .await?;
                Ok(MappingResult {
                    protocol: self.result.protocol,
                    internal_port: self.result.internal_port,
                    external_port: response.external_port,
                    external_ip: self.result.external_ip,
                    lease: Duration::from_secs(u64::from(response.lifetime.max(1))),
                })
            }
            MappingBackend::Upnp {
                client,
                control_url,
                service_type,
                protocol,
                internal_client,
            } => {
                client
                    .add_port_mapping(
                        control_url,
                        service_type,
                        *protocol,
                        self.result.internal_port,
                        self.result.external_port,
                        *internal_client,
                        UPNP_LEASE_SECONDS,
                        UPNP_DESCRIPTION,
                    )
                    .await?;
                Ok(MappingResult {
                    protocol: self.result.protocol,
                    internal_port: self.result.internal_port,
                    external_port: self.result.external_port,
                    external_ip: self.result.external_ip,
                    lease: Duration::from_secs(u64::from(UPNP_LEASE_SECONDS)),
                })
            }
        }
    }

    /// 删除映射：NAT-PMP 以 lifetime 0 删除；UPnP 发送 DeletePortMapping。
    pub async fn remove(&self) -> Result<(), PortMapError> {
        match &self.backend {
            MappingBackend::NatPmp { gateway, protocol } => {
                NatPmpClient::new(*gateway)
                    .delete_mapping(
                        *protocol,
                        self.result.internal_port,
                        self.result.external_port,
                    )
                    .await
            }
            MappingBackend::Upnp {
                client,
                control_url,
                service_type,
                protocol,
                ..
            } => {
                client
                    .delete_port_mapping(
                        control_url,
                        service_type,
                        *protocol,
                        self.result.external_port,
                    )
                    .await
            }
        }
    }
}

/// 端口映射管理器：按 [`PortMappingMode`] 发现网关/IGD 并创建映射。
///
/// 线程安全（内部仅用 `Mutex` 缓存发现结果与诊断信息），可由 Session 持有。
#[derive(Debug)]
pub struct PortMapper {
    mode: PortMappingMode,
    retry: RetryConfig,
    upnp: Option<UpnpClient>,
    upnp_init_error: Option<String>,
    /// 测试注入：覆盖默认网关（生产为 `None`，走系统发现）。
    natpmp_gateway_override: Option<SocketAddr>,
    /// 测试注入：覆盖 SSDP 目标（生产为组播地址）。
    upnp_target_override: Option<SocketAddr>,
    igd: Mutex<Option<IgdDevice>>,
    diagnostics: Mutex<Vec<String>>,
}

impl PortMapper {
    /// 按模式创建管理器；UPnP 客户端构建失败时记录诊断并在调用时返回错误。
    pub fn new(mode: PortMappingMode) -> Self {
        let (upnp, upnp_init_error) = if mode.enables_upnp() {
            match UpnpClient::new() {
                Ok(client) => (Some(client), None),
                Err(err) => (None, Some(err.to_string())),
            }
        } else {
            (None, None)
        };
        let mut diagnostics = Vec::new();
        if let Some(error) = &upnp_init_error {
            diagnostics.push(format!("UPnP client unavailable: {error}"));
        }
        Self {
            mode,
            retry: RetryConfig::default(),
            upnp,
            upnp_init_error,
            natpmp_gateway_override: None,
            upnp_target_override: None,
            igd: Mutex::new(None),
            diagnostics: Mutex::new(diagnostics),
        }
    }

    /// 当前模式。
    pub fn mode(&self) -> PortMappingMode {
        self.mode
    }

    /// 是否启用了任一后端（`Disabled` 时为 `false`）。
    pub fn is_enabled(&self) -> bool {
        self.mode != PortMappingMode::Disabled
    }

    /// 最近一次发现/跳过原因（供 Session 写入日志或状态栏）。
    pub fn diagnostics(&self) -> Vec<String> {
        self.diagnostics
            .lock()
            .map(|diagnostics| diagnostics.clone())
            .unwrap_or_default()
    }

    fn record(&self, message: String) {
        if let Ok(mut diagnostics) = self.diagnostics.lock() {
            if !diagnostics.contains(&message) {
                diagnostics.push(message);
            }
        }
    }

    /// 为指定协议与内网端口建立映射。
    ///
    /// 每个启用的后端返回一个独立结果：单后端模式长度为 1；`Both` 模式长度为 2
    /// （成功的后端产生 [`PortMapping`]，失败的后端产生 [`PortMapError`] 并记录诊断）。
    /// `Disabled` 模式返回空向量。
    pub async fn map_port(
        &self,
        protocol: MappingProtocol,
        internal_port: u16,
    ) -> Vec<Result<PortMapping, PortMapError>> {
        let mut results = Vec::new();
        if self.mode.enables_natpmp() {
            match self.map_natpmp(protocol, internal_port).await {
                Ok(mapping) => results.push(Ok(mapping)),
                Err(error) => {
                    self.record(format!(
                        "NAT-PMP {} port {internal_port} failed: {error}",
                        protocol.as_str()
                    ));
                    results.push(Err(error));
                }
            }
        }
        if self.mode.enables_upnp() {
            match self.map_upnp(protocol, internal_port).await {
                Ok(mapping) => results.push(Ok(mapping)),
                Err(error) => {
                    self.record(format!(
                        "UPnP {} port {internal_port} failed: {error}",
                        protocol.as_str()
                    ));
                    results.push(Err(error));
                }
            }
        }
        results
    }

    /// 关闭时 best-effort 删除全部映射，返回每个删除错误（不中断其余删除）。
    pub async fn shutdown(&self, mappings: &[PortMapping]) -> Vec<PortMapError> {
        let mut errors = Vec::new();
        for mapping in mappings {
            if let Err(error) = mapping.remove().await {
                errors.push(error);
            }
        }
        errors
    }

    async fn map_natpmp(
        &self,
        protocol: MappingProtocol,
        internal_port: u16,
    ) -> Result<PortMapping, PortMapError> {
        let gateway = match self.natpmp_gateway_override {
            Some(address) => address,
            None => {
                let ip = discover_default_gateway().map_err(PortMapError::GatewayUnavailable)?;
                SocketAddr::new(IpAddr::V4(ip), NAT_PMP_PORT)
            }
        };
        let client = NatPmpClient::with_retry(gateway, self.retry.clone());
        // 外部地址查询失败不致命：映射本身仍可建立，external_ip 留空。
        let external_ip = client.external_address().await.ok();
        let response = client
            .add_mapping(protocol, internal_port, internal_port, NAT_PMP_LIFETIME)
            .await?;
        let result = MappingResult {
            protocol: protocol.as_str(),
            internal_port,
            external_port: response.external_port,
            external_ip: external_ip.map(IpAddr::V4),
            lease: Duration::from_secs(u64::from(response.lifetime.max(1))),
        };
        Ok(PortMapping {
            result,
            backend: MappingBackend::NatPmp { gateway, protocol },
        })
    }

    async fn map_upnp(
        &self,
        protocol: MappingProtocol,
        internal_port: u16,
    ) -> Result<PortMapping, PortMapError> {
        let client = self.upnp.clone().ok_or_else(|| {
            PortMapError::Upnp(
                self.upnp_init_error
                    .clone()
                    .unwrap_or_else(|| "UPnP client unavailable".to_owned()),
            )
        })?;
        let target = self
            .upnp_target_override
            .unwrap_or_else(|| SocketAddr::new(IpAddr::V4(SSDP_MULTICAST_ADDR), SSDP_PORT));
        let device = self.discover_igd_cached(&client, target).await?;
        let external_ip = client
            .get_external_ip(&device.control_url, &device.service_type)
            .await
            .ok()
            .flatten();
        let internal_client = source_ip_for_url(&device.control_url).await;
        client
            .add_port_mapping(
                &device.control_url,
                &device.service_type,
                protocol,
                internal_port,
                internal_port,
                internal_client,
                UPNP_LEASE_SECONDS,
                UPNP_DESCRIPTION,
            )
            .await?;
        let result = MappingResult {
            protocol: protocol.as_str(),
            internal_port,
            external_port: internal_port,
            external_ip,
            lease: Duration::from_secs(u64::from(UPNP_LEASE_SECONDS)),
        };
        Ok(PortMapping {
            result,
            backend: MappingBackend::Upnp {
                client,
                control_url: device.control_url.clone(),
                service_type: device.service_type.clone(),
                protocol,
                internal_client,
            },
        })
    }

    async fn discover_igd_cached(
        &self,
        client: &UpnpClient,
        target: SocketAddr,
    ) -> Result<IgdDevice, PortMapError> {
        if let Ok(cache) = self.igd.lock() {
            if let Some(device) = cache.clone() {
                return Ok(device);
            }
        }
        let device = client.discover_igd(target).await?;
        if let Ok(mut cache) = self.igd.lock() {
            *cache = Some(device.clone());
        }
        Ok(device)
    }
}

// ---------- 测试 ----------

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicU16, AtomicU32, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    use proptest::prelude::*;
    use tokio::net::{TcpListener, TcpStream, UdpSocket};
    use tokio::task::JoinHandle;

    const TEST_TIMEOUT: Duration = Duration::from_secs(15);

    fn fast_retry() -> RetryConfig {
        RetryConfig {
            base_delay: Duration::from_millis(1),
            max_attempts: 5,
            request_timeout: Duration::from_millis(200),
        }
    }

    async fn bounded<F, T>(future: F) -> T
    where
        F: std::future::Future<Output = T>,
    {
        tokio::time::timeout(TEST_TIMEOUT, future)
            .await
            .expect("test exceeded 15s bounded timeout")
    }

    // ----- NAT-PMP 编解码 -----

    #[test]
    fn natpmp_mapping_request_encoding_matches_rfc6886() {
        // 6881 = 0x1AE1，7200 = 0x1C20。
        let request = encode_mapping_request(NAT_PMP_OP_MAP_UDP, 6881, 6881, 7200);
        assert_eq!(
            request,
            [
                0x00, 0x02, 0x00, 0x00, 0x1A, 0xE1, 0x1A, 0xE1, 0x00, 0x00, 0x1C, 0x20
            ]
        );
        let tcp = encode_mapping_request(NAT_PMP_OP_MAP_TCP, 6881, 0, 0);
        assert_eq!(tcp[1], 3);
        assert_eq!(tcp[6..8], [0x00, 0x00]);
        assert_eq!(tcp[8..12], [0x00, 0x00, 0x00, 0x00]);
        assert_eq!(encode_external_address_request(), [0x00, 0x01]);
    }

    #[test]
    fn natpmp_external_address_response_parses() {
        let mut response = [0u8; 12];
        response[0] = 0;
        response[1] = NAT_PMP_OP_EXTERNAL_ADDRESS | NAT_PMP_RESPONSE_FLAG;
        response[2..4].copy_from_slice(&0u16.to_be_bytes());
        response[4..8].copy_from_slice(&1u32.to_be_bytes());
        response[8..12].copy_from_slice(&[203, 0, 113, 7]);
        let ip = parse_external_address_response(&response).expect("valid response");
        assert_eq!(ip, Ipv4Addr::new(203, 0, 113, 7));
    }

    #[test]
    fn natpmp_mapping_response_parses_fields() {
        let mut response = [0u8; 16];
        response[0] = 0;
        response[1] = NAT_PMP_OP_MAP_UDP | NAT_PMP_RESPONSE_FLAG;
        response[2..4].copy_from_slice(&0u16.to_be_bytes());
        response[4..8].copy_from_slice(&1u32.to_be_bytes());
        response[8..10].copy_from_slice(&6881u16.to_be_bytes());
        response[10..12].copy_from_slice(&6881u16.to_be_bytes());
        response[12..16].copy_from_slice(&7200u32.to_be_bytes());
        let parsed = parse_mapping_response(&response, NAT_PMP_OP_MAP_UDP).expect("valid");
        assert_eq!(parsed.internal_port, 6881);
        assert_eq!(parsed.external_port, 6881);
        assert_eq!(parsed.lifetime, 7200);
    }

    #[test]
    fn natpmp_rejects_truncated_and_bad_header() {
        assert!(parse_mapping_response(&[0u8; 15], NAT_PMP_OP_MAP_UDP).is_err());
        assert!(parse_external_address_response(&[0u8; 11]).is_err());

        let mut bad_version = [0u8; 16];
        bad_version[0] = 1;
        bad_version[1] = 0x82;
        assert!(parse_mapping_response(&bad_version, 2).is_err());

        let mut bad_opcode = [0u8; 16];
        bad_opcode[0] = 0;
        bad_opcode[1] = 0x83;
        assert!(parse_mapping_response(&bad_opcode, 2).is_err());

        let mut error_code = [0u8; 16];
        error_code[0] = 0;
        error_code[1] = 0x82;
        error_code[2..4].copy_from_slice(&4u16.to_be_bytes());
        let err = parse_mapping_response(&error_code, 2).expect_err("result code 4");
        assert!(matches!(err, PortMapError::NatPmpResult { code: 4, .. }));
        assert_eq!(natpmp_result_message(4), "no resources");
    }

    #[test]
    fn proc_route_parser_decodes_little_endian_gateway() {
        let sample = "\
Iface\tDestination\tGateway\tFlags\tRefCnt\tUse\tMetric\tMask\tMTU\tWindow\tIRTT
eth0\t00000000\t0101A8C0\t0003\t0\t0\t100\t00000000\t1500\t0\t0
eth0\t0001A8C0\t00000000\t0001\t0\t0\t100\t00FFFFFF\t1500\t0\t0
";
        assert_eq!(
            parse_proc_route(sample),
            Some(Ipv4Addr::new(192, 168, 1, 1))
        );

        // 多默认路由时取 metric 最小者。
        let multi = "\
Iface\tDestination\tGateway\tFlags\tRefCnt\tUse\tMetric\tMask\tMTU\tWindow\tIRTT
eth0\t00000000\t0101A8C0\t0003\t0\t0\t100\t00000000\t1500\t0\t0
eth1\t00000000\t0201A8C0\t0003\t0\t0\t50\t00000000\t1500\t0\t0
";
        assert_eq!(
            parse_proc_route(multi),
            Some(Ipv4Addr::new(192, 168, 1, 2))
        );

        // 畸形行被跳过；无默认路由返回 None。
        assert_eq!(parse_proc_route("garbage line\n"), None);
        assert_eq!(parse_proc_route(""), None);
    }

    // ----- SSDP -----

    #[test]
    fn ssdp_msearch_contains_required_fields() {
        let text = String::from_utf8(build_ssdp_msearch()).expect("utf8");
        assert!(text.starts_with("M-SEARCH * HTTP/1.1\r\n"));
        assert!(text.contains("HOST: 239.255.255.250:1900\r\n"));
        assert!(text.contains("MAN: \"ssdp:discover\"\r\n"));
        assert!(text.contains("MX: 2\r\n"));
        assert!(text.contains("ST: urn:schemas-upnp-org:device:InternetGatewayDevice:1\r\n"));
    }

    #[test]
    fn ssdp_response_parses_location_case_insensitive() {
        let response = "\
HTTP/1.1 200 OK\r\n\
CACHE-CONTROL: max-age=1800\r\n\
LOCATION: http://192.168.1.1:49152/rootDesc.xml\r\n\
ST: urn:schemas-upnp-org:device:InternetGatewayDevice:1\r\n\
\r\n";
        assert_eq!(
            parse_ssdp_location(response.as_bytes()).expect("location"),
            "http://192.168.1.1:49152/rootDesc.xml"
        );

        // 小写 location 与 LF 行尾也应兼容。
        let lower = "HTTP/1.1 200 OK\nlocation: http://10.0.0.1/desc.xml\n\n";
        assert_eq!(
            parse_ssdp_location(lower.as_bytes()).expect("lowercase"),
            "http://10.0.0.1/desc.xml"
        );
    }

    #[test]
    fn ssdp_response_rejects_malformed() {
        assert!(parse_ssdp_location(b"not an http response").is_err());
        assert!(parse_ssdp_location(b"HTTP/1.1 404 Not Found\r\n\r\n").is_err());
        assert!(parse_ssdp_location(b"HTTP/1.1 200 OK\r\nST: x\r\n\r\n").is_err());
        assert!(parse_ssdp_location(b"HTTP/1.1 200 OK\r\nLOCATION:   \r\n\r\n").is_err());
    }

    // ----- 设备描述与 URL 解析 -----

    const FAKE_DEVICE_XML: &str = "\
<?xml version=\"1.0\"?>
<root xmlns=\"urn:schemas-upnp-org:device-1-0\">
  <specVersion><major>1</major><minor>0</minor></specVersion>
  <device>
    <deviceType>urn:schemas-upnp-org:device:InternetGatewayDevice:1</deviceType>
    <friendlyName>Fake IGD</friendlyName>
    <serviceList>
      <service>
        <serviceType>urn:schemas-upnp-org:service:WANIPConnection:1</serviceType>
        <serviceId>urn:upnp-org:serviceId:WANIPConn1</serviceId>
        <controlURL>/ctl/IPConn</controlURL>
        <eventSubURL>/evt/IPConn</eventSubURL>
        <SCPDURL>/scpd/IPConn.xml</SCPDURL>
      </service>
      <service>
        <serviceType>urn:schemas-upnp-org:service:WANPPPConnection:1</serviceType>
        <serviceId>urn:upnp-org:serviceId:WANPPPConn1</serviceId>
        <controlURL>ctl/PPPConn</controlURL>
      </service>
    </serviceList>
  </device>
</root>";

    #[test]
    fn device_description_locates_services_and_resolves_urls() {
        let services = parse_device_description(
            FAKE_DEVICE_XML,
            "http://192.168.1.1:49152/rootDesc.xml",
        )
        .expect("parse device");
        assert_eq!(services.len(), 2);
        let selected = select_igd_service(&services).expect("WANIP service");
        assert_eq!(
            selected.service_type,
            "urn:schemas-upnp-org:service:WANIPConnection:1"
        );
        assert_eq!(
            selected.control_url,
            "http://192.168.1.1:49152/ctl/IPConn"
        );
        let ppp = services
            .iter()
            .find(|service| service.service_type.contains("WANPPPConnection"))
            .expect("ppp service");
        assert_eq!(
            ppp.control_url,
            "http://192.168.1.1:49152/ctl/PPPConn"
        );
    }

    #[test]
    fn url_resolution_handles_absolute_relative_and_dot_segments() {
        let base = "http://192.168.1.1:49152/rootDesc.xml";
        assert_eq!(
            resolve_url(base, "/ctl/IPConn").expect("abs path"),
            "http://192.168.1.1:49152/ctl/IPConn"
        );
        assert_eq!(
            resolve_url(base, "ctl/IPConn").expect("rel path"),
            "http://192.168.1.1:49152/ctl/IPConn"
        );
        assert_eq!(
            resolve_url(base, "../ctl/IPConn").expect("dotdot"),
            "http://192.168.1.1:49152/ctl/IPConn"
        );
        assert_eq!(
            resolve_url(base, "http://other.example:9/ctl").expect("absolute"),
            "http://other.example:9/ctl"
        );
        assert_eq!(
            resolve_url(base, "//other.example/x").expect("protocol relative"),
            "http://other.example/x"
        );
        assert!(resolve_url(base, "  ").is_err());
        assert!(resolve_url("not-a-url", "/ctl").is_err());
    }

    #[test]
    fn device_description_malformed_xml_returns_error_not_panic() {
        // 标签不匹配：quick-xml 默认 check_end_names=true，返回 MismatchedEndTag。
        assert!(parse_device_description("<root><a></root>", "http://127.0.0.1/").is_err());
        // 捕获字段内的未定义实体：unescape 阶段报错（非捕获字段中的实体不会被解析）。
        assert!(parse_device_description(
            "<root><service><serviceType>&bad;</serviceType></service></root>",
            "http://127.0.0.1/"
        )
        .is_err());
        // 非法标记语法（结尾残留未闭合的 `<`，quick-xml 报 syntax error）。
        assert!(parse_device_description("<root><a></a><", "http://127.0.0.1/").is_err());
        // 无服务的合法 XML 返回空列表而不是错误。
        let services = parse_device_description(
            "<root xmlns=\"urn:schemas-upnp-org:device-1-0\"><device/></root>",
            "http://127.0.0.1/",
        )
        .expect("empty services");
        assert!(services.is_empty());
    }

    proptest! {
        #[test]
        fn fuzz_device_description_never_panics(input in ".*") {
            let _ = parse_device_description(&input, "http://127.0.0.1:1/rootDesc.xml");
        }

        #[test]
        fn fuzz_ssdp_parser_never_panics(input in ".*") {
            let _ = parse_ssdp_location(input.as_bytes());
        }

        #[test]
        fn fuzz_soap_parser_never_panics(input in ".*") {
            let _ = parse_soap_response(input.as_bytes());
        }

        #[test]
        fn fuzz_url_resolution_never_panics(base in ".*", reference in ".*") {
            let _ = resolve_url(&base, &reference);
        }
    }

    // ----- SOAP -----

    #[test]
    fn soap_add_mapping_body_contains_required_arguments() {
        let body = build_add_port_mapping_body(
            "urn:schemas-upnp-org:service:WANIPConnection:1",
            MappingProtocol::Tcp,
            6881,
            6881,
            Some(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 10))),
            7200,
            "rust_torrent",
        );
        assert!(body.contains("<NewExternalPort>6881</NewExternalPort>"));
        assert!(body.contains("<NewProtocol>TCP</NewProtocol>"));
        assert!(body.contains("<NewInternalPort>6881</NewInternalPort>"));
        assert!(body.contains("<NewInternalClient>192.168.1.10</NewInternalClient>"));
        assert!(body.contains("<NewLeaseDuration>7200</NewLeaseDuration>"));
        assert!(body.contains("<NewEnabled>1</NewEnabled>"));
        assert!(body.contains("urn:schemas-upnp-org:service:WANIPConnection:1"));
        assert!(body.contains("<u:AddPortMapping"));
    }

    #[test]
    fn soap_bodies_escape_untrusted_description_and_service() {
        let body = build_add_port_mapping_body(
            "urn:x?a=1&b=2",
            MappingProtocol::Udp,
            1,
            2,
            None,
            0,
            "a&b<c>\"d'",
        );
        assert!(body.contains("urn:x?a=1&amp;b=2"));
        assert!(body.contains("a&amp;b&lt;c&gt;&quot;d&apos;"));
        assert!(body.contains("<NewInternalClient></NewInternalClient>"));

        let delete = build_delete_port_mapping_body(
            "urn:schemas-upnp-org:service:WANIPConnection:1",
            MappingProtocol::Udp,
            6881,
        );
        assert!(delete.contains("<u:DeletePortMapping"));
        assert!(delete.contains("<NewProtocol>UDP</NewProtocol>"));
        assert!(delete.contains("<NewExternalPort>6881</NewExternalPort>"));

        let get_ip = build_get_external_ip_body("urn:schemas-upnp-org:service:WANIPConnection:1");
        assert!(get_ip.contains("<u:GetExternalIPAddress"));
    }

    #[test]
    fn soap_response_parses_external_ip_and_fault() {
        let response = br#"<?xml version="1.0"?>
<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/">
  <s:Body>
    <u:GetExternalIPAddressResponse xmlns:u="urn:schemas-upnp-org:service:WANIPConnection:1">
      <NewExternalIPAddress>203.0.113.9</NewExternalIPAddress>
    </u:GetExternalIPAddressResponse>
  </s:Body>
</s:Envelope>"#;
        let parsed = parse_soap_response(response).expect("soap");
        assert_eq!(parsed.external_ip.as_deref(), Some("203.0.113.9"));
        assert!(parsed.fault_code.is_none());

        let fault = br#"<?xml version="1.0"?>
<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/">
  <s:Body><s:Fault>
    <faultcode>s:Client</faultcode>
    <faultstring>SpecifiedArrayIndexInvalid</faultstring>
  </s:Fault></s:Body>
</s:Envelope>"#;
        let parsed = parse_soap_response(fault).expect("fault parsed");
        assert_eq!(parsed.fault_code.as_deref(), Some("s:Client"));
        assert_eq!(parsed.fault_string.as_deref(), Some("SpecifiedArrayIndexInvalid"));

        assert!(parse_soap_response(b"<<<not xml").is_err());
    }

    #[test]
    fn renewal_delay_is_lease_minus_advance() {
        assert_eq!(
            renewal_delay(Duration::from_secs(7200), Duration::from_secs(600)),
            Some(Duration::from_secs(6600))
        );
        assert_eq!(
            renewal_delay(Duration::from_secs(100), Duration::from_secs(600)),
            None
        );
    }

    // ----- 假 NAT-PMP 服务器（回环） -----

    struct FakeNatPmp {
        addr: SocketAddr,
        requests: Arc<Mutex<Vec<Vec<u8>>>>,
        drop_first: Arc<AtomicU32>,
        forced_code: Arc<AtomicU16>,
    }

    impl FakeNatPmp {
        async fn start() -> Self {
            let socket = UdpSocket::bind("127.0.0.1:0")
                .await
                .expect("bind fake nat-pmp");
            let addr = socket.local_addr().expect("local addr");
            let requests = Arc::new(Mutex::new(Vec::new()));
            let drop_first = Arc::new(AtomicU32::new(0));
            let forced_code = Arc::new(AtomicU16::new(0));
            tokio::spawn({
                let requests = requests.clone();
                let drop_first = drop_first.clone();
                let forced_code = forced_code.clone();
                async move {
                    let mut buffer = [0u8; 1500];
                    loop {
                        let (received, peer) = match socket.recv_from(&mut buffer).await {
                            Ok(value) => value,
                            Err(_) => break,
                        };
                        let request = buffer[..received].to_vec();
                        requests.lock().expect("requests lock").push(request.clone());
                        if drop_first.load(Ordering::SeqCst) > 0 {
                            drop_first.fetch_sub(1, Ordering::SeqCst);
                            continue;
                        }
                        let code = forced_code.load(Ordering::SeqCst);
                        let reply = fake_natpmp_reply(&request, code);
                        if !reply.is_empty() {
                            let _ = socket.send_to(&reply, peer).await;
                        }
                    }
                }
            });
            Self {
                addr,
                requests,
                drop_first,
                forced_code,
            }
        }

        fn set_drop_first(&self, count: u32) {
            self.drop_first.store(count, Ordering::SeqCst);
        }

        fn set_forced_code(&self, code: u16) {
            self.forced_code.store(code, Ordering::SeqCst);
        }

        fn received(&self) -> Vec<Vec<u8>> {
            self.requests.lock().expect("requests lock").clone()
        }
    }

    fn fake_natpmp_reply(request: &[u8], forced_code: u16) -> Vec<u8> {
        if request.is_empty() {
            return Vec::new();
        }
        let opcode = request[1];
        match opcode {
            NAT_PMP_OP_EXTERNAL_ADDRESS => {
                let mut reply = [0u8; 12];
                reply[0] = NAT_PMP_VERSION;
                reply[1] = NAT_PMP_OP_EXTERNAL_ADDRESS | NAT_PMP_RESPONSE_FLAG;
                reply[2..4].copy_from_slice(&0u16.to_be_bytes());
                reply[4..8].copy_from_slice(&12345u32.to_be_bytes());
                reply[8..12].copy_from_slice(&[203, 0, 113, 7]);
                reply.to_vec()
            }
            NAT_PMP_OP_MAP_UDP | NAT_PMP_OP_MAP_TCP => {
                if request.len() < 12 {
                    return Vec::new();
                }
                let internal = u16::from_be_bytes([request[4], request[5]]);
                let requested_external = u16::from_be_bytes([request[6], request[7]]);
                let lifetime = u32::from_be_bytes([
                    request[8],
                    request[9],
                    request[10],
                    request[11],
                ]);
                let external = if forced_code == 0 {
                    if requested_external == 0 {
                        internal
                    } else {
                        requested_external
                    }
                } else {
                    0
                };
                let mut reply = [0u8; 16];
                reply[0] = NAT_PMP_VERSION;
                reply[1] = opcode | NAT_PMP_RESPONSE_FLAG;
                reply[2..4].copy_from_slice(&forced_code.to_be_bytes());
                reply[4..8].copy_from_slice(&12345u32.to_be_bytes());
                reply[8..10].copy_from_slice(&internal.to_be_bytes());
                reply[10..12].copy_from_slice(&external.to_be_bytes());
                reply[12..16].copy_from_slice(&lifetime.to_be_bytes());
                reply.to_vec()
            }
            _ => Vec::new(),
        }
    }

    #[tokio::test]
    async fn natpmp_loopback_map_renew_delete() {
        bounded(async {
            let fake = FakeNatPmp::start().await;
            let mut mapper = PortMapper::new(PortMappingMode::NatPmp);
            mapper.natpmp_gateway_override = Some(fake.addr);
            mapper.retry = fast_retry();

            let results = mapper.map_port(MappingProtocol::Udp, 6881).await;
            assert_eq!(results.len(), 1);
            let mapping = results[0].as_ref().expect("udp mapping");
            assert_eq!(mapping.protocol(), "UDP");
            assert_eq!(mapping.internal_port(), 6881);
            assert_eq!(mapping.external_port(), 6881);
            assert_eq!(
                mapping.external_ip(),
                Some(IpAddr::V4(Ipv4Addr::new(203, 0, 113, 7)))
            );
            assert_eq!(mapping.lease(), Duration::from_secs(7200));

            let tcp_results = mapper.map_port(MappingProtocol::Tcp, 6882).await;
            assert!(tcp_results[0].is_ok());

            let renewed = mapping.renew().await.expect("renew");
            assert_eq!(renewed.external_port, 6881);
            mapping.remove().await.expect("delete");

            let requests = fake.received();
            let external_queries = requests
                .iter()
                .filter(|request| request[1] == NAT_PMP_OP_EXTERNAL_ADDRESS)
                .count();
            assert_eq!(external_queries, 2, "one external query per map call");

            let mapping_requests: Vec<&Vec<u8>> = requests
                .iter()
                .filter(|request| {
                    matches!(
                        request[1],
                        NAT_PMP_OP_MAP_UDP | NAT_PMP_OP_MAP_TCP
                    )
                })
                .collect();
            // UDP add, TCP add, UDP renew, UDP delete.
            assert_eq!(mapping_requests.len(), 4);
            let renew = mapping_requests[2];
            assert_eq!(renew[1], NAT_PMP_OP_MAP_UDP);
            assert_eq!(
                u32::from_be_bytes(renew[8..12].try_into().expect("len")),
                7200
            );
            let delete = mapping_requests[3];
            assert_eq!(delete[1], NAT_PMP_OP_MAP_UDP);
            assert_eq!(
                u32::from_be_bytes(delete[8..12].try_into().expect("len")),
                0,
                "delete must use lifetime 0"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn natpmp_retries_dropped_packets_then_succeeds() {
        bounded(async {
            let fake = FakeNatPmp::start().await;
            fake.set_drop_first(2);
            let client = NatPmpClient::with_retry(
                fake.addr,
                RetryConfig {
                    base_delay: Duration::from_millis(1),
                    max_attempts: 5,
                    request_timeout: Duration::from_millis(100),
                },
            );
            let ip = client
                .external_address()
                .await
                .expect("eventual success after retries");
            assert_eq!(ip, Ipv4Addr::new(203, 0, 113, 7));
            assert_eq!(fake.received().len(), 3);
        })
        .await;
    }

    #[tokio::test]
    async fn natpmp_result_code_fails_fast_without_retry() {
        bounded(async {
            let fake = FakeNatPmp::start().await;
            fake.set_forced_code(4);
            let client = NatPmpClient::with_retry(fake.addr, fast_retry());
            let error = client
                .add_mapping(
                    MappingProtocol::Tcp,
                    6881,
                    6881,
                    Duration::from_secs(7200),
                )
                .await
                .expect_err("result code 4 must error");
            assert!(matches!(
                error,
                PortMapError::NatPmpResult { code: 4, .. }
            ));
            let mapping_requests = fake
                .received()
                .into_iter()
                .filter(|request| request[1] == NAT_PMP_OP_MAP_TCP)
                .count();
            assert_eq!(mapping_requests, 1, "deterministic error must not retry");
        })
        .await;
    }

    #[tokio::test]
    async fn gateway_unavailable_is_reported_not_fatal() {
        bounded(async {
            let mut mapper = PortMapper::new(PortMappingMode::NatPmp);
            mapper.natpmp_gateway_override = Some("127.0.0.1:1".parse().expect("addr"));
            mapper.retry = RetryConfig {
                base_delay: Duration::from_millis(1),
                max_attempts: 2,
                request_timeout: Duration::from_millis(150),
            };
            let results = mapper.map_port(MappingProtocol::Tcp, 6881).await;
            assert_eq!(results.len(), 1);
            assert!(results[0].is_err());
            let diagnostics = mapper.diagnostics();
            assert!(
                diagnostics.iter().any(|message| message.contains("NAT-PMP")),
                "diagnostics should record the skipped backend: {diagnostics:?}"
            );
        })
        .await;
    }

    // ----- 假 UPnP 服务器（回环） -----

    #[derive(Debug, Clone)]
    struct FakeHttpRequest {
        method: String,
        path: String,
        soap_action: String,
        body: String,
    }

    #[derive(Clone)]
    struct FakeUpnpState {
        requests: Arc<Mutex<Vec<FakeHttpRequest>>>,
        fault_action: Arc<Mutex<Option<String>>>,
    }

    struct FakeUpnpServer {
        http_addr: SocketAddr,
        ssdp_addr: SocketAddr,
        state: FakeUpnpState,
        _tasks: Vec<JoinHandle<()>>,
    }

    const FAKE_ADD_RESPONSE: &str = "\
<?xml version=\"1.0\"?>
<s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\">
  <s:Body>
    <u:AddPortMappingResponse xmlns:u=\"urn:schemas-upnp-org:service:WANIPConnection:1\"></u:AddPortMappingResponse>
  </s:Body>
</s:Envelope>";

    const FAKE_GET_IP_RESPONSE: &str = "\
<?xml version=\"1.0\"?>
<s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\">
  <s:Body>
    <u:GetExternalIPAddressResponse xmlns:u=\"urn:schemas-upnp-org:service:WANIPConnection:1\">
      <NewExternalIPAddress>203.0.113.9</NewExternalIPAddress>
    </u:GetExternalIPAddressResponse>
  </s:Body>
</s:Envelope>";

    const FAKE_DELETE_RESPONSE: &str = "\
<?xml version=\"1.0\"?>
<s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\">
  <s:Body>
    <u:DeletePortMappingResponse xmlns:u=\"urn:schemas-upnp-org:service:WANIPConnection:1\"></u:DeletePortMappingResponse>
  </s:Body>
</s:Envelope>";

    impl FakeUpnpServer {
        async fn start() -> Self {
            let state = FakeUpnpState {
                requests: Arc::new(Mutex::new(Vec::new())),
                fault_action: Arc::new(Mutex::new(None)),
            };

            let listener = TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind fake http");
            let http_addr = listener.local_addr().expect("http addr");
            let http_state = state.clone();
            let http_task = tokio::spawn(async move {
                loop {
                    let (stream, _peer) = match listener.accept().await {
                        Ok(value) => value,
                        Err(_) => break,
                    };
                    let connection_state = http_state.clone();
                    tokio::spawn(async move {
                        handle_http_connection(stream, connection_state).await;
                    });
                }
            });

            let location = format!("http://{http_addr}/rootDesc.xml");
            let ssdp_socket = UdpSocket::bind("127.0.0.1:0")
                .await
                .expect("bind fake ssdp");
            let ssdp_addr = ssdp_socket.local_addr().expect("ssdp addr");
            let ssdp_task = tokio::spawn(async move {
                let mut buffer = [0u8; 4096];
                loop {
                    let (received, peer) = match ssdp_socket.recv_from(&mut buffer).await {
                        Ok(value) => value,
                        Err(_) => break,
                    };
                    let _ = received;
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nLOCATION: {location}\r\nST: {SSDP_ST}\r\nEXT:\r\n\r\n"
                    );
                    let _ = ssdp_socket.send_to(response.as_bytes(), peer).await;
                }
            });

            Self {
                http_addr,
                ssdp_addr,
                state,
                _tasks: vec![http_task, ssdp_task],
            }
        }

        fn requests(&self) -> Vec<FakeHttpRequest> {
            self.state
                .requests
                .lock()
                .expect("requests lock")
                .clone()
        }

        fn set_fault_action(&self, action: &str) {
            *self.state.fault_action.lock().expect("fault lock") = Some(action.to_owned());
        }
    }

    fn find_header_end(buffer: &[u8]) -> Option<usize> {
        buffer
            .windows(4)
            .position(|window| window == b"\r\n\r\n".as_slice())
            .map(|position| position + 4)
    }

    fn reason_for(status: u16) -> &'static str {
        match status {
            200 => "OK",
            404 => "Not Found",
            500 => "Internal Server Error",
            _ => "Unknown",
        }
    }

    async fn handle_http_connection(mut stream: TcpStream, state: FakeUpnpState) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let mut buffer = Vec::new();
        let mut header_end = None;
        while header_end.is_none() {
            let mut chunk = [0u8; 4096];
            match stream.read(&mut chunk).await {
                Ok(0) => return,
                Ok(received) => {
                    buffer.extend_from_slice(&chunk[..received]);
                    if let Some(end) = find_header_end(&buffer) {
                        header_end = Some(end);
                        break;
                    }
                    if buffer.len() > 64 * 1024 {
                        return;
                    }
                }
                Err(_) => return,
            }
        }
        let end = header_end.expect("header end");
        let header_text = String::from_utf8_lossy(&buffer[..end]);
        // `end` 已指向 `\r\n\r\n` 之后的第一个字节，即 body 起点。
        let mut lines = header_text.split("\r\n");
        let request_line = lines.next().unwrap_or("");
        let mut request_parts = request_line.split_whitespace();
        let method = request_parts.next().unwrap_or("GET").to_owned();
        let path = request_parts.next().unwrap_or("/").to_owned();

        let mut headers = HashMap::new();
        for line in lines {
            if let Some((key, value)) = line.split_once(':') {
                headers.insert(key.trim().to_ascii_lowercase(), value.trim().to_owned());
            }
        }

        // 兼容 Expect: 100-continue（本项目客户端默认不发送，这里仅为健壮性）。
        if headers
            .get("expect")
            .is_some_and(|value| value.to_ascii_lowercase().contains("100-continue"))
        {
            let _ = stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n").await;
        }

        let content_length: usize = headers
            .get("content-length")
            .and_then(|value| value.parse().ok())
            .unwrap_or(0);
        let mut body = buffer[end..].to_vec();
        while body.len() < content_length {
            let mut chunk = [0u8; 4096];
            match stream.read(&mut chunk).await {
                Ok(0) => break,
                Ok(received) => body.extend_from_slice(&chunk[..received]),
                Err(_) => break,
            }
        }
        body.truncate(content_length);
        let body_text = String::from_utf8_lossy(&body).into_owned();
        let soap_action = headers.get("soapaction").cloned().unwrap_or_default();
        let action = soap_action
            .split('#')
            .nth(1)
            .unwrap_or("")
            .trim_matches('"')
            .to_owned();

        state.requests.lock().expect("requests lock").push(FakeHttpRequest {
            method: method.clone(),
            path: path.clone(),
            soap_action: soap_action.clone(),
            body: body_text.clone(),
        });

        let (status, content_type, response_body) =
            route_fake_upnp(&method, &path, &action, &state);
        let reason = reason_for(status);
        let header = format!(
            "HTTP/1.1 {status} {reason}\r\n\
             Content-Type: {content_type}\r\n\
             Content-Length: {}\r\n\
             Connection: close\r\n\
             \r\n",
            response_body.len()
        );
        let _ = stream.write_all(header.as_bytes()).await;
        let _ = stream.write_all(&response_body).await;
    }

    fn route_fake_upnp(
        method: &str,
        path: &str,
        action: &str,
        state: &FakeUpnpState,
    ) -> (u16, &'static str, Vec<u8>) {
        if method == "GET" && path == "/rootDesc.xml" {
            return (
                200,
                "text/xml; charset=\"utf-8\"",
                FAKE_DEVICE_XML.as_bytes().to_vec(),
            );
        }
        if method == "POST" && path == "/ctl/IPConn" {
            let fault = state
                .fault_action
                .lock()
                .ok()
                .and_then(|guard| guard.clone());
            if fault.as_deref() == Some(action) {
                let body = format!(
                    "<?xml version=\"1.0\"?>\
<s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\">\
<s:Body><s:Fault><faultcode>s:Client</faultcode>\
<faultstring>Fake fault for {action}</faultstring></s:Fault></s:Body></s:Envelope>"
                );
                return (500, "text/xml; charset=\"utf-8\"", body.into_bytes());
            }
            let response = match action {
                "AddPortMapping" => FAKE_ADD_RESPONSE,
                "GetExternalIPAddress" => FAKE_GET_IP_RESPONSE,
                "DeletePortMapping" => FAKE_DELETE_RESPONSE,
                _ => FAKE_ADD_RESPONSE,
            };
            return (
                200,
                "text/xml; charset=\"utf-8\"",
                response.as_bytes().to_vec(),
            );
        }
        (404, "text/plain", b"not found".to_vec())
    }

    #[tokio::test]
    async fn upnp_loopback_discover_map_renew_delete() {
        bounded(async {
            let server = FakeUpnpServer::start().await;
            let client = UpnpClient::with_timeouts(
                Duration::from_secs(2),
                Duration::from_secs(3),
            )
            .expect("upnp client");

            let device = client
                .discover_igd(server.ssdp_addr)
                .await
                .expect("discover igd");
            assert_eq!(
                device.service_type,
                "urn:schemas-upnp-org:service:WANIPConnection:1"
            );
            assert_eq!(
                device.control_url,
                format!("http://{}/ctl/IPConn", server.http_addr)
            );

            let mut mapper = PortMapper::new(PortMappingMode::Upnp);
            mapper.upnp_target_override = Some(server.ssdp_addr);
            mapper.upnp = Some(client.clone());
            mapper.retry = fast_retry();

            let results = mapper.map_port(MappingProtocol::Tcp, 6881).await;
            assert_eq!(results.len(), 1);
            let mapping = results[0].as_ref().expect("upnp mapping");
            assert_eq!(mapping.external_port(), 6881);
            assert_eq!(mapping.internal_port(), 6881);
            assert_eq!(
                mapping.external_ip(),
                Some(IpAddr::V4(Ipv4Addr::new(203, 0, 113, 9)))
            );
            assert_eq!(mapping.lease(), Duration::from_secs(7200));

            let renewed = mapping.renew().await.expect("renew");
            assert_eq!(renewed.external_port, 6881);
            mapping.remove().await.expect("delete");

            let requests = server.requests();
            let actions: Vec<String> = requests
                .iter()
                .map(|request| request.soap_action.clone())
                .collect();
            assert!(
                actions
                    .iter()
                    .any(|action| action.contains("AddPortMapping")),
                "missing AddPortMapping: {actions:?}"
            );
            assert!(
                actions
                    .iter()
                    .any(|action| action.contains("GetExternalIPAddress")),
                "missing GetExternalIPAddress: {actions:?}"
            );
            assert!(
                actions
                    .iter()
                    .any(|action| action.contains("DeletePortMapping")),
                "missing DeletePortMapping: {actions:?}"
            );
            assert_eq!(
                actions
                    .iter()
                    .filter(|action| action.contains("AddPortMapping"))
                    .count(),
                2,
                "initial map + renew"
            );

            let add = requests
                .iter()
                .find(|request| request.soap_action.contains("AddPortMapping"))
                .expect("add request");
            assert!(add.body.contains("<NewExternalPort>6881</NewExternalPort>"));
            assert!(add.body.contains("<NewProtocol>TCP</NewProtocol>"));
            assert!(add.body.contains("<NewInternalPort>6881</NewInternalPort>"));
            assert!(add.body.contains("<NewLeaseDuration>7200</NewLeaseDuration>"));
            assert!(add.body.contains("<NewInternalClient>127.0.0.1</NewInternalClient>"));

            let delete = requests
                .iter()
                .find(|request| request.soap_action.contains("DeletePortMapping"))
                .expect("delete request");
            assert!(delete.body.contains("<NewExternalPort>6881</NewExternalPort>"));
            assert!(delete.body.contains("<NewProtocol>TCP</NewProtocol>"));
        })
        .await;
    }

    #[tokio::test]
    async fn upnp_soap_fault_is_reported() {
        bounded(async {
            let server = FakeUpnpServer::start().await;
            server.set_fault_action("AddPortMapping");
            let client = UpnpClient::with_timeouts(
                Duration::from_secs(2),
                Duration::from_secs(3),
            )
            .expect("client");
            let device = client
                .discover_igd(server.ssdp_addr)
                .await
                .expect("discover");
            let error = client
                .add_port_mapping(
                    &device.control_url,
                    &device.service_type,
                    MappingProtocol::Tcp,
                    6881,
                    6881,
                    Some(IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1))),
                    7200,
                    "test",
                )
                .await
                .expect_err("SOAP fault must error");
            assert!(matches!(error, PortMapError::Upnp(_)));
            assert!(error.to_string().contains("Fake fault"));
        })
        .await;
    }

    #[tokio::test]
    async fn both_mode_maps_via_natpmp_and_upnp_and_shutdown_removes() {
        bounded(async {
            let nat = FakeNatPmp::start().await;
            let upnp = FakeUpnpServer::start().await;
            let mut mapper = PortMapper::new(PortMappingMode::Both);
            mapper.natpmp_gateway_override = Some(nat.addr);
            mapper.upnp_target_override = Some(upnp.ssdp_addr);
            mapper.upnp = Some(
                UpnpClient::with_timeouts(Duration::from_secs(2), Duration::from_secs(3))
                    .expect("upnp client"),
            );
            mapper.retry = fast_retry();

            let results = mapper.map_port(MappingProtocol::Tcp, 6881).await;
            assert_eq!(results.len(), 2, "Both mode should try both backends");
            let mut mappings = Vec::new();
            for result in results {
                mappings.push(result.expect("both backends succeed"));
            }
            assert_eq!(mappings.len(), 2);

            let errors = mapper.shutdown(&mappings).await;
            assert!(errors.is_empty(), "shutdown should remove all mappings");

            let nat_requests = nat.received();
            assert!(
                nat_requests.iter().any(|request| {
                    request[1] == NAT_PMP_OP_MAP_TCP
                        && u32::from_be_bytes(request[8..12].try_into().expect("len")) == 0
                }),
                "NAT-PMP delete (lifetime 0) must be sent"
            );

            let upnp_requests = upnp.requests();
            assert!(
                upnp_requests
                    .iter()
                    .any(|request| request.soap_action.contains("DeletePortMapping")),
                "UPnP DeletePortMapping must be sent"
            );
        })
        .await;
    }

    #[cfg(windows)]
    #[test]
    fn windows_gateway_discovery_is_safe_and_local() {
        // 仅调用本地系统 API，不访问网络；成功时网关必须是合法非未指定 IPv4。
        match discover_default_gateway() {
            Ok(gateway) => assert!(!gateway.is_unspecified()),
            Err(reason) => assert!(!reason.is_empty()),
        }
    }
}
