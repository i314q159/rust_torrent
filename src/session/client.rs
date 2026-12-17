//! UI 侧会话客户端：有界命令通道、阻塞操作卸载与 HTTP(S) 种子获取。
//!
//! UI 线程只负责把命令非阻塞地投递到有界队列（容量 64），并拿到一个 oneshot 接收端
//! 在后续帧中轮询结果。队列满返回 Busy，通道关闭返回 ChannelClosed；快捷会话命令由
//! 串行 actor 直接处理，文件读取/解析与 HTTP 抓取等长 I/O 派生独立任务执行，
//! 不阻塞 actor 与其他命令。

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tokio::task::spawn_blocking;

use super::{
    AddTorrentOptions, AutoRule, BandwidthSchedule, LogEntry, LogLevel, ResolvedLimits,
    RssFeedConfig, RssItemStatus, RssRule, SearchPluginInfo, SearchResult, Session, SessionConfig,
    SessionError, SessionEvent, SessionSnapshot, SessionStats, TorrentDetails, TorrentId,
};
use crate::metainfo::{CreateOptions, MagnetLink, TorrentMeta};
use crate::picker::FilePriority;

/// .torrent 字节上限（本地文件与远端下载共用）。
///
/// 常量统一定义在 metainfo 解析入口（`crate::metainfo::MAX_TORRENT_BYTES`），
/// 此处仅复用并 re-export，保证 `TorrentMeta::from_bytes` 与文件/下载路径
/// 使用同一份上限，避免两份拷贝漂移。
pub use crate::metainfo::MAX_TORRENT_BYTES;
/// 远端 .torrent 下载的总超时（连接、响应头与响应体合计）。
pub const TORRENT_URL_TIMEOUT: Duration = Duration::from_secs(30);
/// 命令通道容量：队列满时非阻塞投递返回 Busy，避免阻塞 UI 线程。
const COMMAND_CHANNEL_CAPACITY: usize = 64;

/// 添加来源：磁力链接、HTTP(S) URL 或本地 .torrent 文件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AddTorrentSource {
    Magnet(MagnetLink),
    Url(String),
    File(PathBuf),
}

/// 解析添加输入：trim 后以大小写不敏感的 magnet: / http:// / https:// 分类；
/// 磁力链接解析失败时返回 MagnetLink::parse 的错误描述，其余输入返回固定提示。
pub fn parse_add_source(text: &str) -> Result<AddTorrentSource, String> {
    let trimmed = text.trim();
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("magnet:") {
        return MagnetLink::parse(trimmed)
            .map(AddTorrentSource::Magnet)
            .map_err(|err| err.to_string());
    }
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return Ok(AddTorrentSource::Url(trimmed.to_owned()));
    }
    Err("source must be a magnet link or an http(s) URL".to_owned())
}

/// 种子制作结果（UI 用于保存 .torrent 或直接加入会话）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedTorrent {
    /// 生成的 .torrent 字节（bencode）。
    pub bytes: Vec<u8>,
    /// 建议的文件名（种子内的名称）。
    pub suggested_name: String,
    /// v1 info hash（小写 hex；v2-only 种子为 `None`）。
    pub info_hash_v1: Option<String>,
    /// v2 info hash（小写 hex；v1-only 种子为 `None`）。
    pub info_hash_v2: Option<String>,
}

/// 单个文件的预览信息（用于添加任务前的 .torrent 检查）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilePreview {
    pub path: String,
    pub length: u64,
}

/// .torrent 的解析摘要（不创建任务、不触碰磁盘）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TorrentInspection {
    pub name: String,
    pub info_hash: String,
    pub total_length: u64,
    pub piece_length: u32,
    pub files: Vec<FilePreview>,
    pub trackers: Vec<String>,
}

/// 从 .torrent 字节解析摘要；解析失败映射为 SessionError::InvalidTorrent。
pub fn inspect_torrent_bytes(data: &[u8]) -> Result<TorrentInspection, SessionError> {
    let meta = parse_torrent_meta(data)?;
    Ok(TorrentInspection {
        name: meta.name.clone(),
        info_hash: meta.info_hash.to_hex(),
        total_length: meta.total_length,
        piece_length: meta.piece_length,
        files: meta
            .files
            .iter()
            .map(|file| FilePreview {
                path: file.display_path(),
                length: file.length,
            })
            .collect(),
        trackers: meta.trackers.clone(),
    })
}

fn parse_torrent_meta(data: &[u8]) -> Result<TorrentMeta, SessionError> {
    TorrentMeta::from_bytes(data).map_err(|err| SessionError::InvalidTorrent(err.to_string()))
}

fn read_torrent_file(path: &Path) -> Result<Vec<u8>, SessionError> {
    let display = path.display();
    let file = std::fs::File::open(path)
        .map_err(|err| SessionError::InvalidTorrent(format!("failed to read {display}: {err}")))?;
    let metadata = file
        .metadata()
        .map_err(|err| SessionError::InvalidTorrent(format!("failed to read {display}: {err}")))?;
    if metadata.len() > MAX_TORRENT_BYTES as u64 {
        return Err(SessionError::InvalidTorrent(format!(
            "torrent file exceeds maximum size of {MAX_TORRENT_BYTES} bytes"
        )));
    }
    // 同一已打开句柄按上限 + 1 字节读取：即使文件在 metadata 检查后增长也不会无界读取。
    let mut data = Vec::new();
    let mut bounded = file.take(MAX_TORRENT_BYTES as u64 + 1);
    bounded
        .read_to_end(&mut data)
        .map_err(|err| SessionError::InvalidTorrent(format!("failed to read {display}: {err}")))?;
    if data.len() > MAX_TORRENT_BYTES {
        return Err(SessionError::InvalidTorrent(format!(
            "torrent file exceeds maximum size of {MAX_TORRENT_BYTES} bytes"
        )));
    }
    Ok(data)
}

