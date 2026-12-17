//! 结构化日志模块（M6 Task 7）。
//!
//! 提供内存环形缓冲 [`LogBuffer`] 与可选的文件落盘 [`LogFileSink`]。
//! - 环形缓冲本身不持锁；调用方可用 `Arc<Mutex<LogBuffer>>` 包裹以获得线程安全。
//! - 单条消息最多 [`MAX_MESSAGE_BYTES`] 字节，超长时在 UTF-8 字符边界截断并追加
//!   [`TRUNCATION_SUFFIX`] 标记（截断后的总字节数仍不超过上限）。
//! - 文件输出默认写入 `logs/rust_torrent.log`（路径由调用方注入），单文件上限
//!   [`DEFAULT_LOG_FILE_MAX_BYTES`]（10 MiB），保留当前文件 + `.1` + `.2` 共 3 份。
//!   轮转顺序：最旧备份删除，`.1` → `.2`，当前文件 → `.1`，随后新建当前文件。
#![allow(dead_code)]

use std::collections::VecDeque;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use super::TorrentId;

/// 单条日志消息允许的最大字节数（UTF-8 编码后）。
pub const MAX_MESSAGE_BYTES: usize = 4096;

/// 超长消息截断后追加的标记；截断后的总字节数不超过 [`MAX_MESSAGE_BYTES`]。
pub const TRUNCATION_SUFFIX: &str = "[truncated]";

/// 环形缓冲默认容量。
pub const DEFAULT_LOG_CAPACITY: usize = 10_000;

/// 单个日志文件默认大小上限（10 MiB）。
pub const DEFAULT_LOG_FILE_MAX_BYTES: u64 = 10 * 1024 * 1024;

/// 默认保留的轮转备份数量：`.1` 与 `.2`，连同当前文件共 3 份。
pub const DEFAULT_LOG_FILE_BACKUPS: usize = 2;

/// 默认日志子目录名。
pub const DEFAULT_LOG_DIR_NAME: &str = "logs";

/// 默认日志文件名。
pub const DEFAULT_LOG_FILE_NAME: &str = "rust_torrent.log";

/// 日志级别。
///
/// 排序顺序即严重程度：`Debug < Info < Warn < Error`。
/// 使用 `min_level` 过滤时保留满足 `entry.level >= min_level` 的条目。
/// serde 序列化为小写字符串（`"debug"`/`"info"`/`"warn"`/`"error"`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogLevel {
    Debug,
    Info,
    Warn,
    Error,
}

impl LogLevel {
    /// 返回小写字符串表示。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Debug => "debug",
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Error => "error",
        }
    }

    /// 从字符串解析（忽略大小写与首尾空白，`warning` 视作 `Warn`）。
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "debug" => Some(Self::Debug),
            "info" => Some(Self::Info),
            "warn" | "warning" => Some(Self::Warn),
            "error" => Some(Self::Error),
            _ => None,
        }
    }
}

impl Default for LogLevel {
    fn default() -> Self {
        Self::Info
    }
}

impl fmt::Display for LogLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// 一条结构化日志。
///
/// `ts_ms` 为 Unix 纪元以来的毫秒数（UTC，`i64`）。
/// 消息超长时按 UTF-8 字符边界截断并追加 [`TRUNCATION_SUFFIX`]。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogEntry {
    pub id: u64,
    pub ts_ms: i64,
    pub level: LogLevel,
    pub target: &'static str,
    pub torrent: Option<TorrentId>,
    pub message: String,
}

/// 当前 Unix 时间（毫秒）。时钟早于纪元时返回 0，超出 `i64` 时饱和。
fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| {
        i64::try_from(d.as_millis()).map_or(i64::MAX, |ms| ms)
    })
}

/// 将消息截断到 [`MAX_MESSAGE_BYTES`] 字节以内，保证落在 UTF-8 字符边界上；
/// 发生截断时追加 [`TRUNCATION_SUFFIX`]。
pub fn truncate_message(message: &str) -> String {
    if message.len() <= MAX_MESSAGE_BYTES {
        return message.to_owned();
    }
    let budget = MAX_MESSAGE_BYTES - TRUNCATION_SUFFIX.len();
    let mut cut = budget.min(message.len());
    while cut > 0 && !message.is_char_boundary(cut) {
        cut -= 1;
    }
    let mut out = String::with_capacity(cut + TRUNCATION_SUFFIX.len());
    out.push_str(&message[..cut]);
    out.push_str(TRUNCATION_SUFFIX);
    out
}

