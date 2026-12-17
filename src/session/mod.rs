//! Session：torrent 任务生命周期、队列/限速与持久化（M2）。

mod choke;
mod client;
mod details;
mod dht_service;
mod inbound;
mod ipfilter;
/// M6 Task 7：结构化日志（环形缓冲 + 文件轮转）；会话层公开供 UI 与集成测试使用。
pub mod log;
mod meta;
mod peer;
mod portmap;
mod proxy;
mod rate;
mod rss;
mod scheduler;
/// M6 Task 4：搜索插件引擎（RSS/JSON）。
pub mod search;
pub mod store;

use chrono::{Local, NaiveDateTime};
/// M6 Task 7：每任务/全局累计统计与导出。
pub mod stats;
mod torrent;
mod webseed;

#[cfg(test)]
mod tests;

pub use client::{
    AddTorrentSource, CreatedTorrent, FilePreview, MAX_TORRENT_BYTES, SessionClient,
    TORRENT_URL_TIMEOUT, TorrentInspection, fetch_torrent_url, inspect_torrent_bytes,
    parse_add_source,
};
pub use details::{
    FileDetails, PeerDetails, PeerSource, SessionEvent, TorrentDetails, TrackerDetails, Transport,
    compute_rate,
};
/// 带宽调度与替代限速数据模型（供 UI 配置与测试注入时间使用）。
pub use scheduler::{
    BandwidthSchedule, MAX_SCHEDULE_ENTRIES, ResolvedLimits, ScheduleEntry, ScheduleError,
};
/// M6 Task 3：RSS 订阅/规则/条目数据模型（会话层再导出，UI 与集成测试使用）。
pub use rss::{
    DEFAULT_REFRESH_INTERVAL, MAX_RSS_HISTORY, MAX_RSS_RETRIES, RssError, RssFeedConfig, RssHistory,
    RssHistoryEntry, RssItem, RssItemState, RssItemStatus, RssRule, RssState,
};
/// M6 Task 4：搜索插件/结果数据模型（会话层再导出）。
pub use search::{
    PluginKind, SearchError, SearchPlugin, SearchPluginInfo, SearchResult,
};
/// M6 Task 7：结构化日志数据模型（会话层再导出）。
pub use log::{DEFAULT_LOG_CAPACITY, LogEntry, LogLevel, LogService, MAX_MESSAGE_BYTES};
/// M6 Task 7：累计统计数据模型（会话层再导出）。
pub use stats::{GlobalStats, SessionStats, TaskStats, TaskStatsRow};
// M5 Task 12/13 接缝：把私有子模块中的配置类型再导出到 session 根，供 UI 与后续任务命名。
pub use portmap::{MappingResult, PortMappingMode};
pub use proxy::{ProxyConfig, ProxyKind};

use std::collections::{BTreeMap, HashMap, HashSet};
#[allow(unused_imports)] // M5 集成波接线后移除 allow
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, Ordering};
#[allow(unused_imports)] // M5 集成波接线后移除 allow
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use sha1::{Digest, Sha1};
use tokio::sync::{Semaphore, broadcast, mpsc, watch};
use tokio::task::JoinHandle;

#[allow(unused_imports)] // M5 集成波接线后移除 allow
use crate::dht::{self, DhtNode};
#[allow(unused_imports)] // M5 集成波接线后移除 allow
use crate::lsd::{LsdConfig, LsdService, LsdTarget};
use crate::metainfo::{InfoHash, MagnetLink, TorrentMeta};
pub use crate::picker::FilePriority;
use crate::storage::{StorageError, TorrentStorage};

#[allow(unused_imports)] // M5 集成波接线后移除 allow
use self::dht_service::{DhtHooks, DhtService, DhtServiceConfig, DhtTorrentNeed};
use self::inbound::{InboundPeer, INBOUND_CHANNEL_CAPACITY, bind_listener, spawn_tcp_listener};
#[allow(unused_imports)] // M5 集成波接线后移除 allow
use self::ipfilter::IpFilter;
/// M6 类别/标签与自动管理规则数据模型（meta 模块在会话层接入）。
pub use self::meta::{AutoRule, RuleContext};
/// remove 时 abort 主任务后等待其结束的最长时间（BF-SC-04）。
const REMOVE_JOIN_TIMEOUT: Duration = Duration::from_secs(5);
/// 删盘阶段等待 detached blocking 写收尾并反复重试删除的最长时间（BF-SC-04）。
const REMOVE_DELETE_TIMEOUT: Duration = Duration::from_secs(3);
/// 删盘重试轮询间隔。
const REMOVE_DELETE_POLL: Duration = Duration::from_millis(20);
/// 删盘成功后给 detached 写的短暂宽限，用于确认文件没有被复活。
const REMOVE_DELETE_SETTLE: Duration = Duration::from_millis(80);
/// RSS 调度任务的检查周期（1 秒）：每轮检查各启用订阅是否到达刷新时间。
const RSS_SCHEDULER_TICK: Duration = Duration::from_secs(1);
/// RSS 自动下载失败后的重试基准间隔（实际间隔 = 基准 × 已重试次数，递增）。
const RSS_RETRY_BASE_DELAY: Duration = Duration::from_secs(60);
use self::rate::RateLimiter;
use self::store::{Persistence, ResumeData, StoreError, RESUME_VERSION, pack_bitfield};

/// 默认监听/通告端口（M5 Task 1 起真正监听入站 TCP 连接）。
pub const DEFAULT_LISTEN_PORT: u16 = 6881;
/// 搜索插件默认目录（相对当前工作目录解析）。
pub const DEFAULT_SEARCH_PLUGIN_DIR: &str = "search/plugins";
pub const DEFAULT_MAX_ACTIVE_DOWNLOADS: usize = 3;
pub const DEFAULT_MAX_ACTIVE_SEEDS: usize = 3;
/// 每任务默认最大连接数（硬上限 200）。
pub const DEFAULT_MAX_CONNECTIONS: usize = 50;
/// 每任务 peer 提示通道容量（DHT/LSD 发现的地址；满则丢弃并计数）。
#[allow(dead_code)] // M5 集成波接线后移除 allow
const PEER_HINT_CHANNEL_CAPACITY: usize = 32;

/// 测试专用：强制在 cargo test 二进制（产物位于 `target/<profile>/deps/`）中也自动启动
/// DHT/LSD。集成测试在创建 Session 前调用；生产二进制不受影响。
#[allow(dead_code)] // M5 集成波接线后移除 allow
static TEST_DISCOVERY_FORCE: AtomicBool = AtomicBool::new(false);

/// 测试专用：全局 DHT 时序覆盖（tick/announce/refresh，毫秒；0 表示沿用默认）。
/// 集成测试在创建 Session 前调用一次即可，对同一测试二进制内所有会话生效。
#[allow(dead_code)] // M5 集成波接线后移除 allow
static TEST_DHT_TIMING: OnceLock<(u64, u64, u64)> = OnceLock::new();

/// 判断当前进程是否为 cargo test 测试二进制（测试可执行文件位于 `deps/` 目录）。
///
/// 测试二进制默认不自动启动会访问公网引导节点或发送组播通告的 DHT/LSD，避免既有
/// 测试套件外联；需要真实 DHT/LSD 的集成测试可通过
/// [`Session::force_discovery_for_tests`] 显式开启。
#[allow(dead_code)] // M5 集成波接线后移除 allow
fn discovery_auto_start_enabled() -> bool {
    if TEST_DISCOVERY_FORCE.load(Ordering::Relaxed) {
        return true;
    }
    if std::env::var_os("RUST_TORRENT_DISABLE_DISCOVERY").is_some() {
        return false;
    }
    static DETECTED: OnceLock<bool> = OnceLock::new();
    *DETECTED.get_or_init(|| {
        let Ok(exe) = std::env::current_exe() else {
            // 无法判断时按生产进程处理（保持默认行为）。
            return true;
        };
        !exe.parent().is_some_and(|parent| {
            parent.file_name().is_some_and(|name| name == "deps")
        })
    })
}

/// MSE/PE 协议加密策略（M5 Task 4 接入实际握手；此处仅为配置接缝）。
///
/// - [`EncryptionPolicy::Disabled`]：只允许明文；
/// - [`EncryptionPolicy::Allowed`]：优先加密，对端不支持时回退明文（默认）；
/// - [`EncryptionPolicy::Forced`]：强制加密，不接受明文。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EncryptionPolicy {
    /// 禁用加密，仅明文。
    Disabled,
    /// 允许加密，失败可回退明文（默认）。
    #[default]
    Allowed,
    /// 强制加密。
    Forced,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionConfig {
    pub listen_port: u16,
    pub download_limit: Option<u64>,
    pub upload_limit: Option<u64>,
    pub max_active_downloads: usize,
    pub max_active_seeds: usize,
    pub max_connections: usize,
    pub download_dir: PathBuf,
    pub dht_enabled: bool,
    pub pex_enabled: bool,
    pub minimize_to_tray: bool,
    pub close_to_tray: bool,
    pub start_minimized: bool,
    /// MSE/PE 加密策略（默认允许）。
    pub encryption_policy: EncryptionPolicy,
    /// 是否启用 uTP（BEP 29，默认启用）。
    pub utp_enabled: bool,
    /// 是否仅使用 uTP（默认 false，即 uTP 不可用时回退 TCP）。
    pub utp_only: bool,
    /// 是否启用 LSD 本地发现（BEP 14，默认启用）。
    pub lsd_enabled: bool,
    /// 是否启用 web seed（BEP 19/17，默认启用）。
    pub web_seeds_enabled: bool,
    /// 是否允许 web seed 访问私有地址（SSRF 防护，默认拒绝）。
    pub web_seed_allow_private: bool,
    /// 是否启用 IP 过滤（默认关闭；Task 11 接入）。
    pub ip_filter_enabled: bool,
    /// ipfilter.dat 路径（默认 None）。
    pub ip_filter_path: Option<PathBuf>,
    /// 代理配置（默认直连 [`ProxyKind::None`]；Task 12 接入）。
    pub proxy: proxy::ProxyConfig,
    /// 端口映射模式（默认 [`PortMappingMode::Disabled`]；Task 13 接入）。
    pub port_mapping: portmap::PortMappingMode,
    /// DHT 引导节点列表（默认空 = 使用内置公共引导节点；测试可注入本地节点）。
    pub dht_bootstrap: Vec<SocketAddr>,
    /// 替代限速下载值（字节/秒；`None` 表示不限速）。
    pub alt_download_limit: Option<u64>,
    /// 替代限速上传值（字节/秒；`None` 表示不限速）。
    pub alt_upload_limit: Option<u64>,
    /// 替代限速是否启用；启用时覆盖常规限速。
    pub alt_limits_enabled: bool,
    /// 带宽调度配置（命中窗口时可临时覆盖常规/替代限速）。
    pub schedule: BandwidthSchedule,
    /// RSS 订阅配置（经 StoredConfig 以 `#[serde(default)]` 持久化，兼容旧版 config.toml）。
    pub rss_feeds: Vec<rss::RssFeedConfig>,
    /// RSS 自动下载规则（空表示不自动下载）。
    pub rss_rules: Vec<rss::RssRule>,
    /// 是否允许 RSS/搜索访问私有/环回地址（SSRF 防护；测试需显式开启）。
    pub rss_allow_private: bool,
    /// 搜索插件目录（相对路径按当前工作目录解析；缺省为 `search/plugins`）。
    pub search_plugin_dir: Option<PathBuf>,
    /// 是否把日志同时写入文件（`<数据目录>/logs/rust_torrent.log`；默认关闭）。
    pub log_to_file: bool,
    /// 最低记录级别：低于该级别的日志不进入环形缓冲（默认 `info`）。
    pub log_level: LogLevel,
}

impl Default for SessionConfig {
    fn default() -> Self {
        Self {
            listen_port: DEFAULT_LISTEN_PORT,
            download_limit: None,
            upload_limit: None,
            max_active_downloads: DEFAULT_MAX_ACTIVE_DOWNLOADS,
            max_active_seeds: DEFAULT_MAX_ACTIVE_SEEDS,
            max_connections: DEFAULT_MAX_CONNECTIONS,
            download_dir: PathBuf::new(),
            dht_enabled: true,
            pex_enabled: true,
            minimize_to_tray: true,
            close_to_tray: false,
            start_minimized: false,
            encryption_policy: EncryptionPolicy::Allowed,
            utp_enabled: true,
            utp_only: false,
            lsd_enabled: true,
            web_seeds_enabled: true,
            web_seed_allow_private: false,
            ip_filter_enabled: false,
            ip_filter_path: None,
            proxy: proxy::ProxyConfig::default(),
            port_mapping: portmap::PortMappingMode::Disabled,
            dht_bootstrap: Vec::new(),
            alt_download_limit: None,
            alt_upload_limit: None,
            alt_limits_enabled: false,
            schedule: BandwidthSchedule::default(),
            rss_feeds: Vec::new(),
            rss_rules: Vec::new(),
            rss_allow_private: false,
            search_plugin_dir: None,
            log_to_file: false,
            log_level: LogLevel::Info,
        }
    }
}

/// 添加任务时的选项：保存目录、文件优先级（空表示全 Normal）、是否暂停启动与元数据。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AddTorrentOptions {
    pub save_path: PathBuf,
    pub file_priorities: Vec<FilePriority>,
    pub start_paused: bool,
    /// 是否以 super seeding（BEP 16）模式启动（默认 false；Task 10 接入行为）。
    pub super_seeding: bool,
    /// 任务类别（`None` 表示未分类；纯空白视为清除，首尾空白会被裁剪）。
    pub category: Option<String>,
    /// 任务标签（加入时校验、排序去重）。
    pub tags: Vec<String>,
}

