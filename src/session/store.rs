//! 配置与任务持久化：config.toml、torrents/<infohash>.torrent、.resume.json 与 .magnet.json。

use std::fs;
use std::io::Write;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use super::{
    BandwidthSchedule, EncryptionPolicy, LogLevel, SessionConfig, meta, portmap, proxy, rss, stats,
};
use crate::metainfo::{InfoHash, MagnetLink, TorrentMeta};
use crate::storage::StorageError;

/// 当前 resume 格式版本。
///
/// v2 新增 `ResumeData.paused`；v3 新增 `ResumeData.category` 与
/// `ResumeData.tags`；v4 新增 `ResumeData.stats`（每任务累计统计）。
/// 读取 v1/v2/v3 时新增字段按 `serde(default)` 缺省。
pub const RESUME_VERSION: u32 = 4;

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("toml decode error: {0}")]
    TomlDecode(#[from] toml::de::Error),
    #[error("toml encode error: {0}")]
    TomlEncode(#[from] toml::ser::Error),
    #[error("metainfo error: {0}")]
    Metainfo(#[from] crate::metainfo::MetainfoError),
    #[error("storage error: {0}")]
    Storage(#[from] StorageError),
    #[error("invalid resume data: {0}")]
    InvalidResume(String),
}

/// 持久化到 config.toml 的字段（0 表示不限制）。
///
/// 所有 M5 新增字段均带 `#[serde(default)]`，旧版 config.toml 缺少这些键时
/// 按 [`SessionConfig::default`] 的值加载，保证向后兼容。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
struct StoredConfig {
    listen_port: u16,
    download_limit: u64,
    upload_limit: u64,
    max_active_downloads: usize,
    max_active_seeds: usize,
    max_connections: usize,
    download_dir: String,
    dht_enabled: bool,
    pex_enabled: bool,
    minimize_to_tray: bool,
    close_to_tray: bool,
    start_minimized: bool,
    /// MSE/PE 加密策略（默认 `allowed`）。
    #[serde(default)]
    encryption_policy: EncryptionPolicy,
    /// uTP 开关（默认 true）。
    #[serde(default)]
    utp_enabled: bool,
    /// 仅 uTP（默认 false）。
    #[serde(default)]
    utp_only: bool,
    /// LSD 开关（默认 true）。
    #[serde(default)]
    lsd_enabled: bool,
    /// web seed 开关（默认 true）。
    #[serde(default)]
    web_seeds_enabled: bool,
    /// 允许 web seed 访问私有地址（默认 false）。
    #[serde(default)]
    web_seed_allow_private: bool,
    /// IP 过滤开关（默认 false）。
    #[serde(default)]
    ip_filter_enabled: bool,
    /// ipfilter.dat 路径（默认 None）。
    #[serde(default)]
    ip_filter_path: Option<PathBuf>,
    /// 代理配置（默认直连）。
    #[serde(default)]
    proxy: proxy::ProxyConfig,
    /// 端口映射模式（默认 disabled）。
    #[serde(default)]
    port_mapping: portmap::PortMappingMode,
    /// DHT 引导节点（默认空）。
    #[serde(default)]
    dht_bootstrap: Vec<SocketAddr>,
    /// 替代限速下载值（0 表示不限速）。
    #[serde(default)]
    alt_download_limit: u64,
    /// 替代限速上传值（0 表示不限速）。
    #[serde(default)]
    alt_upload_limit: u64,
    /// 替代限速开关（默认关闭）。
    #[serde(default)]
    alt_limits_enabled: bool,
    /// 带宽调度配置（默认禁用、无条目）。
    #[serde(default)]
    schedule: BandwidthSchedule,
    /// RSS 订阅配置（旧配置缺省为空）。
    #[serde(default)]
    rss_feeds: Vec<rss::RssFeedConfig>,
    /// RSS 自动下载规则（旧配置缺省为空）。
    #[serde(default)]
    rss_rules: Vec<rss::RssRule>,
    /// 是否允许 RSS/搜索访问私有/环回地址（默认拒绝）。
    #[serde(default)]
    rss_allow_private: bool,
    /// 搜索插件目录（缺省 None = 使用默认 `search/plugins`）。
    #[serde(default)]
    search_plugin_dir: Option<PathBuf>,
    /// 是否把日志写入文件（缺省 false）。
    #[serde(default)]
    log_to_file: bool,
    /// 最低日志级别（缺省 `info`）。
    #[serde(default)]
    log_level: LogLevel,
}

impl Default for StoredConfig {
    fn default() -> Self {
        Self::from_config(&SessionConfig::default())
    }
}

impl StoredConfig {
    fn from_config(config: &SessionConfig) -> Self {
        Self {
            listen_port: config.listen_port,
            download_limit: config.download_limit.unwrap_or(0),
            upload_limit: config.upload_limit.unwrap_or(0),
            max_active_downloads: config.max_active_downloads,
            max_active_seeds: config.max_active_seeds,
            max_connections: config.max_connections.clamp(1, 200),
            download_dir: config.download_dir.to_string_lossy().into_owned(),
            dht_enabled: config.dht_enabled,
            pex_enabled: config.pex_enabled,
            minimize_to_tray: config.minimize_to_tray,
            close_to_tray: config.close_to_tray,
            start_minimized: config.start_minimized,
            encryption_policy: config.encryption_policy,
            utp_enabled: config.utp_enabled,
            utp_only: config.utp_only,
            lsd_enabled: config.lsd_enabled,
            web_seeds_enabled: config.web_seeds_enabled,
            web_seed_allow_private: config.web_seed_allow_private,
            ip_filter_enabled: config.ip_filter_enabled,
            ip_filter_path: config.ip_filter_path.clone(),
            proxy: config.proxy.clone(),
            port_mapping: config.port_mapping,
            dht_bootstrap: config.dht_bootstrap.clone(),
            alt_download_limit: config.alt_download_limit.unwrap_or(0),
            alt_upload_limit: config.alt_upload_limit.unwrap_or(0),
            alt_limits_enabled: config.alt_limits_enabled,
            schedule: config.schedule.clone(),
            rss_feeds: config.rss_feeds.clone(),
            rss_rules: config.rss_rules.clone(),
            rss_allow_private: config.rss_allow_private,
            search_plugin_dir: config.search_plugin_dir.clone(),
            log_to_file: config.log_to_file,
            log_level: config.log_level,
        }
    }

    fn to_config(&self) -> SessionConfig {
        SessionConfig {
            listen_port: if self.listen_port == 0 {
                super::DEFAULT_LISTEN_PORT
            } else {
                self.listen_port
            },
            download_limit: (self.download_limit > 0).then_some(self.download_limit),
            upload_limit: (self.upload_limit > 0).then_some(self.upload_limit),
            max_active_downloads: self.max_active_downloads.clamp(1, 1024),
            max_active_seeds: self.max_active_seeds.clamp(1, 1024),
            max_connections: self.max_connections.clamp(1, 200),
            download_dir: if self.download_dir.is_empty() {
                PathBuf::new()
            } else {
                PathBuf::from(&self.download_dir)
            },
            dht_enabled: self.dht_enabled,
            pex_enabled: self.pex_enabled,
            minimize_to_tray: self.minimize_to_tray,
            close_to_tray: self.close_to_tray,
            start_minimized: self.start_minimized,
            encryption_policy: self.encryption_policy,
            utp_enabled: self.utp_enabled,
            utp_only: self.utp_only,
            lsd_enabled: self.lsd_enabled,
            web_seeds_enabled: self.web_seeds_enabled,
            web_seed_allow_private: self.web_seed_allow_private,
            ip_filter_enabled: self.ip_filter_enabled,
            ip_filter_path: self.ip_filter_path.clone(),
            proxy: self.proxy.clone(),
            port_mapping: self.port_mapping,
            dht_bootstrap: self.dht_bootstrap.clone(),
            alt_download_limit: (self.alt_download_limit > 0).then_some(self.alt_download_limit),
            alt_upload_limit: (self.alt_upload_limit > 0).then_some(self.alt_upload_limit),
            alt_limits_enabled: self.alt_limits_enabled,
            schedule: self.schedule.clone(),
            rss_feeds: self.rss_feeds.clone(),
            rss_rules: self.rss_rules.clone(),
            rss_allow_private: self.rss_allow_private,
            search_plugin_dir: self.search_plugin_dir.clone(),
            log_to_file: self.log_to_file,
            log_level: self.log_level,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResumeFile {
    pub path: String,
    pub length: u64,
    pub modified: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResumeData {
    pub version: u32,
    pub info_hash: String,
    pub save_path: PathBuf,
    pub owned_bitfield: String,
    #[serde(default)]
    pub files: Vec<ResumeFile>,
    /// 文件级优先级（`FilePriority::as_u8` 编码，0..=3）；空向量等价于旧数据全 Normal。
    #[serde(default)]
    pub file_priorities: Vec<u8>,
    /// 任务是否处于用户暂停状态（v2 新增；v1 缺省为 false）。
    #[serde(default)]
    pub paused: bool,
    /// 任务类别（v3 新增；v1/v2 缺省为 `None`）。
    #[serde(default)]
    pub category: Option<String>,
    /// 任务标签（v3 新增；升序去重；v1/v2 缺省为空）。
    #[serde(default)]
    pub tags: Vec<String>,
    /// 每任务累计统计（v4 新增；旧文件缺省为全零）。
    #[serde(default)]
    pub stats: stats::TaskStats,
}

/// 把按分片索引的布尔位图打包为 hex 字符串（MSB 优先）。
pub fn pack_bitfield(bits: &[bool]) -> String {
    let mut bytes = vec![0u8; bits.len().div_ceil(8)];
    for (index, &bit) in bits.iter().enumerate() {
        if bit {
            bytes[index / 8] |= 1 << (7 - (index % 8));
        }
    }
    hex::encode(bytes)
}

/// 从 hex 位图还原指定分片数的布尔位图。
pub fn unpack_bitfield(encoded: &str, piece_count: usize) -> Result<Vec<bool>, StoreError> {
    let bytes = hex::decode(encoded)
        .map_err(|_| StoreError::InvalidResume("owned bitfield is not valid hex".into()))?;
    let expected = piece_count.div_ceil(8);
    if bytes.len() != expected {
        return Err(StoreError::InvalidResume(format!(
            "owned bitfield length {} does not match piece count {piece_count}",
            bytes.len()
        )));
    }
    let mut bits = vec![false; piece_count];
    for (index, slot) in bits.iter_mut().enumerate() {
        *slot = (bytes[index / 8] >> (7 - (index % 8))) & 1 == 1;
    }
    Ok(bits)
}

/// 原子写入：先写同目录唯一临时文件（进程 id + 原子计数，避免并发写共享同一临时路径），
/// `sync_all` 落盘后再重命名覆盖目标。
///
/// 关键不变量（BF-STORE-01）：**rename 成功前绝不删除目标文件**。旧实现"重命名失败时
/// 先删目标再重试"在 `remove_file` 成功而第二次 rename 失败（崩溃、杀软占用、权限变化）
/// 时会永久丢失唯一一份旧数据。现在两次 rename 均失败时只清理临时文件并返回错误，目标
/// 旧文件保持原样。
fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), StoreError> {
    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "temp".to_owned());
    let temp_path = path.with_file_name(format!(
        ".{}.{}.{}.tmp",
        file_name,
        std::process::id(),
        TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));

    // 1) 写临时文件并 fsync，确保 rename 前数据已落盘（BF-STORE-01）。
    let mut file = fs::File::create(&temp_path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);

    // 2) 原子改名；首次失败时原样重试一次（吸收杀软扫描/瞬时共享占用），但绝不先删目标。
    if let Err(error) = commit_temp_file(&temp_path, path) {
        // commit 内部已尝试清理临时文件；此处兜底，避免 .tmp 残留。
        let _ = fs::remove_file(&temp_path);
        return Err(error);
    }
    Ok(())
}

/// 把已 fsync 的临时文件改名到目标路径；首次失败时原样重试一次。
///
/// 全程不删除目标：rename 失败意味着目标仍应保留旧内容，删除它会制造数据丢失窗口。
fn commit_temp_file(temp_path: &Path, target: &Path) -> Result<(), StoreError> {
    if fs::rename(temp_path, target).is_ok() {
        return Ok(());
    }
    match fs::rename(temp_path, target) {
        Ok(()) => Ok(()),
        Err(error) => {
            let _ = fs::remove_file(temp_path);
            Err(StoreError::Io(error))
        }
    }
}

/// `.magnet.json` 磁盘记录：MagnetLink 字段 + 会话层恢复所需的保存路径与暂停标志。
#[derive(Debug, Clone, Serialize, Deserialize)]
struct MagnetRecord {
    info_hash: String,
    #[serde(default)]
    display_name: Option<String>,
    #[serde(default)]
    trackers: Vec<String>,
    #[serde(default)]
    web_seeds: Vec<String>,
    #[serde(default)]
    save_path: Option<PathBuf>,
    #[serde(default)]
    paused: bool,
    /// 任务类别（旧记录缺省为 `None`）。
    #[serde(default)]
    category: Option<String>,
    /// 任务标签（升序去重；旧记录缺省为空）。
    #[serde(default)]
    tags: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct Persistence {
    dir: PathBuf,
}

impl Persistence {
    pub fn new(dir: impl AsRef<Path>) -> Result<Self, StoreError> {
        let dir = dir.as_ref().to_path_buf();
        fs::create_dir_all(dir.join("torrents"))?;
        Ok(Self { dir })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn config_path(&self) -> PathBuf {
        self.dir.join("config.toml")
    }

    pub fn torrent_path(&self, info_hash: &InfoHash) -> PathBuf {
        self.dir
            .join("torrents")
            .join(format!("{}.torrent", info_hash.to_hex()))
    }

    pub fn resume_path(&self, info_hash: &InfoHash) -> PathBuf {
        self.dir
            .join("torrents")
            .join(format!("{}.resume.json", info_hash.to_hex()))
    }

    pub fn magnet_path(&self, info_hash: &InfoHash) -> PathBuf {
        self.dir
            .join("torrents")
            .join(format!("{}.magnet.json", info_hash.to_hex()))
    }

    /// 全局类别列表文件路径（`categories.json`）。
    pub fn categories_path(&self) -> PathBuf {
        self.dir.join("categories.json")
    }

    /// 全局自动管理规则文件路径（`rules.json`）。
    pub fn rules_path(&self) -> PathBuf {
        self.dir.join("rules.json")
    }

    /// RSS 去重历史文件路径（`rss_history.json`，FIFO 上限 20_000 条）。
    pub fn rss_history_path(&self) -> PathBuf {
        self.dir.join("rss_history.json")
    }

    /// 容错加载 RSS 去重历史：文件缺失或损坏时返回空历史。
    pub fn load_rss_history(&self) -> rss::RssHistory {
        rss::RssHistory::load(&self.rss_history_path())
    }

    /// 原子保存 RSS 去重历史（`rss_history.json`）。
    pub fn save_rss_history(&self, history: &rss::RssHistory) -> Result<(), StoreError> {
        history
            .save(&self.rss_history_path())
            .map_err(StoreError::Io)
    }

    /// 原子保存全局类别列表（`categories.json`）。
    pub fn save_categories(&self, categories: &[String]) -> Result<(), StoreError> {
        let text = serde_json::to_string_pretty(categories)?;
        write_atomic(&self.categories_path(), text.as_bytes())?;
        Ok(())
    }

    /// 容错加载全局类别列表：文件缺失或内容损坏时返回空列表。
    pub fn load_categories(&self) -> Vec<String> {
        self.load_categories_with_errors().0
    }

    /// 容错加载全局类别列表并返回错误描述（缺失不视为错误）。
    ///
    /// 成功解析后按 [`meta::normalize_categories`] 校验并归一化（去重排序）；
    /// 校验失败视为损坏文件，返回空列表并在错误列表中说明。
    pub fn load_categories_with_errors(&self) -> (Vec<String>, Vec<String>) {
        let path = self.categories_path();
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return (Vec::new(), Vec::new())
            }
            Err(error) => {
                return (
                    Vec::new(),
                    vec![format!(
                        "failed to read categories {}: {error}",
                        path.display()
                    )],
                )
            }
        };
        match serde_json::from_str::<Vec<String>>(&text) {
            Ok(raw) => match meta::normalize_categories(&raw) {
                Ok(categories) => (categories, Vec::new()),
                Err(error) => (
                    Vec::new(),
                    vec![format!(
                        "invalid categories in {}: {error}",
                        path.display()
                    )],
                ),
            },
            Err(error) => (
                Vec::new(),
                vec![format!(
                    "failed to parse categories {}: {error}",
                    path.display()
                )],
            ),
        }
    }

    /// 原子保存自动管理规则列表（`rules.json`）。
    pub fn save_rules(&self, rules: &[meta::AutoRule]) -> Result<(), StoreError> {
        let text = serde_json::to_string_pretty(rules)?;
        write_atomic(&self.rules_path(), text.as_bytes())?;
        Ok(())
    }

    /// 容错加载自动管理规则：文件缺失或内容损坏时返回空列表。
    pub fn load_rules(&self) -> Vec<meta::AutoRule> {
        self.load_rules_with_errors().0
    }

    /// 容错加载自动管理规则并返回错误描述（缺失不视为错误）。
    ///
    /// 解析成功后逐条校验：非法规则或重复 id 被跳过并记入错误列表，
    /// 有效规则按 `id` 升序返回。
    pub fn load_rules_with_errors(&self) -> (Vec<meta::AutoRule>, Vec<String>) {
        let path = self.rules_path();
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return (Vec::new(), Vec::new())
            }
            Err(error) => {
                return (
                    Vec::new(),
                    vec![format!("failed to read rules {}: {error}", path.display())],
                )
            }
        };
        let raw = match serde_json::from_str::<Vec<meta::AutoRule>>(&text) {
            Ok(rules) => rules,
            Err(error) => {
                return (
                    Vec::new(),
                    vec![format!(
                        "failed to parse rules {}: {error}",
                        path.display()
                    )],
                )
            }
        };
        let mut errors = Vec::new();
        let mut rules: Vec<meta::AutoRule> = Vec::with_capacity(raw.len());
        let mut seen_ids = std::collections::BTreeSet::new();
        for (index, rule) in raw.into_iter().enumerate() {
            if let Err(error) = rule.validate() {
                errors.push(format!(
                    "invalid rule #{index} in {}: {error}",
                    path.display()
                ));
                continue;
            }
            if !seen_ids.insert(rule.id) {
                errors.push(format!(
                    "duplicate rule id {} in {}",
                    rule.id,
                    path.display()
                ));
                continue;
            }
            rules.push(rule);
        }
        rules.sort_by_key(|rule| rule.id);
        (rules, errors)
    }

    /// 全局累计统计文件路径（`stats.json`）。
    pub fn stats_path(&self) -> PathBuf {
        self.dir.join("stats.json")
    }

    /// 原子保存全局累计统计（`stats.json`，格式化 JSON）。
    pub fn save_stats(&self, global: &stats::GlobalStats) -> Result<(), StoreError> {
        let text = serde_json::to_string_pretty(global)?;
        write_atomic(&self.stats_path(), text.as_bytes())?;
        Ok(())
    }

    /// 加载全局累计统计：文件缺失返回 `None`，内容损坏返回 [`StoreError::Json`]。
    pub fn load_stats(&self) -> Result<Option<stats::GlobalStats>, StoreError> {
        let path = self.stats_path();
        if !path.exists() {
            return Ok(None);
        }
        let text = fs::read_to_string(path)?;
        let global: stats::GlobalStats = serde_json::from_str(&text)?;
        Ok(Some(global))
    }

    /// 容错加载全局累计统计：缺失时返回默认统计且无错误；损坏时备份坏文件、
    /// 记录描述性错误并返回默认统计（不向调用方传播错误）。
    pub fn load_stats_with_errors(&self) -> (stats::GlobalStats, Vec<String>) {
        let path = self.stats_path();
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return (stats::GlobalStats::default(), Vec::new())
            }
            Err(error) => {
                return (
                    stats::GlobalStats::default(),
                    vec![format!("failed to read stats {}: {error}", path.display())],
                )
            }
        };
        match serde_json::from_str::<stats::GlobalStats>(&text) {
            Ok(global) => (global, Vec::new()),
            Err(error) => {
                let backup = self.backup_corrupt_stats();
                let detail = match backup {
                    Some(path) => format!(
                        "failed to parse stats (backed up to {}): {error}",
                        path.display()
                    ),
                    None => format!("failed to parse stats {}: {error}", self.stats_path().display()),
                };
                (stats::GlobalStats::default(), vec![detail])
            }
        }
    }

    /// 把损坏的 `stats.json` 备份为 `stats.json.corrupt-<unix_ts>`，返回备份路径。
    /// 原文件不存在或备份失败时返回 `None`（调用方仍回退默认统计并记录 load_error）。
    pub fn backup_corrupt_stats(&self) -> Option<PathBuf> {
        let source = self.stats_path();
        if !source.exists() {
            return None;
        }
        self.backup_to_timestamped(&source, "stats.json.corrupt")
    }

    pub fn load_config(&self) -> Result<Option<SessionConfig>, StoreError> {
        let path = self.config_path();
        if !path.exists() {
            return Ok(None);
        }
        let text = fs::read_to_string(path)?;
        let stored: StoredConfig = toml::from_str(&text)?;
        Ok(Some(stored.to_config()))
    }

    pub fn save_config(&self, config: &SessionConfig) -> Result<(), StoreError> {
        let stored = StoredConfig::from_config(config);
        let text = toml::to_string(&stored)?;
        write_atomic(&self.config_path(), text.as_bytes())?;
        Ok(())
    }

    pub fn save_torrent(&self, meta: &TorrentMeta) -> Result<(), StoreError> {
        let path = self.torrent_path(&meta.info_hash);
        // 已存在且字节完全一致时无需重写，避免只读目录/文件上打开会话时的不必要失败。
        if let Ok(existing) = fs::read(&path) {
            if existing == meta.raw_bytes {
                return Ok(());
            }
        }
        write_atomic(&path, &meta.raw_bytes)?;
        Ok(())
    }

    pub fn load_torrents(&self) -> Result<Vec<TorrentMeta>, StoreError> {
        let torrents_dir = self.dir.join("torrents");
        let mut paths: Vec<PathBuf> = fs::read_dir(&torrents_dir)?
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .filter(|path| path.extension().is_some_and(|ext| ext == "torrent"))
            .collect();
        paths.sort();
        let mut torrents = Vec::with_capacity(paths.len());
        for path in paths {
            let bytes = fs::read(&path)?;
            torrents.push(TorrentMeta::from_bytes(&bytes)?);
        }
        Ok(torrents)
    }

    /// 容错加载：按路径排序读取 `torrents/` 下的 `.torrent`，跳过无法读取或解析的文件，
    /// 并将描述性错误随同成功解析的元数据一起返回。
    pub fn load_torrents_with_errors(&self) -> (Vec<TorrentMeta>, Vec<String>) {
        let torrents_dir = self.dir.join("torrents");
        let read_dir = match fs::read_dir(&torrents_dir) {
            Ok(read_dir) => read_dir,
            Err(err) => {
                return (
                    Vec::new(),
                    vec![format!(
                        "failed to read torrents directory {}: {err}",
                        torrents_dir.display()
                    )],
                );
            }
        };
        let mut paths: Vec<PathBuf> = read_dir
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .filter(|path| path.extension().is_some_and(|ext| ext == "torrent"))
            .collect();
        paths.sort();
        let mut torrents = Vec::with_capacity(paths.len());
        let mut errors = Vec::new();
        for path in paths {
            let parsed = match fs::read(&path) {
                Ok(bytes) => TorrentMeta::from_bytes(&bytes)
                    .map_err(|err| format!("failed to parse torrent {}: {err}", path.display())),
                Err(err) => Err(format!("failed to read torrent {}: {err}", path.display())),
            };
            match parsed {
                Ok(meta) => torrents.push(meta),
                Err(message) => errors.push(message),
            }
        }
        (torrents, errors)
    }

    /// 删除该任务的 .torrent、.resume.json 与 .magnet.json；缺失文件忽略。
    pub fn remove_torrent(&self, info_hash: &InfoHash) -> Result<(), StoreError> {
        let mut first_error: Option<std::io::Error> = None;
        for path in [
            self.torrent_path(info_hash),
            self.resume_path(info_hash),
            self.magnet_path(info_hash),
        ] {
            match fs::remove_file(&path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    if first_error.is_none() {
                        first_error = Some(error);
                    }
                }
            }
        }
        match first_error {
            Some(error) => Err(StoreError::Io(error)),
            None => Ok(()),
        }
    }

    /// 保存磁力任务记录（不含暂停/保存路径元信息；默认暂停 false、保存路径未指定）。
    ///
    /// 文件位置：`torrents/<infohash>.magnet.json`；原子写入。
    pub fn save_magnet(&self, magnet: &MagnetLink) -> Result<(), StoreError> {
        self.write_magnet_record(magnet, None, false, None, &[])
    }

    /// 保存磁力任务记录并携带会话层状态（保存路径与暂停标志），供 `Session::open` 恢复。
    pub fn save_magnet_state(
        &self,
        magnet: &MagnetLink,
        save_path: &Path,
        paused: bool,
    ) -> Result<(), StoreError> {
        self.write_magnet_record(magnet, Some(save_path.to_path_buf()), paused, None, &[])
    }

    /// 保存磁力任务记录并携带保存路径、暂停标志、类别与标签，供 `Session::open` 恢复。
    pub fn save_magnet_state_with_meta(
        &self,
        magnet: &MagnetLink,
        save_path: &Path,
        paused: bool,
        category: Option<&str>,
        tags: &[String],
    ) -> Result<(), StoreError> {
        self.write_magnet_record(
            magnet,
            Some(save_path.to_path_buf()),
            paused,
            category.map(str::to_owned),
            tags,
        )
    }

    fn write_magnet_record(
        &self,
        magnet: &MagnetLink,
        save_path: Option<PathBuf>,
        paused: bool,
        category: Option<String>,
        tags: &[String],
    ) -> Result<(), StoreError> {
        let record = MagnetRecord {
            info_hash: magnet.info_hash.to_hex(),
            display_name: magnet.display_name.clone(),
            trackers: magnet.trackers.clone(),
            web_seeds: magnet.web_seeds.clone(),
            save_path,
            paused,
            category,
            tags: tags.to_vec(),
        };
        let text = serde_json::to_string_pretty(&record)?;
        write_atomic(&self.magnet_path(&magnet.info_hash), text.as_bytes())?;
        Ok(())
    }

    /// 读取 `torrents/` 下全部合法 `.magnet.json`（按文件名排序）；损坏记录跳过。
    pub fn load_magnets(&self) -> Vec<MagnetLink> {
        self.load_magnets_with_errors()
            .0
            .into_iter()
            .map(|(magnet, _, _)| magnet)
            .collect()
    }

    /// 容错加载磁力记录：返回 `(magnet, 保存路径, 暂停标志)` 列表与读取/解析错误。
    pub fn load_magnets_with_errors(
        &self,
    ) -> (Vec<(MagnetLink, Option<PathBuf>, bool)>, Vec<String>) {
        let (magnets, errors) = self.load_magnets_with_metadata();
        let states = magnets
            .into_iter()
            .map(|(magnet, save_path, paused, _, _)| (magnet, save_path, paused))
            .collect();
        (states, errors)
    }

    /// 容错加载磁力记录：返回 `(magnet, 保存路径, 暂停标志, 类别, 标签)` 列表与错误。
    pub fn load_magnets_with_metadata(
        &self,
    ) -> (
        Vec<(
            MagnetLink,
            Option<PathBuf>,
            bool,
            Option<String>,
            Vec<String>,
        )>,
        Vec<String>,
    ) {
        let torrents_dir = self.dir.join("torrents");
        let read_dir = match fs::read_dir(&torrents_dir) {
            Ok(read_dir) => read_dir,
            Err(err) => {
                return (
                    Vec::new(),
                    vec![format!(
                        "failed to read torrents directory {}: {err}",
                        torrents_dir.display()
                    )],
                );
            }
        };
        let mut paths: Vec<PathBuf> = read_dir
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .filter(|path| {
                path.file_name()
                    .is_some_and(|name| name.to_string_lossy().ends_with(".magnet.json"))
            })
            .collect();
        paths.sort();
        let mut magnets = Vec::with_capacity(paths.len());
        let mut errors = Vec::new();
        for path in paths {
            let expected_hex = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .and_then(|name| name.strip_suffix(".magnet.json").map(str::to_owned));
            let parsed = match fs::read_to_string(&path) {
                Ok(text) => serde_json::from_str::<MagnetRecord>(&text)
                    .map_err(|err| format!("failed to parse magnet {}: {err}", path.display())),
                Err(err) => Err(format!("failed to read magnet {}: {err}", path.display())),
            };
            let record = match parsed {
                Ok(record) => record,
                Err(message) => {
                    errors.push(message);
                    continue;
                }
            };
            let Some(info_hash) = InfoHash::from_hex(&record.info_hash) else {
                errors.push(format!("invalid magnet info hash in {}", path.display()));
                continue;
            };
            if expected_hex.as_deref() != Some(info_hash.to_hex().as_str()) {
                errors.push(format!(
                    "magnet info hash does not match file name {}",
                    path.display()
                ));
                continue;
            }
            magnets.push((
                MagnetLink {
                    info_hash,
                    display_name: record.display_name,
                    trackers: record.trackers,
                    web_seeds: record.web_seeds,
                },
                record.save_path,
                record.paused,
                record.category,
                record.tags,
            ));
        }
        (magnets, errors)
    }

    /// 删除磁力任务记录；缺失文件忽略。
    pub fn remove_magnet(&self, info_hash: &InfoHash) -> Result<(), StoreError> {
        match fs::remove_file(self.magnet_path(info_hash)) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(StoreError::Io(error)),
        }
    }

    pub fn save_resume(&self, resume: &ResumeData) -> Result<(), StoreError> {
        let info_hash = InfoHash::from_hex(&resume.info_hash)
            .ok_or_else(|| StoreError::InvalidResume("invalid info hash".into()))?;
        let normalized = ResumeData {
            info_hash: info_hash.to_hex(),
            ..resume.clone()
        };
        let text = serde_json::to_string_pretty(&normalized)?;
        write_atomic(&self.resume_path(&info_hash), text.as_bytes())?;
        Ok(())
    }

    pub fn load_resume(&self, info_hash: &InfoHash) -> Result<Option<ResumeData>, StoreError> {
        let path = self.resume_path(info_hash);
        if !path.exists() {
            return Ok(None);
        }
        let text = fs::read_to_string(path)?;
        let resume: ResumeData = serde_json::from_str(&text)?;
        // 兼容 v1（无 paused/category/tags）、v2（无 category/tags）与当前 v3。
        if !(1..=RESUME_VERSION).contains(&resume.version) {
            return Err(StoreError::InvalidResume(format!(
                "unsupported resume version {}",
                resume.version
            )));
        }
        if InfoHash::from_hex(&resume.info_hash) != Some(*info_hash) {
            return Err(StoreError::InvalidResume("info hash mismatch".into()));
        }
        if resume.file_priorities.iter().any(|&value| value > 3) {
            return Err(StoreError::InvalidResume("invalid file priority".into()));
        }
        Ok(Some(resume))
    }

    /// 把损坏的 `config.toml` 备份为 `config.toml.corrupt-<unix_ts>`，返回备份路径。
    /// 原文件不存在或备份失败时返回 `None`（调用方仍回退默认配置并记录 load_error）。
    ///
    /// BF-STORE-02：损坏/类型不匹配的配置不再让整个 `Session::open` 失败；备份保留
    /// 现场供排查，随后由调用方写入默认配置。
    pub fn backup_corrupt_config(&self) -> Option<PathBuf> {
        let source = self.config_path();
        if !source.exists() {
            return None;
        }
        self.backup_to_timestamped(&source, "config.toml.corrupt")
    }

    /// 把损坏的 resume 文件备份为 `{info_hash}.resume.json.corrupt-<unix_ts>`。
    ///
    /// BF-STORE-03：位图长度/hex 损坏时备份坏文件，避免静默重置为全 false 后覆盖现场。
    pub fn backup_corrupt_resume(&self, info_hash: &InfoHash) -> Option<PathBuf> {
        let source = self.resume_path(info_hash);
        if !source.exists() {
            return None;
        }
        let prefix = format!("{}.resume.json.corrupt", info_hash.to_hex());
        self.backup_to_timestamped(&source, &prefix)
    }

    /// 把 `source` 重命名为同目录下 `<prefix>-<unix_ts>[.<n>]`；rename 失败时退回复制
    /// 后删除原文件。任何失败都返回 `None`，且绝不向调用方传播错误（备份是 best-effort）。
    fn backup_to_timestamped(&self, source: &Path, prefix: &str) -> Option<PathBuf> {
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()?
            .as_secs();
        // 备份放在源文件所在目录（config 在 data_dir/，resume 在 data_dir/torrents/），
        // 而不是统一放到 Persistence 根目录，避免 resume 备份与源文件分处两地。
        let backup_dir = source.parent().unwrap_or(self.dir.as_path());
        let mut backup = backup_dir.join(format!("{prefix}-{timestamp}"));
        let mut suffix = 1u32;
        while backup.exists() {
            backup = backup_dir.join(format!("{prefix}-{timestamp}-{suffix}"));
            suffix += 1;
        }
        match fs::rename(source, &backup) {
            Ok(()) => Some(backup),
            Err(_) => match fs::copy(source, &backup) {
                Ok(_) => {
                    let _ = fs::remove_file(source);
                    Some(backup)
                }
                Err(_) => None,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;
    use crate::bencode::{Value, encode};
    use crate::metainfo::{InfoHash, MagnetLink, TorrentMeta};
    use crate::picker::FilePriority;
    use crate::session::{DEFAULT_MAX_CONNECTIONS, SessionConfig};

    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "rust_torrent_store_test_{}_{}",
                std::process::id(),
                NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&path).unwrap();
            Self { path }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    fn sha1_of(data: &[u8]) -> [u8; 20] {
        use sha1::{Digest, Sha1};

        let digest = Sha1::digest(data);
        let mut out = [0u8; 20];
        out.copy_from_slice(digest.as_slice());
        out
    }

    fn sample_torrent_raw() -> Vec<u8> {
        let data = b"hello world";
        let mut info = BTreeMap::new();
        info.insert(b"length".to_vec(), Value::Int(data.len() as i64));
        info.insert(b"name".to_vec(), Value::Bytes(b"sample.bin".to_vec()));
        info.insert(b"piece length".to_vec(), Value::Int(16));
        info.insert(b"pieces".to_vec(), Value::Bytes(sha1_of(data).to_vec()));
        let mut root = BTreeMap::new();
        root.insert(
            b"announce".to_vec(),
            Value::Bytes(b"udp://tracker.example:80".to_vec()),
        );
        root.insert(b"info".to_vec(), Value::Dict(info));
        encode(&Value::Dict(root))
    }

    #[test]
    fn config_roundtrip() {
        let dir = TempDir::new();
        let store = Persistence::new(&dir.path).unwrap();
        assert!(store.load_config().unwrap().is_none());
        let config = SessionConfig {
            listen_port: 7000,
            download_limit: Some(32_768),
            upload_limit: None,
            max_active_downloads: 2,
            max_active_seeds: 4,
            ..SessionConfig::default()
        };
        store.save_config(&config).unwrap();
        assert_eq!(store.load_config().unwrap(), Some(config));
    }

    #[test]
    fn torrent_roundtrip_preserves_info_hash_and_raw_bytes() {
        let dir = TempDir::new();
        let store = Persistence::new(&dir.path).unwrap();
        let raw = sample_torrent_raw();
        let meta = TorrentMeta::from_bytes(&raw).unwrap();
        store.save_torrent(&meta).unwrap();
        let loaded = store.load_torrents().unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].info_hash, meta.info_hash);
        assert_eq!(loaded[0].raw_bytes, raw);
    }

    #[test]
    fn bitfield_pack_unpack_roundtrip_and_validation() {
        let bits = vec![true, false, true, true, false, false, false, false, true];
        let packed = pack_bitfield(&bits);
        assert_eq!(packed, "b080");
        assert_eq!(unpack_bitfield(&packed, bits.len()).unwrap(), bits);
        assert!(matches!(
            unpack_bitfield("zz", 1),
            Err(StoreError::InvalidResume(_))
        ));
        assert!(matches!(
            unpack_bitfield("", 9),
            Err(StoreError::InvalidResume(_))
        ));
    }

    #[test]
    fn resume_roundtrip_and_version_check() {
        let dir = TempDir::new();
        let store = Persistence::new(&dir.path).unwrap();
        let raw = sample_torrent_raw();
        let meta = TorrentMeta::from_bytes(&raw).unwrap();
        let resume = ResumeData {
            version: RESUME_VERSION,
            info_hash: meta.info_hash.to_hex(),
            save_path: PathBuf::from("C:/downloads"),
            owned_bitfield: pack_bitfield(&[true]),
            files: vec![ResumeFile {
                path: "sample.bin".into(),
                length: 11,
                modified: Some(1_700_000_000),
            }],
            file_priorities: Vec::new(),
            paused: false,
            category: None,
            tags: Vec::new(),
            stats: stats::TaskStats::default(),
        };
        store.save_resume(&resume).unwrap();
        assert_eq!(
            store.load_resume(&meta.info_hash).unwrap(),
            Some(resume.clone())
        );
        assert!(store
            .load_resume(&InfoHash([0xFF; 20]))
            .unwrap()
            .is_none());

        let mut bad = resume;
        bad.version = 99;
        store.save_resume(&bad).unwrap();
        assert!(matches!(
            store.load_resume(&meta.info_hash),
            Err(StoreError::InvalidResume(_))
        ));
    }

    #[test]
    fn resume_uppercase_info_hash_is_normalized_and_loadable() {
        let dir = TempDir::new();
        let store = Persistence::new(&dir.path).unwrap();
        let raw = sample_torrent_raw();
        let meta = TorrentMeta::from_bytes(&raw).unwrap();
        let lowercase = meta.info_hash.to_hex();
        let uppercase = lowercase.to_uppercase();
        let resume = ResumeData {
            version: RESUME_VERSION,
            info_hash: uppercase.clone(),
            save_path: PathBuf::from("C:/downloads"),
            owned_bitfield: pack_bitfield(&[true]),
            files: vec![],
            file_priorities: Vec::new(),
            paused: false,
            category: None,
            tags: Vec::new(),
            stats: stats::TaskStats::default(),
        };
        store.save_resume(&resume).unwrap();
        let path = store.resume_path(&meta.info_hash);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains(&lowercase));
        assert!(!text.contains(&uppercase));
        let mut temp_name = path.as_os_str().to_os_string();
        temp_name.push(".tmp");
        assert!(!PathBuf::from(temp_name).exists());

        let loaded = store.load_resume(&meta.info_hash).unwrap().unwrap();
        assert_eq!(loaded.info_hash, lowercase);
        assert_eq!(loaded.version, RESUME_VERSION);
    }

    #[test]
    fn bitfield_rejects_overlong_and_accepts_exact_length() {
        assert!(matches!(
            unpack_bitfield("000000", 9),
            Err(StoreError::InvalidResume(_))
        ));
        assert!(matches!(
            unpack_bitfield("00", 0),
            Err(StoreError::InvalidResume(_))
        ));
        assert_eq!(unpack_bitfield("0000", 9).unwrap(), vec![false; 9]);
        assert_eq!(unpack_bitfield("", 0).unwrap(), Vec::<bool>::new());
    }

    #[test]
    fn resume_rejects_mismatched_or_invalid_info_hash_on_disk() {
        let dir = TempDir::new();
        let store = Persistence::new(&dir.path).unwrap();
        let raw = sample_torrent_raw();
        let meta = TorrentMeta::from_bytes(&raw).unwrap();
        let foreign = ResumeData {
            version: RESUME_VERSION,
            info_hash: InfoHash([0x11; 20]).to_hex(),
            save_path: PathBuf::from("C:/downloads"),
            owned_bitfield: pack_bitfield(&[true]),
            files: vec![],
            file_priorities: Vec::new(),
            paused: false,
            category: None,
            tags: Vec::new(),
            stats: stats::TaskStats::default(),
        };
        let text = serde_json::to_string_pretty(&foreign).unwrap();
        std::fs::write(store.resume_path(&meta.info_hash), text).unwrap();
        assert!(matches!(
            store.load_resume(&meta.info_hash),
            Err(StoreError::InvalidResume(_))
        ));

        let mut invalid = foreign;
        invalid.info_hash = "zz".into();
        let text = serde_json::to_string_pretty(&invalid).unwrap();
        std::fs::write(store.resume_path(&meta.info_hash), text).unwrap();
        assert!(matches!(
            store.load_resume(&meta.info_hash),
            Err(StoreError::InvalidResume(_))
        ));
    }

    #[test]
    fn malformed_config_and_resume_return_errors() {
        let dir = TempDir::new();
        let store = Persistence::new(&dir.path).unwrap();
        std::fs::write(store.config_path(), "not = [toml").unwrap();
        assert!(matches!(
            store.load_config(),
            Err(StoreError::TomlDecode(_))
        ));

        let hash = InfoHash([0x22; 20]);
        std::fs::write(store.resume_path(&hash), "{bad").unwrap();
        assert!(matches!(store.load_resume(&hash), Err(StoreError::Json(_))));
    }

    #[test]
    fn config_clamps_active_limits_to_safe_range() {
        let dir = TempDir::new();
        let store = Persistence::new(&dir.path).unwrap();
        std::fs::write(
            store.config_path(),
            "max_active_downloads = 999999\nmax_active_seeds = 0\n",
        )
        .unwrap();
        let loaded = store.load_config().unwrap().unwrap();
        assert_eq!(loaded.max_active_downloads, 1024);
        assert_eq!(loaded.max_active_seeds, 1);
        std::fs::write(
            store.config_path(),
            "max_active_downloads = 50000\nmax_active_seeds = 100000\n",
        )
        .unwrap();
        let loaded = store.load_config().unwrap().unwrap();
        assert_eq!(loaded.max_active_downloads, 1024);
        assert_eq!(loaded.max_active_seeds, 1024);
    }

    #[test]
    fn save_torrent_skips_identical_content() {
        let dir = TempDir::new();
        let store = Persistence::new(&dir.path).unwrap();
        let raw = sample_torrent_raw();
        let meta = TorrentMeta::from_bytes(&raw).unwrap();
        store.save_torrent(&meta).unwrap();
        let path = store.torrent_path(&meta.info_hash);
        let mut permissions = std::fs::metadata(&path).unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&path, permissions).unwrap();
        // 内容一致时应跳过重写，因此即便目标只读也能成功。
        store.save_torrent(&meta).unwrap();
        let mut permissions = std::fs::metadata(&path).unwrap().permissions();
        permissions.set_readonly(false);
        std::fs::set_permissions(&path, permissions).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), raw);
    }

    #[test]
    fn config_zero_listen_port_clamps_and_atomic_writes_leave_no_temp_files() {
        let dir = TempDir::new();
        let store = Persistence::new(&dir.path).unwrap();
        std::fs::write(store.config_path(), "listen_port = 0\n").unwrap();
        let loaded = store.load_config().unwrap().unwrap();
        assert_eq!(loaded.listen_port, crate::session::DEFAULT_LISTEN_PORT);

        let raw = sample_torrent_raw();
        let meta = TorrentMeta::from_bytes(&raw).unwrap();
        store.save_config(&loaded).unwrap();
        store.save_torrent(&meta).unwrap();
        store
            .save_resume(&ResumeData {
                version: RESUME_VERSION,
                info_hash: meta.info_hash.to_hex(),
                save_path: PathBuf::from("C:/downloads"),
                owned_bitfield: pack_bitfield(&[true]),
                files: vec![],
                file_priorities: Vec::new(),
                paused: false,
                category: None,
                tags: Vec::new(),
                stats: stats::TaskStats::default(),
            })
            .unwrap();
        let mut root_entries = std::fs::read_dir(store.dir()).unwrap();
        assert!(root_entries.all(|entry| {
            !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .ends_with(".tmp")
        }));
        let mut torrent_entries = std::fs::read_dir(store.dir().join("torrents")).unwrap();
        assert!(torrent_entries.all(|entry| {
            !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .ends_with(".tmp")
        }));
    }

    #[test]
    fn file_priorities_roundtrip_and_invalid_rejected() {
        let dir = TempDir::new();
        let store = Persistence::new(&dir.path).unwrap();
        let raw = sample_torrent_raw();
        let meta = TorrentMeta::from_bytes(&raw).unwrap();
        let resume = ResumeData {
            version: RESUME_VERSION,
            info_hash: meta.info_hash.to_hex(),
            save_path: PathBuf::from("C:/downloads"),
            owned_bitfield: pack_bitfield(&[true]),
            files: vec![],
            file_priorities: vec![
                FilePriority::Skip.as_u8(),
                FilePriority::Normal.as_u8(),
                FilePriority::High.as_u8(),
            ],
            paused: false,
            category: None,
            tags: Vec::new(),
            stats: stats::TaskStats::default(),
        };
        store.save_resume(&resume).unwrap();
        let loaded = store.load_resume(&meta.info_hash).unwrap().unwrap();
        assert_eq!(loaded.file_priorities, vec![0, 2, 3]);
        assert_eq!(loaded, resume);

        // 超过 3 的优先级值必须作为非法 resume 拒绝。
        let mut invalid = serde_json::to_value(&resume).unwrap();
        invalid["file_priorities"] = serde_json::json!([9]);
        std::fs::write(
            store.resume_path(&meta.info_hash),
            serde_json::to_string(&invalid).unwrap(),
        )
        .unwrap();
        match store.load_resume(&meta.info_hash) {
            Err(StoreError::InvalidResume(message)) => {
                assert_eq!(message, "invalid file priority")
            }
            other => panic!("expected InvalidResume, got {other:?}"),
        }

        // 旧格式（缺少 file_priorities 字段）读回空向量。
        let mut legacy = serde_json::to_value(&resume).unwrap();
        legacy.as_object_mut().unwrap().remove("file_priorities");
        std::fs::write(
            store.resume_path(&meta.info_hash),
            serde_json::to_string(&legacy).unwrap(),
        )
        .unwrap();
        let loaded = store.load_resume(&meta.info_hash).unwrap().unwrap();
        assert!(loaded.file_priorities.is_empty());
        assert_eq!(loaded.version, RESUME_VERSION);
    }

    #[test]
    fn config_roundtrip_preserves_new_settings_and_old_file_defaults() {
        let dir = TempDir::new();
        let store = Persistence::new(&dir.path).unwrap();
        let config = SessionConfig {
            listen_port: 7000,
            download_limit: Some(32_768),
            upload_limit: Some(1024),
            max_active_downloads: 2,
            max_active_seeds: 4,
            max_connections: 120,
            download_dir: PathBuf::from("D:/downloads/torrents"),
            dht_enabled: false,
            pex_enabled: false,
            minimize_to_tray: false,
            close_to_tray: true,
            start_minimized: true,
            ..SessionConfig::default()
        };
        store.save_config(&config).unwrap();
        assert_eq!(store.load_config().unwrap(), Some(config));

        // 仅含旧 5 字段的 config.toml：新字段取默认值。
        std::fs::write(
            store.config_path(),
            "listen_port = 7777\ndownload_limit = 4096\nupload_limit = 0\nmax_active_downloads = 5\nmax_active_seeds = 6\n",
        )
        .unwrap();
        let loaded = store.load_config().unwrap().unwrap();
        assert_eq!(loaded.listen_port, 7777);
        assert_eq!(loaded.download_limit, Some(4096));
        assert_eq!(loaded.upload_limit, None);
        assert_eq!(loaded.max_active_downloads, 5);
        assert_eq!(loaded.max_active_seeds, 6);
        assert_eq!(loaded.max_connections, DEFAULT_MAX_CONNECTIONS);
        assert_eq!(loaded.max_connections, 50);
        assert!(loaded.dht_enabled);
        assert!(loaded.pex_enabled);
        assert!(loaded.minimize_to_tray);
        assert!(!loaded.close_to_tray);
        assert!(!loaded.start_minimized);
        assert_eq!(loaded.download_dir, PathBuf::new());
    }

    #[test]
    fn remove_torrent_deletes_torrent_and_resume_files() {
        let dir = TempDir::new();
        let store = Persistence::new(&dir.path).unwrap();
        let raw = sample_torrent_raw();
        let meta = TorrentMeta::from_bytes(&raw).unwrap();
        store.save_torrent(&meta).unwrap();
        store
            .save_resume(&ResumeData {
                version: RESUME_VERSION,
                info_hash: meta.info_hash.to_hex(),
                save_path: PathBuf::from("C:/downloads"),
                owned_bitfield: pack_bitfield(&[true]),
                files: vec![],
                file_priorities: Vec::new(),
                paused: false,
                category: None,
                tags: Vec::new(),
                stats: stats::TaskStats::default(),
            })
            .unwrap();
        let torrent_path = store.torrent_path(&meta.info_hash);
        let resume_path = store.resume_path(&meta.info_hash);
        assert!(torrent_path.exists());
        assert!(resume_path.exists());
        store.remove_torrent(&meta.info_hash).unwrap();
        assert!(!torrent_path.exists());
        assert!(!resume_path.exists());
        // 缺失文件被忽略：重复删除保持成功。
        store.remove_torrent(&meta.info_hash).unwrap();
    }

    #[test]
    fn magnet_records_roundtrip_state_and_remove() {
        let dir = TempDir::new();
        let store = Persistence::new(&dir.path).unwrap();
        let magnet = MagnetLink {
            info_hash: InfoHash([0xAB; 20]),
            display_name: Some("sample".to_owned()),
            trackers: vec!["http://127.0.0.1:1/announce".to_owned()],
            web_seeds: vec!["http://127.0.0.1:1/data".to_owned()],
        };
        store.save_magnet(&magnet).unwrap();
        let path = store.magnet_path(&magnet.info_hash);
        assert!(path.exists());
        assert_eq!(store.load_magnets(), vec![magnet.clone()]);
        let (states, errors) = store.load_magnets_with_errors();
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(states, vec![(magnet.clone(), None, false)]);

        let save_path = dir.path.join("downloads");
        store
            .save_magnet_state(&magnet, &save_path, true)
            .unwrap();
        let (states, errors) = store.load_magnets_with_errors();
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(states, vec![(magnet.clone(), Some(save_path), true)]);

        store.remove_magnet(&magnet.info_hash).unwrap();
        assert!(!path.exists());
        assert!(store.load_magnets().is_empty());
        store.remove_magnet(&magnet.info_hash).unwrap();
    }

    #[test]
    fn remove_torrent_also_removes_magnet_file() {
        let dir = TempDir::new();
        let store = Persistence::new(&dir.path).unwrap();
        let magnet = MagnetLink {
            info_hash: InfoHash([0xCD; 20]),
            display_name: None,
            trackers: Vec::new(),
            web_seeds: Vec::new(),
        };
        store.save_magnet(&magnet).unwrap();
        let path = store.magnet_path(&magnet.info_hash);
        assert!(path.exists());
        store.remove_torrent(&magnet.info_hash).unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn resume_v1_without_paused_field_defaults_to_not_paused() {
        let dir = TempDir::new();
        let store = Persistence::new(&dir.path).unwrap();
        let raw = sample_torrent_raw();
        let meta = TorrentMeta::from_bytes(&raw).unwrap();
        let text = serde_json::json!({
            "version": 1,
            "info_hash": meta.info_hash.to_hex(),
            "save_path": "C:/downloads",
            "owned_bitfield": pack_bitfield(&[true]),
            "files": [],
            "file_priorities": [],
        });
        std::fs::write(
            store.resume_path(&meta.info_hash),
            serde_json::to_string(&text).unwrap(),
        )
        .unwrap();
        let loaded = store.load_resume(&meta.info_hash).unwrap().unwrap();
        assert_eq!(loaded.version, 1);
        assert!(!loaded.paused);
        assert_eq!(loaded.owned_bitfield, pack_bitfield(&[true]));
    }

    /// BF-STORE-01：rename 失败时绝不能先删目标，旧文件内容必须原样保留。
    #[test]
    fn write_atomic_keeps_old_file_when_second_rename_fails() {
        let dir = TempDir::new();
        let target = dir.path.join("config.toml");
        std::fs::write(&target, b"old-content").unwrap();

        // Windows：以不共享删除的方式独占打开目标文件，使 rename 覆盖它必然失败
        // （ERROR_SHARING_VIOLATION），两次 rename 都失败。
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            let _lock = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .share_mode(0)
                .open(&target)
                .unwrap();
            let result = write_atomic(&target, b"new-content");
            assert!(result.is_err(), "rename over locked file must fail");
            // 先释放独占锁，否则本进程也无法 read 该文件（Windows 共享冲突）。
            drop(_lock);
            // 关键不变量：目标旧文件仍在且内容未被破坏/删除。
            assert_eq!(std::fs::read(&target).unwrap(), b"old-content");
            // 失败后不得残留临时文件。
            let leftovers: Vec<_> = std::fs::read_dir(&dir.path)
                .unwrap()
                .filter_map(|entry| entry.ok())
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .filter(|name| name.starts_with(".config.toml."))
                .collect();
            assert!(leftovers.is_empty(), "leftover temp files: {leftovers:?}");
        }

        // 非 Windows：用"目标是目录"让 rename 必然失败，断言目标（目录）未被删除。
        #[cfg(not(windows))]
        {
            let dir_target = dir.path.join("a-dir");
            std::fs::create_dir(&dir_target).unwrap();
            let result = write_atomic(&dir_target, b"x");
            assert!(result.is_err());
            assert!(dir_target.is_dir(), "target must not be deleted on rename failure");
        }
    }

    /// BF-STORE-01：多线程并发写同一目标，任何时刻都不得丢失/写坏已有文件，且无临时文件残留。
    #[test]
    fn concurrent_write_atomic_never_loses_existing_file() {
        let dir = TempDir::new();
        let target = dir.path.join("shared.toml");
        std::fs::write(&target, b"initial-payload").unwrap();

        let mut handles = Vec::new();
        for thread in 0..8u32 {
            let target = target.clone();
            handles.push(std::thread::spawn(move || {
                for iteration in 0..40u32 {
                    let payload = format!("payload-{thread}-{iteration}");
                    // 并发竞争下个别写可能因瞬时占用失败，这是允许的；关键是不破坏既有文件。
                    let _ = write_atomic(&target, payload.as_bytes());
                }
            }));
        }
        for handle in handles {
            handle.join().unwrap();
        }

        let final_bytes = std::fs::read(&target).unwrap();
        let final_text = String::from_utf8(final_bytes).unwrap();
        assert!(
            final_text == "initial-payload" || final_text.starts_with("payload-"),
            "final file corrupted: {final_text:?}"
        );
        // 所有临时文件都应被清理（成功 rename 或失败兜底删除）。
        let leftovers: Vec<_> = std::fs::read_dir(&dir.path)
            .unwrap()
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "leftover temp files: {leftovers:?}");
    }
}