/// 内存环形日志缓冲（默认容量 [`DEFAULT_LOG_CAPACITY`]）。
///
/// `id` 从 1 开始单调递增；缓冲满时淘汰最旧条目。
/// `since_id` 查询返回 `entry.id > since_id` 的条目（`since_id == 0` 返回全部）。
/// 本结构本身不加锁，线程安全由调用方用 `Arc<Mutex<LogBuffer>>` 提供。
#[derive(Debug)]
pub struct LogBuffer {
    capacity: usize,
    next_id: u64,
    entries: VecDeque<LogEntry>,
}

impl LogBuffer {
    /// 创建指定容量的缓冲；容量为 0 时按 1 处理。
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            next_id: 1,
            entries: VecDeque::new(),
        }
    }

    /// 缓冲容量。
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// 当前条目数。
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// 是否为空。
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 最近一次分配的条目 id；尚未写入任何条目时为 0。
    pub fn last_id(&self) -> u64 {
        self.next_id.saturating_sub(1)
    }

    /// 按插入顺序迭代当前保留的条目。
    pub fn iter(&self) -> impl Iterator<Item = &LogEntry> {
        self.entries.iter()
    }

    /// 追加一条日志，使用当前系统时间（毫秒），返回分配到的 id。
    pub fn push(
        &mut self,
        level: LogLevel,
        target: &'static str,
        torrent: Option<TorrentId>,
        message: impl AsRef<str>,
    ) -> u64 {
        self.push_at(now_ms(), level, target, torrent, message)
    }

    /// 追加一条日志并使用注入的时间戳（毫秒），返回分配到的 id。
    pub fn push_at(
        &mut self,
        ts_ms: i64,
        level: LogLevel,
        target: &'static str,
        torrent: Option<TorrentId>,
        message: impl AsRef<str>,
    ) -> u64 {
        self.push_entry_at(ts_ms, level, target, torrent, message)
            .id
    }

    /// 追加一条日志，使用当前系统时间（毫秒），返回完整条目。
    pub fn push_entry(
        &mut self,
        level: LogLevel,
        target: &'static str,
        torrent: Option<TorrentId>,
        message: impl AsRef<str>,
    ) -> LogEntry {
        self.push_entry_at(now_ms(), level, target, torrent, message)
    }

    /// 追加一条日志并使用注入的时间戳（毫秒），返回完整条目。
    pub fn push_entry_at(
        &mut self,
        ts_ms: i64,
        level: LogLevel,
        target: &'static str,
        torrent: Option<TorrentId>,
        message: impl AsRef<str>,
    ) -> LogEntry {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        let entry = LogEntry {
            id,
            ts_ms,
            level,
            target,
            torrent,
            message: truncate_message(message.as_ref()),
        };
        if self.entries.len() >= self.capacity {
            self.entries.pop_front();
        }
        self.entries.push_back(entry.clone());
        entry
    }

    /// 返回 `id > since_id` 的全部条目（按 id 升序）。
    pub fn since_id(&self, since_id: u64) -> Vec<LogEntry> {
        self.entries
            .iter()
            .filter(|entry| entry.id > since_id)
            .cloned()
            .collect()
    }

    /// 返回 `id > since_id` 且 `level >= min_level` 的条目。
    pub fn query(&self, since_id: u64, min_level: LogLevel) -> Vec<LogEntry> {
        self.entries
            .iter()
            .filter(|entry| entry.id > since_id && entry.level >= min_level)
            .cloned()
            .collect()
    }

    /// 按任务过滤：返回指定任务的条目（同时应用 `since_id` 与 `min_level`）。
    pub fn filter_torrent(
        &self,
        torrent: TorrentId,
        since_id: u64,
        min_level: LogLevel,
    ) -> Vec<LogEntry> {
        self.entries
            .iter()
            .filter(|entry| {
                entry.id > since_id && entry.level >= min_level && entry.torrent == Some(torrent)
            })
            .cloned()
            .collect()
    }

    /// 按关键字过滤消息（大小写不敏感的子串匹配），同时应用 `since_id` 与 `min_level`。
    pub fn filter_keyword(
        &self,
        keyword: &str,
        since_id: u64,
        min_level: LogLevel,
    ) -> Vec<LogEntry> {
        let needle = keyword.to_lowercase();
        self.entries
            .iter()
            .filter(|entry| {
                entry.id > since_id
                    && entry.level >= min_level
                    && entry.message.to_lowercase().contains(&needle)
            })
            .cloned()
            .collect()
    }

    /// 清空缓冲（不重置 id 计数器）。
    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