impl AddTorrentOptions {
    pub fn new(save_path: impl Into<PathBuf>) -> Self {
        Self {
            save_path: save_path.into(),
            file_priorities: Vec::new(),
            start_paused: false,
            super_seeding: false,
            category: None,
            tags: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TorrentId(pub u64);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TorrentState {
    /// 排队等待下载槽位（默认初始状态）。
    #[default]
    Queued,
    Downloading,
    /// 正在全量校验已落盘分片（仅接受 pause/resume 之外不改变校验的命令）。
    Checking,
    Completed,
    Paused,
    Failed,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TorrentStatus {
    pub id: TorrentId,
    pub state: TorrentState,
    pub name: String,
    pub total_length: u64,
    pub downloaded: u64,
    pub uploaded: u64,
    pub total_pieces: u32,
    pub completed_pieces: u32,
    pub connected_peers: usize,
    pub error: Option<String>,
    pub download_rate: u64,
    pub upload_rate: u64,
    pub connected_seeds: usize,
    pub selected_length: u64,
    pub selected_downloaded: u64,
    pub save_path: PathBuf,
    /// BitTorrent v2（BEP 52）info hash 的 hex 表示；v1 任务为 `None`（Task 9 填充）。
    pub info_hash_v2: Option<String>,
    /// 任务类别（`None` 表示未分类）。
    pub category: Option<String>,
    /// 任务标签（升序去重）。
    pub tags: Vec<String>,
    /// 累计做种时长（秒）；仅在处于做种状态时增长。
    pub seeding_seconds: u64,
    /// 累计完成次数（下载完成一次加一）。
    pub completed_count: u64,
}

#[derive(Debug, Clone, Default)]
pub struct SessionSnapshot {
    pub torrents: Vec<TorrentStatus>,
    /// 当前 DHT 路由表节点数（未启用/未启动时为 0；Task 2 填充）。
    pub dht_nodes: usize,
    /// DHT 状态描述（未启用或启动失败原因；`None` 表示无状态信息；Task 2 填充）。
    pub dht_status: Option<String>,
    /// 端口映射结果（NAT-PMP/UPnP；Task 13 填充）。
    pub port_mappings: Vec<portmap::MappingResult>,
    /// 全局类别列表（升序去重）。
    pub categories: Vec<String>,
    /// 所有任务标签的并集（升序去重）。
    pub tags: Vec<String>,
    /// 自动管理规则（按 id 升序）。
    pub auto_rules: Vec<AutoRule>,
    /// 替代限速当前是否生效（用户开关或调度命中）。
    pub alt_limits_active: bool,
    /// 当前生效的下载限速（字节/秒；`None` 表示不限速）。
    pub effective_download_limit: Option<u64>,
    /// 当前生效的上传限速（字节/秒；`None` 表示不限速）。
    pub effective_upload_limit: Option<u64>,
    /// RSS 订阅配置（按 id 升序）。
    pub rss_feeds: Vec<rss::RssFeedConfig>,
    /// RSS 条目与下载状态。
    pub rss_items: Vec<rss::RssItemStatus>,
    /// 搜索插件摘要列表。
    pub search_plugins: Vec<search::SearchPluginInfo>,
}

#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    #[error("storage error: {0}")]
    Storage(#[from] StorageError),
    #[error("store error: {0}")]
    Store(#[from] StoreError),
    #[error("unknown torrent: {0:?}")]
    UnknownTorrent(TorrentId),
    #[error("download failed: {0}")]
    DownloadFailed(String),
    #[error("timed out waiting for torrent")]
    Timeout,
    #[error("torrent already added: {0}")]
    DuplicateTorrent(String),
    #[error("invalid options: {0}")]
    InvalidOptions(String),
    #[error("torrent metadata is not available yet")]
    MetadataUnavailable,
    #[error("internal error: {0}")]
    Internal(String),
    #[error("session command channel closed")]
    ChannelClosed,
    #[error("invalid torrent: {0}")]
    InvalidTorrent(String),
    #[error("torrent fetch failed: {0}")]
    TorrentFetch(String),
    #[error("session command queue is full")]
    Busy,
    #[error("RSS error: {0}")]
    Rss(String),
    #[error("unknown RSS feed: {0}")]
    UnknownRssFeed(u64),
    #[error("search error: {0}")]
    Search(String),
}

/// RSS 调度与重试的测试注入参数（生产环境始终使用默认值）。
#[derive(Debug, Clone, Copy, Default)]
struct RssTestHooks {
    /// 注入的“当前时间”（Unix 毫秒）；`None` 表示使用真实时钟。
    now_ms: Option<i64>,
    /// 注入的重试基准间隔；`None` 表示使用 [`RSS_RETRY_BASE_DELAY`]。
    retry_base: Option<Duration>,
}

pub struct Session {
    inner: Arc<SessionInner>,
    /// 是否为“借用句柄”。
    ///
    /// 后台任务（如 RSS 刷新调度器）只需借用会话能力，析构时**不得**执行会话清理：
    /// 清理会 abort 所有 torrent 任务并停止状态发布器，借用句柄析构将误停正在运行的会话。
    /// 真正的会话句柄（`Session::new` / `Session::open`）该标志为 `false`，析构时正常清理。
    borrowed: bool,
}

struct TorrentEntry {
    meta: Option<TorrentMeta>,
    storage: Option<Arc<TorrentStorage>>,
    magnet: Option<MagnetLink>,
    save_path: PathBuf,
    priorities: Vec<FilePriority>,
    category: Option<String>,
    tags: Vec<String>,
    details: Arc<Mutex<TorrentDetails>>,
}

impl TorrentEntry {
    fn persist_target(&self, id: TorrentId) -> Option<PersistTarget> {
        match (&self.meta, &self.storage) {
            (Some(meta), Some(storage)) => Some(PersistTarget::Torrent {
                id,
                meta: meta.clone(),
                storage: Arc::clone(storage),
                priorities: self.priorities.clone(),
                save_path: self.save_path.clone(),
                category: self.category.clone(),
                tags: self.tags.clone(),
            }),
            _ => self.magnet.as_ref().map(|magnet| PersistTarget::Magnet {
                magnet: magnet.clone(),
                save_path: self.save_path.clone(),
                category: self.category.clone(),
                tags: self.tags.clone(),
            }),
        }
    }
}

/// 持久化暂停状态时所需的条目快照（在锁内克隆，锁外/持代际锁写盘）。
enum PersistTarget {
    Torrent {
        id: TorrentId,
        meta: TorrentMeta,
        storage: Arc<TorrentStorage>,
        priorities: Vec<FilePriority>,
        save_path: PathBuf,
        category: Option<String>,
        tags: Vec<String>,
    },
    Magnet {
        magnet: MagnetLink,
        save_path: PathBuf,
        category: Option<String>,
        tags: Vec<String>,
    },
}

/// 启动任务所需的、从条目克隆出的不可变数据（BF-SC-01/02：在锁内取出，锁外 spawn）。
enum TaskKind {
    Torrent(
        TorrentMeta,
        Arc<TorrentStorage>,
        Vec<FilePriority>,
        Arc<Mutex<TorrentDetails>>,
    ),
    Magnet(MagnetLink, PathBuf, Arc<Mutex<TorrentDetails>>),
}

/// 删盘失败后保留的可重试删除记录（BF-SC-04）：内存状态已移除，但数据文件删除失败，
/// 保留 storage 供 [`Session::retry_pending_deletions`] 稍后重试。
struct PendingFileDeletion {
    storage: Arc<TorrentStorage>,
}

/// 一次 remove 的内存清理结果，供同步/异步两条删除路径复用。
struct RemovedTorrent {
    id: TorrentId,
    name: String,
    info_hash: Option<InfoHash>,
    storage: Option<Arc<TorrentStorage>>,
    task_handle: Option<JoinHandle<()>>,
}

/// 速率采样状态：记录上次采样的累计字节、时间与最近速率。
#[derive(Debug, Clone, Copy)]
struct RateState {
    downloaded: u64,
    uploaded: u64,
    sampled_at: Instant,
    download_rate: u64,
    upload_rate: u64,
}

const EVENT_CHANNEL_CAPACITY: usize = 256;
const SNAPSHOT_INTERVAL: Duration = Duration::from_millis(250);
/// 带宽调度求值周期：每秒一次（与 qBittorrent 调度精度一致）。
const SCHEDULER_INTERVAL: Duration = Duration::from_secs(1);
/// 全局统计持久化节流间隔：两次 stats.json 落盘的最小间隔。
const STATS_SAVE_INTERVAL: Duration = Duration::from_secs(1);

/// 已启动的 DHT 节点与后台服务循环；`service` Drop 时会中止循环任务。
struct DhtRuntime {
    node: Arc<DhtNode>,
    service: DhtService,
}

struct SessionInner {
    config: Mutex<SessionConfig>,
    peer_id: [u8; 20],
    statuses: Mutex<BTreeMap<TorrentId, TorrentStatus>>,
    entries: Mutex<BTreeMap<TorrentId, TorrentEntry>>,
    tasks: Mutex<HashMap<TorrentId, JoinHandle<()>>>,
    generations: Mutex<HashMap<TorrentId, u64>>,
    load_errors: Mutex<Vec<String>>,
    next_generation: AtomicU64,
    persistence: Option<Arc<Persistence>>,
    download_slots: Arc<Semaphore>,
    seed_slots: Arc<Semaphore>,
    download_limiter: Arc<RateLimiter>,
    upload_limiter: Arc<RateLimiter>,
    snapshot_tx: watch::Sender<Arc<SessionSnapshot>>,
    events_tx: broadcast::Sender<SessionEvent>,
    rate_tracker: Mutex<HashMap<TorrentId, RateState>>,
    publisher: Mutex<Option<JoinHandle<()>>>,
    /// 每个 torrent 任务的入站 peer 投递通道（容量 32，满则关闭新连接）。
    inbound: Mutex<HashMap<TorrentId, mpsc::Sender<InboundPeer>>>,
    /// 每个 torrent 任务的 peer 提示通道（DHT/LSD 发现的地址；满则丢弃）。
    peer_hints: Mutex<HashMap<TorrentId, mpsc::Sender<SocketAddr>>>,
    /// 实际监听端口；0 表示当前未监听（绑定失败或尚未启动）。
    bound_port: AtomicU16,
    /// 入站 TCP accept 循环任务句柄；端口变更时先绑新监听再 abort 旧任务。
    listener: Mutex<Option<JoinHandle<()>>>,
    /// 删盘失败后保留的可重试删除记录（BF-SC-04）。
    pending_deletions: Mutex<HashMap<TorrentId, PendingFileDeletion>>,
    /// 已启动的 DHT 节点与服务（`dht_enabled` 且允许自动启动时填充）。
    dht: Mutex<Option<DhtRuntime>>,
    /// DHT 异步启动中标志，避免并发 ensure_dht 重复绑定。
    dht_starting: AtomicBool,
    /// DHT 生命周期代数：stop/重启时递增，过期启动任务据此放弃安装。
    dht_epoch: AtomicU64,
    /// DHT 状态描述（启动失败/引导失败原因；`None` 表示已启用且无异常）。
    dht_status: Mutex<Option<String>>,
    /// 全局类别列表（校验后的升序去重列表）。
    categories: Mutex<Vec<String>>,
    /// 自动管理规则（按 id 升序）。
    auto_rules: Mutex<Vec<AutoRule>>,
    /// 带宽调度当前求值出的决策（命中条目/生效限速）；供快照与运行状态读取。
    schedule_decision: Mutex<ResolvedLimits>,
    /// 带宽调度器任务句柄（~1s 周期求值；每轮弱引用升级避免阻止 Session drop）。
    scheduler_task: Mutex<Option<JoinHandle<()>>>,
    /// 测试专用：覆盖调度器求值的"当前时间"（Some 时取代 `chrono::Local::now()`）。
    test_schedule_now: Mutex<Option<NaiveDateTime>>,
    /// 下一个任务 id（会话句柄与 RSS 调度任务共享同一计数器）。
    next_id: AtomicU64,
    /// RSS 订阅条目与下载状态（feed_id + guid 唯一）。
    rss_items: Mutex<Vec<rss::RssItemStatus>>,
    /// RSS 去重历史（内存镜像，落盘到 rss_history.json）。
    rss_history: Mutex<rss::RssHistory>,
    /// 上次 RSS 抓取成功时间（feed_id -> Unix 毫秒），用于刷新间隔调度。
    rss_last_refresh: Mutex<BTreeMap<u64, i64>>,
    /// RSS 刷新调度任务句柄（配置变更时重启）。
    rss_scheduler: Mutex<Option<JoinHandle<()>>>,
    /// RSS 刷新/自动下载错误（供 UI 提示与测试断言）。
    rss_errors: Mutex<Vec<String>>,
    /// RSS 条目下次允许自动下载重试的时间（feed_id + guid -> Unix 毫秒）。
    rss_retry_at: Mutex<BTreeMap<(u64, String), i64>>,
    /// RSS 调度/重试的测试注入参数（时钟与重试基准间隔）。
    rss_test_hooks: Mutex<RssTestHooks>,
    /// 已加载的搜索插件引擎（目录不存在时为空）。
    search_engine: Mutex<Option<search::SearchEngine>>,
    /// 结构化日志服务（内存环形缓冲 + 可选文件输出端）。
    log_service: Mutex<log::LogService>,
    /// 当前最低记录级别：低于该级别的日志不进入缓冲。
    log_min_level: Mutex<LogLevel>,
    /// 日志文件路径（`<数据目录>/logs/rust_torrent.log`）。
    log_path: PathBuf,
    /// 每任务累计统计记账（按任务 id）。
    task_accounting: Mutex<BTreeMap<TorrentId, TaskAccounting>>,
    /// 全局累计统计（持久化到 `stats.json`）。
    global_stats: Mutex<stats::GlobalStats>,
    /// 上次统计结算时刻（累计做种时长与运行时长用）。
    stats_tick: Mutex<Instant>,
    /// 会话累计时长（用于全局 total_uptime_seconds）。
    stats_elapsed: Mutex<Duration>,
    /// 上次持久化全局统计的时刻。
    stats_saved_at: Mutex<Instant>,
    /// tracker 通告消息镜像（用于通告结果埋点）。
    tracker_messages: Mutex<BTreeMap<(TorrentId, String), String>>,
}

/// 每任务累计统计的内部记账状态。
///
/// `stats` 为累计值（写入 resume 的 `stats` 字段）；`last_uploaded` /
/// `last_downloaded` 记录上次观测到的任务累计字节，用于把任务状态里的累计值
/// 换算成本次结算区间内的增量（任务重启后累计值归零也不会误算增量）。
#[derive(Debug, Clone, Default)]
struct TaskAccounting {
    stats: stats::TaskStats,
    last_uploaded: u64,
    last_downloaded: u64,
    /// 做种时长累计（毫秒）；只在整秒边界折算进 stats.seeding_seconds。
    seeding_millis: u64,
}

/// 比较旧状态与新状态，生成状态跃迁事件（Completed / Failed）。
fn transition_events(old: Option<&TorrentStatus>, new: &TorrentStatus) -> Vec<SessionEvent> {
    let Some(old) = old else {
        return Vec::new();
    };
    if old == new {
        return Vec::new();
    }
    let mut events = Vec::new();
    // 仅真正从下载态完成时广播 Completed：避免 Completed -> Paused/Queued -> Completed
    // （恢复做种或重新进入做种）重复通知；优先级变更后重新下载仍会经过 Downloading -> Completed。
    if old.state == TorrentState::Downloading && new.state == TorrentState::Completed {
        events.push(SessionEvent::Completed {
            id: new.id,
            name: new.name.clone(),
        });
    }
    if old.state != TorrentState::Failed && new.state == TorrentState::Failed {
        events.push(SessionEvent::Error {
            id: new.id,
            name: new.name.clone(),
            message: new
                .error
                .clone()
                .unwrap_or_else(|| "unknown error".to_owned()),
        });
    }
    events
}

impl SessionInner {
    /// 广播会话事件并写入一条结构化日志（复用现有事件类型，不新增事件）。
    fn emit_event(&self, event: SessionEvent) {
        match &event {
            SessionEvent::TorrentAdded { id, name } => {
                self.record_torrent_added();
                self.log(
                    LogLevel::Info,
                    "session",
                    Some(*id),
                    format!("task added: {name}"),
                );
            }
            SessionEvent::MetadataLoaded { id, name } => {
                self.log(
                    LogLevel::Info,
                    "session",
                    Some(*id),
                    format!("metadata loaded: {name}"),
                );
            }
            SessionEvent::Completed { id, name } => {
                self.record_completion(*id);
                self.log(
                    LogLevel::Info,
                    "session",
                    Some(*id),
                    format!("task completed: {name}"),
                );
            }
            SessionEvent::Error { id, name, message } => {
                self.log(
                    LogLevel::Error,
                    "session",
                    Some(*id),
                    format!("{name}: {message}"),
                );
            }
            SessionEvent::Removed { id, name } => {
                self.log(
                    LogLevel::Info,
                    "session",
                    Some(*id),
                    format!("task removed: {name}"),
                );
            }
        }
        let _ = self.events_tx.send(event);
    }

    fn emit_events(&self, events: Vec<SessionEvent>) {
        for event in events {
            self.emit_event(event);
        }
    }

    pub(super) fn set_status(&self, status: TorrentStatus) {
        let events = {
            let Ok(mut statuses) = self.statuses.lock() else {
                return;
            };
            let events = transition_events(statuses.get(&status.id), &status);
            let mut status = status;
            if let Some(existing) = statuses.get(&status.id) {
                status.seeding_seconds = existing.seeding_seconds;
                status.completed_count = existing.completed_count;
            }
            self.log_status_change(statuses.get(&status.id), &status);
            statuses.insert(status.id, status);
            events
        };
        self.emit_events(events);
    }

    /// 仅当该 torrent 当前任务代际匹配时写入状态；用于忽略已中止旧任务的滞后写入。
    /// 持有 `generations` 锁的同时获取 `statuses` 锁（固定锁序 generations -> statuses），
    /// 避免代际检查与状态写入之间被并发的暂停/恢复插入。
    /// 只有代际匹配且实际写入时才在释放锁后广播状态跃迁事件。
    pub(super) fn set_status_for(&self, generation: u64, status: TorrentStatus) {
        let events = {
            let Ok(generations) = self.generations.lock() else {
                return;
            };
            if generations.get(&status.id).copied() != Some(generation) {
                return;
            }
            let Ok(mut statuses) = self.statuses.lock() else {
                return;
            };
            // 类别/标签由元数据变更命令维护，任务状态发布不得覆盖已有元数据。
            let mut status = status;
            if let Some((category, tags)) = statuses
                .get(&status.id)
                .map(|existing| (existing.category.clone(), existing.tags.clone()))
            {
                status.category = category;
                status.tags = tags;
            }
            // 累计做种时长/完成次数由统计结算维护，任务状态发布不得覆盖。
            if let Some(existing) = statuses.get(&status.id) {
                status.seeding_seconds = existing.seeding_seconds;
                status.completed_count = existing.completed_count;
            }
            let events = transition_events(statuses.get(&status.id), &status);
            self.log_status_change(statuses.get(&status.id), &status);
            statuses.insert(status.id, status);
            events
        };
        self.emit_events(events);
    }

    /// 当前任务代际是否仍对应 `id`；用于在写入共享详情前忽略已中止旧任务的滞后更新。
    /// 仅锁 `generations`，调用方不得持有其他 Session 锁。
    pub(super) fn is_current_generation(&self, id: TorrentId, generation: u64) -> bool {
        self.generations
            .lock()
            .map(|generations| generations.get(&id).copied() == Some(generation))
            .unwrap_or(false)
    }

    /// 若指定代际仍是当前代际，则移除 tasks 中的句柄（用于暂停态 recheck 完成后的自清理）。
    /// 仅锁 generations -> tasks（固定锁序），不 abort 正在运行的自身任务。
    pub(super) fn remove_task_handle_if_generation(&self, id: TorrentId, generation: u64) {
        let Ok(generations) = self.generations.lock() else {
            return;
        };
        if generations.get(&id).copied() != Some(generation) {
            return;
        }
        if let Ok(mut tasks) = self.tasks.lock() {
            tasks.remove(&id);
        }
    }

    pub(super) fn config(&self) -> SessionConfig {
        self.config
            .lock()
            .map(|config| config.clone())
            .unwrap_or_default()
    }

    /// 对外通告端口：实际监听端口优先；未监听时退回配置值（配置为 0 再退默认端口）。
    pub(super) fn announce_port(&self) -> u16 {
        let bound = self.bound_port.load(Ordering::Relaxed);
        if bound != 0 {
            return bound;
        }
        match self.config().listen_port {
            0 => DEFAULT_LISTEN_PORT,
            port => port,
        }
    }

    /// IP 过滤统一入口：出站拨号（tracker/DHT/PEX/LSD 提供的地址）、入站 accept
    /// 与 DHT 查询目标都必须经过这里。
    ///
    /// M5 Task 11 接入 `ipfilter::IpFilter` 前的占位实现：当前恒返回 `true`（放行），
    /// 不改变任何既有连接行为；Task 11 将在此读取 `config.ip_filter_enabled`
    /// 与热重载后的过滤表并返回 `allows(addr)`。
    #[allow(dead_code)]
    pub(super) fn peer_allowed(&self, addr: std::net::IpAddr) -> bool {
        let _ = addr;
        true
    }

    /// 启动入站监听（Session 构造时在 tokio 上下文中调用）。
    fn start_listener(self: &Arc<Self>, configured_port: u16) {
        let port = if configured_port == 0 {
            DEFAULT_LISTEN_PORT
        } else {
            configured_port
        };
        match bind_listener(port) {
            Ok((listener, actual)) => {
                let task = spawn_tcp_listener(Arc::clone(self), listener);
                if let Ok(mut guard) = self.listener.lock() {
                    *guard = Some(task);
                }
                self.bound_port.store(actual, Ordering::Relaxed);
            }
            Err(message) => {
                self.record_listener_error(&format!("listen on {port} failed: {message}"));
                self.bound_port.store(0, Ordering::Relaxed);
            }
        }
    }

    /// 端口变更时先绑定新监听，成功后再关闭旧监听；新端口全部失败则保留旧监听并记录错误。
    fn rebind_listener(self: &Arc<Self>, configured_port: u16) {
        let port = if configured_port == 0 {
            DEFAULT_LISTEN_PORT
        } else {
            configured_port
        };
        match bind_listener(port) {
            Ok((listener, actual)) => {
                let new_task = spawn_tcp_listener(Arc::clone(self), listener);
                let old_task = {
                    let Ok(mut guard) = self.listener.lock() else {
                        return;
                    };
                    std::mem::replace(&mut *guard, Some(new_task))
                };
                if let Some(old_task) = old_task {
                    old_task.abort();
                }
                self.bound_port.store(actual, Ordering::Relaxed);
            }
            Err(message) => {
                self.record_listener_error(&format!(
                    "rebind listen on {port} failed: {message}"
                ));
            }
        }
    }

    fn record_listener_error(&self, message: &str) {
        if let Ok(mut errors) = self.load_errors.lock() {
            errors.push(message.to_owned());
        }
    }

    /// 注册某 torrent 任务的入站通道，返回接收端供任务消费。
    pub(super) fn register_inbound(&self, id: TorrentId) -> mpsc::Receiver<InboundPeer> {
        let (tx, rx) = mpsc::channel(INBOUND_CHANNEL_CAPACITY);
        if let Ok(mut inbound) = self.inbound.lock() {
            inbound.insert(id, tx);
        }
        rx
    }

    /// 注销某 torrent 任务的入站通道（任务结束 / 暂停 / 移除时调用）。
    pub(super) fn unregister_inbound(&self, id: TorrentId) {
        if let Ok(mut inbound) = self.inbound.lock() {
            inbound.remove(&id);
        }
    }

    /// 注册某 torrent 任务的 peer 提示通道（DHT/LSD 发现的地址），返回接收端。
    pub(super) fn register_peer_hints(&self, id: TorrentId) -> mpsc::Receiver<SocketAddr> {
        let (tx, rx) = mpsc::channel(PEER_HINT_CHANNEL_CAPACITY);
        if let Ok(mut hints) = self.peer_hints.lock() {
            hints.insert(id, tx);
        }
        rx
    }

    /// 注销某 torrent 任务的 peer 提示通道（任务结束 / 暂停 / 移除时调用）。
    pub(super) fn unregister_peer_hints(&self, id: TorrentId) {
        if let Ok(mut hints) = self.peer_hints.lock() {
            hints.remove(&id);
        }
    }

    /// 当前已启动的 DHT 节点（未启用/未启动完成时为 None）。
    pub(super) fn dht_node(&self) -> Option<Arc<DhtNode>> {
        self.dht
            .lock()
            .ok()
            .and_then(|dht| dht.as_ref().map(|runtime| Arc::clone(&runtime.node)))
    }

    /// DHT 是否正在异步启动（供磁力发现等待节点就绪）。
    pub(super) fn dht_start_pending(&self) -> bool {
        self.dht_starting.load(Ordering::Relaxed)
    }

    /// 写入 DHT 状态描述（`None` 表示已启用且无异常）。
    ///
    /// 状态变化时写入一条结构化日志（DHT 状态变化埋点）。
    fn set_dht_status(&self, status: Option<String>) {
        let changed = {
            let Ok(mut current) = self.dht_status.lock() else {
                return;
            };
            let changed = *current != status;
            *current = status.clone();
            changed
        };
        if changed {
            let message = status.unwrap_or_else(|| "已启用".to_owned());
            self.log(LogLevel::Info, "dht", None, format!("status: {message}"));
        }
    }

    /// 快照中的 DHT 字段：路由表节点数与状态描述。
    fn dht_snapshot_fields(&self) -> (usize, Option<String>) {
        let nodes = self
            .dht
            .lock()
            .ok()
            .and_then(|dht| dht.as_ref().map(|runtime| runtime.node.node_count()))
            .unwrap_or(0);
        let status = self
            .dht_status
            .lock()
            .ok()
            .and_then(|status| status.clone());
        (nodes, status)
    }

    /// 唤醒 DHT 服务立即执行一轮发现/announce（任务增删或配置变化时调用）。
    fn trigger_dht_wake(&self) {
        if let Ok(dht) = self.dht.lock() {
            if let Some(runtime) = dht.as_ref() {
                runtime.service.wake();
            }
        }
    }

    /// 按当前配置启动 DHT（幂等）：异步绑定 UDP 端口、引导并启动服务循环。
    ///
    /// `dht_enabled` 关闭、测试进程未显式开启自动发现、或当前无 tokio runtime 时为空操作。
    fn ensure_dht(self: &Arc<Self>) {
        let config = self.config();
        if !config.dht_enabled {
            self.set_dht_status(Some("DHT 已禁用".to_owned()));
            return;
        }
        if !discovery_auto_start_enabled() {
            return;
        }
        if self.dht.lock().map(|dht| dht.is_some()).unwrap_or(false) {
            return;
        }
        if self.dht_starting.swap(true, Ordering::SeqCst) {
            return;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            self.dht_starting.store(false, Ordering::SeqCst);
            return;
        };
        let epoch = self.dht_epoch.load(Ordering::SeqCst);
        self.set_dht_status(Some("DHT 正在启动…".to_owned()));
        let inner = Arc::clone(self);
        handle.spawn(async move {
            let outcome = start_dht_node(&inner, epoch).await;
            inner.dht_starting.store(false, Ordering::SeqCst);
            if epoch != inner.dht_epoch.load(Ordering::SeqCst) {
                return;
            }
            if let Err(message) = outcome {
                inner.set_dht_status(Some(message));
            }
        });
    }

    /// 停止 DHT 服务并释放 UDP 端口；过期启动任务会因代数变化放弃安装。
    fn stop_dht(&self) {
        self.dht_epoch.fetch_add(1, Ordering::SeqCst);
        self.dht_starting.store(false, Ordering::SeqCst);
        if let Ok(mut dht) = self.dht.lock() {
            if let Some(runtime) = dht.take() {
                runtime.service.shutdown();
            }
        }
        if self.config().dht_enabled {
            self.set_dht_status(None);
        } else {
            self.set_dht_status(Some("DHT 已禁用".to_owned()));
        }
    }

    /// 关闭当前监听任务（Session Drop 时调用）。
    pub(super) fn shutdown_listener(&self) {
        if let Ok(mut guard) = self.listener.lock() {
            if let Some(task) = guard.take() {
                task.abort();
            }
        }
        self.bound_port.store(0, Ordering::Relaxed);
    }

    pub(super) fn peer_id(&self) -> [u8; 20] {
        self.peer_id
    }

    pub(super) fn download_slots(&self) -> Arc<Semaphore> {
        Arc::clone(&self.download_slots)
    }

    pub(super) fn seed_slots(&self) -> Arc<Semaphore> {
        Arc::clone(&self.seed_slots)
    }

    /// 记录一条加载/恢复错误（BF-STORE-02/03 复用）。
    pub(super) fn record_load_error(&self, message: String) {
        if let Ok(mut errors) = self.load_errors.lock() {
            errors.push(message);
        }
    }

    /// 读取磁盘上的 resume 位图；无持久化目录时返回全 false。
    ///
    /// BF-STORE-03：resume 读取失败或位图长度/hex 损坏时，不再静默重置为全 false——
    /// 记录 load_error 并把坏 resume 备份为 `.corrupt-<ts>`，随后按全 false 继续续传。
    pub(super) fn load_resume_owned(&self, meta: &TorrentMeta, piece_count: usize) -> Vec<bool> {
        let Some(persistence) = &self.persistence else {
            return vec![false; piece_count];
        };
        let resume = match persistence.load_resume(&meta.info_hash) {
            Ok(Some(resume)) => resume,
            Ok(None) => return vec![false; piece_count],
            Err(err) => {
                self.record_load_error(format!(
                    "{}: failed to load resume data: {err}",
                    meta.info_hash
                ));
                // 仅内容损坏（JSON/版本/哈希/优先级）才备份坏文件；纯 I/O 错误（目录占用、
                // 共享冲突、权限不足）不移动源文件，避免把调用方刻意制造的写入阻塞物移走。
                if !matches!(err, store::StoreError::Io(_)) {
                    let _ = persistence.backup_corrupt_resume(&meta.info_hash);
                }
                return vec![false; piece_count];
            }
        };
        match store::unpack_bitfield(&resume.owned_bitfield, piece_count) {
            Ok(bits) => bits,
            Err(err) => {
                self.record_load_error(format!(
                    "{}: corrupt owned bitfield: {err}",
                    meta.info_hash
                ));
                let _ = persistence.backup_corrupt_resume(&meta.info_hash);
                vec![false; piece_count]
            }
        }
    }

    pub(super) fn download_limiter(&self) -> Arc<RateLimiter> {
        Arc::clone(&self.download_limiter)
    }

    pub(super) fn upload_limiter(&self) -> Arc<RateLimiter> {
        Arc::clone(&self.upload_limiter)
    }

    /// 按条目快照把暂停标志（以及 resume 当前位图/优先级）立即落盘；
    /// 磁力任务写入 `.magnet.json` 的状态字段。无持久化目录时为空操作。
    pub(super) fn persist_target_state(
        &self,
        target: &PersistTarget,
        paused: bool,
    ) -> Result<(), StoreError> {
        match target {
            PersistTarget::Torrent {
                id,
                meta,
                storage,
                priorities,
                save_path,
                category,
                tags,
            } => {
                let piece_count = storage.piece_count() as usize;
                let owned = self.load_resume_owned(meta, piece_count);
                self.save_progress(
                    *id,
                    meta,
                    storage,
                    &owned,
                    priorities,
                    paused,
                    save_path,
                    category.as_deref(),
                    tags,
                )
            }
            PersistTarget::Magnet {
                magnet,
                save_path,
                category,
                tags,
            } => {
                if let Some(persistence) = &self.persistence {
                    persistence.save_magnet_state_with_meta(
                        magnet,
                        save_path,
                        paused,
                        category.as_deref(),
                        tags,
                    )?;
                }
                Ok(())
            }
        }
    }

    /// 保存当前已校验分片位图、文件元数据、文件优先级、暂停标志、类别/标签与
    /// 每任务累计统计到 resume 文件；无持久化目录时为空操作。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn save_progress(
        &self,
        id: TorrentId,
        meta: &TorrentMeta,
        storage: &TorrentStorage,
        owned: &[bool],
        priorities: &[FilePriority],
        paused: bool,
        save_path: &Path,
        category: Option<&str>,
        tags: &[String],
    ) -> Result<(), StoreError> {
        let Some(persistence) = &self.persistence else {
            return Ok(());
        };
        let files = storage.file_stats()?;
        let task_stats = self
            .task_accounting
            .lock()
            .ok()
            .and_then(|accounting| accounting.get(&id).map(|entry| entry.stats.clone()))
            .unwrap_or_default();
        let resume = ResumeData {
            version: RESUME_VERSION,
            info_hash: meta.info_hash.to_hex(),
            save_path: save_path.to_path_buf(),
            owned_bitfield: pack_bitfield(owned),
            files: files
                .into_iter()
                .map(|(path, length, modified)| store::ResumeFile {
                    path,
                    length,
                    modified,
                })
                .collect(),
            file_priorities: priorities
                .iter()
                .map(|priority| priority.as_u8())
                .collect(),
            paused,
            category: category.map(str::to_owned),
            tags: tags.to_vec(),
            stats: task_stats,
        };
        persistence.save_resume(&resume)
    }

    /// 读取条目保存的类别/标签/保存路径（条目缺失或锁失败时退回给定路径）。
    fn entry_metadata_snapshot(
        &self,
        id: TorrentId,
        fallback_save_path: &Path,
    ) -> (PathBuf, Option<String>, Vec<String>) {
        match self.entries.lock() {
            Ok(entries) => match entries.get(&id) {
                Some(entry) => (
                    entry.save_path.clone(),
                    entry.category.clone(),
                    entry.tags.clone(),
                ),
                None => (fallback_save_path.to_path_buf(), None, Vec::new()),
            },
            Err(_) => (fallback_save_path.to_path_buf(), None, Vec::new()),
        }
    }

    fn categories_snapshot(&self) -> Vec<String> {
        self.categories
            .lock()
            .map(|categories| categories.clone())
            .unwrap_or_default()
    }

    fn auto_rules_snapshot(&self) -> Vec<AutoRule> {
        self.auto_rules
            .lock()
            .map(|rules| rules.clone())
            .unwrap_or_default()
    }

    fn rss_items_snapshot(&self) -> Vec<rss::RssItemStatus> {
        self.rss_items
            .lock()
            .map(|items| items.clone())
            .unwrap_or_default()
    }

    fn rss_history_snapshot(&self) -> rss::RssHistory {
        self.rss_history
            .lock()
            .map(|history| history.clone())
            .unwrap_or_default()
    }

    fn search_plugins_snapshot(&self) -> Vec<search::SearchPluginInfo> {
        self.search_engine
            .lock()
            .ok()
            .and_then(|engine| engine.as_ref().map(|engine| engine.plugin_infos()))
            .unwrap_or_default()
    }

    // ---- M6 Task 7：结构化日志 -------------------------------------------------

    /// 写入一条结构化日志：低于当前最低记录级别的日志被直接丢弃。
    ///
    /// 永不 panic：锁中毒时静默跳过；文件写入失败由 log::LogService 自行计数。
    fn log(
        &self,
        level: LogLevel,
        target: &'static str,
        torrent: Option<TorrentId>,
        message: impl AsRef<str>,
    ) {
        let min = self
            .log_min_level
            .lock()
            .map(|level| *level)
            .unwrap_or(LogLevel::Info);
        if level < min {
            return;
        }
        if let Ok(mut service) = self.log_service.lock() {
            service.push(level, target, torrent, message.as_ref());
        }
    }

    /// 当前最低记录级别。
    fn log_min_level(&self) -> LogLevel {
        self.log_min_level
            .lock()
            .map(|level| *level)
            .unwrap_or(LogLevel::Info)
    }

    /// 设置最低记录级别（不落盘；持久化由 Session::set_log_level 负责）。
    fn set_log_min_level(&self, level: LogLevel) {
        if let Ok(mut slot) = self.log_min_level.lock() {
            *slot = level;
        }
    }

    /// 安装或移除日志文件输出端。
    ///
    /// 打开失败只记录警告并保持无文件输出，不影响会话可用性。
    fn install_log_sink(&self, enabled: bool) {
        if !enabled {
            if let Ok(mut service) = self.log_service.lock() {
                service.set_sink(None);
            }
            return;
        }
        let path = self.log_path.clone();
        match log::LogFileSink::open(&path) {
            Ok(sink) => {
                if let Ok(mut service) = self.log_service.lock() {
                    service.set_sink(Some(sink));
                }
                self.log(
                    LogLevel::Info,
                    "log",
                    None,
                    format!("log file enabled: {}", path.display()),
                );
            }
            Err(err) => {
                self.log(
                    LogLevel::Warn,
                    "log",
                    None,
                    format!("failed to open log file {}: {err}", path.display()),
                );
            }
        }
    }

    /// 任务状态跃迁埋点：状态变化与 peer 连接/断开。
    fn log_status_change(&self, old: Option<&TorrentStatus>, new: &TorrentStatus) {
        let Some(old) = old else {
            return;
        };
        if old.state != new.state {
            self.log(
                LogLevel::Info,
                "session",
                Some(new.id),
                format!("state: {:?} -> {:?}", old.state, new.state),
            );
        }
        if old.connected_peers != new.connected_peers {
            let message = if new.connected_peers > old.connected_peers {
                format!(
                    "peer connected ({} -> {})",
                    old.connected_peers, new.connected_peers
                )
            } else {
                format!(
                    "peer disconnected ({} -> {})",
                    old.connected_peers, new.connected_peers
                )
            };
            self.log(LogLevel::Info, "session", Some(new.id), message);
        }
    }

    /// tracker 通告结果埋点：对比详情中的通告消息，变化时记录一条日志。
    ///
    /// 详情锁与条目锁不同时持有（先复制句柄再逐个加锁），避免与其他路径的
    /// generations -> statuses -> entries 锁序冲突。
    fn log_tracker_updates(&self) {
        let handles: Vec<(TorrentId, Arc<Mutex<TorrentDetails>>)> = {
            let Ok(entries) = self.entries.lock() else {
                return;
            };
            entries
                .iter()
                .map(|(id, entry)| (*id, Arc::clone(&entry.details)))
                .collect()
        };
        let mut current: BTreeMap<(TorrentId, String), String> = BTreeMap::new();
        for (id, details) in handles {
            let Ok(guard) = details.lock() else {
                continue;
            };
            for tracker in &guard.trackers {
                current.insert((id, tracker.url.clone()), tracker.message.clone());
            }
        }
        let Ok(mut previous) = self.tracker_messages.lock() else {
            return;
        };
        for ((id, url), message) in &current {
            match previous.get(&(*id, url.clone())) {
                Some(old) if old == message => {}
                Some(old) => self.log(
                    LogLevel::Info,
                    "tracker",
                    Some(*id),
                    format!("{url}: {old} -> {message}"),
                ),
                None => self.log(
                    LogLevel::Info,
                    "tracker",
                    Some(*id),
                    format!("{url}: {message}"),
                ),
            }
        }
        *previous = current;
    }

    // ---- M6 Task 7：累计统计 -------------------------------------------------

    /// 记录一次任务完成（累计完成次数与最近完成时间，并累加全局完成任务数）。
    fn record_completion(&self, id: TorrentId) {
        let at_ms = stats::unix_now_ms();
        if let Ok(mut accounting) = self.task_accounting.lock() {
            let entry = accounting.entry(id).or_default();
            entry.stats.record_completed(at_ms);
        }
        if let Ok(mut global) = self.global_stats.lock() {
            global.record_torrent_completed();
        }
    }

    /// 恢复每任务累计统计（来自 resume 文件；旧文件缺省为全零）。
    fn restore_task_stats(&self, id: TorrentId, stats: stats::TaskStats) {
        if let Ok(mut accounting) = self.task_accounting.lock() {
            let entry = accounting.entry(id).or_default();
            entry.stats = stats;
        }
    }

    /// 记录添加了一个任务（累加全局累计添加数）。
    fn record_torrent_added(&self) {
        if let Ok(mut global) = self.global_stats.lock() {
            global.record_torrent_added();
        }
    }

    /// 结算统计增量：每任务累计上传/下载、做种时长与全局累计。
    ///
    /// 由快照发布循环（250 ms）驱动；同时把做种时长与完成次数写回任务状态，
    /// 使 TorrentStatus 暴露累计值。
    fn account_stats(&self) {
        let elapsed = {
            let Ok(mut tick) = self.stats_tick.lock() else {
                return;
            };
            let now = Instant::now();
            let elapsed = now.saturating_duration_since(*tick);
            *tick = now;
            elapsed
        };
        let elapsed_millis = u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX);
        let statuses: Vec<TorrentStatus> = match self.statuses.lock() {
            Ok(statuses) => statuses.values().cloned().collect(),
            Err(_) => return,
        };
        if statuses.is_empty() {
            return;
        }
        let mut updates: Vec<(TorrentId, u64, u64)> = Vec::with_capacity(statuses.len());
        let mut global_delta = (0u64, 0u64);
        {
            let Ok(mut accounting) = self.task_accounting.lock() else {
                return;
            };
            for status in &statuses {
                let entry = accounting.entry(status.id).or_default();
                let uploaded = status.uploaded.saturating_sub(entry.last_uploaded);
                let downloaded = status.downloaded.saturating_sub(entry.last_downloaded);
                entry.last_uploaded = status.uploaded;
                entry.last_downloaded = status.downloaded;
                entry.stats.apply_delta(uploaded, downloaded);
                if status.state == TorrentState::Completed {
                    // 只在处于做种状态时累计做种时长（毫秒级累加，整秒边界入账）。
                    entry.seeding_millis = entry.seeding_millis.saturating_add(elapsed_millis);
                    let seconds = entry.seeding_millis / 1000;
                    if seconds > entry.stats.seeding_seconds {
                        entry
                            .stats
                            .add_seeding_seconds(seconds - entry.stats.seeding_seconds);
                    }
                }
                global_delta.0 = global_delta.0.saturating_add(uploaded);
                global_delta.1 = global_delta.1.saturating_add(downloaded);
                updates.push((
                    status.id,
                    entry.stats.seeding_seconds,
                    entry.stats.completed_count,
                ));
            }
        }
        let total_elapsed = {
            let Ok(mut total) = self.stats_elapsed.lock() else {
                return;
            };
            *total += elapsed;
            *total
        };
        if let Ok(mut global) = self.global_stats.lock() {
            global.apply_delta(global_delta.0, global_delta.1);
            global.total_uptime_seconds = total_elapsed.as_secs();
        }
        // 记账锁已释放，再写回任务状态（避免同时持有状态锁与记账锁）。
        if let Ok(mut statuses) = self.statuses.lock() {
            for (id, seeding_seconds, completed_count) in updates {
                if let Some(status) = statuses.get_mut(&id) {
                    status.seeding_seconds = seeding_seconds;
                    status.completed_count = completed_count;
                }
            }
        }
        self.save_global_stats();
    }

    /// 持久化全局统计到 stats.json（节流：距上次落盘不足 5 秒则跳过）。
    fn save_global_stats(&self) {
        let should_save = {
            let Ok(mut saved_at) = self.stats_saved_at.lock() else {
                return;
            };
            let now = Instant::now();
            if now.saturating_duration_since(*saved_at) < STATS_SAVE_INTERVAL {
                false
            } else {
                *saved_at = now;
                true
            }
        };
        if should_save {
            self.write_global_stats();
        }
    }

    /// 立即把全局统计写入 stats.json（无持久化目录时为空操作）。
    fn write_global_stats(&self) {
        let Some(persistence) = &self.persistence else {
            return;
        };
        let snapshot = match self.global_stats.lock() {
            Ok(global) => global.clone(),
            Err(_) => return,
        };
        if let Err(err) = persistence.save_stats(&snapshot) {
            self.log(
                LogLevel::Warn,
                "stats",
                None,
                format!("failed to persist stats.json: {err}"),
            );
        }
    }

    // ---- M6 Task 4：搜索插件 -------------------------------------------------

    /// 加载搜索插件目录（config.search_plugin_dir，缺省为 search/plugins）。
    ///
    /// 目录不存在时得到空插件列表并记录警告，不视为错误；单个插件非法只跳过该插件。
    fn ensure_search_engine(&self) {
        let dir = self
            .config()
            .search_plugin_dir
            .unwrap_or_else(|| PathBuf::from(DEFAULT_SEARCH_PLUGIN_DIR));
        match search::SearchEngine::load_plugins_report(&dir) {
            Ok(report) => {
                for warning in &report.warnings {
                    self.log(LogLevel::Warn, "search", None, warning.clone());
                }
                let engine = search::SearchEngine::new(report.plugins);
                if let Ok(mut slot) = self.search_engine.lock() {
                    *slot = Some(engine);
                }
            }
            Err(err) => {
                self.log(
                    LogLevel::Warn,
                    "search",
                    None,
                    format!(
                        "failed to load search plugins from {}: {err}",
                        dir.display()
                    ),
                );
                if let Ok(mut slot) = self.search_engine.lock() {
                    *slot = None;
                }
            }
        }
    }

    /// 记录一条 RSS 错误并保存到 rss_errors（有上限，避免无限增长）。
    fn record_rss_error(&self, message: String) {
        if let Ok(mut errors) = self.rss_errors.lock() {
            const MAX_ERRORS: usize = 256;
            if errors.len() >= MAX_ERRORS {
                errors.remove(0);
            }
            errors.push(message);
        }
    }

    /// RSS 调度使用的当前时间（Unix 毫秒）；测试可注入固定值。
    fn rss_now_ms(&self) -> i64 {
        if let Ok(hooks) = self.rss_test_hooks.lock() {
            if let Some(now) = hooks.now_ms {
                return now;
            }
        }
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|elapsed| i64::try_from(elapsed.as_millis()).ok())
            .unwrap_or(i64::MAX)
    }

    /// RSS 自动下载失败后的重试基准间隔（毫秒）。
    fn rss_retry_base_ms(&self) -> i64 {
        let base = self
            .rss_test_hooks
            .lock()
            .ok()
            .and_then(|hooks| hooks.retry_base)
            .unwrap_or(RSS_RETRY_BASE_DELAY);
        i64::try_from(base.as_millis()).unwrap_or(i64::MAX)
    }

    /// 记录某订阅的上次抓取时间（成功或失败均记录，避免故障订阅被高频重试）。
    fn mark_rss_refreshed(&self, feed_id: u64) {
        let now = self.rss_now_ms();
        if let Ok(mut slots) = self.rss_last_refresh.lock() {
            slots.insert(feed_id, now);
        }
    }

    /// 查找某订阅条目的状态记录。
    fn find_rss_item(&self, feed_id: u64, guid: &str) -> Option<rss::RssItemStatus> {
        self.rss_items
            .lock()
            .ok()
            .and_then(|items| {
                items
                    .iter()
                    .find(|status| status.item.feed_id == feed_id && status.item.guid == guid)
                    .cloned()
            })
    }

    /// 写入/更新 RSS 条目状态（同一 feed_id + guid 只保留一条）。
    fn upsert_rss_item(&self, status: rss::RssItemStatus) {
        if let Ok(mut items) = self.rss_items.lock() {
            let matched = items.iter_mut().find(|existing| {
                existing.item.feed_id == status.item.feed_id
                    && existing.item.guid == status.item.guid
            });
            match matched {
                Some(existing) => *existing = status,
                None => items.push(status),
            }
        }
    }

    /// 记录一条去重历史并落盘（`rss_history.json`）。
    fn record_rss_history(&self, entry: rss::RssHistoryEntry) {
        let snapshot = {
            let Ok(mut history) = self.rss_history.lock() else {
                return;
            };
            history.record(entry);
            history.clone()
        };
        if let Some(persistence) = &self.persistence {
            if let Err(err) = persistence.save_rss_history(&snapshot) {
                self.record_rss_error(format!("failed to persist RSS history: {err}"));
            }
        }
    }

    /// 该条目当前是否允许再次自动下载（未到重试时间则不允许）。
    fn rss_retry_allowed(&self, feed_id: u64, guid: &str) -> bool {
        let now = self.rss_now_ms();
        self.rss_retry_at
            .lock()
            .ok()
            .and_then(|slots| slots.get(&(feed_id, guid.to_owned())).copied())
            .map(|ready_at| now >= ready_at)
            .unwrap_or(true)
    }

    /// 安排条目的下一次自动下载重试（间隔随重试次数递增；达上限后不再安排）。
    fn schedule_rss_retry(&self, feed_id: u64, guid: &str, retries: u32) {
        if retries >= rss::MAX_RSS_RETRIES {
            return;
        }
        let delay_ms = self
            .rss_retry_base_ms()
            .saturating_mul(i64::from(retries));
        let ready_at = self.rss_now_ms().saturating_add(delay_ms);
        if let Ok(mut slots) = self.rss_retry_at.lock() {
            slots.insert((feed_id, guid.to_owned()), ready_at);
        }
    }

    /// 启动 RSS 刷新调度任务（需要 tokio runtime；已在运行且未结束时为空操作）。
    ///
    /// 任务只持 `Weak<SessionInner>`，避免阻止 Session drop；订阅配置变更时
    /// 由 `Session::set_rss_feeds` 中止旧任务并重启。
    fn ensure_rss_scheduler(self: &Arc<Self>) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let Ok(mut slot) = self.rss_scheduler.lock() else {
            return;
        };
        if slot.as_ref().is_some_and(|task| !task.is_finished()) {
            return;
        }
        let weak = Arc::downgrade(self);
        let task = handle.spawn(async move {
            let mut interval = tokio::time::interval(RSS_SCHEDULER_TICK);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                interval.tick().await;
                let Some(inner) = weak.upgrade() else {
                    break;
                };
                // 借用句柄：析构时不执行会话清理（否则会 abort 所有 torrent 任务）。
                let session = Session {
                    inner: Arc::clone(&inner),
                    borrowed: true,
                };
                session.rss_scheduler_tick().await;
                drop(session);
                drop(inner);
            }
        });
        *slot = Some(task);
    }