fn read_and_parse_torrent_file(path: PathBuf) -> Result<TorrentMeta, SessionError> {
    let data = read_torrent_file(&path)?;
    parse_torrent_meta(&data)
}

/// 流式抓取远端 .torrent：仅接受 http/https，30 s 总超时，响应超过
/// MAX_TORRENT_BYTES 立即中止；非 2xx 状态映射为 TorrentFetch。
pub async fn fetch_torrent_url(url: &str) -> Result<Vec<u8>, SessionError> {
    let trimmed = url.trim();
    let lower = trimmed.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return Err(SessionError::TorrentFetch(
            "unsupported URL scheme".to_owned(),
        ));
    }
    let client = reqwest::Client::builder()
        .timeout(TORRENT_URL_TIMEOUT)
        .build()
        .map_err(|err| SessionError::TorrentFetch(err.to_string()))?;
    let mut response = client
        .get(trimmed)
        .send()
        .await
        .map_err(|err| SessionError::TorrentFetch(err.to_string()))?;
    let status = response.status();
    if !status.is_success() {
        return Err(SessionError::TorrentFetch(format!("http status {status}")));
    }
    let mut data = Vec::new();
    loop {
        let chunk = response
            .chunk()
            .await
            .map_err(|err| SessionError::TorrentFetch(err.to_string()))?;
        let Some(chunk) = chunk else {
            break;
        };
        if data.len().saturating_add(chunk.len()) > MAX_TORRENT_BYTES {
            return Err(SessionError::InvalidTorrent(format!(
                "torrent response exceeds maximum size of {MAX_TORRENT_BYTES} bytes"
            )));
        }
        data.extend_from_slice(&chunk);
    }
    Ok(data)
}

/// 需要在命令 actor 中串行执行的命令；每个命令都携带一个回复通道。
enum Command {
    AddMagnet {
        magnet: MagnetLink,
        options: AddTorrentOptions,
        reply: oneshot::Sender<Result<TorrentId, SessionError>>,
    },
    AddTorrentFile {
        path: PathBuf,
        options: AddTorrentOptions,
        reply: oneshot::Sender<Result<TorrentId, SessionError>>,
    },
    AddTorrentUrl {
        url: String,
        options: AddTorrentOptions,
        reply: oneshot::Sender<Result<TorrentId, SessionError>>,
    },
    InspectTorrent {
        path: PathBuf,
        reply: oneshot::Sender<Result<TorrentInspection, SessionError>>,
    },
    Pause {
        id: TorrentId,
        reply: oneshot::Sender<Result<(), SessionError>>,
    },
    Resume {
        id: TorrentId,
        reply: oneshot::Sender<Result<(), SessionError>>,
    },
    Recheck {
        id: TorrentId,
        reply: oneshot::Sender<Result<(), SessionError>>,
    },
    Remove {
        id: TorrentId,
        delete_files: bool,
        reply: oneshot::Sender<Result<(), SessionError>>,
    },
    SetFilePriorities {
        id: TorrentId,
        priorities: Vec<FilePriority>,
        reply: oneshot::Sender<Result<(), SessionError>>,
    },
    SetCategory {
        id: TorrentId,
        category: Option<String>,
        reply: oneshot::Sender<Result<(), SessionError>>,
    },
    AddTags {
        id: TorrentId,
        tags: Vec<String>,
        reply: oneshot::Sender<Result<(), SessionError>>,
    },
    RemoveTags {
        id: TorrentId,
        tags: Vec<String>,
        reply: oneshot::Sender<Result<(), SessionError>>,
    },
    SetCategories {
        categories: Vec<String>,
        reply: oneshot::Sender<Result<(), SessionError>>,
    },
    SetAutoRules {
        rules: Vec<AutoRule>,
        reply: oneshot::Sender<Result<(), SessionError>>,
    },
    ApplyAutoRules {
        reply: oneshot::Sender<Result<usize, SessionError>>,
    },
    UpdateConfig {
        config: SessionConfig,
        reply: oneshot::Sender<Result<SessionConfig, SessionError>>,
    },
    SetSchedule {
        schedule: BandwidthSchedule,
        reply: oneshot::Sender<Result<(), SessionError>>,
    },
    SetAltLimits {
        enabled: bool,
        reply: oneshot::Sender<Result<(), SessionError>>,
    },
    ToggleAltLimits {
        reply: oneshot::Sender<Result<bool, SessionError>>,
    },
    SetAltLimitsValues {
        download: Option<u64>,
        upload: Option<u64>,
        reply: oneshot::Sender<Result<(), SessionError>>,
    },
    ScheduleDecision {
        reply: oneshot::Sender<ResolvedLimits>,
    },
    SetRssFeeds {
        feeds: Vec<RssFeedConfig>,
        reply: oneshot::Sender<Result<(), SessionError>>,
    },
    SetRssRules {
        rules: Vec<RssRule>,
        reply: oneshot::Sender<Result<(), SessionError>>,
    },
    RssFeeds {
        reply: oneshot::Sender<Vec<RssFeedConfig>>,
    },
    RssRules {
        reply: oneshot::Sender<Vec<RssRule>>,
    },
    RssItems {
        feed_id: Option<u64>,
        reply: oneshot::Sender<Vec<RssItemStatus>>,
    },
    RssErrors {
        reply: oneshot::Sender<Vec<String>>,
    },
    RefreshRss {
        feed_id: Option<u64>,
        reply: oneshot::Sender<Result<usize, SessionError>>,
    },
    RssDownload {
        feed_id: u64,
        guid: String,
        reply: oneshot::Sender<Result<TorrentId, SessionError>>,
    },
    Details {
        id: TorrentId,
        reply: oneshot::Sender<Option<TorrentDetails>>,
    },
    /// 查询已加载的搜索插件列表。
    SearchPlugins {
        reply: oneshot::Sender<Vec<SearchPluginInfo>>,
    },
    /// 执行一次搜索（HTTP I/O 在派生任务中执行，不阻塞命令 actor）。
    Search {
        plugin_name: String,
        query: String,
        category: Option<String>,
        reply: oneshot::Sender<Result<Vec<SearchResult>, SessionError>>,
    },
    /// 把一条搜索结果加入会话（URL 抓取在派生任务中执行）。
    AddSearchResult {
        result: SearchResult,
        options: AddTorrentOptions,
        reply: oneshot::Sender<Result<TorrentId, SessionError>>,
    },
    /// 制作 .torrent（哈希计算在 spawn_blocking 中执行，不阻塞命令 actor）。
    CreateTorrent {
        root: PathBuf,
        files: Vec<(PathBuf, u64)>,
        options: CreateOptions,
        reply: oneshot::Sender<Result<CreatedTorrent, SessionError>>,
    },
    /// 把 .torrent 字节加入会话。
    AddTorrentBytes {
        bytes: Vec<u8>,
        options: AddTorrentOptions,
        reply: oneshot::Sender<Result<TorrentId, SessionError>>,
    },
    /// 查询日志。
    Logs {
        since_id: u64,
        min_level: LogLevel,
        reply: oneshot::Sender<Vec<LogEntry>>,
    },
    /// 设置最低日志级别。
    SetLogLevel {
        level: LogLevel,
        reply: oneshot::Sender<Result<(), SessionError>>,
    },
    /// 查询统计快照。
    Stats {
        reply: oneshot::Sender<SessionStats>,
    },
    /// 导出统计文本。
    ExportStatsText {
        reply: oneshot::Sender<String>,
    },
    /// 导出统计 CSV。
    ExportStatsCsv {
        reply: oneshot::Sender<String>,
    },
    /// 测试专用：在 actor 内触发 panic，验证 panic 隔离（BF-CMD-02）。
    PanicForTest {
        reply: oneshot::Sender<Result<(), SessionError>>,
    },
}