impl Default for LogBuffer {
    fn default() -> Self {
        Self::new(DEFAULT_LOG_CAPACITY)
    }
}

/// 默认日志文件路径：`<root>/logs/rust_torrent.log`。
pub fn default_log_path(root: impl AsRef<Path>) -> PathBuf {
    root.as_ref()
        .join(DEFAULT_LOG_DIR_NAME)
        .join(DEFAULT_LOG_FILE_NAME)
}

/// 第 `index` 个轮转备份的路径（`index >= 1`，例如 `.1`、`.2`）。
pub fn backup_path(path: &Path, index: usize) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(format!(".{index}"));
    PathBuf::from(os)
}

/// 将日志条目格式化为单行文本（不含末尾换行）；消息中的 CR/LF 会被转义为 `\r`/`\n`。
pub fn format_log_line(entry: &LogEntry) -> String {
    let ts = match chrono::DateTime::<chrono::Utc>::from_timestamp_millis(entry.ts_ms) {
        Some(dt) => dt.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string(),
        None => format!("{}ms", entry.ts_ms),
    };
    let message = entry.message.replace('\r', "\\r").replace('\n', "\\n");
    match entry.torrent {
        Some(id) => format!(
            "{ts} [{}] {} [torrent {}]: {}",
            entry.level.as_str().to_ascii_uppercase(),
            entry.target,
            id.0,
            message
        ),
        None => format!(
            "{ts} [{}] {}: {}",
            entry.level.as_str().to_ascii_uppercase(),
            entry.target,
            message
        ),
    }
}

/// 追加写入日志文件的输出端，支持按大小轮转。
///
/// - 默认单文件 10 MiB、保留 `.1` 与 `.2` 两个备份（见 [`DEFAULT_LOG_FILE_MAX_BYTES`]、
///   [`DEFAULT_LOG_FILE_BACKUPS`]）。
/// - 打开时若当前文件已存在，会恢复其大小并继续追加；若已达上限则立即轮转。
/// - 单行本身超过上限时仍完整写入，下一次写入前触发轮转。
/// - 所有 IO 失败都返回 `io::Error`，不 panic。
#[derive(Debug)]
pub struct LogFileSink {
    path: PathBuf,
    max_bytes: u64,
    backups: usize,
    file: Option<File>,
    written: u64,
}

impl LogFileSink {
    /// 以默认上限（10 MiB）和默认备份数（2）打开或创建日志文件。
    pub fn open(path: impl AsRef<Path>) -> io::Result<Self> {
        Self::with_limits(path, DEFAULT_LOG_FILE_MAX_BYTES, DEFAULT_LOG_FILE_BACKUPS)
    }

    /// 以自定义大小上限与备份数量打开或创建日志文件。
    /// `max_bytes` 为 0 时按 1 处理；`backups == 0` 表示不保留备份（轮转时直接删除当前文件）。
    pub fn with_limits(path: impl AsRef<Path>, max_bytes: u64, backups: usize) -> io::Result<Self> {
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        let mut sink = Self {
            path,
            max_bytes: max_bytes.max(1),
            backups,
            file: None,
            written: 0,
        };
        sink.ensure_open()?;
        if sink.written >= sink.max_bytes {
            sink.rotate()?;
        }
        Ok(sink)
    }

    /// 当前文件路径。
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 当前文件大小上限（字节）。
    pub fn max_bytes(&self) -> u64 {
        self.max_bytes
    }

    /// 保留的备份数量。
    pub fn backups(&self) -> usize {
        self.backups
    }

    /// 当前文件已写入的字节数。
    pub fn current_size(&self) -> u64 {
        self.written
    }