    /// 中止 RSS 刷新调度任务（订阅配置变更时调用）。
    fn stop_rss_scheduler(&self) {
        if let Ok(mut slot) = self.rss_scheduler.lock() {
            if let Some(task) = slot.take() {
                task.abort();
            }
        }
    }

    /// 按当前规则集与匹配上下文改写添加选项：命中第一条启用且匹配的规则（id 升序）。
    /// 规则只覆盖其设置了 `Some` 的字段；`add_tags` 与现有标签合并后规范化。
    fn apply_rules_to_options(
        &self,
        options: &mut AddTorrentOptions,
        tracker: Option<&str>,
        name: &str,
    ) -> Result<(), SessionError> {
        let rules = self.auto_rules_snapshot();
        if rules.is_empty() {
            return Ok(());
        }
        let ctx = RuleContext::new(tracker, &options.save_path, name);
        let Some(rule) = meta::first_matching_rule(&rules, &ctx) else {
            return Ok(());
        };
        if let Some(save_path) = &rule.save_path {
            options.save_path = save_path.clone();
        }
        if let Some(start_paused) = rule.start_paused {
            options.start_paused = start_paused;
        }
        if let Some(category) = &rule.category {
            options.category = normalize_option_category(Some(category.as_str()))?;
        }
        if !rule.add_tags.is_empty() {
            let mut combined = options.tags.clone();
            combined.extend(rule.add_tags.iter().cloned());
            options.tags = normalize_tag_list(&combined)?;
        }
        Ok(())
    }

    /// 所有任务标签的并集（升序去重）。
    fn tags_snapshot(&self) -> Vec<String> {
        let Ok(entries) = self.entries.lock() else {
            return Vec::new();
        };
        let mut union = std::collections::BTreeSet::new();
        for entry in entries.values() {
            for tag in &entry.tags {
                union.insert(tag.clone());
            }
        }
        union.into_iter().collect()
    }

    /// 对单个任务元数据执行一次原子变更：在 `statuses -> entries` 锁内完成校验、
    /// 落盘与状态/条目/详情同步。返回是否实际发生变化。
    ///
    /// - torrent 条目：resume 写盘失败时内存不变并返回错误；
    /// - 磁力条目：best-effort 写入 `.magnet.json`，写盘失败不影响内存更新。
    fn mutate_entry_metadata(
        &self,
        id: TorrentId,
        mutate: impl FnOnce(&TorrentEntry) -> Result<(Option<String>, Vec<String>, PathBuf), SessionError>,
    ) -> Result<bool, SessionError> {
        let mut statuses = self
            .statuses
            .lock()
            .map_err(|_| SessionError::Internal("statuses lock poisoned".to_owned()))?;
        let mut entries = self
            .entries
            .lock()
            .map_err(|_| SessionError::Internal("entries lock poisoned".to_owned()))?;
        let Some(entry) = entries.get(&id) else {
            return Err(SessionError::UnknownTorrent(id));
        };
        if !statuses.contains_key(&id) {
            return Err(SessionError::UnknownTorrent(id));
        }
        let (category, tags, save_path) = mutate(entry)?;
        let changed =
            entry.category != category || entry.tags != tags || entry.save_path != save_path;
        if !changed {
            return Ok(false);
        }
        let paused = statuses
            .get(&id)
            .is_some_and(|status| status.state == TorrentState::Paused);
        if let (Some(meta), Some(storage)) = (entry.meta.as_ref(), entry.storage.as_ref()) {
            let piece_count = storage.piece_count() as usize;
            let owned = self.load_resume_owned(meta, piece_count);
            self.save_progress(
                id,
                meta,
                storage,
                &owned,
                &entry.priorities,
                paused,
                &save_path,
                category.as_deref(),
                &tags,
            )?;
        } else if let Some(magnet) = entry.magnet.as_ref() {
            if let Some(persistence) = &self.persistence {
                let _ = persistence.save_magnet_state_with_meta(
                    magnet,
                    &save_path,
                    paused,
                    category.as_deref(),
                    &tags,
                );
            }
        }
        let details = match entries.get_mut(&id) {
            Some(entry) => {
                entry.category = category.clone();
                entry.tags = tags.clone();
                entry.save_path = save_path.clone();
                Arc::clone(&entry.details)
            }
            None => return Err(SessionError::UnknownTorrent(id)),
        };
        if let Some(status) = statuses.get_mut(&id) {
            status.category = category.clone();
            status.tags = tags.clone();
            status.save_path = save_path.clone();
        }
        if let Ok(mut details) = details.lock() {
            details.category = category;
            details.tags = tags;
            details.save_path = save_path;
        }
        Ok(true)
    }