/// 同步命令的 panic 隔离：catch_unwind 捕获 panic 并回复 `Internal` 错误，
/// 保证 actor 循环不被单条命令的 panic 拖垮（BF-CMD-02）。
///
/// 命令失败会写入结构化日志（命令失败埋点）。
fn reply_result<T>(
    session: &Arc<Session>,
    name: &str,
    reply: oneshot::Sender<Result<T, SessionError>>,
    action: impl FnOnce() -> Result<T, SessionError>,
) {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(action)).unwrap_or_else(
        |_| Err(SessionError::Internal("command panicked; actor continued".to_owned())),
    );
    if let Err(err) = &result {
        session.log_command_failure(name, err);
    }
    let _ = reply.send(result);
}

/// 派生命令任务的 panic 隔离：工作任务 panic/被取消时把 JoinError 映射为 `Internal` 回复，
/// 调用方恰好收到一次回复，且不影响串行 actor 循环（BF-CMD-02）。
///
/// 命令失败会写入结构化日志（命令失败埋点）。
fn spawn_command_task<T: Send + 'static>(
    session: Arc<Session>,
    name: &'static str,
    reply: oneshot::Sender<Result<T, SessionError>>,
    work: impl std::future::Future<Output = Result<T, SessionError>> + Send + 'static,
) {
    tokio::spawn(async move {
        let worker = tokio::spawn(work);
        let result = match worker.await {
            Ok(result) => result,
            Err(join_error) => Err(SessionError::Internal(format!(
                "command task panicked or was cancelled: {join_error}"
            ))),
        };
        if let Err(err) = &result {
            session.log_command_failure(name, err);
        }
        let _ = reply.send(result);
    });
}

/// 制作 .torrent 并组装 `[CreatedTorrent]`（同步阻塞实现，应在 spawn_blocking 中调用）。
fn create_torrent_bytes(
    root: PathBuf,
    files: Vec<(PathBuf, u64)>,
    options: CreateOptions,
) -> Result<CreatedTorrent, SessionError> {
    let mut progress = |_done: u64, _total: u64| {};
    let bytes = crate::metainfo::create::create_torrent(&root, &files, &options, &mut progress)
        .map_err(|err| SessionError::InvalidTorrent(err.to_string()))?;
    let (info_hash_v1, info_hash_v2) = crate::metainfo::create::created_info_hashes(&bytes);
    let suggested_name = TorrentMeta::from_bytes(&bytes)
        .map(|meta| meta.name)
        .ok()
        .filter(|name| !name.is_empty())
        .or_else(|| {
            root.file_name()
                .and_then(|name| name.to_str())
                .map(str::to_owned)
        })
        .unwrap_or_else(|| "torrent".to_owned());
    Ok(CreatedTorrent {
        bytes,
        suggested_name,
        info_hash_v1,
        info_hash_v2,
    })
}