    fn ensure_open(&mut self) -> io::Result<()> {
        if self.file.is_none() {
            let file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.path)?;
            let len = file.metadata()?.len();
            self.file = Some(file);
            self.written = len;
        }
        Ok(())
    }

    /// 立即执行一次轮转：删除最旧备份，备份依次后移，当前文件变为 `.1`，并新建当前文件。
    pub fn rotate(&mut self) -> io::Result<()> {
        // 先关闭当前句柄，Windows 下否则无法重命名/删除已打开文件。
        self.file = None;
        if self.backups > 0 {
            let oldest = backup_path(&self.path, self.backups);
            if oldest.exists() {
                fs::remove_file(&oldest)?;
            }
            for index in (1..self.backups).rev() {
                let from = backup_path(&self.path, index);
                if from.exists() {
                    let to = backup_path(&self.path, index + 1);
                    fs::rename(&from, &to)?;
                }
            }
            if self.path.exists() {
                let to = backup_path(&self.path, 1);
                fs::rename(&self.path, &to)?;
            }
        } else if self.path.exists() {
            fs::remove_file(&self.path)?;
        }
        self.ensure_open()
    }

    /// 写入一行并在末尾追加换行符；必要时在写入前轮转。
    pub fn write_line(&mut self, line: &str) -> io::Result<()> {
        let mut data = Vec::with_capacity(line.len() + 1);
        data.extend_from_slice(line.as_bytes());
        data.push(b'\n');
        let len = u64::try_from(data.len()).map_or(u64::MAX, |n| n);

        self.ensure_open()?;
        if self.written > 0
            && (self.written >= self.max_bytes || self.written.saturating_add(len) > self.max_bytes)
        {
            self.rotate()?;
        }

        let result = match self.file.as_mut() {
            Some(file) => file.write_all(&data).and_then(|()| file.flush()),
            None => Err(io::Error::other("log file is not open")),
        };
        if let Err(err) = result {
            // 让下一次写入重新打开并读取真实大小，避免状态漂移。
            self.file = None;
            return Err(err);
        }
        self.written = self.written.saturating_add(len);
        Ok(())
    }

    /// 写入一条结构化日志（格式见 [`format_log_line`]）。
    pub fn write_entry(&mut self, entry: &LogEntry) -> io::Result<()> {
        self.write_line(&format_log_line(entry))
    }

    /// 依次写入多条日志；遇到第一个错误即返回。
    pub fn write_entries(&mut self, entries: &[LogEntry]) -> io::Result<()> {
        for entry in entries {
            self.write_entry(entry)?;
        }
        Ok(())
    }

    /// 刷新底层文件。
    pub fn flush(&mut self) -> io::Result<()> {
        match self.file.as_mut() {
            Some(file) => file.flush(),
            None => Ok(()),
        }
    }
}

/// 日志服务：组合内存环形缓冲与可选的文件输出端。
///
/// [`push`](Self::push) 总是先写入缓冲（超长消息由 [`LogBuffer`] 截断），
/// 若已安装 [`LogFileSink`] 则同时追加到日志文件。落盘/刷新失败只累加
/// [`sink_failures`](Self::sink_failures) 计数，不返回错误且不会 panic。
#[derive(Debug)]
pub struct LogService {
    buffer: LogBuffer,
    sink: Option<LogFileSink>,
    sink_failures: u64,
}

impl LogService {
    /// 创建指定缓冲容量的日志服务，初始不安装文件输出端。
    pub fn new(capacity: usize) -> Self {
        Self {
            buffer: LogBuffer::new(capacity),
            sink: None,
            sink_failures: 0,
        }
    }

    /// 安装或移除文件输出端；替换 sink 不清空缓冲与失败计数。
    pub fn set_sink(&mut self, sink: Option<LogFileSink>) {
        self.sink = sink;
    }

    /// 当前是否已安装文件输出端。
    pub fn has_sink(&self) -> bool {
        self.sink.is_some()
    }

    /// 写入一条日志：先进入环形缓冲并返回条目，再尝试写入文件。
    ///
    /// 文件写入失败时仅累加失败计数（饱和加法），不 panic。
    pub fn push(
        &mut self,
        level: LogLevel,
        target: &'static str,
        torrent: Option<TorrentId>,
        message: &str,
    ) -> LogEntry {
        let entry = self.buffer.push_entry(level, target, torrent, message);
        if let Some(sink) = self.sink.as_mut() {
            if sink.write_entry(&entry).is_err() {
                self.sink_failures = self.sink_failures.saturating_add(1);
            }
        }
        entry
    }