    /// 仅当任务代际仍对应当前代际时保存 resume。
    ///
    /// 持有 `generations` 锁期间完成代际检查与写盘：与 `set_status_for` 保持相同的
    /// `generations` -> `statuses` 锁序（`save_progress` 不获取任何其他 Session 锁），
    /// 从而保证 `set_file_priorities` / `remove_torrent` 移除代际后，旧任务的滞后保存不会
    /// 覆盖新 resume 或重建已删除的 `.resume.json`。
    pub(super) fn save_progress_if_current(
        &self,
        id: TorrentId,
        generation: u64,
        meta: &TorrentMeta,
        storage: &TorrentStorage,
        owned: &[bool],
        priorities: &[FilePriority],
        paused: bool,
    ) -> Result<(), StoreError> {
        let Ok(generations) = self.generations.lock() else {
            return Ok(());
        };
        if generations.get(&id).copied() != Some(generation) {
            return Ok(());
        }
        let (save_path, category, tags) =
            self.entry_metadata_snapshot(id, storage.save_path());
        self.save_progress(
            id,
            meta,
            storage,
            owned,
            priorities,
            paused,
            &save_path,
            category.as_deref(),
            &tags,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn persist_torrent(
        &self,
        id: TorrentId,
        meta: &TorrentMeta,
        storage: &TorrentStorage,
        priorities: &[FilePriority],
        paused: bool,
        save_path: &Path,
        category: Option<&str>,
        tags: &[String],
    ) -> Result<(), StoreError> {
        let Some(persistence) = &self.persistence else {
            return Ok(());
        };
        persistence.save_torrent(meta)?;
        if persistence.load_resume(&meta.info_hash)?.is_none() {
            let empty = vec![false; storage.piece_count() as usize];
            self.save_progress(
                id,
                meta,
                storage,
                &empty,
                priorities,
                paused,
                save_path,
                category,
                tags,
            )?;
        }
        Ok(())
    }

    /// 磁力任务获取并校验元数据后，写入条目与持久化（全 Normal 优先级），
    /// 原地重建详情中的文件/tracker/分片位图（保持同一 `Arc`），并更新状态中的名称/总长/分片数。
    ///
    /// 全程持有 `generations` 锁（固定锁序 generations -> statuses -> entries，与
    /// `remove_torrent` 相同）：代际校验、持久化写盘、条目/状态/详情更新与 MetadataLoaded
    /// 事件发送在锁内原子完成，`remove_torrent` / `set_file_priorities` 无法插入其间。
    /// 代际过期/缺失或条目/状态不存在时返回错误，且不产生任何落盘/内存副作用、不广播事件。
    /// 事件在仍持锁时广播，保证不会出现 Removed 之后又发出 MetadataLoaded 的顺序。
    pub(super) fn set_metadata(
        &self,
        id: TorrentId,
        generation: u64,
        meta: TorrentMeta,
        storage: Arc<TorrentStorage>,
    ) -> Result<(), String> {
        // 临界区返回 (错误信息, 需在锁外 best-effort 清理的孤儿 storage)。
        // BF-SC-10：磁力元数据阶段已创建数据文件但条目被 remove（或持久化失败）时，
        // 必须删除这些孤儿文件，避免文件复活/残留；代际过期时不删（可能已有更新任务接管）。
        let outcome: Result<(), (String, Option<Arc<TorrentStorage>>)> = (|| {
            let priorities = vec![FilePriority::Normal; meta.files.len()];
            let generations = self
                .generations
                .lock()
                .map_err(|_| ("generations lock poisoned".to_owned(), None))?;
            if generations.get(&id).copied() != Some(generation) {
                // 代际过期：可能是 pause/resume 后的新任务在同一 save_path 上重建 storage，
                // 绝不能删除，否则会删掉新任务的文件。
                return Err(("stale metadata generation".to_owned(), None));
            }
            let mut statuses = self
                .statuses
                .lock()
                .map_err(|_| ("statuses lock poisoned".to_owned(), None))?;
            let mut entries = self
                .entries
                .lock()
                .map_err(|_| ("entries lock poisoned".to_owned(), None))?;
            let (entry_save_path, entry_category, entry_tags) = match entries.get(&id) {
                Some(entry) => (
                    entry.save_path.clone(),
                    entry.category.clone(),
                    entry.tags.clone(),
                ),
                // 条目已被 remove 移除：本任务刚创建的 storage 是孤儿，安全清理。
                None => return Err(("torrent entry missing".to_owned(), Some(storage))),
            };
            let paused = match statuses.get(&id) {
                Some(status) => status.state == TorrentState::Paused,
                None => return Err(("torrent status missing".to_owned(), Some(storage))),
            };
            if let Err(err) = self.persist_torrent(
                id,
                &meta,
                &storage,
                &priorities,
                paused,
                &entry_save_path,
                entry_category.as_deref(),
                &entry_tags,
            ) {
                // 持久化失败且条目尚未更新：清理本次创建的孤儿数据文件。
                return Err((format!("persist torrent failed: {err}"), Some(storage)));
            }
            // 元数据已成功落盘为 .torrent + .resume.json：在同一临界区内删除 .magnet.json，
            // 避免重启时把同一任务再次当作磁力任务加载。teardown 只在该临界区成功路径执行。
            if let Some(persistence) = &self.persistence {
                let _ = persistence.remove_magnet(&meta.info_hash);
            }
            let Some(entry) = entries.get_mut(&id) else {
                return Err(("torrent entry missing".to_owned(), Some(storage)));
            };
            let Some(status) = statuses.get_mut(&id) else {
                return Err(("torrent status missing".to_owned(), Some(storage)));
            };
            entry.meta = Some(meta.clone());
            entry.storage = Some(Arc::clone(&storage));
            entry.magnet = None;
            entry.priorities = priorities;
            let details = Arc::clone(&entry.details);
            if let Ok(mut details) = details.lock() {
                details.name = meta.name.clone();
                details.info_hash = Some(meta.info_hash.to_hex());
                details.save_path = storage.save_path().to_path_buf();
                details.files = meta
                    .files
                    .iter()
                    .enumerate()
                    .map(|(index, file)| FileDetails {
                        index,
                        path: file.display_path(),
                        length: file.length,
                        downloaded: 0,
                        priority: FilePriority::Normal,
                    })
                    .collect();
                details.trackers = meta
                    .trackers
                    .iter()
                    .map(|url| TrackerDetails {
                        url: url.clone(),
                        message: "未通告".to_owned(),
                    })
                    .collect();
                details.peers.clear();
                details.pieces_owned = vec![false; storage.piece_count() as usize];
            }
            status.name = meta.name.clone();
            status.total_length = meta.total_length;
            status.total_pieces = storage.piece_count();
            status.selected_length = meta.total_length;
            status.selected_downloaded = 0;
            status.save_path = storage.save_path().to_path_buf();
            self.emit_event(SessionEvent::MetadataLoaded {
                id,
                name: meta.name.clone(),
            });
            Ok(())
        })();
        match outcome {
            Ok(()) => Ok(()),
            Err((message, cleanup)) => {
                // 锁已随闭包结束释放，在锁外做磁盘清理（BF-SC-10）。
                if let Some(storage) = cleanup {
                    let _ = storage.delete_files();
                }
                Err(message)
            }
        }
    }

    /// 以代际门控把当前 torrent 状态置为 Failed（用于磁力元数据阶段失败）。
    /// 仅在代际匹配且状态首次进入 Failed 时广播 Error 事件。
    pub(super) fn fail_torrent(&self, generation: u64, id: TorrentId, message: String) {
        let events = {
            let Ok(generations) = self.generations.lock() else {
                return;
            };
            if generations.get(&id).copied() != Some(generation) {
                return;
            }
            let Ok(mut statuses) = self.statuses.lock() else {
                return;
            };
            let mut events = Vec::new();
            if let Some(status) = statuses.get_mut(&id) {
                let was_failed = status.state == TorrentState::Failed;
                status.state = TorrentState::Failed;
                status.error = Some(message.clone());
                if !was_failed {
                    events.push(SessionEvent::Error {
                        id,
                        name: status.name.clone(),
                        message,
                    });
                }
            }
            events
        };
        self.emit_events(events);
    }

    /// 采样当前状态与速率：更新 `rate_tracker` 中每个任务的速率样本并移除已消失的任务。
    fn sample_snapshot(&self) -> SessionSnapshot {
        // 统计结算与 tracker 通告埋点（与快照同频；不持有其他 Session 锁）。
        self.account_stats();
        self.log_tracker_updates();
        let now = Instant::now();
        let mut torrents = self
            .statuses
            .lock()
            .map(|statuses| statuses.values().cloned().collect::<Vec<_>>())
            .unwrap_or_default();
        let categories = self.categories_snapshot();
        let tags = self.tags_snapshot();
        let auto_rules = self.auto_rules_snapshot();
        let Ok(mut tracker) = self.rate_tracker.lock() else {
            return SessionSnapshot {
                torrents,
                categories,
                tags,
                auto_rules,
                ..Default::default()
            };
        };
        for status in &mut torrents {
            match tracker.get_mut(&status.id) {
                Some(previous) => {
                    let elapsed = now.saturating_duration_since(previous.sampled_at);
                    let download_rate = details::compute_rate(
                        previous.downloaded,
                        status.downloaded,
                        elapsed,
                    );
                    let upload_rate =
                        details::compute_rate(previous.uploaded, status.uploaded, elapsed);
                    previous.downloaded = status.downloaded;
                    previous.uploaded = status.uploaded;
                    previous.sampled_at = now;
                    previous.download_rate = download_rate;
                    previous.upload_rate = upload_rate;
                    status.download_rate = download_rate;
                    status.upload_rate = upload_rate;
                }
                None => {
                    tracker.insert(
                        status.id,
                        RateState {
                            downloaded: status.downloaded,
                            uploaded: status.uploaded,
                            sampled_at: now,
                            download_rate: 0,
                            upload_rate: 0,
                        },
                    );
                }
            }
        }
        let alive: HashSet<TorrentId> = torrents.iter().map(|status| status.id).collect();
        tracker.retain(|id, _| alive.contains(id));
        let (dht_nodes, dht_status) = self.dht_snapshot_fields();
        let (alt_limits_active, effective_download_limit, effective_upload_limit) =
            self.bandwidth_snapshot_fields();
        SessionSnapshot {
            torrents,
            dht_nodes,
            dht_status,
            categories,
            tags,
            auto_rules,
            alt_limits_active,
            effective_download_limit,
            effective_upload_limit,
            rss_feeds: self.config().rss_feeds,
            rss_items: self.rss_items_snapshot(),
            search_plugins: self.search_plugins_snapshot(),
            ..Default::default()
        }
    }

    /// 启动 250 ms 快照发布任务（需要 tokio runtime；已运行时为空操作）。
    /// 任务只持 `Weak<SessionInner>`，等待下一次 tick 期间不持有强引用，避免阻止 Session drop。
    fn ensure_publisher(self: &Arc<Self>) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let Ok(mut publisher) = self.publisher.lock() else {
            return;
        };
        if publisher
            .as_ref()
            .is_some_and(|task| !task.is_finished())
        {
            return;
        }
        let weak = Arc::downgrade(self);
        let task = handle.spawn(async move {
            let mut interval = tokio::time::interval(SNAPSHOT_INTERVAL);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                interval.tick().await;
                let Some(inner) = weak.upgrade() else {
                    break;
                };
                let snapshot = inner.sample_snapshot();
                inner.snapshot_tx.send_replace(Arc::new(snapshot));
                drop(inner);
            }
        });
        *publisher = Some(task);
    }

    fn stop_publisher(&self) {
        if let Ok(mut publisher) = self.publisher.lock() {
            if let Some(task) = publisher.take() {
                task.abort();
            }
        }
    }

    /// 同步发布一次状态快照（带宽调度/替代限速变化后立即广播）。
    fn publish_snapshot(&self) {
        let snapshot = self.sample_snapshot();
        self.snapshot_tx.send_replace(Arc::new(snapshot));
    }

    /// 启动 ~1s 周期的带宽调度求值任务（需要 tokio runtime；已运行时为空操作）。
    /// 任务只持 `Weak<SessionInner>`，避免阻止 Session drop；启用调度或测试注入时间时
    /// 由 [`Session::ensure_scheduler`] 主动触发一次立即求值。
    fn ensure_scheduler(self: &Arc<Self>) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let Ok(mut slot) = self.scheduler_task.lock() else {
            return;
        };
        if slot.as_ref().is_some_and(|task| !task.is_finished()) {
            return;
        }
        let weak = Arc::downgrade(self);
        let task = handle.spawn(async move {
            let mut interval = tokio::time::interval(SCHEDULER_INTERVAL);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                interval.tick().await;
                let Some(inner) = weak.upgrade() else {
                    break;
                };
                let now = inner.schedule_now();
                inner.evaluate_schedule_at(now);
                drop(inner);
            }
        });
        *slot = Some(task);
    }

    fn stop_scheduler(&self) {
        if let Ok(mut slot) = self.scheduler_task.lock() {
            if let Some(task) = slot.take() {
                task.abort();
            }
        }
    }

    fn save_config(&self) -> Result<(), StoreError> {
        if let Some(persistence) = &self.persistence {
            persistence.save_config(&self.config())?;
        }
        Ok(())
    }

    /// 当前调度求值使用的本地时间：测试注入值优先，否则读取真实本地时钟。
    fn schedule_now(&self) -> NaiveDateTime {
        self.test_schedule_now
            .lock()
            .ok()
            .and_then(|guard| *guard)
            .unwrap_or_else(|| Local::now().naive_local())
    }

    /// 当前调度决策（命中条目及其限速）。
    fn schedule_decision(&self) -> ResolvedLimits {
        self.schedule_decision
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }

    /// 快照中的带宽状态：替代限速是否生效与当前实际生效的上下行限速。
    fn bandwidth_snapshot_fields(&self) -> (bool, Option<u64>, Option<u64>) {
        let decision = self.schedule_decision();
        let alt_active = if decision.is_matched() {
            decision.use_alt_limits
        } else {
            self.config().alt_limits_enabled
        };
        (
            alt_active,
            self.download_limiter.limit(),
            self.upload_limiter.limit(),
        )
    }

    /// 按当前配置与给定时间求值调度并应用限速。
    ///
    /// 常规限速保持在 `config.download_limit` / `config.upload_limit`；替代限速保持在
    /// `config.alt_*`。生效优先级：命中调度 > 用户替代开关 > 常规限速。
    /// 仅在生效值实际变化时更新限速器（避免每秒不必要的重置）并广播状态快照。
    fn evaluate_schedule_at(&self, now: NaiveDateTime) {
        let config = self.config();
        let resolved = config.schedule.resolve_at(now);
        let (download, upload) = if resolved.is_matched() {
            if resolved.use_alt_limits {
                (config.alt_download_limit, config.alt_upload_limit)
            } else {
                (resolved.download_limit, resolved.upload_limit)
            }
        } else if config.alt_limits_enabled {
            (config.alt_download_limit, config.alt_upload_limit)
        } else {
            (config.download_limit, config.upload_limit)
        };
        let previous = self.schedule_decision();
        let changed = previous != resolved
            || self.download_limiter.limit() != download
            || self.upload_limiter.limit() != upload;
        if !changed {
            return;
        }
        self.download_limiter.set_limit(download);
        self.upload_limiter.set_limit(upload);
        if let Ok(mut decision) = self.schedule_decision.lock() {
            *decision = resolved;
        }
        self.publish_snapshot();
    }
}

/// DHT 服务循环时序：默认值可被测试钩子（[`Session::set_test_dht_timing`]）或环境变量覆盖。
fn dht_service_config() -> DhtServiceConfig {
    let mut config = DhtServiceConfig::default();
    let env_timing = || {
        let read = |name: &str| {
            std::env::var(name)
                .ok()
                .and_then(|value| value.parse::<u64>().ok())
        };
        (
            read("RUST_TORRENT_DHT_TICK_MS").unwrap_or(0),
            read("RUST_TORRENT_DHT_ANNOUNCE_MS").unwrap_or(0),
            read("RUST_TORRENT_DHT_REFRESH_MS").unwrap_or(0),
        )
    };
    let timing = TEST_DHT_TIMING.get().copied().unwrap_or_else(env_timing);
    let (tick, announce, refresh) = timing;
    if tick > 0 {
        config.tick = Duration::from_millis(tick);
    }
    if announce > 0 {
        config.announce_interval = Duration::from_millis(announce);
    }
    if refresh > 0 {
        config.refresh_interval = Duration::from_millis(refresh);
    }
    config
}

/// 解析内置公共引导节点主机名（配置未注入 `dht_bootstrap` 时使用）。
async fn resolve_public_bootstrap() -> Vec<SocketAddr> {
    let mut addrs = Vec::new();
    for (host, port) in dht::BOOTSTRAP_NODES {
        match tokio::net::lookup_host((*host, *port)).await {
            Ok(resolved) => addrs.extend(resolved.filter(SocketAddr::is_ipv4)),
            Err(_) => {}
        }
    }
    addrs
}

/// 绑定 DHT UDP 节点、安装到 `SessionInner`、启动服务循环并引导路由表。
///
/// 绑定优先使用实际 TCP 监听端口（与常见客户端一致），失败时回退临时端口并记录原因。
async fn start_dht_node(inner: &Arc<SessionInner>, epoch: u64) -> Result<(), String> {
    let config = inner.config();
    let desired_port = match inner.bound_port.load(Ordering::Relaxed) {
        0 => config.listen_port,
        port => port,
    };
    let wildcard = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), desired_port);
    let node = match DhtNode::bind(wildcard).await {
        Ok(node) => node,
        Err(first) => {
            inner.record_load_error(format!(
                "dht bind on udp {desired_port} failed: {first}; falling back to an ephemeral port"
            ));
            let fallback = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0);
            DhtNode::bind(fallback)
                .await
                .map_err(|err| format!("DHT 启动失败：绑定 UDP 端口失败（{first}；回退端口也失败：{err}）"))?
        }
    };
    if epoch != inner.dht_epoch.load(Ordering::SeqCst) {
        return Ok(());
    }
    let node = Arc::new(node);
    let hooks: Arc<dyn DhtHooks> = Arc::new(SessionDhtHooks {
        inner: Arc::downgrade(inner),
    });
    let service = DhtService::spawn(Arc::clone(&node), hooks, dht_service_config());
    {
        let Ok(mut slot) = inner.dht.lock() else {
            service.shutdown();
            return Err("DHT 启动失败：dht 锁已损坏".to_owned());
        };
        if epoch != inner.dht_epoch.load(Ordering::SeqCst) || !inner.config().dht_enabled {
            service.shutdown();
            return Ok(());
        }
        *slot = Some(DhtRuntime {
            node: Arc::clone(&node),
            service,
        });
    }
    inner.set_dht_status(Some("DHT 正在引导…".to_owned()));
    // 启动后立即唤醒一轮发现/announce（引导完成前查询可能为空，后续 tick 会重试）。
    inner.trigger_dht_wake();

    let bootstrap = if config.dht_bootstrap.is_empty() {
        resolve_public_bootstrap().await
    } else {
        config.dht_bootstrap.clone()
    };
    let failures = node.bootstrap_many(&bootstrap).await;
    if epoch != inner.dht_epoch.load(Ordering::SeqCst) {
        return Ok(());
    }
    if bootstrap.is_empty() {
        inner.set_dht_status(Some("DHT 引导失败：没有可用的引导地址".to_owned()));
    } else if failures.len() == bootstrap.len() {
        let detail = failures
            .iter()
            .map(|failure| format!("{}: {}", failure.addr, failure.error))
            .collect::<Vec<_>>()
            .join("; ");
        inner.set_dht_status(Some(format!("DHT 引导失败：{detail}")));
    } else if !failures.is_empty() {
        let detail = failures
            .iter()
            .map(|failure| format!("{}: {}", failure.addr, failure.error))
            .collect::<Vec<_>>()
            .join("; ");
        inner.set_dht_status(Some(format!(
            "DHT 已启动（{} 节点），部分引导失败：{detail}",
            node.node_count()
        )));
    } else {
        inner.set_dht_status(None);
    }
    // 引导完成后再次唤醒，尽快把新任务 announce 出去并发现 peer。
    inner.trigger_dht_wake();
    Ok(())
}

/// 弱引用 Session 的 DHT 钩子：避免 `SessionInner -> DhtService -> hooks -> SessionInner`
/// 形成强引用环导致会话无法 Drop。
struct SessionDhtHooks {
    inner: std::sync::Weak<SessionInner>,
}

impl DhtHooks for SessionDhtHooks {
    fn list_needs(&self) -> Vec<DhtTorrentNeed> {
        let Some(inner) = self.inner.upgrade() else {
            return Vec::new();
        };
        let max_connections = inner.config().max_connections.max(1);
        let Ok(statuses) = inner.statuses.lock() else {
            return Vec::new();
        };
        let Ok(entries) = inner.entries.lock() else {
            return Vec::new();
        };
        let mut needs = Vec::new();
        for (id, entry) in entries.iter() {
            let Some(status) = statuses.get(id) else {
                continue;
            };
            if matches!(status.state, TorrentState::Paused | TorrentState::Failed) {
                continue;
            }
            let info_hash = entry
                .meta
                .as_ref()
                .map(|meta| meta.info_hash.0)
                .or_else(|| entry.magnet.as_ref().map(|magnet| magnet.info_hash.0));
            let Some(info_hash) = info_hash else {
                continue;
            };
            let connected: Vec<SocketAddr> = entry
                .details
                .lock()
                .map(|details| details.peers.iter().map(|peer| peer.addr).collect())
                .unwrap_or_default();
            // 连接数不足一半时继续发现；已满或接近上限时不再查询。
            let want_peers = connected.len().saturating_mul(2) < max_connections;
            // 排队/下载/做种任务都参与 announce（磁力任务在取到元数据前也通告 info hash）。
            let announce = matches!(
                status.state,
                TorrentState::Queued | TorrentState::Downloading | TorrentState::Completed
            );
            needs.push(DhtTorrentNeed {
                info_hash,
                want_peers,
                announce,
                connected,
            });
        }
        needs
    }

    fn on_peers(&self, info_hash: [u8; 20], addrs: Vec<SocketAddr>) {
        let Some(inner) = self.inner.upgrade() else {
            return;
        };
        let target = inner.entries.lock().ok().and_then(|entries| {
            entries.iter().find_map(|(id, entry)| {
                let hash = entry
                    .meta
                    .as_ref()
                    .map(|meta| meta.info_hash.0)
                    .or_else(|| entry.magnet.as_ref().map(|magnet| magnet.info_hash.0));
                (hash == Some(info_hash)).then_some(*id)
            })
        });
        let Some(id) = target else {
            return;
        };
        let Ok(hints) = inner.peer_hints.lock() else {
            return;
        };
        if let Some(sender) = hints.get(&id) {
            for addr in addrs {
                // 通道满时丢弃该提示；下一轮发现会重新查询。
                let _ = sender.try_send(addr);
            }
        }
    }

    fn peer_allowed(&self, ip: IpAddr) -> bool {
        self.inner
            .upgrade()
            .map(|inner| inner.peer_allowed(ip))
            .unwrap_or(false)
    }

    fn listen_port(&self) -> Option<u16> {
        let inner = self.inner.upgrade()?;
        match inner.bound_port.load(Ordering::Relaxed) {
            0 => None,
            port => Some(port),
        }
    }

    fn note_skip(&self, reason: &str) {
        if let Some(inner) = self.inner.upgrade() {
            inner.set_dht_status(Some(reason.to_owned()));
        }
    }
}

impl Drop for SessionInner {
    fn drop(&mut self) {
        // 退出前把全局统计落盘（节流窗口内也可能丢失最后一段增量）。
        self.write_global_stats();
        if let Ok(mut publisher) = self.publisher.lock() {
            if let Some(task) = publisher.take() {
                task.abort();
            }
        }
        self.stop_scheduler();
        if let Ok(mut listener) = self.listener.lock() {
            if let Some(task) = listener.take() {
                task.abort();
            }
        }
        if let Ok(mut dht) = self.dht.lock() {
            if let Some(runtime) = dht.take() {
                runtime.service.shutdown();
            }
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // 借用句柄不参与会话清理：后台任务的临时句柄析构会误 abort 运行中的任务。
        if self.borrowed {
            return;
        }
        if let Ok(mut tasks) = self.inner.tasks.lock() {
            for (_, task) in tasks.drain() {
                task.abort();
            }
        }
        // 关闭入站监听，释放实际端口。
        self.inner.shutdown_listener();
        self.inner.stop_publisher();
    }
}

/// 懒创建模式下打开阶段不触碰文件系统，因此显式校验保存路径最近已存在祖先
/// 必须是目录（例如保存路径本身是普通文件/保存路径父级是文件时，保持与 eager
/// 打开一致的 Storage 错误语义）；不存在的路径段允许在首次写入时创建。
fn validate_lazy_save_path(save_path: &Path) -> Result<(), StorageError> {
    let mut current = save_path;
    loop {
        match std::fs::metadata(current) {
            Ok(metadata) if metadata.is_dir() => return Ok(()),
            Ok(_) => {
                return Err(StorageError::Io(std::io::Error::new(
                    std::io::ErrorKind::AlreadyExists,
                    format!(
                        "save path ancestor is not a directory: {}",
                        current.display()
                    ),
                )));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let Some(parent) = current.parent() else {
                    return Ok(());
                };
                if parent == current || parent.as_os_str().is_empty() {
                    return Ok(());
                }
                current = parent;
            }
            Err(error) => return Err(StorageError::Io(error)),
        }
    }
}

/// resume 位图对应的分片总数：v2-only 为各非 padding 文件 v2 分片数之和，
/// 其余（v1/hybrid）为全局 v1 分片数。与 `TorrentStorage::piece_count` 语义一致。
fn resume_piece_count(meta: &TorrentMeta) -> usize {
    if !meta.is_v2_only() {
        return meta.pieces.len();
    }
    if meta.piece_length == 0 {
        return 0;
    }
    meta.files
        .iter()
        .filter(|file| !file.padding)
        .map(|file| file.length.div_ceil(u64::from(meta.piece_length)) as usize)
        .sum()
}

/// 把元数据校验错误映射为 `SessionError::InvalidOptions`。
fn map_meta_error(err: meta::MetaError) -> SessionError {
    SessionError::InvalidOptions(err.to_string())
}

/// 校验并规范化可选类别：`None` 与纯空白字符串表示清除（`None`）。
fn normalize_option_category(category: Option<&str>) -> Result<Option<String>, SessionError> {
    match category {
        None => Ok(None),
        Some(raw) if raw.trim().is_empty() => Ok(None),
        Some(raw) => meta::normalize_category(raw)
            .map(Some)
            .map_err(map_meta_error),
    }
}

/// 校验并规范化标签列表（去重升序；数量/长度/控制字符由 meta 校验）。
fn normalize_tag_list(tags: &[String]) -> Result<Vec<String>, SessionError> {
    meta::normalize_tags(tags).map_err(map_meta_error)
}

/// 容错清洗持久化记录中的类别/标签：非法值记录 load_error 并回退为空，
/// 避免单条损坏元数据阻止任务恢复。
fn sanitize_persisted_meta(
    session: &Session,
    label: &str,
    category: Option<String>,
    tags: Vec<String>,
) -> (Option<String>, Vec<String>) {
    let category = match category {
        Some(raw) if raw.trim().is_empty() => None,
        Some(raw) => match meta::normalize_category(&raw) {
            Ok(value) => Some(value),
            Err(err) => {
                session.record_load_error(format!(
                    "{label}: invalid persisted category: {err}"
                ));
                None
            }
        },
        None => None,
    };
    let tags = match meta::normalize_tags(&tags) {
        Ok(tags) => tags,
        Err(err) => {
            session.record_load_error(format!("{label}: invalid persisted tags: {err}"));
            Vec::new()
        }
    };
    (category, tags)
}

impl Session {
    /// 在 tokio 运行时上下文中创建；`add_torrent` 会调用 `tokio::spawn`。
    pub fn new(config: SessionConfig) -> Self {
        Self::with_persistence(config, None)
    }