/// 将非阻塞投递失败映射为错误：队列满 → Busy，接收端关闭 → ChannelClosed。
pub(super) fn map_try_send_error<T>(err: mpsc::error::TrySendError<T>) -> SessionError {
    match err {
        mpsc::error::TrySendError::Full(_) => SessionError::Busy,
        mpsc::error::TrySendError::Closed(_) => SessionError::ChannelClosed,
    }
}

/// 面向 UI 的会话客户端。创建需在 tokio runtime 上下文中调用；命令方法本身同步返回，
/// 不阻塞 UI 线程，结果通过返回的 oneshot 接收端异步取得。队列满返回 Busy，
/// 通道关闭返回 ChannelClosed。
pub struct SessionClient {
    commands: mpsc::Sender<Command>,
    snapshot_rx: watch::Receiver<Arc<SessionSnapshot>>,
    events: broadcast::Sender<SessionEvent>,
    initial_config: SessionConfig,
    load_errors: Vec<String>,
}

impl SessionClient {
    /// 启动串行命令 actor 并缓存初始快照订阅读取端、事件发送端、配置与加载错误。
    /// 快捷会话命令由 actor 直接处理；文件添加/检查与 URL 添加等长 I/O 命令由 actor
    /// 派生独立任务执行，不阻塞后续命令。
    ///
    /// 无 tokio runtime 时丢弃命令接收端，后续命令立即返回 SessionError::ChannelClosed
    /// 而不是永久挂起；队列已满时命令方法立即返回 SessionError::Busy。
    pub fn spawn(session: Session) -> Self {
        session.ensure_publisher();
        let snapshot_rx = session.subscribe_snapshot();
        let events = session.events_sender();
        let initial_config = session.config();
        let load_errors = session.load_errors();
        let session = Arc::new(session);
        let (commands, mut rx) = mpsc::channel::<Command>(COMMAND_CHANNEL_CAPACITY);
        match tokio::runtime::Handle::try_current() {
            Ok(handle) => {
                handle.spawn(async move {
                    while let Some(command) = rx.recv().await {
                        // BF-CMD-02：每条命令再包一层 catch_unwind 兜底；各命令内部已对
                        // panic 回复 Internal，这里保证即使有漏网 panic 也不会终止 actor 循环。
                        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            handle_command(&session, command);
                        }));
                    }
                });
            }
            Err(_) => drop(rx),
        }
        Self {
            commands,
            snapshot_rx,
            events,
            initial_config,
            load_errors,
        }
    }

    pub fn snapshot_receiver(&self) -> watch::Receiver<Arc<SessionSnapshot>> {
        self.snapshot_rx.clone()
    }

    pub fn subscribe_events(&self) -> broadcast::Receiver<SessionEvent> {
        self.events.subscribe()
    }

    pub fn initial_config(&self) -> SessionConfig {
        self.initial_config.clone()
    }

    pub fn load_errors(&self) -> Vec<String> {
        self.load_errors.clone()
    }

    fn send<T>(
        &self,
        make: impl FnOnce(oneshot::Sender<T>) -> Command,
    ) -> Result<oneshot::Receiver<T>, SessionError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.commands
            .try_send(make(reply_tx))
            .map_err(map_try_send_error)?;
        Ok(reply_rx)
    }

    /// 添加磁力任务；start_paused 直接以暂停状态登记且不启动任务，非空 file_priorities
    /// 返回 SessionError::InvalidOptions（磁力需先取得元数据才能映射文件优先级）。
    pub fn add_magnet(
        &self,
        magnet: MagnetLink,
        options: AddTorrentOptions,
    ) -> Result<oneshot::Receiver<Result<TorrentId, SessionError>>, SessionError> {
        self.send(move |reply| Command::AddMagnet {
            magnet,
            options,
            reply,
        })
    }

    pub fn add_torrent_file(
        &self,
        path: PathBuf,
        options: AddTorrentOptions,
    ) -> Result<oneshot::Receiver<Result<TorrentId, SessionError>>, SessionError> {
        self.send(move |reply| Command::AddTorrentFile {
            path,
            options,
            reply,
        })
    }

    pub fn add_torrent_url(
        &self,
        url: String,
        options: AddTorrentOptions,
    ) -> Result<oneshot::Receiver<Result<TorrentId, SessionError>>, SessionError> {
        self.send(move |reply| Command::AddTorrentUrl {
            url,
            options,
            reply,
        })
    }

    pub fn inspect_torrent(
        &self,
        path: PathBuf,
    ) -> Result<oneshot::Receiver<Result<TorrentInspection, SessionError>>, SessionError> {
        self.send(move |reply| Command::InspectTorrent { path, reply })
    }

    pub fn pause(
        &self,
        id: TorrentId,
    ) -> Result<oneshot::Receiver<Result<(), SessionError>>, SessionError> {
        self.send(move |reply| Command::Pause { id, reply })
    }

    pub fn resume(
        &self,
        id: TorrentId,
    ) -> Result<oneshot::Receiver<Result<(), SessionError>>, SessionError> {
        self.send(move |reply| Command::Resume { id, reply })
    }

    /// 重新校验指定任务（校验期间不访问网络）；结果由所属 actor 同步受理后回复。
    pub fn recheck(
        &self,
        id: TorrentId,
    ) -> Result<oneshot::Receiver<Result<(), SessionError>>, SessionError> {
        self.send(move |reply| Command::Recheck { id, reply })
    }

    pub fn remove(
        &self,
        id: TorrentId,
        delete_files: bool,
    ) -> Result<oneshot::Receiver<Result<(), SessionError>>, SessionError> {
        self.send(move |reply| Command::Remove {
            id,
            delete_files,
            reply,
        })
    }

    pub fn set_file_priorities(
        &self,
        id: TorrentId,
        priorities: Vec<FilePriority>,
    ) -> Result<oneshot::Receiver<Result<(), SessionError>>, SessionError> {
        self.send(move |reply| Command::SetFilePriorities {
            id,
            priorities,
            reply,
        })
    }

    pub fn set_category(
        &self,
        id: TorrentId,
        category: Option<String>,
    ) -> Result<oneshot::Receiver<Result<(), SessionError>>, SessionError> {
        self.send(move |reply| Command::SetCategory {
            id,
            category,
            reply,
        })
    }

    pub fn add_tags(
        &self,
        id: TorrentId,
        tags: Vec<String>,
    ) -> Result<oneshot::Receiver<Result<(), SessionError>>, SessionError> {
        self.send(move |reply| Command::AddTags { id, tags, reply })
    }

    pub fn remove_tags(
        &self,
        id: TorrentId,
        tags: Vec<String>,
    ) -> Result<oneshot::Receiver<Result<(), SessionError>>, SessionError> {
        self.send(move |reply| Command::RemoveTags { id, tags, reply })
    }

    pub fn set_categories(
        &self,
        categories: Vec<String>,
    ) -> Result<oneshot::Receiver<Result<(), SessionError>>, SessionError> {
        self.send(move |reply| Command::SetCategories { categories, reply })
    }

    pub fn set_auto_rules(
        &self,
        rules: Vec<AutoRule>,
    ) -> Result<oneshot::Receiver<Result<(), SessionError>>, SessionError> {
        self.send(move |reply| Command::SetAutoRules { rules, reply })
    }

    /// 对所有现有任务重新应用自动管理规则，返回受影响任务数。
    pub fn apply_auto_rules(
        &self,
    ) -> Result<oneshot::Receiver<Result<usize, SessionError>>, SessionError> {
        self.send(|reply| Command::ApplyAutoRules { reply })
    }

    pub fn update_config(
        &self,
        config: SessionConfig,
    ) -> Result<oneshot::Receiver<Result<SessionConfig, SessionError>>, SessionError> {
        self.send(move |reply| Command::UpdateConfig { config, reply })
    }

    /// 设置带宽调度配置（校验后立即生效并持久化）。
    pub fn set_schedule(
        &self,
        schedule: BandwidthSchedule,
    ) -> Result<oneshot::Receiver<Result<(), SessionError>>, SessionError> {
        self.send(move |reply| Command::SetSchedule { schedule, reply })
    }

    /// 启用/关闭替代限速（立即生效并持久化）。
    pub fn set_alt_limits(
        &self,
        enabled: bool,
    ) -> Result<oneshot::Receiver<Result<(), SessionError>>, SessionError> {
        self.send(move |reply| Command::SetAltLimits { enabled, reply })
    }

    /// 切换替代限速开关，回复切换后的状态。
    pub fn toggle_alt_limits(
        &self,
    ) -> Result<oneshot::Receiver<Result<bool, SessionError>>, SessionError> {
        self.send(|reply| Command::ToggleAltLimits { reply })
    }

    /// 设置替代限速的下载/上传值。
    pub fn set_alt_limits_values(
        &self,
        download: Option<u64>,
        upload: Option<u64>,
    ) -> Result<oneshot::Receiver<Result<(), SessionError>>, SessionError> {
        self.send(move |reply| Command::SetAltLimitsValues {
            download,
            upload,
            reply,
        })
    }

    /// 查询当前调度求值决策（命中与否、条目与限速）。
    pub fn schedule_decision(
        &self,
    ) -> Result<oneshot::Receiver<ResolvedLimits>, SessionError> {
        self.send(|reply| Command::ScheduleDecision { reply })
    }

    /// 设置 RSS 订阅列表（校验后持久化并重启刷新调度任务）。
    pub fn set_rss_feeds(
        &self,
        feeds: Vec<RssFeedConfig>,
    ) -> Result<oneshot::Receiver<Result<(), SessionError>>, SessionError> {
        self.send(move |reply| Command::SetRssFeeds { feeds, reply })
    }

    /// 设置 RSS 自动下载规则（校验后持久化）。
    pub fn set_rss_rules(
        &self,
        rules: Vec<RssRule>,
    ) -> Result<oneshot::Receiver<Result<(), SessionError>>, SessionError> {
        self.send(move |reply| Command::SetRssRules { rules, reply })
    }

    /// 查询 RSS 订阅列表（按 id 升序）。
    pub fn rss_feeds(
        &self,
    ) -> Result<oneshot::Receiver<Vec<RssFeedConfig>>, SessionError> {
        self.send(|reply| Command::RssFeeds { reply })
    }

    /// 查询 RSS 自动下载规则（按 id 升序）。
    pub fn rss_rules(&self) -> Result<oneshot::Receiver<Vec<RssRule>>, SessionError> {
        self.send(|reply| Command::RssRules { reply })
    }

    /// 查询 RSS 条目列表（可按订阅过滤）。
    pub fn rss_items(
        &self,
        feed_id: Option<u64>,
    ) -> Result<oneshot::Receiver<Vec<RssItemStatus>>, SessionError> {
        self.send(move |reply| Command::RssItems { feed_id, reply })
    }

    /// 查询最近的 RSS 抓取/自动下载错误。
    pub fn rss_errors(&self) -> Result<oneshot::Receiver<Vec<String>>, SessionError> {
        self.send(|reply| Command::RssErrors { reply })
    }

    /// 立即抓取订阅并返回新增条目数（抓取在派生任务中执行，不阻塞命令 actor）。
    pub fn refresh_rss(
        &self,
        feed_id: Option<u64>,
    ) -> Result<oneshot::Receiver<Result<usize, SessionError>>, SessionError> {
        self.send(move |reply| Command::RefreshRss { feed_id, reply })
    }

    /// 手动下载某个 RSS 条目（抓取在派生任务中执行，不阻塞命令 actor）。
    pub fn rss_download(
        &self,
        feed_id: u64,
        guid: &str,
    ) -> Result<oneshot::Receiver<Result<TorrentId, SessionError>>, SessionError> {
        let guid = guid.to_owned();
        self.send(move |reply| Command::RssDownload {
            feed_id,
            guid,
            reply,
        })
    }

    pub fn details(
        &self,
        id: TorrentId,
    ) -> Result<oneshot::Receiver<Option<TorrentDetails>>, SessionError> {
        self.send(move |reply| Command::Details { id, reply })
    }

    // ---- M6 Task 4：搜索 ----------------------------------------------------

    /// 查询已加载的搜索插件列表（目录缺省为 `search/plugins`）。
    pub fn search_plugins(
        &self,
    ) -> Result<oneshot::Receiver<Vec<SearchPluginInfo>>, SessionError> {
        self.send(|reply| Command::SearchPlugins { reply })
    }

    /// 执行一次搜索（HTTP I/O 在派生任务中执行，不阻塞命令 actor）。
    pub fn search(
        &self,
        plugin_name: String,
        query: String,
        category: Option<String>,
    ) -> Result<oneshot::Receiver<Result<Vec<SearchResult>, SessionError>>, SessionError> {
        self.send(move |reply| Command::Search {
            plugin_name,
            query,
            category,
            reply,
        })
    }

    /// 把一条搜索结果加入会话（URL 结果需要抓取 .torrent，在派生任务中执行）。
    pub fn add_search_result(
        &self,
        result: SearchResult,
        options: AddTorrentOptions,
    ) -> Result<oneshot::Receiver<Result<TorrentId, SessionError>>, SessionError> {
        self.send(move |reply| Command::AddSearchResult {
            result,
            options,
            reply,
        })
    }

    // ---- M6 Task 6：种子制作 ------------------------------------------------

    /// 制作 .torrent（哈希计算在 `spawn_blocking` 中执行，不阻塞命令 actor）。
    pub fn create_torrent(
        &self,
        root: PathBuf,
        files: Vec<(PathBuf, u64)>,
        options: CreateOptions,
    ) -> Result<oneshot::Receiver<Result<CreatedTorrent, SessionError>>, SessionError> {
        self.send(move |reply| Command::CreateTorrent {
            root,
            files,
            options,
            reply,
        })
    }

    /// 把 .torrent 字节加入会话。
    pub fn add_torrent_bytes(
        &self,
        bytes: Vec<u8>,
        options: AddTorrentOptions,
    ) -> Result<oneshot::Receiver<Result<TorrentId, SessionError>>, SessionError> {
        self.send(move |reply| Command::AddTorrentBytes {
            bytes,
            options,
            reply,
        })
    }

    // ---- M6 Task 7：日志与统计 ----------------------------------------------

    /// 查询日志（返回 `id > since_id` 且级别不低于 `min_level` 的条目）。
    pub fn logs(
        &self,
        since_id: u64,
        min_level: LogLevel,
    ) -> Result<oneshot::Receiver<Vec<LogEntry>>, SessionError> {
        self.send(move |reply| Command::Logs {
            since_id,
            min_level,
            reply,
        })
    }

    /// 设置最低日志级别（持久化到 config.toml）。
    pub fn set_log_level(
        &self,
        level: LogLevel,
    ) -> Result<oneshot::Receiver<Result<(), SessionError>>, SessionError> {
        self.send(move |reply| Command::SetLogLevel { level, reply })
    }

    /// 查询统计快照（全局累计 + 每任务累计）。
    pub fn stats(&self) -> Result<oneshot::Receiver<SessionStats>, SessionError> {
        self.send(|reply| Command::Stats { reply })
    }

    /// 导出统计为可读文本。
    pub fn export_stats_text(&self) -> Result<oneshot::Receiver<String>, SessionError> {
        self.send(|reply| Command::ExportStatsText { reply })
    }

    /// 导出统计为 CSV。
    pub fn export_stats_csv(&self) -> Result<oneshot::Receiver<String>, SessionError> {
        self.send(|reply| Command::ExportStatsCsv { reply })
    }

    /// 测试专用：投递一条必然在 actor 内 panic 的命令，用于验证 BF-CMD-02 的 panic 隔离。
    #[doc(hidden)]
    pub fn panic_for_test(
        &self,
    ) -> Result<oneshot::Receiver<Result<(), SessionError>>, SessionError> {
        self.send(|reply| Command::PanicForTest { reply })
    }
}