    /// 返回 `id > since_id` 且 `level >= min_level` 的条目（按 id 升序）。
    pub fn query(&self, since_id: u64, min_level: LogLevel) -> Vec<LogEntry> {
        self.buffer.query(since_id, min_level)
    }

    /// 刷新文件输出端；未安装 sink 时为空操作。
    pub fn flush(&mut self) {
        if let Some(sink) = self.sink.as_mut() {
            if sink.flush().is_err() {
                self.sink_failures = self.sink_failures.saturating_add(1);
            }
        }
    }

    /// 返回当前缓冲保留的全部条目（按 id 升序）。
    pub fn entries_snapshot(&self) -> Vec<LogEntry> {
        self.buffer.iter().cloned().collect()
    }

    /// 累计的文件输出失败次数。
    pub fn sink_failures(&self) -> u64 {
        self.sink_failures
    }
}

impl Default for LogService {
    fn default() -> Self {
        Self::new(DEFAULT_LOG_CAPACITY)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let seq = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "rust_torrent_m6_log_{}_{}_{}",
                std::process::id(),
                seq,
                tag
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).expect("create temp dir");
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn entry(id: u64, ts_ms: i64, level: LogLevel, message: &str) -> LogEntry {
        LogEntry {
            id,
            ts_ms,
            level,
            target: "test",
            torrent: Some(TorrentId(1)),
            message: message.to_owned(),
        }
    }

    #[test]
    fn log_ring_buffer_evicts_oldest_and_supports_since_id() {
        let mut buf = LogBuffer::new(3);
        assert!(buf.is_empty());
        assert_eq!(buf.capacity(), 3);
        assert_eq!(buf.last_id(), 0);

        for i in 0..5u64 {
            let id = buf.push_at(
                1_000 + i as i64,
                LogLevel::Info,
                "test",
                Some(TorrentId(1)),
                format!("msg-{i}"),
            );
            assert_eq!(id, i + 1);
        }
        assert_eq!(buf.len(), 3);
        assert_eq!(buf.last_id(), 5);

        let all = buf.since_id(0);
        assert_eq!(all.iter().map(|e| e.id).collect::<Vec<_>>(), vec![3, 4, 5]);
        assert_eq!(
            all.iter().map(|e| e.message.as_str()).collect::<Vec<_>>(),
            vec!["msg-2", "msg-3", "msg-4"]
        );
        assert_eq!(all[0].ts_ms, 1_002);

        assert_eq!(
            buf.since_id(3).iter().map(|e| e.id).collect::<Vec<_>>(),
            vec![4, 5]
        );
        assert_eq!(
            buf.since_id(4).iter().map(|e| e.id).collect::<Vec<_>>(),
            vec![5]
        );
        assert!(buf.since_id(5).is_empty());

        let id = buf.push_at(42, LogLevel::Info, "test", None, "x");
        assert_eq!(id, 6);
        assert_eq!(buf.since_id(5).len(), 1);
        assert_eq!(buf.since_id(5)[0].ts_ms, 42);

        // 默认构造容量为 10_000，且 push 使用当前时间
        let mut default_buf = LogBuffer::default();
        assert_eq!(default_buf.capacity(), DEFAULT_LOG_CAPACITY);
        let id = default_buf.push(LogLevel::Info, "test", None, "now");
        assert_eq!(id, 1);
        let pushed = default_buf.since_id(0);
        assert_eq!(pushed.len(), 1);
        assert!(pushed[0].ts_ms > 0);

        default_buf.clear();
        assert!(default_buf.is_empty());
        assert_eq!(default_buf.last_id(), 1);
    }