    /// 从数据目录加载 config.toml 与已保存的 torrent/resume，并自动恢复任务。
    /// 单个条目的 resume 缺失/损坏或加入失败不会导致整体失败，错误记录在
    /// `load_errors()` 中并跳过该条目。
    pub fn open(data_dir: impl AsRef<Path>) -> Result<Self, SessionError> {
        let persistence = Arc::new(Persistence::new(data_dir)?);
        // BF-STORE-02：损坏/类型不匹配的 config.toml 不再使整个 open 失败：
        // 备份为 config.toml.corrupt-<ts>、回退默认配置并记录 load_error，随后继续加载
        // torrent/resume，且仍使用原 data_dir 的 Persistence。
        let mut startup_errors: Vec<String> = Vec::new();
        let config = match persistence.load_config() {
            Ok(Some(config)) => config,
            Ok(None) => {
                let config = SessionConfig::default();
                persistence.save_config(&config)?;
                config
            }
            Err(err) => {
                let backup = persistence.backup_corrupt_config();
                let detail = match backup {
                    Some(path) => format!(
                        "config.toml is corrupt ({err}); backed up to {}",
                        path.file_name()
                            .map(|name| name.to_string_lossy().into_owned())
                            .unwrap_or_default()
                    ),
                    None => format!("config.toml is corrupt ({err}); backup failed"),
                };
                startup_errors.push(detail);
                let config = SessionConfig::default();
                // 坏文件已移走，best-effort 写回默认配置；写失败仅记录，不阻断会话打开。
                if let Err(save_err) = persistence.save_config(&config) {
                    startup_errors.push(format!(
                        "failed to write default config.toml: {save_err}"
                    ));
                }
                config
            }
        };
        let session = Self::with_persistence(config, Some(Arc::clone(&persistence)));
        for message in startup_errors {
            session.record_load_error(message);
        }
        // 全局类别列表（categories.json）：损坏文件容错为空并记录 load_error。
        let (categories, category_errors) = persistence.load_categories_with_errors();
        for message in category_errors {
            session.record_load_error(message);
        }
        if let Ok(mut slot) = session.inner.categories.lock() {
            *slot = categories;
        }
        // 自动管理规则（rules.json）：损坏/非法条目跳过并记录 load_error。
        let (rules, rule_errors) = persistence.load_rules_with_errors();
        for message in rule_errors {
            session.record_load_error(message);
        }
        if let Ok(mut slot) = session.inner.auto_rules.lock() {
            *slot = rules;
        }
        let (torrents, torrent_errors) = persistence.load_torrents_with_errors();
        for message in torrent_errors {
            session.record_load_error(message);
        }
        for meta in torrents {
            let info_hash = meta.info_hash;
            let (save_path, priorities, start_paused, category, tags, task_stats) =
                match persistence.load_resume(&info_hash) {
                    Ok(Some(resume)) => {
                        // BF-STORE-03：位图长度/hex 损坏时不静默重置：记录 load_error、备份坏文件，
                        // 仍采用其 save_path/优先级加载该 torrent（运行期按全 false 重新续传）。
                        // v2-only 的分片空间为各文件 v2 分片之和；v1/hybrid 为全局 v1 分片数。
                        let piece_count = resume_piece_count(&meta);
                        if let Err(bitfield_err) =
                            store::unpack_bitfield(&resume.owned_bitfield, piece_count)
                        {
                            session.record_load_error(format!(
                                "{info_hash}: corrupt owned bitfield: {bitfield_err}"
                            ));
                            let _ = persistence.backup_corrupt_resume(&info_hash);
                        }
                        let priorities =
                            decode_resume_priorities(&resume.file_priorities, meta.files.len());
                        let (category, tags) = sanitize_persisted_meta(
                            &session,
                            &info_hash.to_hex(),
                            resume.category,
                            resume.tags,
                        );
                        (
                            resume.save_path,
                            priorities,
                            resume.paused,
                            category,
                            tags,
                            resume.stats,
                        )
                    }
                    Ok(None) => {
                        session.record_load_error(format!(
                            "{info_hash}: missing resume data"
                        ));
                        continue;
                    }
                    Err(err) => {
                        session.record_load_error(format!(
                            "{info_hash}: failed to load resume data: {err}"
                        ));
                        continue;
                    }
                };
            let options = AddTorrentOptions {
                save_path,
                file_priorities: priorities,
                start_paused,
                category,
                tags,
                ..Default::default()
            };
            match session.add_torrent_with_options_inner(meta, options, false) {
                Ok(id) => {
                    // 恢复每任务累计统计（resume 的 stats 字段，旧文件缺省为全零）。
                    session.inner.restore_task_stats(id, task_stats);
                }
                Err(err) => session.record_load_error(format!(
                    "{info_hash}: failed to add persisted torrent: {err}"
                )),
            }
        }
        // 恢复磁力任务（.magnet.json）：保存路径、暂停状态与类别/标签来自记录本身；
        // 已由 .torrent 恢复的同 info hash 任务优先（清理残留磁力记录避免重复）。
        let (magnets, magnet_errors) = persistence.load_magnets_with_metadata();
        for message in magnet_errors {
            session.record_load_error(message);
        }
        for (magnet, save_path, paused, category, tags) in magnets {
            let info_hash = magnet.info_hash;
            let already_loaded = session
                .inner
                .entries
                .lock()
                .map(|entries| {
                    entries.values().any(|entry| {
                        entry
                            .meta
                            .as_ref()
                            .is_some_and(|meta| meta.info_hash == info_hash)
                            || entry
                                .magnet
                                .as_ref()
                                .is_some_and(|existing| existing.info_hash == info_hash)
                    })
                })
                .unwrap_or(false);
            if already_loaded {
                let _ = persistence.remove_magnet(&info_hash);
                continue;
            }
            let save_path = save_path.unwrap_or_else(|| session.inner.config().download_dir);
            let (category, tags) = sanitize_persisted_meta(
                &session,
                &info_hash.to_hex(),
                category,
                tags,
            );
            let options = AddTorrentOptions {
                save_path,
                file_priorities: Vec::new(),
                start_paused: paused,
                category,
                tags,
                ..Default::default()
            };
            if let Err(err) = session.add_magnet_with_options_inner(magnet, options, false) {
                session.record_load_error(format!(
                    "{info_hash}: failed to add persisted magnet: {err}"
                ));
            }
        }
        Ok(session)
    }

    fn record_load_error(&self, message: String) {
        if let Ok(mut errors) = self.inner.load_errors.lock() {
            errors.push(message);
        }
    }

    /// 返回最近一次 `Session::open` 加载持久化任务时遇到并跳过的错误。
    pub fn load_errors(&self) -> Vec<String> {
        self.inner
            .load_errors
            .lock()
            .map(|errors| errors.clone())
            .unwrap_or_default()
    }

    fn with_persistence(config: SessionConfig, persistence: Option<Arc<Persistence>>) -> Self {
        let initial_listen_port = config.listen_port;
        let download_slots = Arc::new(Semaphore::new(config.max_active_downloads.max(1)));
        let seed_slots = Arc::new(Semaphore::new(config.max_active_seeds.max(1)));
        let download_limiter = Arc::new(RateLimiter::new(config.download_limit));
        let upload_limiter = Arc::new(RateLimiter::new(config.upload_limit));
        let (snapshot_tx, _snapshot_rx) = watch::channel(Arc::new(SessionSnapshot::default()));
        let (events_tx, _events_rx) = broadcast::channel(EVENT_CHANNEL_CAPACITY);
        let rss_history = persistence
            .as_ref()
            .map(|persistence| persistence.load_rss_history())
            .unwrap_or_default();
        // 日志文件路径：优先数据目录下的 logs/，无持久化目录时退回当前目录。
        let log_path = persistence
            .as_ref()
            .map(|persistence| log::default_log_path(persistence.dir()))
            .unwrap_or_else(|| log::default_log_path("."));
        // 全局累计统计：从 stats.json 恢复并继续累计（文件损坏时回退为零值）。
        let global_stats = persistence
            .as_ref()
            .map(|persistence| persistence.load_stats_with_errors().0)
            .unwrap_or_default();
        let log_level = config.log_level;
        let log_to_file = config.log_to_file;
        let inner = Arc::new(SessionInner {
            config: Mutex::new(config),
            peer_id: generate_peer_id(),
            statuses: Mutex::new(BTreeMap::new()),
            entries: Mutex::new(BTreeMap::new()),
            tasks: Mutex::new(HashMap::new()),
            generations: Mutex::new(HashMap::new()),
            load_errors: Mutex::new(Vec::new()),
            next_generation: AtomicU64::new(1),
            next_id: AtomicU64::new(1),
            persistence,
            download_slots,
            seed_slots,
            download_limiter,
            upload_limiter,
            snapshot_tx,
            events_tx,
            rate_tracker: Mutex::new(HashMap::new()),
            publisher: Mutex::new(None),
            inbound: Mutex::new(HashMap::new()),
            peer_hints: Mutex::new(HashMap::new()),
            bound_port: AtomicU16::new(0),
            listener: Mutex::new(None),
            pending_deletions: Mutex::new(HashMap::new()),
            dht: Mutex::new(None),
            dht_starting: AtomicBool::new(false),
            dht_epoch: AtomicU64::new(0),
            dht_status: Mutex::new(None),
            categories: Mutex::new(Vec::new()),
            auto_rules: Mutex::new(Vec::new()),
            schedule_decision: Mutex::new(ResolvedLimits::default()),
            scheduler_task: Mutex::new(None),
            test_schedule_now: Mutex::new(None),
            rss_items: Mutex::new(Vec::new()),
            rss_history: Mutex::new(rss_history),
            rss_last_refresh: Mutex::new(BTreeMap::new()),
            rss_scheduler: Mutex::new(None),
            rss_errors: Mutex::new(Vec::new()),
            rss_retry_at: Mutex::new(BTreeMap::new()),
            rss_test_hooks: Mutex::new(RssTestHooks::default()),
            search_engine: Mutex::new(None),
            log_service: Mutex::new(log::LogService::new(log::DEFAULT_LOG_CAPACITY)),
            log_min_level: Mutex::new(log_level),
            log_path,
            task_accounting: Mutex::new(BTreeMap::new()),
            global_stats: Mutex::new(global_stats),
            stats_tick: Mutex::new(Instant::now()),
            stats_elapsed: Mutex::new(Duration::ZERO),
            stats_saved_at: Mutex::new(Instant::now()),
            tracker_messages: Mutex::new(BTreeMap::new()),
        });
        if tokio::runtime::Handle::try_current().is_ok() {
            inner.ensure_publisher();
            // 在 tokio 上下文中启动入站监听；绑定失败只记录 load_errors，不阻断 Session 构造。
            inner.start_listener(initial_listen_port);
            // 入站监听就绪后启动 DHT（测试二进制默认不自动外联，见 discovery_auto_start_enabled）。
            inner.ensure_dht();
            // 带宽调度器：每秒求值一次；初始决策在下方同步应用。
            inner.ensure_scheduler();
            // RSS 刷新调度器：按各订阅的刷新间隔周期抓取。
            inner.ensure_rss_scheduler();
        }
        // RSS 订阅：配置生效后一个刷新间隔才进行首次自动抓取（手动刷新可立即触发）。
        for feed in &inner.config().rss_feeds {
            inner.mark_rss_refreshed(feed.id);
        }
        // 应用初始配置：调度命中或替代限速开关开启时立即生效，无需等待首个 1s tick。
        inner.evaluate_schedule_at(inner.schedule_now());
        // 日志：按配置安装文件输出端（失败只记录警告）。
        inner.install_log_sink(log_to_file);
        // 搜索插件：目录不存在时为空列表并记录警告，不阻断会话创建。
        inner.ensure_search_engine();
        Self {
            inner,
            borrowed: false,
        }
    }

    /// 实际监听端口；未监听（绑定失败或无 tokio 运行时）时返回 `None`。
    pub fn listen_port(&self) -> Option<u16> {
        match self.inner.bound_port.load(Ordering::Relaxed) {
            0 => None,
            port => Some(port),
        }
    }

    pub fn peer_id(&self) -> [u8; 20] {
        self.inner.peer_id
    }

    pub fn add_torrent(
        &self,
        meta: TorrentMeta,
        save_path: impl Into<PathBuf>,
    ) -> Result<TorrentId, SessionError> {
        self.add_torrent_with_options(meta, AddTorrentOptions::new(save_path))
    }

    /// 按选项添加任务：空优先级规范化为全 Normal，按非 Skip 选区创建存储，
    /// 持久化 torrent 与初始 resume，并按 `start_paused` 决定是否立即启动任务。
    ///
    /// 查重、存储创建、持久化与条目插入在同一 `entries` 临界区内完成：
    /// 与 `add_magnet_with_options` 使用同一查重规则（比对已有条目的元数据或磁力 info hash），
    /// 因此顺序或并发的文件/磁力添加都不可能插入两个共享同一 info hash 的条目；
    /// 存储或持久化失败时条目尚未插入（无需回滚），重试仍可成功。
    /// 状态写入、事件与任务启动只在条目成功插入后进行。
    pub fn add_torrent_with_options(
        &self,
        meta: TorrentMeta,
        options: AddTorrentOptions,
    ) -> Result<TorrentId, SessionError> {
        self.add_torrent_with_options_inner(meta, options, true)
    }

    /// `apply_rules` 为 false 时跳过自动管理规则（用于 `Session::open` 恢复已持久化任务，
    /// 避免添加期规则覆盖已保存的类别/标签/保存路径）。
    fn add_torrent_with_options_inner(
        &self,
        meta: TorrentMeta,
        mut options: AddTorrentOptions,
        apply_rules: bool,
    ) -> Result<TorrentId, SessionError> {
        let file_count = meta.files.len();
        let priorities = if options.file_priorities.is_empty() {
            vec![FilePriority::Normal; file_count]
        } else if options.file_priorities.len() != file_count {
            return Err(SessionError::InvalidOptions(format!(
                "file priorities length {} does not match file count {file_count}",
                options.file_priorities.len()
            )));
        } else {
            std::mem::take(&mut options.file_priorities)
        };
        // 先校验显式传入的类别/标签（即使随后被规则覆盖，非法显式输入也必须拒绝）。
        normalize_option_category(options.category.as_deref())?;
        normalize_tag_list(&options.tags)?;
        // 自动管理规则：名称/tracker/保存路径已知后、插入条目前改写选项。
        if apply_rules {
            let tracker = meta.trackers.first().map(String::as_str);
            self.inner
                .apply_rules_to_options(&mut options, tracker, &meta.name)?;
        }
        let selected: Vec<bool> = priorities
            .iter()
            .map(|priority| *priority != FilePriority::Skip)
            .collect();
        let category = normalize_option_category(options.category.as_deref())?;
        let tags = normalize_tag_list(&options.tags)?;
        let id = TorrentId(self.inner.next_id.fetch_add(1, Ordering::Relaxed));
        let start_paused = options.start_paused;
        // 条目插入前不得获取 statuses/其他 Session 锁：remove_torrent 的锁序为
        // generations -> statuses -> entries，此处在持有 entries 时不等待该锁序中的锁。
        let (storage, selected_length) = {
            let mut entries = match self.inner.entries.lock() {
                Ok(entries) => entries,
                Err(_) => {
                    return Err(SessionError::Internal("entries lock poisoned".to_owned()));
                }
            };
            let duplicate = entries.values().any(|entry| {
                entry
                    .meta
                    .as_ref()
                    .is_some_and(|existing| existing.info_hash == meta.info_hash)
                    || entry
                        .magnet
                        .as_ref()
                        .is_some_and(|magnet| magnet.info_hash == meta.info_hash)
            });
            if duplicate {
                return Err(SessionError::DuplicateTorrent(meta.info_hash.to_hex()));
            }
            validate_lazy_save_path(&options.save_path)?;
            let storage = Arc::new(TorrentStorage::open_lazy(
                &meta,
                &options.save_path,
                &selected,
            )?);
            if let Err(error) = self.inner.persist_torrent(
                id,
                &meta,
                &storage,
                &priorities,
                start_paused,
                &options.save_path,
                category.as_deref(),
                &tags,
            ) {
                // BF-SC-10：持久化失败时条目尚未插入；先释放 entries 锁，再 best-effort
                // 删除本次已创建的数据文件/空目录，避免失败后残留孤儿文件。
                drop(entries);
                let _ = storage.delete_files();
                return Err(SessionError::Store(error));
            }
            let selected_length = meta
                .files
                .iter()
                .enumerate()
                .filter(|(index, _)| {
                    priorities.get(*index).copied().unwrap_or_default() != FilePriority::Skip
                })
                .fold(0u64, |total, (_, file)| total.saturating_add(file.length));
            let details = TorrentDetails {
                id,
                name: meta.name.clone(),
                info_hash: Some(meta.info_hash.to_hex()),
                save_path: options.save_path.clone(),
                files: meta
                    .files
                    .iter()
                    .enumerate()
                    .map(|(index, file)| FileDetails {
                        index,
                        path: file.display_path(),
                        length: file.length,
                        downloaded: 0,
                        priority: priorities.get(index).copied().unwrap_or_default(),
                    })
                    .collect(),
                trackers: meta
                    .trackers
                    .iter()
                    .map(|url| TrackerDetails {
                        url: url.clone(),
                        message: "未通告".to_owned(),
                    })
                    .collect(),
                peers: Vec::new(),
                pieces_owned: vec![false; storage.piece_count() as usize],
                category: category.clone(),
                tags: tags.clone(),
            };
            entries.insert(
                id,
                TorrentEntry {
                    meta: Some(meta.clone()),
                    storage: Some(Arc::clone(&storage)),
                    magnet: None,
                    save_path: options.save_path.clone(),
                    priorities,
                    category: category.clone(),
                    tags: tags.clone(),
                    details: Arc::new(Mutex::new(details)),
                },
            );
            (storage, selected_length)
        };
        self.inner.set_status(TorrentStatus {
            id,
            state: if start_paused {
                TorrentState::Paused
            } else {
                TorrentState::Queued
            },
            name: meta.name.clone(),
            total_length: meta.total_length,
            downloaded: 0,
            uploaded: 0,
            total_pieces: storage.piece_count(),
            completed_pieces: 0,
            connected_peers: 0,
            error: None,
            download_rate: 0,
            upload_rate: 0,
            connected_seeds: 0,
            selected_length,
            selected_downloaded: 0,
            save_path: options.save_path,
            category,
            tags,
            ..Default::default()
        });
        self.ensure_publisher();
        self.inner.emit_event(SessionEvent::TorrentAdded {
            id,
            name: meta.name,
        });
        if !start_paused {
            self.spawn_task(id);
        }
        // 懒启动 DHT（Session 可能在没有 runtime 时创建）并立即通告新任务。
        self.inner.ensure_dht();
        self.inner.trigger_dht_wake();
        Ok(id)
    }

    /// 兼容接口：等价于以默认选项（不禁用启动、全部 Normal 优先级）调用
    /// add_magnet_with_options。
    pub fn add_magnet(
        &self,
        magnet: MagnetLink,
        save_path: impl Into<PathBuf>,
    ) -> Result<TorrentId, SessionError> {
        self.add_magnet_with_options(magnet, AddTorrentOptions::new(save_path))
    }

    /// 按选项添加磁力任务：磁力尚无元数据与文件列表，非空 file_priorities 返回
    /// InvalidOptions；start_paused 直接以 Paused 状态登记且不启动任务
    /// （避免先 spawn 再 pause 的竞态）；其余情况保持 Queued 并立即启动。
    pub fn add_magnet_with_options(
        &self,
        magnet: MagnetLink,
        options: AddTorrentOptions,
    ) -> Result<TorrentId, SessionError> {
        self.add_magnet_with_options_inner(magnet, options, true)
    }

    /// `apply_rules` 为 false 时跳过自动管理规则（用于 `Session::open` 恢复已持久化磁力任务）。
    fn add_magnet_with_options_inner(
        &self,
        magnet: MagnetLink,
        mut options: AddTorrentOptions,
        apply_rules: bool,
    ) -> Result<TorrentId, SessionError> {
        if !options.file_priorities.is_empty() {
            return Err(SessionError::InvalidOptions(
                "magnet file priorities require metadata".to_owned(),
            ));
        }
        let info_hash = magnet.info_hash;
        let name = magnet
            .display_name
            .clone()
            .unwrap_or_else(|| info_hash.to_hex());
        // 先校验显式传入的类别/标签（即使随后被规则覆盖，非法显式输入也必须拒绝）。
        normalize_option_category(options.category.as_deref())?;
        normalize_tag_list(&options.tags)?;
        // 自动管理规则：名称/tracker/保存路径已知后、插入条目前改写选项。
        if apply_rules {
            let tracker = magnet.trackers.first().map(String::as_str);
            self.inner
                .apply_rules_to_options(&mut options, tracker, &name)?;
        }
        let category = normalize_option_category(options.category.as_deref())?;
        let tags = normalize_tag_list(&options.tags)?;
        let save_path = options.save_path;
        let start_paused = options.start_paused;
        let id = TorrentId(self.inner.next_id.fetch_add(1, Ordering::Relaxed));
        let details = TorrentDetails {
            id,
            name: name.clone(),
            info_hash: Some(info_hash.to_hex()),
            save_path: save_path.clone(),
            files: Vec::new(),
            trackers: magnet
                .trackers
                .iter()
                .map(|url| TrackerDetails {
                    url: url.clone(),
                    message: "未通告".to_owned(),
                })
                .collect(),
            peers: Vec::new(),
            pieces_owned: Vec::new(),
            category: category.clone(),
            tags: tags.clone(),
        };
        // 查重与插入必须在同一临界区内完成，避免并发 add_magnet 通过查重后重复插入。
        {
            let Ok(mut entries) = self.inner.entries.lock() else {
                return Err(SessionError::DownloadFailed(
                    "entries lock poisoned".to_owned(),
                ));
            };
            let duplicate = entries.values().any(|entry| {
                entry
                    .meta
                    .as_ref()
                    .is_some_and(|meta| meta.info_hash == info_hash)
                    || entry
                        .magnet
                        .as_ref()
                        .is_some_and(|m| m.info_hash == info_hash)
            });
            if duplicate {
                return Err(SessionError::DuplicateTorrent(info_hash.to_hex()));
            }
            entries.insert(
                id,
                TorrentEntry {
                    meta: None,
                    storage: None,
                    magnet: Some(magnet.clone()),
                    save_path: save_path.clone(),
                    priorities: Vec::new(),
                    category: category.clone(),
                    tags: tags.clone(),
                    details: Arc::new(Mutex::new(details)),
                },
            );
            // 条目插入后立即落盘磁力任务及其暂停/保存路径/类别/标签；写盘失败回滚内存条目，
            // 避免出现未持久化且无状态的半成品条目。
            if let Some(persistence) = &self.inner.persistence {
                if let Err(err) = persistence.save_magnet_state_with_meta(
                    &magnet,
                    &save_path,
                    start_paused,
                    category.as_deref(),
                    &tags,
                ) {
                    entries.remove(&id);
                    return Err(err.into());
                }
            }
        }
        self.inner.set_status(TorrentStatus {
            id,
            state: if start_paused {
                TorrentState::Paused
            } else {
                TorrentState::Queued
            },
            name: name.clone(),
            total_length: 0,
            downloaded: 0,
            uploaded: 0,
            total_pieces: 0,
            completed_pieces: 0,
            connected_peers: 0,
            error: None,
            download_rate: 0,
            upload_rate: 0,
            connected_seeds: 0,
            selected_length: 0,
            selected_downloaded: 0,
            save_path,
            category,
            tags,
            ..Default::default()
        });
        self.ensure_publisher();
        self.inner.emit_event(SessionEvent::TorrentAdded { id, name });
        if !start_paused {
            self.spawn_task(id);
        }
        // 无 tracker 的磁力任务依赖 DHT 发现 peer：懒启动并立即触发一轮发现/announce。
        self.inner.ensure_dht();
        self.inner.trigger_dht_wake();
        Ok(id)
    }

    /// 从 entries 锁内克隆启动任务所需数据；调用方负责持有 entries 锁。
    fn extract_task_data(
        entries: &BTreeMap<TorrentId, TorrentEntry>,
        id: TorrentId,
    ) -> Option<TaskKind> {
        entries.get(&id).and_then(|entry| {
            match (&entry.meta, &entry.storage, &entry.magnet) {
                (Some(meta), Some(storage), _) => Some(TaskKind::Torrent(
                    meta.clone(),
                    Arc::clone(storage),
                    entry.priorities.clone(),
                    Arc::clone(&entry.details),
                )),
                (None, _, Some(magnet)) => Some(TaskKind::Magnet(
                    magnet.clone(),
                    entry.save_path.clone(),
                    Arc::clone(&entry.details),
                )),
                _ => None,
            }
        })
    }

    /// 读取条目并克隆任务数据（entries 锁在返回前释放）。
    fn read_task_data(&self, id: TorrentId) -> Option<TaskKind> {
        self.inner
            .entries
            .lock()
            .ok()
            .and_then(|entries| Self::extract_task_data(&entries, id))
    }