/// 处理一条命令：快捷会话命令由 actor 串行直接执行并回复；长 I/O 命令（本地文件添加、
/// 文件检查、URL 添加）派生独立 tokio 任务执行 fetch / spawn_blocking 读取解析与会话调用，
/// 完成后通过 oneshot 回复恰好一次，期间 actor 继续服务其他命令。spawn_blocking 的
/// JoinError 转换为错误回复，因此只要任务正常运行调用方必收到恰好一次回复。
fn handle_command(session: &Arc<Session>, command: Command) {
    match command {
        Command::AddMagnet {
            magnet,
            options,
            reply,
        } => {
            let session = Arc::clone(session);
            let logger = Arc::clone(&session);
            reply_result(&logger, "add_magnet", reply, move || {
                session.add_magnet_with_options(magnet, options)
            });
        }
        Command::AddTorrentFile {
            path,
            options,
            reply,
        } => {
            let session = Arc::clone(session);
            let logger = Arc::clone(&session);
            spawn_command_task(logger.clone(), "add_torrent_file", reply, async move {
                let parsed = spawn_blocking(move || read_and_parse_torrent_file(path))
                    .await
                    .map_err(|err| {
                        SessionError::InvalidTorrent(format!("torrent file task failed: {err}"))
                    })??;
                session.add_torrent_with_options(parsed, options)
            });
        }
        Command::AddTorrentUrl {
            url,
            options,
            reply,
        } => {
            let session = Arc::clone(session);
            let logger = Arc::clone(&session);
            spawn_command_task(logger.clone(), "add_torrent_url", reply, async move {
                let data = fetch_torrent_url(&url).await?;
                let meta = parse_torrent_meta(&data)?;
                session.add_torrent_with_options(meta, options)
            });
        }
        Command::InspectTorrent { path, reply } => {
            let logger = Arc::clone(session);
            spawn_command_task(logger.clone(), "inspect_torrent", reply, async move {
                let inspected = spawn_blocking(move || {
                    let data = read_torrent_file(&path)?;
                    inspect_torrent_bytes(&data)
                })
                .await
                .map_err(|err| {
                    SessionError::InvalidTorrent(format!("torrent inspect task failed: {err}"))
                })??;
                Ok(inspected)
            });
        }
        Command::Pause { id, reply } => {
            let session = Arc::clone(session);
            let logger = Arc::clone(&session);
            reply_result(&logger, "pause", reply, move || session.pause_torrent(id));
        }
        Command::Resume { id, reply } => {
            let session = Arc::clone(session);
            let logger = Arc::clone(&session);
            reply_result(&logger, "resume", reply, move || session.resume_torrent(id));
        }
        Command::Recheck { id, reply } => {
            let session = Arc::clone(session);
            let logger = Arc::clone(&session);
            reply_result(&logger, "recheck", reply, move || session.recheck_torrent(id));
        }
        Command::Remove {
            id,
            delete_files,
            reply,
        } => {
            // BF-CMD-01：阻塞删文件（abort/join/spawn_blocking 删除）卸载到派生任务，
            // 完成后再 reply，actor 循环不被删盘阻塞；派生任务同样有 panic 隔离（BF-CMD-02）。
            let session = Arc::clone(session);
            let logger = Arc::clone(&session);
            spawn_command_task(logger.clone(), "remove", reply, async move {
                session.remove_torrent_async(id, delete_files).await
            });
        }
        Command::SetFilePriorities {
            id,
            priorities,
            reply,
        } => {
            let session = Arc::clone(session);
            let logger = Arc::clone(&session);
            reply_result(&logger, "set_file_priorities", reply, move || {
                session.set_file_priorities(id, &priorities)
            });
        }
        Command::SetCategory {
            id,
            category,
            reply,
        } => {
            let session = Arc::clone(session);
            let logger = Arc::clone(&session);
            reply_result(&logger, "set_category", reply, move || session.set_category(id, category));
        }
        Command::AddTags { id, tags, reply } => {
            let session = Arc::clone(session);
            let logger = Arc::clone(&session);
            reply_result(&logger, "add_tags", reply, move || session.add_tags(id, &tags));
        }
        Command::RemoveTags { id, tags, reply } => {
            let session = Arc::clone(session);
            let logger = Arc::clone(&session);
            reply_result(&logger, "remove_tags", reply, move || session.remove_tags(id, &tags));
        }
        Command::SetCategories { categories, reply } => {
            let session = Arc::clone(session);
            let logger = Arc::clone(&session);
            reply_result(&logger, "set_categories", reply, move || session.set_categories(categories));
        }
        Command::SetAutoRules { rules, reply } => {
            let session = Arc::clone(session);
            let logger = Arc::clone(&session);
            reply_result(&logger, "set_auto_rules", reply, move || session.set_auto_rules(rules));
        }
        Command::ApplyAutoRules { reply } => {
            let session = Arc::clone(session);
            let logger = Arc::clone(&session);
            reply_result(&logger, "apply_auto_rules", reply, move || Ok(session.apply_auto_rules_to_existing()));
        }
        Command::UpdateConfig { config, reply } => {
            let session = Arc::clone(session);
            let logger = Arc::clone(&session);
            reply_result(&logger, "update_config", reply, move || session.apply_config(config));
        }
        Command::SetSchedule { schedule, reply } => {
            let session = Arc::clone(session);
            let logger = Arc::clone(&session);
            reply_result(&logger, "set_schedule", reply, move || session.set_schedule(schedule));
        }
        Command::SetAltLimits { enabled, reply } => {
            let session = Arc::clone(session);
            let logger = Arc::clone(&session);
            reply_result(&logger, "set_alt_limits", reply, move || session.set_alt_limits(enabled));
        }
        Command::ToggleAltLimits { reply } => {
            let session = Arc::clone(session);
            let logger = Arc::clone(&session);
            reply_result(&logger, "toggle_alt_limits", reply, move || session.toggle_alt_limits());
        }
        Command::SetAltLimitsValues {
            download,
            upload,
            reply,
        } => {
            let session = Arc::clone(session);
            let logger = Arc::clone(&session);
            reply_result(&logger, "set_alt_limits_values", reply, move || {
                session.set_alt_limits_values(download, upload)
            });
        }
        Command::ScheduleDecision { reply } => {
            let session = Arc::clone(session);
            let decision = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                session.schedule_decision()
            }))
            .unwrap_or_default();
            let _ = reply.send(decision);
        }
        Command::SetRssFeeds { feeds, reply } => {
            let session = Arc::clone(session);
            let logger = Arc::clone(&session);
            reply_result(&logger, "set_rss_feeds", reply, move || {
                session.set_rss_feeds(feeds)
            });
        }
        Command::SetRssRules { rules, reply } => {
            let session = Arc::clone(session);
            let logger = Arc::clone(&session);
            reply_result(&logger, "set_rss_rules", reply, move || {
                session.set_rss_rules(rules)
            });
        }
        Command::RssFeeds { reply } => {
            let session = Arc::clone(session);
            let feeds = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                session.rss_feeds()
            }))
            .unwrap_or_default();
            let _ = reply.send(feeds);
        }
        Command::RssRules { reply } => {
            let session = Arc::clone(session);
            let rules = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                session.rss_rules()
            }))
            .unwrap_or_default();
            let _ = reply.send(rules);
        }
        Command::RssItems { feed_id, reply } => {
            let session = Arc::clone(session);
            let items = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                session.rss_items(feed_id)
            }))
            .unwrap_or_default();
            let _ = reply.send(items);
        }
        Command::RssErrors { reply } => {
            let session = Arc::clone(session);
            let errors = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                session.rss_errors()
            }))
            .unwrap_or_default();
            let _ = reply.send(errors);
        }
        Command::RefreshRss { feed_id, reply } => {
            // 抓取涉及网络 I/O：派生独立任务执行，命令 actor 继续服务其他命令。
            let session = Arc::clone(session);
            let logger = Arc::clone(&session);
            spawn_command_task(logger.clone(), "refresh_rss", reply, async move {
                session.refresh_rss(feed_id).await
            });
        }
        Command::RssDownload {
            feed_id,
            guid,
            reply,
        } => {
            // 抓取涉及网络 I/O：派生独立任务执行，命令 actor 继续服务其他命令。
            let session = Arc::clone(session);
            let logger = Arc::clone(&session);
            spawn_command_task(logger.clone(), "rss_download", reply, async move {
                session.rss_download(feed_id, &guid).await
            });
        }
        Command::Details { id, reply } => {
            let session = Arc::clone(session);
            // Details 回复的是 Option（非 Result），panic 时回 None，避免通道关闭。
            let details = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                session.torrent_details(id)
            }))
            .unwrap_or(None);
            let _ = reply.send(details);
        }
        Command::PanicForTest { reply } => {
            let logger = Arc::clone(session);
            reply_result(&logger, "panic_for_test", reply, || -> Result<(), SessionError> {
                panic!("injected panic for actor isolation regression test");
            });
        }
        Command::SearchPlugins { reply } => {
            let session = Arc::clone(session);
            let plugins = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                session.search_plugins()
            }))
            .unwrap_or_default();
            let _ = reply.send(plugins);
        }
        Command::Search {
            plugin_name,
            query,
            category,
            reply,
        } => {
            // 搜索涉及 HTTP I/O：派生独立任务执行，命令 actor 继续服务其他命令。
            let session = Arc::clone(session);
            let logger = Arc::clone(&session);
            spawn_command_task(logger.clone(), "search", reply, async move {
                session
                    .search(&plugin_name, &query, category.as_deref())
                    .await
            });
        }
        Command::AddSearchResult {
            result,
            options,
            reply,
        } => {
            // URL 结果需要抓取 .torrent：派生独立任务执行。
            let session = Arc::clone(session);
            let logger = Arc::clone(&session);
            spawn_command_task(logger.clone(), "add_search_result", reply, async move {
                session.add_search_result(&result, options).await
            });
        }
        Command::CreateTorrent {
            root,
            files,
            options,
            reply,
        } => {
            // 哈希计算是 CPU/磁盘密集操作：卸载到 spawn_blocking，不阻塞命令 actor。
            let logger = Arc::clone(session);
            spawn_command_task(logger.clone(), "create_torrent", reply, async move {
                spawn_blocking(move || create_torrent_bytes(root, files, options))
                    .await
                    .map_err(|err| {
                        SessionError::Internal(format!("create torrent task failed: {err}"))
                    })?
            });
        }
        Command::AddTorrentBytes { bytes, options, reply } => {
            let session = Arc::clone(session);
            let logger = Arc::clone(&session);
            reply_result(&logger, "add_torrent_bytes", reply, move || {
                let meta = parse_torrent_meta(&bytes)?;
                session.add_torrent_with_options(meta, options)
            });
        }
        Command::Logs {
            since_id,
            min_level,
            reply,
        } => {
            let session = Arc::clone(session);
            let entries = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                session.logs(since_id, min_level)
            }))
            .unwrap_or_default();
            let _ = reply.send(entries);
        }
        Command::SetLogLevel { level, reply } => {
            let session = Arc::clone(session);
            let logger = Arc::clone(&session);
            reply_result(&logger, "set_log_level", reply, move || {
                session.set_log_level(level)
            });
        }
        Command::Stats { reply } => {
            let session = Arc::clone(session);
            let stats = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                session.stats()
            }))
            .unwrap_or_default();
            let _ = reply.send(stats);
        }
        Command::ExportStatsText { reply } => {
            let session = Arc::clone(session);
            let text = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                session.stats().export_text()
            }))
            .unwrap_or_default();
            let _ = reply.send(text);
        }
        Command::ExportStatsCsv { reply } => {
            let session = Arc::clone(session);
            let text = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                session.stats().export_csv()
            }))
            .unwrap_or_default();
            let _ = reply.send(text);
        }
    }
}