    #[test]
    fn log_level_filters_and_auxiliary_queries() {
        let mut buf = LogBuffer::new(16);
        buf.push_at(1, LogLevel::Debug, "a", Some(TorrentId(1)), "debug hello");
        buf.push_at(2, LogLevel::Info, "a", Some(TorrentId(2)), "info world");
        buf.push_at(3, LogLevel::Warn, "b", Some(TorrentId(1)), "warn HELLO");
        buf.push_at(4, LogLevel::Error, "b", None, "error failed");

        assert_eq!(buf.query(0, LogLevel::Debug).len(), 4);
        assert_eq!(buf.query(0, LogLevel::Info).len(), 3);
        assert_eq!(buf.query(0, LogLevel::Warn).len(), 2);
        assert_eq!(buf.query(0, LogLevel::Error).len(), 1);
        assert_eq!(
            buf.query(2, LogLevel::Warn)
                .iter()
                .map(|e| e.id)
                .collect::<Vec<_>>(),
            vec![3, 4]
        );
        assert_eq!(buf.query(0, LogLevel::Info)[0].level, LogLevel::Info);

        assert_eq!(
            buf.filter_torrent(TorrentId(1), 0, LogLevel::Debug)
                .iter()
                .map(|e| e.id)
                .collect::<Vec<_>>(),
            vec![1, 3]
        );
        assert!(
            buf.filter_torrent(TorrentId(2), 0, LogLevel::Warn)
                .is_empty()
        );

        assert_eq!(
            buf.filter_keyword("hello", 0, LogLevel::Debug)
                .iter()
                .map(|e| e.id)
                .collect::<Vec<_>>(),
            vec![1, 3]
        );
        assert_eq!(
            buf.filter_keyword("HELLO", 0, LogLevel::Warn)
                .iter()
                .map(|e| e.id)
                .collect::<Vec<_>>(),
            vec![3]
        );
        assert!(buf.filter_keyword("missing", 0, LogLevel::Debug).is_empty());

        assert!(LogLevel::Debug < LogLevel::Info);
        assert!(LogLevel::Info < LogLevel::Warn);
        assert!(LogLevel::Warn < LogLevel::Error);
        assert_eq!(LogLevel::default(), LogLevel::Info);

        let json = serde_json::to_string(&LogLevel::Warn).expect("serialize level");
        assert_eq!(json, "\"warn\"");
        let back: LogLevel = serde_json::from_str("\"warn\"").expect("deserialize level");
        assert_eq!(back, LogLevel::Warn);
        assert_eq!(LogLevel::parse("WARNING"), Some(LogLevel::Warn));
        assert_eq!(LogLevel::parse("bogus"), None);
        assert_eq!(LogLevel::Error.to_string(), "error");
    }

    #[test]
    fn log_message_is_truncated() {
        let exact = "a".repeat(MAX_MESSAGE_BYTES);
        assert_eq!(truncate_message(&exact), exact);

        let too_long = "b".repeat(MAX_MESSAGE_BYTES + 100);
        let truncated = truncate_message(&too_long);
        assert!(truncated.len() <= MAX_MESSAGE_BYTES);
        assert!(truncated.ends_with(TRUNCATION_SUFFIX));

        // 3 字节 UTF-8 字符跨越预算边界时不得 panic，且保持字符完整
        let multibyte = "中".repeat(3000);
        let truncated = truncate_message(&multibyte);
        assert!(truncated.len() <= MAX_MESSAGE_BYTES);
        assert!(truncated.ends_with(TRUNCATION_SUFFIX));
        let prefix = truncated
            .strip_suffix(TRUNCATION_SUFFIX)
            .expect("truncation suffix");
        assert!(prefix.chars().all(|c| c == '中'));
        assert_eq!(prefix.len() % 3, 0);

        // 4 字节 UTF-8 字符
        let emoji = "😀".repeat(2000);
        let truncated = truncate_message(&emoji);
        assert!(truncated.len() <= MAX_MESSAGE_BYTES);
        assert!(truncated.ends_with(TRUNCATION_SUFFIX));
        let prefix = truncated
            .strip_suffix(TRUNCATION_SUFFIX)
            .expect("truncation suffix");
        assert!(prefix.chars().all(|c| c == '😀'));

        // 通过缓冲写入同样不 panic，且落盘格式保持单行
        let mut buf = LogBuffer::new(4);
        let id = buf.push(LogLevel::Warn, "test", None, "😀".repeat(5000));
        assert_eq!(id, 1);
        let entries = buf.since_id(0);
        assert_eq!(entries.len(), 1);
        assert!(entries[0].message.len() <= MAX_MESSAGE_BYTES);
        assert!(entries[0].message.ends_with(TRUNCATION_SUFFIX));
        let line = format_log_line(&entry(1, 0, LogLevel::Info, "line1\nline2"));
        assert!(!line.contains('\n'));
        assert!(line.contains("line1\\nline2"));
    }