    /// 启动一个新代际任务：占代际 → 锁外 spawn → 原子发布句柄。
    ///
    /// BF-SC-02：代际占用与句柄插入不再是两个可交叉的独立临界区。发布时在同一临界区
    /// （generations -> tasks，tasks 为叶子锁，不存在 tasks -> generations 的反向嵌套）
    /// 内复核代际仍为本次，再插入句柄并 abort 旧句柄；若代际已被并发 spawn/pause/remove
    /// 取代，则自毁刚创建的句柄，避免旧代际任务覆盖新句柄或泄漏槽位。
    fn spawn_task(&self, id: TorrentId) {
        let Some(task_data) = self.read_task_data(id) else {
            return;
        };
        let generation = self
            .inner
            .next_generation
            .fetch_add(1, Ordering::Relaxed);
        {
            let Ok(mut generations) = self.inner.generations.lock() else {
                return;
            };
            // 已有更新代际（并发 spawn）时放弃本次，避免旧代际覆盖新代际。
            if generations
                .get(&id)
                .copied()
                .is_some_and(|current| current > generation)
            {
                return;
            }
            generations.insert(id, generation);
        }
        self.spawn_with_generation(id, generation, task_data);
    }

    /// 用已占用的代际启动任务并原子发布句柄（供 resume 原子认领后复用）。
    fn spawn_with_generation(&self, id: TorrentId, generation: u64, task_data: TaskKind) {
        // 注册该任务的入站 peer 通道（容量 32）与 DHT/LSD peer 提示通道；任务结束/暂停/移除时注销。
        let inbound_rx = self.inner.register_inbound(id);
        let peer_hint_rx = self.inner.register_peer_hints(id);
        let inner = Arc::clone(&self.inner);
        let handle = match task_data {
            TaskKind::Torrent(meta, storage, priorities, details) => tokio::spawn(async move {
                torrent::run_torrent(
                    id,
                    meta,
                    storage,
                    priorities,
                    inner.clone(),
                    generation,
                    details,
                    inbound_rx,
                    peer_hint_rx,
                )
                .await;
                // 仅当仍是当前代际时注销，避免旧任务结束时误删新任务的通道。
                if inner.is_current_generation(id, generation) {
                    inner.unregister_inbound(id);
                    inner.unregister_peer_hints(id);
                }
            }),
            TaskKind::Magnet(magnet, save_path, details) => tokio::spawn(async move {
                torrent::run_magnet(
                    id,
                    magnet,
                    save_path,
                    inner.clone(),
                    generation,
                    details,
                    inbound_rx,
                    peer_hint_rx,
                )
                .await;
                if inner.is_current_generation(id, generation) {
                    inner.unregister_inbound(id);
                    inner.unregister_peer_hints(id);
                }
            }),
        };
        self.publish_task_handle(id, generation, handle);
    }

    /// 在 `generations -> tasks` 临界区内复核代际并发布任务句柄；代际已过期时自毁句柄。
    fn publish_task_handle(&self, id: TorrentId, generation: u64, handle: JoinHandle<()>) {
        let Ok(generations) = self.inner.generations.lock() else {
            handle.abort();
            return;
        };
        if generations.get(&id).copied() != Some(generation) {
            drop(generations);
            handle.abort();
            return;
        }
        let Ok(mut tasks) = self.inner.tasks.lock() else {
            drop(generations);
            handle.abort();
            return;
        };
        // 持 tasks 期间再次确认代际未变（两把锁之间仍可能被 pause/remove 插入）。
        if generations.get(&id).copied() != Some(generation) {
            drop(tasks);
            drop(generations);
            handle.abort();
            return;
        }
        let old = tasks.insert(id, handle);
        drop(tasks);
        drop(generations);
        if let Some(old) = old {
            old.abort();
        }
    }

    /// 启动 recheck 校验任务：校验完成后按是否原暂停决定保持暂停或重启下载，
    /// 全程沿用同一新代际（校验任务句柄发布到 tasks 以便 pause/remove 中止）。
    fn spawn_recheck(
        &self,
        id: TorrentId,
        generation: u64,
        task_data: TaskKind,
        base_status: TorrentStatus,
        was_paused: bool,
    ) {
        let TaskKind::Torrent(meta, storage, priorities, details) = task_data else {
            return;
        };
        let peer_hint_rx = self.inner.register_peer_hints(id);
        let inner = Arc::clone(&self.inner);
        let handle = tokio::spawn(async move {
            torrent::run_recheck(
                id,
                meta,
                storage,
                priorities,
                Arc::clone(&inner),
                generation,
                details,
                base_status,
                was_paused,
                peer_hint_rx,
            )
            .await;
            if was_paused {
                inner.remove_task_handle_if_generation(id, generation);
                if inner.is_current_generation(id, generation) {
                    inner.unregister_peer_hints(id);
                }
            } else if inner.is_current_generation(id, generation) {
                inner.unregister_inbound(id);
                inner.unregister_peer_hints(id);
            }
        });
        self.publish_task_handle(id, generation, handle);
    }

    /// 重新校验任务：中止旧任务与旧代际，置 Checking，立即持久化暂停标志，
    /// 再启动校验任务在 blocking 线程池逐分片 `verify_piece`；校验不访问网络。
    pub fn recheck_torrent(&self, id: TorrentId) -> Result<(), SessionError> {
        let (generation, base_status, was_paused, task_data, old_handle) = {
            let mut generations = self
                .inner
                .generations
                .lock()
                .map_err(|_| SessionError::Internal("generations lock poisoned".to_owned()))?;
            let mut statuses = self
                .inner
                .statuses
                .lock()
                .map_err(|_| SessionError::Internal("statuses lock poisoned".to_owned()))?;
            let entries = self
                .inner
                .entries
                .lock()
                .map_err(|_| SessionError::Internal("entries lock poisoned".to_owned()))?;
            let Some(entry) = entries.get(&id) else {
                return Err(SessionError::UnknownTorrent(id));
            };
            let (Some(meta), Some(storage)) = (entry.meta.as_ref(), entry.storage.as_ref()) else {
                return Err(SessionError::MetadataUnavailable);
            };
            let Some(status) = statuses.get_mut(&id) else {
                return Err(SessionError::UnknownTorrent(id));
            };
            if status.state == TorrentState::Checking {
                return Err(SessionError::InvalidOptions(
                    "torrent is already checking".to_owned(),
                ));
            }
            let was_paused = status.state == TorrentState::Paused;
            let generation = self.inner.next_generation.fetch_add(1, Ordering::Relaxed);
            generations.insert(id, generation);
            // 置 Checking 并重置校验进度；上传/总长/选区等其余字段保留。
            status.state = TorrentState::Checking;
            status.error = None;
            status.total_pieces = storage.piece_count();
            status.completed_pieces = 0;
            status.downloaded = 0;
            status.selected_downloaded = 0;
            status.connected_peers = 0;
            status.connected_seeds = 0;
            status.download_rate = 0;
            status.upload_rate = 0;
            let base_status = status.clone();
            let priorities = entry.priorities.clone();
            let details = Arc::clone(&entry.details);
            let task_data = TaskKind::Torrent(
                meta.clone(),
                Arc::clone(storage),
                priorities,
                details,
            );
            let old_handle = self
                .inner
                .tasks
                .lock()
                .ok()
                .and_then(|mut tasks| tasks.remove(&id));
            (generation, base_status, was_paused, task_data, old_handle)
        };
        if let Some(handle) = old_handle {
            handle.abort();
        }
        self.inner.unregister_inbound(id);
        let TaskKind::Torrent(meta, storage, priorities, details) = task_data else {
            return Ok(());
        };
        // 状态变更后立即落盘暂停标志（代际门控：并发 pause/remove 后本次写入自动跳过）；
        // 写盘失败记事件但不阻断校验任务。
        let owned = self
            .inner
            .load_resume_owned(&meta, storage.piece_count() as usize);
        if let Err(err) = self.inner.save_progress_if_current(
            id,
            generation,
            &meta,
            &storage,
            &owned,
            &priorities,
            was_paused,
        ) {
            self.inner.emit_event(SessionEvent::Error {
                id,
                name: base_status.name.clone(),
                message: format!("failed to persist paused state: {err}"),
            });
        }
        self.spawn_recheck(
            id,
            generation,
            TaskKind::Torrent(meta, storage, priorities, details),
            base_status,
            was_paused,
        );
        Ok(())
    }

    /// 暂停 torrent：中止任务并保留当前进度计数，不删除已保存的续传文件；
    /// 状态置为 Paused 后立即持久化暂停标志（写盘失败记事件不阻断）。
    pub fn pause_torrent(&self, id: TorrentId) -> Result<(), SessionError> {
        if let Ok(mut tasks) = self.inner.tasks.lock() {
            if let Some(handle) = tasks.remove(&id) {
                handle.abort();
            }
        }
        // 任务已中止，注销入站通道（后续入站连接将被监听器关闭）。
        self.inner.unregister_inbound(id);
        // 固定锁序 generations -> statuses（与 set_status_for 一致）：移除代际与置为 Paused
        // 在同一临界区内完成，旧任务无法在两者之间写入，同时原地修改最新状态避免进度回退。
        let Ok(mut generations) = self.inner.generations.lock() else {
            return Err(SessionError::UnknownTorrent(id));
        };
        generations.remove(&id);
        let Ok(mut statuses) = self.inner.statuses.lock() else {
            return Err(SessionError::UnknownTorrent(id));
        };
        let Some(status) = statuses.get_mut(&id) else {
            return Err(SessionError::UnknownTorrent(id));
        };
        status.state = TorrentState::Paused;
        let status_snapshot = status.clone();
        drop(statuses);
        // 持 generations 锁完成落盘，保证与并发 resume 的 paused=false 写入按状态变更顺序生效。
        let target = self
            .inner
            .entries
            .lock()
            .ok()
            .and_then(|entries| entries.get(&id).and_then(|entry| entry.persist_target(id)));
        let persist_result = match target {
            Some(target) => self.inner.persist_target_state(&target, true),
            None => Ok(()),
        };
        drop(generations);
        if let Err(err) = persist_result {
            self.inner.emit_event(SessionEvent::Error {
                id,
                name: status_snapshot.name.clone(),
                message: format!("failed to persist paused state: {err}"),
            });
        }
        Ok(())
    }

    /// 恢复 Paused 或 Failed 的 torrent：清空错误、置为 Queued 并重新启动任务
    /// （会重新读取磁盘续传数据，Failed 任务据此重试）；其他状态为空操作。
    ///
    /// BF-SC-01：re-check entry、置状态与占代际在同一个 generations -> statuses -> entries
    /// 临界区内完成，spawn 移到锁外。这样与 remove 竞态时不会在条目删除后重新插入幽灵
    /// status，与 pause 竞态时也不会在 pause 之后复活任务（发布前代际复核会自毁）。
    pub fn resume_torrent(&self, id: TorrentId) -> Result<(), SessionError> {
        let Some((generation, task_data)) = self.resume_claim(id)? else {
            return Ok(());
        };
        self.spawn_with_generation(id, generation, task_data);
        self.inner.trigger_dht_wake();
        Ok(())
    }

    /// 原子认领一次恢复：在同一临界区内 re-check entry/status、置 Queued、占新代际并取出
    /// 任务数据。返回 `None` 表示当前状态无需恢复（Queued/Downloading/Completed）。
    fn resume_claim(
        &self,
        id: TorrentId,
    ) -> Result<Option<(u64, TaskKind)>, SessionError> {
        let mut generations = self
            .inner
            .generations
            .lock()
            .map_err(|_| SessionError::Internal("generations lock poisoned".to_owned()))?;
        let mut statuses = self
            .inner
            .statuses
            .lock()
            .map_err(|_| SessionError::Internal("statuses lock poisoned".to_owned()))?;
        let entries = self
            .inner
            .entries
            .lock()
            .map_err(|_| SessionError::Internal("entries lock poisoned".to_owned()))?;
        // re-check entry：remove 可能已在检查与写入之间移除条目。
        if !entries.contains_key(&id) {
            return Err(SessionError::UnknownTorrent(id));
        }
        let Some(status) = statuses.get_mut(&id) else {
            // entry 存在但 status 缺失属于不一致状态：按未知处理，绝不重新插入幽灵 status。
            return Err(SessionError::UnknownTorrent(id));
        };
        if !matches!(status.state, TorrentState::Paused | TorrentState::Failed) {
            return Ok(None);
        }
        status.state = TorrentState::Queued;
        status.error = None;
        let status_name = status.name.clone();
        let generation = self
            .inner
            .next_generation
            .fetch_add(1, Ordering::Relaxed);
        generations.insert(id, generation);
        let task_data = Self::extract_task_data(&entries, id);
        let persist_target = entries.get(&id).and_then(|entry| entry.persist_target(id));
        drop(entries);
        drop(statuses);
        // 状态变更后立即持久化 paused=false；整个写盘持 generations 锁，保证与并发 pause
        // 的 paused=true 写入按状态变更顺序串行化。写盘失败记事件但不撤销恢复。
        let persist_result = match persist_target {
            Some(target) => self.inner.persist_target_state(&target, false),
            None => Ok(()),
        };
        drop(generations);
        if let Err(err) = persist_result {
            self.inner.emit_event(SessionEvent::Error {
                id,
                name: status_name,
                message: format!("failed to persist paused state: {err}"),
            });
        }
        let Some(task_data) = task_data else {
            return Err(SessionError::Internal(
                "torrent entry missing task data".to_owned(),
            ));
        };
        Ok(Some((generation, task_data)))
    }

    /// 更新任务的文件优先级并立即落盘：读取最新已保存位图，以新优先级写入 resume；
    /// 暂停中的任务保持暂停，其余任务中止旧任务并重启以应用新优先级。
    ///
    /// 顺序保证：先只读校验选项，再中止旧任务并立即移除旧代际（使旧任务的滞后保存失效），
    /// 然后落盘新优先级 resume；若落盘失败则返回 Store 错误、不改动条目优先级/选择统计，
    /// 并恢复一致状态：原为 Paused 保持暂停（无任务），其余状态置为 Queued 并重启旧优先级任务，
    /// 避免任务显示为活动中却没有运行中的任务（仅 Paused 可被 resume_torrent 重启的旧问题）。
    pub fn set_file_priorities(
        &self,
        id: TorrentId,
        priorities: &[FilePriority],
    ) -> Result<(), SessionError> {
        // 1) 只读校验：未知 id → UnknownTorrent；无元数据 → MetadataUnavailable；长度不符 → InvalidOptions。
        let (meta, storage, save_path, category, tags) = {
            let entries = match self.inner.entries.lock() {
                Ok(entries) => entries,
                Err(_) => return Err(SessionError::Internal("entries lock poisoned".to_owned())),
            };
            let Some(entry) = entries.get(&id) else {
                return Err(SessionError::UnknownTorrent(id));
            };
            let (Some(meta), Some(storage)) = (entry.meta.as_ref(), entry.storage.as_ref()) else {
                return Err(SessionError::MetadataUnavailable);
            };
            if priorities.len() != meta.files.len() {
                return Err(SessionError::InvalidOptions(format!(
                    "file priorities length {} does not match file count {}",
                    priorities.len(),
                    meta.files.len()
                )));
            }
            (
                meta.clone(),
                Arc::clone(storage),
                entry.save_path.clone(),
                entry.category.clone(),
                entry.tags.clone(),
            )
        };
        // 2) 在移除代际的同一临界区内（锁序 generations -> statuses -> tasks）复核状态：
        //    Checking 任务不接受除 pause/resume 之外的命令，直接拒绝且不中止校验任务；
        //    其余状态先移除旧代际并取出待中止句柄，此后旧任务的 save_progress_if_current 全部跳过。
        let (was_paused, old_handle) = {
            let mut generations = match self.inner.generations.lock() {
                Ok(generations) => generations,
                Err(_) => {
                    return Err(SessionError::Internal(
                        "generations lock poisoned".to_owned(),
                    ));
                }
            };
            let statuses = match self.inner.statuses.lock() {
                Ok(statuses) => statuses,
                Err(_) => {
                    return Err(SessionError::Internal(
                        "statuses lock poisoned".to_owned(),
                    ));
                }
            };
            let state = match statuses.get(&id) {
                Some(status) => status.state,
                None => return Err(SessionError::UnknownTorrent(id)),
            };
            if state == TorrentState::Checking {
                return Err(SessionError::InvalidOptions(
                    "cannot change file priorities while checking".to_owned(),
                ));
            }
            let was_paused = state == TorrentState::Paused;
            generations.remove(&id);
            let old_handle = match self.inner.tasks.lock() {
                Ok(mut tasks) => tasks.remove(&id),
                Err(_) => {
                    return Err(SessionError::Internal("tasks lock poisoned".to_owned()));
                }
            };
            (was_paused, old_handle)
        };
        if let Some(handle) = old_handle {
            handle.abort();
        }
        self.inner.unregister_inbound(id);
        // 3) 落盘新优先级 resume（同时持久化当前暂停标志）；失败时恢复旧任务
        //    （见 restore_task_after_priority_failure），条目优先级与选择统计保持原值，
        //    并返回 Store 错误。
        let piece_count = storage.piece_count() as usize;
        let owned = self.inner.load_resume_owned(&meta, piece_count);
        if let Err(err) = self.inner.save_progress(
            id,
            &meta,
            &storage,
            &owned,
            priorities,
            was_paused,
            &save_path,
            category.as_deref(),
            &tags,
        ) {
            if !was_paused {
                self.restore_task_after_priority_failure(id);
            }
            return Err(err.into());
        }
        // 4) 落盘成功后再更新条目优先级、详情与状态：Paused 保持暂停，否则 Queued/清错误并重启。
        let details_arc = {
            let mut entries = match self.inner.entries.lock() {
                Ok(entries) => entries,
                Err(_) => return Err(SessionError::Internal("entries lock poisoned".to_owned())),
            };
            let Some(entry) = entries.get_mut(&id) else {
                return Err(SessionError::UnknownTorrent(id));
            };
            entry.priorities = priorities.to_vec();
            Arc::clone(&entry.details)
        };
        if let Ok(mut details) = details_arc.lock() {
            for (index, file) in details.files.iter_mut().enumerate() {
                if let Some(priority) = priorities.get(index) {
                    file.priority = *priority;
                }
            }
        }
        let file_downloaded = details::compute_file_downloaded(&meta, &owned);
        let selected_length = priorities
            .iter()
            .enumerate()
            .filter(|(_, priority)| **priority != FilePriority::Skip)
            .filter_map(|(index, _)| meta.files.get(index))
            .fold(0u64, |total, file| total.saturating_add(file.length));
        let selected_downloaded = priorities
            .iter()
            .enumerate()
            .filter(|(_, priority)| **priority != FilePriority::Skip)
            .filter_map(|(index, _)| file_downloaded.get(index))
            .fold(0u64, |total, bytes| total.saturating_add(*bytes));
        let should_restart = {
            // 持 generations 锁再取 statuses 锁（固定锁序 generations -> statuses）。
            let _generations = match self.inner.generations.lock() {
                Ok(generations) => generations,
                Err(_) => {
                    return Err(SessionError::Internal(
                        "generations lock poisoned".to_owned(),
                    ));
                }
            };
            let mut statuses = match self.inner.statuses.lock() {
                Ok(statuses) => statuses,
                Err(_) => {
                    return Err(SessionError::Internal(
                        "statuses lock poisoned".to_owned(),
                    ));
                }
            };
            let Some(status) = statuses.get_mut(&id) else {
                return Err(SessionError::UnknownTorrent(id));
            };
            status.selected_length = selected_length;
            status.selected_downloaded = selected_downloaded;
            if matches!(status.state, TorrentState::Paused | TorrentState::Checking) {
                false
            } else {
                status.state = TorrentState::Queued;
                status.error = None;
                true
            }
        };
        if should_restart {
            self.spawn_task(id);
        }
        Ok(())
    }

    /// 优先级落盘失败后的恢复：把非暂停任务置回 Queued（清空错误）并以条目中未变的旧优先级
    /// 重新启动任务（会重新读取磁盘上的旧 resume）。代际/状态锁异常或任务已被并发移除时
    /// 不做任何事，调用方仍返回原始 Store 错误。锁序 generations -> statuses，释放后再启动任务。
    fn restore_task_after_priority_failure(&self, id: TorrentId) {
        {
            let Ok(_generations) = self.inner.generations.lock() else {
                return;
            };
            let Ok(mut statuses) = self.inner.statuses.lock() else {
                return;
            };
            let Some(status) = statuses.get_mut(&id) else {
                return;
            };
            status.state = TorrentState::Queued;
            status.error = None;
        }
        self.spawn_task(id);
    }

    /// 移除任务的内存状态（中止句柄 + generations/statuses/entries 清理），返回删除所需的
    /// 句柄与存储信息。同步 [`Session::remove_torrent`] 与异步
    /// [`Session::remove_torrent_async`] 共用，保证两条路径的内存语义一致。
    ///
    /// BF-SC-01：entry 缺失但 status 残留（与 resume 竞态产生的幽灵状态）时，仍清理
    /// status/generation 并返回成功；只有 entry 与 status 都不存在时才返回 UnknownTorrent。
    fn remove_torrent_memory(&self, id: TorrentId) -> Result<RemovedTorrent, SessionError> {
        let task_handle = match self.inner.tasks.lock() {
            Ok(mut tasks) => tasks.remove(&id),
            Err(_) => return Err(SessionError::Internal("tasks lock poisoned".to_owned())),
        };
        if let Some(handle) = &task_handle {
            handle.abort();
        }
        // 任务已中止，注销入站通道。
        self.inner.unregister_inbound(id);
        let (entry, removed_status) = {
            let mut generations = match self.inner.generations.lock() {
                Ok(generations) => generations,
                Err(_) => {
                    return Err(SessionError::Internal(
                        "generations lock poisoned".to_owned(),
                    ));
                }
            };
            let mut statuses = match self.inner.statuses.lock() {
                Ok(statuses) => statuses,
                Err(_) => {
                    return Err(SessionError::Internal(
                        "statuses lock poisoned".to_owned(),
                    ));
                }
            };
            let mut entries = match self.inner.entries.lock() {
                Ok(entries) => entries,
                Err(_) => return Err(SessionError::Internal("entries lock poisoned".to_owned())),
            };
            let entry = entries.remove(&id);
            let removed_status = statuses.remove(&id);
            // 在删除持久化文件前移除代际：save_progress_if_current 要么在持锁期间先完成写盘，
            // 要么在代际移除后跳过，因此不会重建已删除的 .resume.json。
            generations.remove(&id);
            (entry, removed_status)
        };
        let Some(entry) = entry else {
            // BF-SC-01：entry 已缺失时仍清理残留 status（幽灵状态），避免无法删除的 status。
            let Some(status) = removed_status else {
                return Err(SessionError::UnknownTorrent(id));
            };
            return Ok(RemovedTorrent {
                id,
                name: status.name,
                info_hash: None,
                storage: None,
                task_handle,
            });
        };
        let name = removed_status
            .as_ref()
            .map(|status| status.name.clone())
            .or_else(|| entry.meta.as_ref().map(|meta| meta.name.clone()))
            .or_else(|| {
                entry.magnet.as_ref().map(|magnet| {
                    magnet
                        .display_name
                        .clone()
                        .unwrap_or_else(|| magnet.info_hash.to_hex())
                })
            })
            .unwrap_or_default();
        let info_hash = entry
            .meta
            .as_ref()
            .map(|meta| meta.info_hash)
            .or_else(|| entry.magnet.as_ref().map(|magnet| magnet.info_hash));
        Ok(RemovedTorrent {
            id,
            name,
            info_hash,
            storage: entry.storage,
            task_handle,
        })
    }

    /// 删盘失败时保留可重试记录（BF-SC-04）：内存状态已移除，不能再靠 remove 重试，
    /// 因此把 storage 存入 pending_deletions，供 `retry_pending_deletions` 重试。
    fn retain_pending_deletion(&self, removed: &RemovedTorrent) {
        let Some(storage) = removed.storage.clone() else {
            return;
        };
        if let Ok(mut pending) = self.inner.pending_deletions.lock() {
            pending.insert(removed.id, PendingFileDeletion { storage });
        }
    }

    /// 待重试删盘记录数（测试与 UI 诊断用）。
    pub fn pending_deletion_count(&self) -> usize {
        self.inner
            .pending_deletions
            .lock()
            .map(|pending| pending.len())
            .unwrap_or(0)
    }