    #[test]
    fn log_file_rotates_at_size_limit() {
        let dir = TempDir::new("rotate");
        let path = dir.path().join("rust_torrent.log");
        let max_bytes = 256u64;
        let sample = entry(1, 1_700_000_000_000, LogLevel::Info, "entry-00");
        let line_len = u64::try_from(format_log_line(&sample).len()).expect("line len") + 1;
        let per_file = usize::try_from(max_bytes / line_len).expect("per file lines");
        assert!(per_file >= 2, "test requires at least 2 lines per file");
        let total = per_file * 5;

        let mut sink = LogFileSink::with_limits(&path, max_bytes, 2).expect("open sink");
        assert_eq!(sink.path(), path.as_path());
        assert_eq!(sink.max_bytes(), max_bytes);
        assert_eq!(sink.backups(), 2);
        for i in 0..total {
            let e = entry(
                i as u64 + 1,
                1_700_000_000_000 + i as i64,
                LogLevel::Info,
                &format!("entry-{i:02}"),
            );
            sink.write_entry(&e).expect("write entry");
        }
        sink.flush().expect("flush");

        let current = fs::read_to_string(&path).expect("read current");
        let backup1_path = backup_path(&path, 1);
        let backup2_path = backup_path(&path, 2);
        let backup3_path = backup_path(&path, 3);
        let backup1 = fs::read_to_string(&backup1_path).expect("read .1");
        let backup2 = fs::read_to_string(&backup2_path).expect("read .2");
        assert!(!backup3_path.exists());

        let last_base = total - per_file;
        assert!(current.contains(&format!("entry-{last_base:02}")));
        assert!(current.contains(&format!("entry-{:02}", total - 1)));
        assert!(!current.contains(&format!("entry-{:02}", last_base - 1)));

        let b1_base = last_base - per_file;
        assert!(backup1.contains(&format!("entry-{b1_base:02}")));
        assert!(!backup1.contains(&format!("entry-{:02}", b1_base - 1)));

        let b2_base = b1_base - per_file;
        assert!(backup2.contains(&format!("entry-{b2_base:02}")));
        assert!(!backup2.contains(&format!("entry-{:02}", b2_base - 1)));

        let all = format!("{current}{backup1}{backup2}");
        assert!(!all.contains("entry-00"));
        assert!(!all.contains(&format!("entry-{:02}", b2_base - 1)));

        for p in [&path, &backup1_path, &backup2_path] {
            let len = fs::metadata(p).expect("metadata").len();
            assert!(len <= max_bytes, "file {p:?} exceeds limit: {len}");
        }
    }