    /// 重试所有删盘失败后保留的记录（BF-SC-04）。成功的记录移除，仍失败的保留并返回错误。
    pub async fn retry_pending_deletions(
        &self,
    ) -> Vec<(TorrentId, Result<(), SessionError>)> {
        let pending = match self.inner.pending_deletions.lock() {
            Ok(mut pending) => std::mem::take(&mut *pending),
            Err(_) => return Vec::new(),
        };
        let mut results = Vec::with_capacity(pending.len());
        for (id, deletion) in pending {
            let storage = Arc::clone(&deletion.storage);
            let outcome = tokio::task::spawn_blocking(move || {
                delete_files_settled_blocking(&storage, REMOVE_DELETE_TIMEOUT)
            })
            .await;
            let result = match outcome {
                Ok(Ok(())) => Ok(()),
                Ok(Err(err)) => Err(SessionError::Storage(err)),
                Err(join_error) => Err(SessionError::Internal(format!(
                    "delete task failed: {join_error}"
                ))),
            };
            if result.is_err() {
                // 仍失败：放回 pending，保留可重试状态。
                if let Ok(mut pending) = self.inner.pending_deletions.lock() {
                    pending.insert(id, PendingFileDeletion { storage: deletion.storage });
                }
            }
            results.push((id, result));
        }
        results
    }

    /// 等待 blocking 线程池排空在途阻塞任务的 best-effort 屏障（BF-SC-04）。
    ///
    /// abort 主任务后，可能有 detached `spawn_blocking` 写块仍在执行；屏障任务排在这些
    /// 写块之后入队，await 它可给调度器一个排空窗口。严格的"写后删除"由
    /// [`delete_files_settled_blocking`] 的重试+复核保证。
    async fn quiesce_blocking_pool(&self) {
        let _ = tokio::time::timeout(
            REMOVE_JOIN_TIMEOUT,
            tokio::task::spawn_blocking(|| {}),
        )
        .await;
    }

    /// 移除任务（同步入口，保持既有公开行为）：先中止并清理内存状态，再删除持久化文件与
    /// 数据文件；两者相互独立，全部尝试完成后返回第一个错误。删盘失败时保留可重试记录。
    ///
    /// 注意：同步入口无法 await 任务句柄，生产 UI 路径应使用
    /// [`Session::remove_torrent_async`]（命令 actor 已将 Remove 卸载到派生任务）。
    pub fn remove_torrent(&self, id: TorrentId, delete_files: bool) -> Result<(), SessionError> {
        let removed = self.remove_torrent_memory(id)?;
        self.inner.emit_event(SessionEvent::Removed {
            id,
            name: removed.name.clone(),
        });
        let mut first_error: Option<SessionError> = None;
        if let Some(info_hash) = removed.info_hash {
            if let Some(persistence) = &self.inner.persistence {
                if let Err(err) = persistence.remove_torrent(&info_hash) {
                    first_error = Some(err.into());
                }
            }
        }
        if delete_files {
            if let Some(storage) = &removed.storage {
                if let Err(err) = storage.delete_files() {
                    self.retain_pending_deletion(&removed);
                    if first_error.is_none() {
                        first_error = Some(err.into());
                    }
                }
            }
        }
        match first_error {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    /// 移除任务的异步入口（BF-SC-04 / BF-CMD-01）：abort 后带超时 join 主任务，等待在途
    /// blocking 写收尾，再在 `spawn_blocking` 中执行带重试与复核的删盘；删盘失败保留可重试
    /// 状态并返回错误。命令 actor 通过派生任务调用本方法，避免阻塞后续命令。
    pub async fn remove_torrent_async(
        &self,
        id: TorrentId,
        delete_files: bool,
    ) -> Result<(), SessionError> {
        let mut removed = self.remove_torrent_memory(id)?;
        self.inner.emit_event(SessionEvent::Removed {
            id,
            name: removed.name.clone(),
        });
        // 1) abort 后 await 句柄结束（带超时），确保主任务已到达取消点。
        if let Some(handle) = removed.task_handle.take() {
            let _ = tokio::time::timeout(REMOVE_JOIN_TIMEOUT, handle).await;
        }
        // 2) 给 detached blocking 写一个排空窗口。
        self.quiesce_blocking_pool().await;
        // 3) 持久化清理（快速同步 I/O），与数据文件删除相互独立。
        let mut first_error: Option<SessionError> = None;
        if let Some(info_hash) = removed.info_hash {
            if let Some(persistence) = &self.inner.persistence {
                if let Err(err) = persistence.remove_torrent(&info_hash) {
                    first_error = Some(err.into());
                }
            }
        }
        // 4) 数据文件删除卸载到 blocking 线程池，带重试与复活复核。
        if delete_files {
            if let Some(storage) = removed.storage.clone() {
                let outcome = tokio::task::spawn_blocking(move || {
                    delete_files_settled_blocking(&storage, REMOVE_DELETE_TIMEOUT)
                })
                .await;
                match outcome {
                    Ok(Ok(())) => {}
                    Ok(Err(err)) => {
                        self.retain_pending_deletion(&removed);
                        if first_error.is_none() {
                            first_error = Some(err.into());
                        }
                    }
                    Err(join_error) => {
                        let err = SessionError::Internal(format!(
                            "delete task failed: {join_error}"
                        ));
                        self.retain_pending_deletion(&removed);
                        if first_error.is_none() {
                            first_error = Some(err);
                        }
                    }
                }
            }
        }
        match first_error {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    pub fn config(&self) -> SessionConfig {
        self.inner.config()
    }

    /// 规范化并应用全局配置：立即更新内存配置与全局限速器、持久化 config.toml，
    /// 返回生效后的配置。
    ///
    /// 注意：已创建的下载/做种队列槽位信号量不会在此处重建，
    /// `max_active_downloads` / `max_active_seeds` 的新值自重启（重新 `Session::open`）后生效；
    /// 配置已立即持久化，UI 应提示用户重启。
    pub fn apply_config(&self, config: SessionConfig) -> Result<SessionConfig, SessionError> {
        let normalized = normalize_config(config);
        let previous = self.inner.config();
        let old_listen_port = previous.listen_port;
        {
            let mut current = match self.inner.config.lock() {
                Ok(current) => current,
                Err(_) => return Err(SessionError::Internal("config lock poisoned".to_owned())),
            };
            *current = normalized.clone();
        }
        self.inner
            .download_limiter
            .set_limit(normalized.download_limit);
        self.inner.upload_limiter.set_limit(normalized.upload_limit);
        self.inner.save_config()?;
        // RSS 订阅列表变化时重启刷新调度任务（中止旧任务，按新配置重新计时）。
        if normalized.rss_feeds != previous.rss_feeds {
            self.inner.stop_rss_scheduler();
            self.inner.ensure_rss_scheduler();
            for feed in &normalized.rss_feeds {
                let known = self
                    .inner
                    .rss_last_refresh
                    .lock()
                    .map(|slots| slots.contains_key(&feed.id))
                    .unwrap_or(false);
                if !known {
                    self.inner.mark_rss_refreshed(feed.id);
                }
            }
        }
        // 日志级别变化：立即生效（低于新级别的日志不再记录）。
        if normalized.log_level != previous.log_level {
            self.inner.set_log_min_level(normalized.log_level);
        }
        // 日志文件开关变化：安装或移除文件输出端。
        if normalized.log_to_file != previous.log_to_file {
            self.inner.install_log_sink(normalized.log_to_file);
        }
        // 搜索插件目录变化：重新加载插件（目录不存在时为空列表并记录警告）。
        if normalized.search_plugin_dir != previous.search_plugin_dir {
            self.inner.ensure_search_engine();
        }
        // 端口映射模式变化：记录一条状态日志（端口映射结果由 portmap 模块负责）。
        if normalized.port_mapping != previous.port_mapping {
            self.inner.log(
                LogLevel::Info,
                "portmap",
                None,
                format!("port mapping mode changed: {:?}", normalized.port_mapping),
            );
        }
        // 带宽调度/替代限速按新配置重新求值（可能覆盖上面的常规限速）。
        self.evaluate_schedule();
        // 端口变化：先绑定新监听成功，再关闭旧监听（失败则保留旧监听并记录 load_error）。
        if normalized.listen_port != old_listen_port {
            self.inner.rebind_listener(normalized.listen_port);
        }
        // DHT 开关、引导列表或监听端口变化时重建 DHT 节点/服务。
        if normalized.dht_enabled != previous.dht_enabled
            || normalized.listen_port != previous.listen_port
            || normalized.dht_bootstrap != previous.dht_bootstrap
        {
            self.inner.stop_dht();
            self.inner.ensure_dht();
        }
        Ok(normalized)
    }

    /// 测试专用：强制在 cargo test 二进制中也自动启动 DHT/LSD。
    ///
    /// 集成测试在创建 Session 前调用；生产二进制不受影响。
    pub fn force_discovery_for_tests() {
        TEST_DISCOVERY_FORCE.store(true, Ordering::Relaxed);
    }

    /// 测试专用：全局覆盖 DHT 服务时序（tick/announce/refresh，毫秒；0 表示沿用默认）。
    ///
    /// 集成测试在创建 Session 前调用一次即可，对同一测试二进制内所有会话生效。
    pub fn set_test_dht_timing(tick_ms: u64, announce_ms: u64, refresh_ms: u64) {
        let _ = TEST_DHT_TIMING.set((tick_ms, announce_ms, refresh_ms));
    }

    /// [`Session::set_test_dht_timing`] 的别名。
    pub fn set_dht_timing_for_tests(tick_ms: u64, announce_ms: u64, refresh_ms: u64) {
        Self::set_test_dht_timing(tick_ms, announce_ms, refresh_ms);
    }

    pub fn set_download_limit(&self, limit: Option<u64>) -> Result<(), SessionError> {
        let limit = limit.filter(|&value| value > 0);
        self.inner.download_limiter.set_limit(limit);
        let result = self.update_config(|config| config.download_limit = limit);
        if result.is_ok() {
            // 调度命中或替代限速生效时重新求值以保持覆盖值，否则保留新的常规限速。
            self.evaluate_schedule();
        }
        result
    }

    pub fn set_upload_limit(&self, limit: Option<u64>) -> Result<(), SessionError> {
        let limit = limit.filter(|&value| value > 0);
        self.inner.upload_limiter.set_limit(limit);
        let result = self.update_config(|config| config.upload_limit = limit);
        if result.is_ok() {
            self.evaluate_schedule();
        }
        result
    }

    pub fn download_limit(&self) -> Option<u64> {
        self.inner.download_limiter.limit()
    }

    pub fn upload_limit(&self) -> Option<u64> {
        self.inner.upload_limiter.limit()
    }

    /// 替代限速下载值（字节/秒；`None` 表示不限速）。
    pub fn alt_download_limit(&self) -> Option<u64> {
        self.inner.config().alt_download_limit
    }

    /// 替代限速上传值（字节/秒；`None` 表示不限速）。
    pub fn alt_upload_limit(&self) -> Option<u64> {
        self.inner.config().alt_upload_limit
    }

    /// 替代限速是否启用（用户开关状态；调度命中窗口可额外临时启用）。
    pub fn alt_limits_enabled(&self) -> bool {
        self.inner.config().alt_limits_enabled
    }

    /// 当前调度配置。
    pub fn schedule(&self) -> BandwidthSchedule {
        self.inner.config().schedule
    }

    /// 当前调度求值决策（命中的条目与限速）。
    pub fn schedule_decision(&self) -> ResolvedLimits {
        self.inner.schedule_decision()
    }

    /// 立即按注入/当前时间重新求值调度（测试与配置变更后使用）。
    pub fn evaluate_schedule(&self) {
        self.inner.evaluate_schedule_at(self.inner.schedule_now());
    }

    /// 测试专用：注入调度器"当前时间"，后续求值与周期 tick 均使用该固定时间；
    /// 传 `None` 恢复真实本地时钟。注入后立即触发一次求值。
    #[doc(hidden)]
    pub fn set_schedule_time_for_tests(&self, now: Option<NaiveDateTime>) {
        if let Ok(mut slot) = self.inner.test_schedule_now.lock() {
            *slot = now;
        }
        self.evaluate_schedule();
    }

    /// 启用/关闭替代限速：立即应用替代值（或恢复常规值）并持久化配置。
    pub fn set_alt_limits(&self, enabled: bool) -> Result<(), SessionError> {
        self.update_config(|config| config.alt_limits_enabled = enabled)?;
        self.evaluate_schedule();
        Ok(())
    }

    /// 切换替代限速开关，返回切换后的状态；立即生效并持久化。
    pub fn toggle_alt_limits(&self) -> Result<bool, SessionError> {
        let enabled = !self.alt_limits_enabled();
        self.set_alt_limits(enabled)?;
        Ok(enabled)
    }

    /// 设置替代限速的下载/上传值并立即按当前开关状态生效、持久化。
    pub fn set_alt_limits_values(
        &self,
        download: Option<u64>,
        upload: Option<u64>,
    ) -> Result<(), SessionError> {
        let download = download.filter(|&value| value > 0);
        let upload = upload.filter(|&value| value > 0);
        self.update_config(|config| {
            config.alt_download_limit = download;
            config.alt_upload_limit = upload;
        })?;
        self.evaluate_schedule();
        Ok(())
    }

    /// 校验并保存带宽调度配置：非法条目被拒绝且不改变现有配置；保存后立即求值并
    /// 在需要时启动周期调度任务。
    pub fn set_schedule(&self, schedule: BandwidthSchedule) -> Result<(), SessionError> {
        schedule
            .validate()
            .map_err(|err| SessionError::InvalidOptions(err.to_string()))?;
        self.update_config(|config| config.schedule = schedule)?;
        self.ensure_scheduler();
        self.evaluate_schedule();
        Ok(())
    }

    /// 确保周期调度任务已启动（需要 tokio runtime）。
    pub(crate) fn ensure_scheduler(&self) {
        self.inner.ensure_scheduler();
    }

    fn update_config(&self, update: impl FnOnce(&mut SessionConfig)) -> Result<(), SessionError> {
        if let Ok(mut config) = self.inner.config.lock() {
            update(&mut config);
        }
        self.inner.save_config()?;
        Ok(())
    }

    /// 设置任务类别：`None` 或纯空白字符串清除类别；首尾空白裁剪后校验。
    /// 立即持久化 resume（磁力任务 best-effort 持久化 `.magnet.json`）。
    pub fn set_category(
        &self,
        id: TorrentId,
        category: Option<String>,
    ) -> Result<(), SessionError> {
        let normalized = normalize_option_category(category.as_deref())?;
        self.inner
            .mutate_entry_metadata(id, move |entry| {
                Ok((
                    normalized.clone(),
                    entry.tags.clone(),
                    entry.save_path.clone(),
                ))
            })?;
        Ok(())
    }

    /// 向任务追加标签（校验、合并、排序去重；数量上限 32）。立即持久化。
    pub fn add_tags(&self, id: TorrentId, tags: &[String]) -> Result<(), SessionError> {
        let added = normalize_tag_list(tags)?;
        self.inner
            .mutate_entry_metadata(id, move |entry| {
                let mut combined = entry.tags.clone();
                combined.extend(added.iter().cloned());
                let merged = normalize_tag_list(&combined)?;
                Ok((entry.category.clone(), merged, entry.save_path.clone()))
            })?;
        Ok(())
    }

    /// 从任务移除标签（不存在的标签忽略）。立即持久化。
    pub fn remove_tags(&self, id: TorrentId, tags: &[String]) -> Result<(), SessionError> {
        let removed = normalize_tag_list(tags)?;
        let removed: HashSet<String> = removed.into_iter().collect();
        self.inner
            .mutate_entry_metadata(id, move |entry| {
                let remaining = entry
                    .tags
                    .iter()
                    .filter(|tag| !removed.contains(*tag))
                    .cloned()
                    .collect();
                Ok((entry.category.clone(), remaining, entry.save_path.clone()))
            })?;
        Ok(())
    }

    /// 校验并设置全局类别列表（去重升序，最多 64 个），原子写入 `categories.json`。
    pub fn set_categories(&self, categories: Vec<String>) -> Result<(), SessionError> {
        let normalized = meta::normalize_categories(&categories).map_err(map_meta_error)?;
        let mut slot = self
            .inner
            .categories
            .lock()
            .map_err(|_| SessionError::Internal("categories lock poisoned".to_owned()))?;
        if let Some(persistence) = &self.inner.persistence {
            persistence.save_categories(&normalized)?;
        }
        *slot = normalized;
        Ok(())
    }

    /// 当前全局类别列表（升序去重）。
    pub fn categories(&self) -> Vec<String> {
        self.inner.categories_snapshot()
    }

    /// 所有任务标签的并集（升序去重）。
    pub fn tags(&self) -> Vec<String> {
        self.inner.tags_snapshot()
    }

    /// 校验并保存自动管理规则：每条规则经 [`AutoRule::validate`] 校验，拒绝重复 id，
    /// 按 id 升序保存并原子写入 `rules.json`。
    pub fn set_auto_rules(&self, rules: Vec<AutoRule>) -> Result<(), SessionError> {
        let mut seen = HashSet::new();
        for rule in &rules {
            rule.validate().map_err(map_meta_error)?;
            if !seen.insert(rule.id) {
                return Err(SessionError::InvalidOptions(format!(
                    "duplicate auto rule id {}",
                    rule.id
                )));
            }
        }
        let mut normalized = rules;
        normalized.sort_by_key(|rule| rule.id);
        let mut slot = self
            .inner
            .auto_rules
            .lock()
            .map_err(|_| SessionError::Internal("auto_rules lock poisoned".to_owned()))?;
        if let Some(persistence) = &self.inner.persistence {
            persistence.save_rules(&normalized)?;
        }
        *slot = normalized;
        Ok(())
    }

    /// 当前自动管理规则（按 id 升序）。
    pub fn auto_rules(&self) -> Vec<AutoRule> {
        self.inner.auto_rules_snapshot()
    }

    /// 对所有现有任务重新应用自动管理规则（仅 `apply_to_existing == true` 的启用规则）：
    /// 每个任务取 id 最小的匹配规则，改写类别（`Some` 时）、保存路径（`Some` 时）并
    /// 合并标签；`start_paused` 不应用于现有任务。返回状态发生变化的任务数。
    pub fn apply_auto_rules_to_existing(&self) -> usize {
        let rules: Vec<AutoRule> = self
            .inner
            .auto_rules_snapshot()
            .into_iter()
            .filter(|rule| rule.apply_to_existing)
            .collect();
        if rules.is_empty() {
            return 0;
        }
        // 按 id 升序收集任务快照（名称、tracker、当前保存路径）。
        // 固定锁序：statuses -> entries（与 mutate_entry_metadata 一致）。
        let candidates: Vec<(TorrentId, String, Option<String>, PathBuf)> = {
            let statuses = self.inner.statuses.lock().ok();
            let Ok(entries) = self.inner.entries.lock() else {
                return 0;
            };
            entries
                .iter()
                .map(|(id, entry)| {
                    let name = statuses
                        .as_ref()
                        .and_then(|statuses| statuses.get(id))
                        .map(|status| status.name.clone())
                        .or_else(|| entry.meta.as_ref().map(|meta| meta.name.clone()))
                        .or_else(|| {
                            entry.magnet.as_ref().map(|magnet| {
                                magnet
                                    .display_name
                                    .clone()
                                    .unwrap_or_else(|| magnet.info_hash.to_hex())
                            })
                        })
                        .unwrap_or_default();
                    let tracker = entry
                        .meta
                        .as_ref()
                        .and_then(|meta| meta.trackers.first().cloned())
                        .or_else(|| {
                            entry
                                .magnet
                                .as_ref()
                                .and_then(|magnet| magnet.trackers.first().cloned())
                        });
                    (*id, name, tracker, entry.save_path.clone())
                })
                .collect()
        };
        let mut changed = 0usize;
        for (id, name, tracker, save_path) in candidates {
            let ctx = RuleContext::new(tracker.as_deref(), &save_path, &name);
            let Some(rule) = meta::first_matching_rule(&rules, &ctx) else {
                continue;
            };
            let rule_category = match &rule.category {
                Some(raw) => match normalize_option_category(Some(raw.as_str())) {
                    Ok(category) => category,
                    Err(_) => continue,
                },
                None => None,
            };
            let rule_save_path = rule.save_path.clone();
            let rule_tags = rule.add_tags.clone();
            let result = self.inner.mutate_entry_metadata(id, move |entry| {
                let category = match rule_category {
                    Some(category) => Some(category),
                    None => entry.category.clone(),
                };
                let save_path = match rule_save_path {
                    Some(path) => path,
                    None => entry.save_path.clone(),
                };
                let tags = if rule_tags.is_empty() {
                    entry.tags.clone()
                } else {
                    let mut combined = entry.tags.clone();
                    combined.extend(rule_tags.iter().cloned());
                    normalize_tag_list(&combined)?
                };
                Ok((category, tags, save_path))
            });
            if matches!(result, Ok(true)) {
                changed += 1;
            }
        }
        changed
    }

    // ---------- M6 Task 3：RSS 订阅与自动下载 ----------

    /// 校验并保存 RSS 订阅列表。
    ///
    /// URL 必须是 http(s) 且含 host，刷新间隔位于 5 分钟..24 小时，订阅 id 不得重复；
    /// 校验通过后按 id 升序写入配置并持久化（`config.toml`），随后中止并重启刷新
    /// 调度任务。新订阅从当前时刻开始计一个刷新间隔，首次自动抓取发生在间隔之后
    /// （可用 [`Session::refresh_rss`] 立即抓取）。
    pub fn set_rss_feeds(&self, feeds: Vec<RssFeedConfig>) -> Result<(), SessionError> {
        let normalized =
            rss::validate_feeds(&feeds).map_err(|err| SessionError::Rss(err.to_string()))?;
        self.update_config(|config| config.rss_feeds = normalized.clone())?;
        self.inner.stop_rss_scheduler();
        self.inner.ensure_rss_scheduler();
        for feed in &normalized {
            let known = self
                .inner
                .rss_last_refresh
                .lock()
                .map(|slots| slots.contains_key(&feed.id))
                .unwrap_or(false);
            if !known {
                self.inner.mark_rss_refreshed(feed.id);
            }
        }
        Ok(())
    }

    /// 校验并保存 RSS 自动下载规则：名称不得为空、规则 id 不得重复；
    /// 校验通过后按 id 升序写入配置并持久化。
    pub fn set_rss_rules(&self, rules: Vec<RssRule>) -> Result<(), SessionError> {
        let normalized =
            rss::validate_rules(&rules).map_err(|err| SessionError::Rss(err.to_string()))?;
        self.update_config(|config| config.rss_rules = normalized)?;
        Ok(())
    }

    /// 当前 RSS 订阅列表（按 id 升序）。
    pub fn rss_feeds(&self) -> Vec<RssFeedConfig> {
        self.config().rss_feeds
    }

    /// 当前 RSS 自动下载规则（按 id 升序）。
    pub fn rss_rules(&self) -> Vec<RssRule> {
        self.config().rss_rules
    }

    /// RSS 条目列表（可按订阅过滤；同一 GUID 只展示一次）。
    ///
    /// 排序键为 (feed_id, published, guid)；published 缺失的条目排在同订阅的最前。
    pub fn rss_items(&self, feed_id: Option<u64>) -> Vec<RssItemStatus> {
        let mut unique: Vec<RssItemStatus> = Vec::new();
        let mut seen: HashSet<(u64, String)> = HashSet::new();
        for status in self.inner.rss_items_snapshot() {
            if let Some(id) = feed_id {
                if status.item.feed_id != id {
                    continue;
                }
            }
            if seen.insert((status.item.feed_id, status.item.guid.clone())) {
                unique.push(status);
            }
        }
        unique.sort_by(|left, right| {
            left.item
                .feed_id
                .cmp(&right.item.feed_id)
                .then_with(|| {
                    left.item
                        .published
                        .unwrap_or(i64::MIN)
                        .cmp(&right.item.published.unwrap_or(i64::MIN))
                })
                .then_with(|| left.item.guid.cmp(&right.item.guid))
        });
        unique
    }

    /// 最近的 RSS 抓取/自动下载错误（上限 256 条，最新在后）。
    pub fn rss_errors(&self) -> Vec<String> {
        self.inner
            .rss_errors
            .lock()
            .map(|errors| errors.clone())
            .unwrap_or_default()
    }

    /// 立即抓取订阅并处理条目，返回新增条目数。
    ///
    /// - `feed_id = Some(id)`：抓取指定订阅；订阅不存在时返回
    ///   [`SessionError::UnknownRssFeed`]；
    /// - `feed_id = None`：抓取全部已启用订阅；
    /// - 抓取失败时记录错误并返回 [`SessionError::Rss`]，已有条目保持不变；
    /// - 命中启用规则的条目自动下载（应用规则的类别/保存路径/标签/暂停）；
    ///   下载失败时记录条目状态与错误，并按递增间隔重试（每条目最多
    ///   [`rss::MAX_RSS_RETRIES`] 次）。
    pub async fn refresh_rss(&self, feed_id: Option<u64>) -> Result<usize, SessionError> {
        let feeds = self.rss_feeds();
        let targets: Vec<RssFeedConfig> = match feed_id {
            Some(id) => match feeds.iter().find(|feed| feed.id == id) {
                Some(feed) => vec![feed.clone()],
                None => return Err(SessionError::UnknownRssFeed(id)),
            },
            None => feeds
                .into_iter()
                .filter(|feed| feed.enabled)
                .collect::<Vec<RssFeedConfig>>(),
        };
        if targets.is_empty() {
            return Ok(0);
        }
        let mut added = 0usize;
        let mut failure: Option<String> = None;
        for feed in targets {
            self.inner.mark_rss_refreshed(feed.id);
            match self.refresh_rss_feed(&feed).await {
                Ok(count) => added += count,
                Err(err) => {
                    let message =
                        format!("feed {} ({}) refresh failed: {err}", feed.id, feed.name);
                    self.inner.record_rss_error(message.clone());
                    if failure.is_none() {
                        failure = Some(message);
                    }
                }
            }
        }
        match failure {
            Some(message) => Err(SessionError::Rss(message)),
            None => Ok(added),
        }
    }

    /// 抓取单个订阅：解析文档、去重并按规则自动下载新条目；返回新增条目数。
    async fn refresh_rss_feed(&self, feed: &RssFeedConfig) -> Result<usize, SessionError> {
        let allow_private = self.config().rss_allow_private;
        let bytes = rss::fetch_feed(&feed.url, allow_private)
            .await
            .map_err(|err| SessionError::Rss(err.to_string()))?;
        let parsed = rss::parse_feed(&bytes).map_err(|err| SessionError::Rss(err.to_string()))?;
        let history = self.inner.rss_history_snapshot();
        let mut added = 0usize;
        for parsed_item in parsed.items {
            let item = RssItem {
                feed_id: feed.id,
                ..parsed_item
            };
            let downloaded_before = history.contains_guid(feed.id, &item.guid)
                || item
                    .torrent_url
                    .as_deref()
                    .is_some_and(|url| history.contains_url(url));
            let existing = self.inner.find_rss_item(feed.id, &item.guid);
            let is_new = existing.is_none() && !downloaded_before;
            if downloaded_before {
                // 已下载过的条目不再自动下载；补记状态供 UI 展示。
                if existing.is_none() {
                    self.inner.upsert_rss_item(RssItemStatus {
                        item,
                        state: RssItemState::Downloaded,
                        error: None,
                        retries: 0,
                    });
                }
                continue;
            }
            let state = existing
                .as_ref()
                .map(|status| status.state)
                .unwrap_or(RssItemState::Pending);
            let retries = existing.as_ref().map(|status| status.retries).unwrap_or(0);
            match state {
                RssItemState::Downloaded => continue,
                RssItemState::Failed => {
                    if retries >= rss::MAX_RSS_RETRIES {
                        continue;
                    }
                    if !self.inner.rss_retry_allowed(feed.id, &item.guid) {
                        continue;
                    }
                }
                RssItemState::Pending => {}
            }
            let rules = self.rss_rules();
            let matched = rss::first_matching_rule(&rules, feed.id, &item.title).cloned();
            let Some(rule) = matched else {
                // 无规则命中：条目保留为待处理（不自动下载）。
                if is_new {
                    self.inner.upsert_rss_item(RssItemStatus {
                        item,
                        state: RssItemState::Pending,
                        error: None,
                        retries: 0,
                    });
                    added += 1;
                }
                continue;
            };
            match self.download_rss_item(&item, &rule).await {
                Ok((_id, info_hash)) => {
                    self.inner.record_rss_history(RssHistoryEntry {
                        feed_id: feed.id,
                        guid: item.guid.clone(),
                        torrent_url: item.torrent_url.clone(),
                        info_hash,
                    });
                    self.inner.upsert_rss_item(RssItemStatus {
                        item,
                        state: RssItemState::Downloaded,
                        error: None,
                        retries: 0,
                    });
                    if is_new {
                        added += 1;
                    }
                }
                Err(err) => {
                    let attempts = retries.saturating_add(1);
                    let guid = item.guid.clone();
                    self.inner.record_rss_error(format!(
                        "feed {} item {} download failed: {err}",
                        feed.id, guid
                    ));
                    self.inner.upsert_rss_item(RssItemStatus {
                        item,
                        state: RssItemState::Failed,
                        error: Some(err.to_string()),
                        retries: attempts,
                    });
                    self.inner.schedule_rss_retry(feed.id, &guid, attempts);
                    if is_new {
                        added += 1;
                    }
                }
            }
        }
        Ok(added)
    }

    /// 手动下载某个 RSS 条目，返回新增（或已存在）的任务 id。
    ///
    /// 条目必须来自本会话已抓取的订阅（未知 GUID 返回 [`SessionError::Rss`]）；
    /// 命中规则时沿用规则的类别/保存路径/标签/暂停。
    pub async fn rss_download(&self, feed_id: u64, guid: &str) -> Result<TorrentId, SessionError> {
        let item = self
            .inner
            .find_rss_item(feed_id, guid)
            .map(|status| status.item)
            .ok_or_else(|| {
                SessionError::Rss(format!("unknown RSS item {guid:?} in feed {feed_id}"))
            })?;
        let rules = self.rss_rules();
        let rule = rss::first_matching_rule(&rules, feed_id, &item.title)
            .cloned()
            .unwrap_or_default();
        let (id, info_hash) = self.download_rss_item(&item, &rule).await?;
        self.inner.record_rss_history(RssHistoryEntry {
            feed_id,
            guid: item.guid.clone(),
            torrent_url: item.torrent_url.clone(),
            info_hash,
        });
        self.inner.upsert_rss_item(RssItemStatus {
            item,
            state: RssItemState::Downloaded,
            error: None,
            retries: 0,
        });
        id.ok_or_else(|| {
            SessionError::Rss(format!(
                "RSS item {guid:?} is already present in the session"
            ))
        })
    }

    /// 下载单个 RSS 条目：磁力链接直接登记，http(s) 地址先抓取 .torrent 再添加。
    ///
    /// 返回任务 id（会话中已存在同 info hash 时返回既有任务 id）与 info hash。
    async fn download_rss_item(
        &self,
        item: &RssItem,
        rule: &RssRule,
    ) -> Result<(Option<TorrentId>, Option<String>), SessionError> {
        let Some(url) = item.torrent_url.clone() else {
            return Err(SessionError::Rss(format!(
                "RSS item {} has no download URL",
                item.guid
            )));
        };
        let options = self.rss_add_options(rule)?;
        if url.to_ascii_lowercase().starts_with("magnet:") {
            let magnet =
                MagnetLink::parse(&url).map_err(|err| SessionError::Rss(err.to_string()))?;
            let info_hash = magnet.info_hash.to_hex();
            // RSS 规则优先于通用自动管理规则：此处不套用通用规则改写。
            let id = match self.add_magnet_with_options_inner(magnet, options, false) {
                Ok(id) => Some(id),
                Err(SessionError::DuplicateTorrent(_)) => {
                    self.find_torrent_by_info_hash(&info_hash)
                }
                Err(err) => return Err(err),
            };
            return Ok((id, Some(info_hash)));
        }
        let data = fetch_torrent_url(&url).await?;
        let meta = TorrentMeta::from_bytes(&data)
            .map_err(|err| SessionError::InvalidTorrent(err.to_string()))?;
        let info_hash = meta.info_hash.to_hex();
        let id = match self.add_torrent_with_options_inner(meta, options, false) {
            Ok(id) => Some(id),
            Err(SessionError::DuplicateTorrent(_)) => self.find_torrent_by_info_hash(&info_hash),
            Err(err) => return Err(err),
        };
        Ok((id, Some(info_hash)))
    }

    /// 按 RSS 规则构造添加选项（保存路径/类别/标签/暂停）。
    fn rss_add_options(&self, rule: &RssRule) -> Result<AddTorrentOptions, SessionError> {
        let save_path = match &rule.save_path {
            Some(path) => path.clone(),
            None => self.config().download_dir,
        };
        Ok(AddTorrentOptions {
            save_path,
            file_priorities: Vec::new(),
            start_paused: rule.start_paused,
            super_seeding: false,
            category: normalize_option_category(rule.category.as_deref())?,
            tags: normalize_tag_list(&rule.add_tags)?,
        })
    }

    /// 按 info hash（十六进制）查找会话中已存在的任务。
    fn find_torrent_by_info_hash(&self, info_hash: &str) -> Option<TorrentId> {
        self.inner
            .entries
            .lock()
            .ok()
            .and_then(|entries| {
                entries.iter().find_map(|(id, entry)| {
                    let matched = entry
                        .meta
                        .as_ref()
                        .is_some_and(|meta| meta.info_hash.to_hex() == info_hash)
                        || entry
                            .magnet
                            .as_ref()
                            .is_some_and(|magnet| magnet.info_hash.to_hex() == info_hash);
                    matched.then_some(*id)
                })
            })
    }

    /// 调度任务的一轮：抓取所有到达刷新时间的启用订阅。
    async fn rss_scheduler_tick(&self) {
        let now = self.inner.rss_now_ms();
        for feed in self
            .rss_feeds()
            .into_iter()
            .filter(|feed| feed.enabled)
        {
            let interval_ms = i64::try_from(feed.refresh_interval.as_millis()).unwrap_or(i64::MAX);
            let last = self
                .inner
                .rss_last_refresh
                .lock()
                .ok()
                .and_then(|slots| slots.get(&feed.id).copied());
            let due = match last {
                None => true,
                Some(last) => now.saturating_sub(last) >= interval_ms,
            };
            if !due {
                continue;
            }
            self.inner.mark_rss_refreshed(feed.id);
            // 抓取失败已由 refresh_rss 记录到 rss_errors，这里不重复记录。
            let _ = self.refresh_rss(Some(feed.id)).await;
        }
    }

    /// 测试专用：注入 RSS 调度时钟（Unix 毫秒）；`None` 恢复真实时钟。
    pub fn set_rss_clock_for_tests(&self, now_ms: Option<i64>) {
        if let Ok(mut hooks) = self.inner.rss_test_hooks.lock() {
            hooks.now_ms = now_ms;
        }
    }

    /// 测试专用：设置自动下载失败后的重试基准间隔
    /// （实际间隔 = 基准 × 已重试次数，随重试次数递增）。
    pub fn set_rss_retry_base_for_tests(&self, base: Duration) {
        if let Ok(mut hooks) = self.inner.rss_test_hooks.lock() {
            hooks.retry_base = Some(base);
        }
    }

    /// 返回任务状态，并叠加 `rate_tracker` 中最近一次采样的下载/上传速率（不更新时间样本）。
    // ---- M6 Task 4：搜索 ----------------------------------------------------

    /// 已加载的搜索插件摘要列表。
    ///
    /// 插件目录来自 `config.search_plugin_dir`（缺省 `search/plugins`）；目录不存在时
    /// 返回空列表并记录一条警告日志，不视为错误。
    pub fn search_plugins(&self) -> Vec<SearchPluginInfo> {
        self.inner.search_plugins_snapshot()
    }

    /// 按插件名执行一次搜索。
    ///
    /// 搜索在引擎侧执行（并发上限 4、每插件 30 s 超时、响应 8 MiB 上限、结果 1000 条上限）；
    /// 本方法只做引擎调用与错误映射。
    pub async fn search(
        &self,
        plugin_name: &str,
        query: &str,
        category: Option<&str>,
    ) -> Result<Vec<SearchResult>, SessionError> {
        let engine = self
            .inner
            .search_engine
            .lock()
            .ok()
            .and_then(|engine| engine.clone());
        let Some(engine) = engine else {
            return Err(SessionError::Search(
                "no search plugin is loaded".to_owned(),
            ));
        };
        let outcome = engine
            .search(plugin_name, query, category)
            .await
            .map_err(|err| SessionError::Search(err.to_string()));
        match &outcome {
            Ok(results) => self.inner.log(
                LogLevel::Info,
                "search",
                None,
                format!(
                    "query {query:?} on plugin {plugin_name:?} returned {} results",
                    results.len()
                ),
            ),
            Err(err) => self.inner.log(
                LogLevel::Warn,
                "search",
                None,
                format!("query {query:?} on plugin {plugin_name:?} failed: {err}"),
            ),
        }
        outcome
    }

    /// 把一条搜索结果加入会话。
    ///
    /// 磁力链接走 `add_magnet_with_options`；http(s) 下载地址先抓取 .torrent 字节，
    /// 再走 `add_torrent_with_options`。两者都缺失时返回
    /// `SessionError::Search`。
    pub async fn add_search_result(
        &self,
        result: &SearchResult,
        options: AddTorrentOptions,
    ) -> Result<TorrentId, SessionError> {
        let magnet = result
            .magnet
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());
        if let Some(magnet) = magnet {
            let link =
                MagnetLink::parse(magnet).map_err(|err| SessionError::Search(err.to_string()))?;
            let id = self.add_magnet_with_options(link, options)?;
            self.inner.log(
                LogLevel::Info,
                "search",
                Some(id),
                format!("added search result (magnet): {}", result.title),
            );
            return Ok(id);
        }
        let url = result
            .torrent_url
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());
        if let Some(url) = url {
            let data = fetch_torrent_url(url).await?;
            let meta = TorrentMeta::from_bytes(&data)
                .map_err(|err| SessionError::InvalidTorrent(err.to_string()))?;
            let id = self.add_torrent_with_options(meta, options)?;
            self.inner.log(
                LogLevel::Info,
                "search",
                Some(id),
                format!("added search result (url): {}", result.title),
            );
            return Ok(id);
        }
        Err(SessionError::Search(
            "search result has neither a magnet link nor a torrent URL".to_owned(),
        ))
    }

    // ---- M6 Task 7：日志与统计 ----------------------------------------------

    /// 查询日志：返回 `id > since_id` 且级别不低于 `min_level` 的条目（按 id 升序）。
    pub fn logs(&self, since_id: u64, min_level: LogLevel) -> Vec<LogEntry> {
        self.inner
            .log_service
            .lock()
            .map(|service| service.query(since_id, min_level))
            .unwrap_or_default()
    }

    /// 设置最低日志级别（低于该级别的日志不再记录）并持久化到 config.toml。
    pub fn set_log_level(&self, level: LogLevel) -> Result<(), SessionError> {
        self.inner.set_log_min_level(level);
        self.update_config(|config| config.log_level = level)
    }

    /// 当前最低日志级别。
    pub fn log_level(&self) -> LogLevel {
        self.inner.log_min_level()
    }

    /// 测试专用：覆盖搜索引擎的超时/响应上限/结果上限（重建搜索引擎）。
    ///
    /// 生产路径始终使用 search::SEARCH_TIMEOUT / 8 MiB / 1000 条的默认限制；
    /// 本方法只用于让集成测试在秒级内覆盖超时与超限分支。
    pub fn set_search_limits_for_tests(
        &self,
        timeout: Duration,
        max_response_bytes: usize,
        max_results: usize,
    ) {
        let plugins = self
            .inner
            .search_engine
            .lock()
            .ok()
            .and_then(|engine| engine.as_ref().map(|engine| engine.plugins().to_vec()))
            .unwrap_or_default();
        let engine =
            search::SearchEngine::with_limits(plugins, timeout, max_response_bytes, max_results);
        if let Ok(mut slot) = self.inner.search_engine.lock() {
            *slot = Some(engine);
        }
    }

    /// 会话统计快照：全局累计统计与每任务累计统计。
    pub fn stats(&self) -> SessionStats {
        let global = self
            .inner
            .global_stats
            .lock()
            .map(|global| global.clone())
            .unwrap_or_default();
        let accounting = self
            .inner
            .task_accounting
            .lock()
            .map(|accounting| accounting.clone())
            .unwrap_or_default();
        let statuses = self
            .inner
            .statuses
            .lock()
            .map(|statuses| statuses.values().cloned().collect::<Vec<_>>())
            .unwrap_or_default();
        let tasks = statuses
            .into_iter()
            .map(|status| {
                let task_stats = accounting
                    .get(&status.id)
                    .map(|entry| entry.stats.clone())
                    .unwrap_or_default();
                TaskStatsRow::new(status.id, status.name, task_stats)
            })
            .collect();
        SessionStats { global, tasks }
    }

    /// 记录一条命令失败日志（供 client 层调用；命令失败埋点）。
    pub(super) fn log_command_failure(&self, name: &str, error: &SessionError) {
        self.inner.log(
            LogLevel::Error,
            "command",
            None,
            format!("{name} failed: {error}"),
        );
    }

    pub fn status(&self, id: TorrentId) -> Option<TorrentStatus> {
        let mut status = self
            .inner
            .statuses
            .lock()
            .ok()
            .and_then(|statuses| statuses.get(&id).cloned())?;
        if let Ok(tracker) = self.inner.rate_tracker.lock() {
            if let Some(state) = tracker.get(&id) {
                status.download_rate = state.download_rate;
                status.upload_rate = state.upload_rate;
            }
        }
        Some(status)
    }

    /// 同步返回当前状态与最近一次采样的速率（不更新 `rate_tracker` 时间样本，
    /// 无 tokio runtime 时也可安全调用）。
    pub fn snapshot(&self) -> SessionSnapshot {
        let mut torrents = self
            .inner
            .statuses
            .lock()
            .map(|statuses| statuses.values().cloned().collect::<Vec<_>>())
            .unwrap_or_default();
        if let Ok(tracker) = self.inner.rate_tracker.lock() {
            for status in &mut torrents {
                if let Some(state) = tracker.get(&status.id) {
                    status.download_rate = state.download_rate;
                    status.upload_rate = state.upload_rate;
                }
            }
        }
        let (dht_nodes, dht_status) = self.inner.dht_snapshot_fields();
        let (alt_limits_active, effective_download_limit, effective_upload_limit) =
            self.inner.bandwidth_snapshot_fields();
        SessionSnapshot {
            torrents,
            dht_nodes,
            dht_status,
            categories: self.inner.categories_snapshot(),
            tags: self.inner.tags_snapshot(),
            auto_rules: self.inner.auto_rules_snapshot(),
            alt_limits_active,
            effective_download_limit,
            effective_upload_limit,
            rss_feeds: self.config().rss_feeds,
            rss_items: self.inner.rss_items_snapshot(),
            search_plugins: self.inner.search_plugins_snapshot(),
            ..Default::default()
        }
    }

    /// 订阅快照发布（250 ms 周期）；若当前处于 tokio runtime 且 publisher 尚未运行则启动它。
    pub fn subscribe_snapshot(&self) -> watch::Receiver<Arc<SessionSnapshot>> {
        self.ensure_publisher();
        self.inner.snapshot_tx.subscribe()
    }

    /// 订阅会话事件广播（容量 256；无订阅者时事件被忽略）。
    pub fn subscribe_events(&self) -> broadcast::Receiver<SessionEvent> {
        self.events_sender().subscribe()
    }

    pub(crate) fn events_sender(&self) -> broadcast::Sender<SessionEvent> {
        self.inner.events_tx.clone()
    }

    /// 确保快照发布任务已启动（需要 tokio runtime；否则为空操作）。
    pub(crate) fn ensure_publisher(&self) {
        self.inner.ensure_publisher();
    }

    /// 克隆返回指定任务的详情快照；任务不存在或锁失败时返回 None。
    pub fn torrent_details(&self, id: TorrentId) -> Option<TorrentDetails> {
        let details = {
            let entries = self.inner.entries.lock().ok()?;
            let entry = entries.get(&id)?;
            Arc::clone(&entry.details)
        };
        details.lock().ok().map(|details| details.clone())
    }

    pub async fn wait_for_completion(
        &self,
        id: TorrentId,
        timeout: Duration,
    ) -> Result<(), SessionError> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            match self.status(id) {
                None => return Err(SessionError::UnknownTorrent(id)),
                Some(status) => match status.state {
                    TorrentState::Completed => return Ok(()),
                    TorrentState::Failed => {
                        return Err(SessionError::DownloadFailed(
                            status.error.unwrap_or_else(|| "unknown error".to_owned()),
                        ));
                    }
                    TorrentState::Queued
                    | TorrentState::Downloading
                    | TorrentState::Checking
                    | TorrentState::Paused => {}
                },
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(SessionError::Timeout);
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

/// 在 blocking 线程中反复删除数据文件，直到全部消失或超时（BF-SC-04）。
///
/// 覆盖两类竞态：(1) Windows 上 detached 写块仍持有文件句柄，`remove_file` 报共享冲突；
/// (2) 写块在首次删除后才打开文件（storage 对选中文件也允许 `create(true)` 重建）导致文件
/// 复活。每轮删除后复核 `file_paths` 均不存在，并在最终确认前留一个短暂宽限。
fn delete_files_settled_blocking(
    storage: &TorrentStorage,
    timeout: Duration,
) -> Result<(), StorageError> {
    let deadline = Instant::now() + timeout;
    let mut last_error: Option<StorageError> = None;
    loop {
        match storage.delete_files() {
            Ok(()) => {
                let all_gone = storage.file_paths().iter().all(|path| !path.exists());
                if all_gone {
                    std::thread::sleep(REMOVE_DELETE_SETTLE);
                    if storage.file_paths().iter().all(|path| !path.exists()) {
                        return Ok(());
                    }
                }
            }
            Err(err) => last_error = Some(err),
        }
        if Instant::now() >= deadline {
            return Err(last_error.unwrap_or_else(|| {
                StorageError::Io(std::io::Error::new(
                    std::io::ErrorKind::Other,
                    "data files still present after deletion timeout",
                ))
            }));
        }
        std::thread::sleep(REMOVE_DELETE_POLL);
    }
}

/// 规范化全局配置：端口 0 回退默认端口，队列与连接数钳制到合法范围，0 限速视为不限速。
fn normalize_config(config: SessionConfig) -> SessionConfig {
    SessionConfig {
        listen_port: if config.listen_port == 0 {
            DEFAULT_LISTEN_PORT
        } else {
            config.listen_port
        },
        download_limit: config.download_limit.filter(|&value| value > 0),
        upload_limit: config.upload_limit.filter(|&value| value > 0),
        alt_download_limit: config.alt_download_limit.filter(|&value| value > 0),
        alt_upload_limit: config.alt_upload_limit.filter(|&value| value > 0),
        max_active_downloads: config.max_active_downloads.clamp(1, 1024),
        max_active_seeds: config.max_active_seeds.clamp(1, 1024),
        max_connections: config.max_connections.clamp(1, 200),
        ..config
    }
}

/// 将 resume 中持久化的优先级字节还原为文件级优先级；空向量（旧数据）、
/// 长度与文件数不符或含非法值时回退为全 Normal。
fn decode_resume_priorities(encoded: &[u8], file_count: usize) -> Vec<FilePriority> {
    let all_normal = || vec![FilePriority::Normal; file_count];
    if encoded.is_empty() || encoded.len() != file_count {
        return all_normal();
    }
    let mut priorities = Vec::with_capacity(file_count);
    for &value in encoded {
        match FilePriority::from_u8(value) {
            Some(priority) => priorities.push(priority),
            None => return all_normal(),
        }
    }
    priorities
}

fn generate_peer_id() -> [u8; 20] {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos() as u64)
        .unwrap_or(0);
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    let seed = format!("{nanos}-{}-{seq}", std::process::id());
    let digest = Sha1::digest(seed.as_bytes());
    let mut peer_id = [0u8; 20];
    peer_id[..8].copy_from_slice(b"-RT0100-");
    peer_id[8..].copy_from_slice(&digest[..12]);
    peer_id
}