    #[test]
    fn log_file_appends_and_recovers_existing_size() {
        let dir = TempDir::new("append");
        let path = default_log_path(dir.path());
        assert_eq!(path, dir.path().join("logs").join("rust_torrent.log"));

        let mut sink = LogFileSink::open(&path).expect("open sink");
        let first = LogEntry {
            id: 1,
            ts_ms: 1_700_000_000_000,
            level: LogLevel::Error,
            target: "tracker",
            torrent: None,
            message: "first line".to_owned(),
        };
        sink.write_entry(&first).expect("write first");
        drop(sink);

        let mut sink = LogFileSink::open(&path).expect("reopen sink");
        let second = LogEntry {
            id: 2,
            ts_ms: 1_700_000_001_000,
            level: LogLevel::Warn,
            target: "peer",
            torrent: Some(TorrentId(9)),
            message: "second\nline".to_owned(),
        };
        sink.write_entries(&[second]).expect("write second");
        sink.flush().expect("flush");
        let content = fs::read_to_string(&path).expect("read log");
        let lines: Vec<&str> = content.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].contains(" [ERROR] tracker: first line"));
        assert!(lines[1].contains(" [WARN] peer [torrent 9]: second\\nline"));

        // 启动时若已有文件达到上限，应立即轮转而不是继续增长
        fs::write(&path, "x".repeat(100)).expect("write oversized file");
        let sink = LogFileSink::with_limits(&path, 64, 2).expect("open oversized");
        assert_eq!(fs::metadata(&path).expect("meta").len(), 0);
        assert_eq!(sink.current_size(), 0);
        let backup = fs::read_to_string(backup_path(&path, 1)).expect("read backup");
        assert_eq!(backup.len(), 100);
        drop(sink);
    }

    #[test]
    fn log_file_io_errors_are_returned() {
        let dir = TempDir::new("errors");
        let path = dir.path().join("not_a_file");
        fs::create_dir_all(&path).expect("create dir at log path");
        let result = LogFileSink::open(&path);
        assert!(result.is_err(), "opening a directory as log file must fail");
    }

    #[test]
    fn log_service_push_and_query_respects_since_id_and_min_level() {
        let mut service = LogService::new(16);
        assert!(!service.has_sink());
        assert_eq!(service.sink_failures(), 0);
        assert!(service.entries_snapshot().is_empty());

        let first = service.push(LogLevel::Debug, "test", Some(TorrentId(1)), "debug one");
        assert_eq!(first.id, 1);
        assert_eq!(first.level, LogLevel::Debug);
        assert_eq!(first.target, "test");
        assert_eq!(first.torrent, Some(TorrentId(1)));
        assert_eq!(first.message, "debug one");
        assert!(first.ts_ms > 0);

        let second = service.push(LogLevel::Info, "test", None, "info two");
        assert_eq!(second.id, 2);
        let third = service.push(LogLevel::Warn, "test", Some(TorrentId(2)), "warn three");
        assert_eq!(third.id, 3);
        let fourth = service.push(LogLevel::Error, "test", None, "error four");
        assert_eq!(fourth.id, 4);

        let all = service.entries_snapshot();
        assert_eq!(
            all.iter().map(|e| e.id).collect::<Vec<_>>(),
            vec![1, 2, 3, 4]
        );

        assert_eq!(service.query(0, LogLevel::Debug).len(), 4);
        assert_eq!(service.query(0, LogLevel::Info).len(), 3);
        assert_eq!(
            service
                .query(0, LogLevel::Warn)
                .iter()
                .map(|e| e.id)
                .collect::<Vec<_>>(),
            vec![3, 4]
        );
        assert_eq!(
            service
                .query(2, LogLevel::Info)
                .iter()
                .map(|e| e.id)
                .collect::<Vec<_>>(),
            vec![3, 4]
        );
        assert!(service.query(4, LogLevel::Debug).is_empty());
        assert!(
            service
                .query(0, LogLevel::Error)
                .iter()
                .all(|e| e.level == LogLevel::Error)
        );

        // 超长消息经 LogService 写入同样被截断，且不 panic
        let long = service.push(
            LogLevel::Info,
            "test",
            None,
            &"x".repeat(MAX_MESSAGE_BYTES + 10),
        );
        assert!(long.message.len() <= MAX_MESSAGE_BYTES);
        assert!(long.message.ends_with(TRUNCATION_SUFFIX));
        assert_eq!(service.entries_snapshot().len(), 5);

        // 默认构造容量为 DEFAULT_LOG_CAPACITY
        let service = LogService::default();
        assert!(!service.has_sink());
        assert!(service.entries_snapshot().is_empty());
    }

    #[test]
    fn log_service_writes_to_sink_and_flushes() {
        let dir = TempDir::new("service");
        let path = dir.path().join("rust_torrent.log");

        let mut service = LogService::new(8);
        assert!(!service.has_sink());
        service.flush(); // 未安装 sink 时为空操作
        assert_eq!(service.sink_failures(), 0);

        let sink = LogFileSink::open(&path).expect("open sink");
        service.set_sink(Some(sink));
        assert!(service.has_sink());

        let first = service.push(LogLevel::Info, "session", Some(TorrentId(5)), "started");
        let second = service.push(LogLevel::Error, "disk", None, "write\nfailed");
        assert_eq!(first.id, 1);
        assert_eq!(second.id, 2);
        service.flush();
        assert_eq!(service.sink_failures(), 0);

        let content = fs::read_to_string(&path).expect("read log file");
        let lines: Vec<&str> = content.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].contains("[INFO] session [torrent 5]: started"));
        assert!(lines[1].contains("[ERROR] disk: write\\nfailed"));
        assert_eq!(service.entries_snapshot().len(), 2);

        // 移除 sink 后不再写文件，但缓冲仍继续记录
        service.set_sink(None);
        assert!(!service.has_sink());
        let third = service.push(LogLevel::Warn, "session", None, "after detach");
        assert_eq!(third.id, 3);
        service.flush();
        let content_after = fs::read_to_string(&path).expect("read log file after detach");
        assert_eq!(content_after, content);
        assert_eq!(service.entries_snapshot().len(), 3);
    }
}
