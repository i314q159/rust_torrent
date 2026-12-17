//! 累计统计模块（M6 Task 7）。
//!
//! 时间与单位约定：
//! - `last_completed_at`：Unix 纪元以来的毫秒数（`i64`，与日志 `ts_ms` 一致）。
//! - `seeding_seconds` / `total_uptime_seconds`：秒。
//! - `uploaded`、`downloaded`、`session_downloaded`、`session_uploaded`：字节。
//!
//! 所有累加方法均使用饱和加法，达到 `u64::MAX` 后不再回绕。
//! [`TaskStats`] 与 [`GlobalStats`] 均支持 serde 序列化并标注 `#[serde(default)]`，
//! 缺字段的旧文件可反序列化为默认值（用于 resume 与 `stats.json`）。
#![allow(dead_code)]

use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use super::TorrentId;

/// 当前 Unix 时间（毫秒），用于填充 `last_completed_at` 等时间戳。
pub fn unix_now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| {
        i64::try_from(d.as_millis()).map_or(i64::MAX, |ms| ms)
    })
}

/// 每任务累计统计（可写入 resume 文件）。
///
/// `last_completed_at` 单位为 Unix 毫秒（`None` 表示尚未完成过）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TaskStats {
    /// 累计上传字节数。
    pub uploaded: u64,
    /// 累计下载字节数。
    pub downloaded: u64,
    /// 累计做种时长（秒）。
    pub seeding_seconds: u64,
    /// 累计完成次数。
    pub completed_count: u64,
    /// 最近一次完成时间（Unix 毫秒）。
    pub last_completed_at: Option<i64>,
}

impl TaskStats {
    /// 创建全零统计。
    pub fn new() -> Self {
        Self::default()
    }

    /// 累加上传/下载增量（饱和加法），参数顺序为 `(uploaded, downloaded)`。
    pub fn apply_delta(&mut self, uploaded: u64, downloaded: u64) {
        self.uploaded = self.uploaded.saturating_add(uploaded);
        self.downloaded = self.downloaded.saturating_add(downloaded);
    }

    /// 累加做种时长（秒，饱和加法）。
    pub fn add_seeding_seconds(&mut self, seconds: u64) {
        self.seeding_seconds = self.seeding_seconds.saturating_add(seconds);
    }

    /// 仅当 `seeding` 为真时累加做种时长；返回本次实际增加的秒数。
    pub fn tick_seeding(&mut self, seeding: bool, elapsed_seconds: u64) -> u64 {
        if !seeding {
            return 0;
        }
        let before = self.seeding_seconds;
        self.add_seeding_seconds(elapsed_seconds);
        self.seeding_seconds - before
    }

    /// 记录一次完成：`completed_count` 加一，并更新最近完成时间（保持单调不减）。
    pub fn record_completed(&mut self, at_ms: i64) {
        self.completed_count = self.completed_count.saturating_add(1);
        self.last_completed_at = Some(self.last_completed_at.map_or(at_ms, |prev| prev.max(at_ms)));
    }

    /// 以当前系统时间记录一次完成。
    pub fn record_completed_now(&mut self) {
        self.record_completed(unix_now_ms());
    }

    /// 累计上传与下载字节数之和（饱和加法）。
    pub fn total_transferred(&self) -> u64 {
        self.uploaded.saturating_add(self.downloaded)
    }
}

/// 全局累计统计（持久化为 `stats.json`）。
///
/// `session_*` 字段按计划命名，重启后从 `stats.json` 恢复并继续累计。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GlobalStats {
    /// 累计下载字节数。
    pub session_downloaded: u64,
    /// 累计上传字节数。
    pub session_uploaded: u64,
    /// 累计运行时长（秒）。
    pub total_uptime_seconds: u64,
    /// 累计添加任务数。
    pub torrents_added: u64,
    /// 累计完成任务数。
    pub torrents_completed: u64,
}

impl GlobalStats {
    /// 创建全零统计。
    pub fn new() -> Self {
        Self::default()
    }

    /// 累加上传/下载增量（饱和加法），参数顺序为 `(uploaded, downloaded)`。
    pub fn apply_delta(&mut self, uploaded: u64, downloaded: u64) {
        self.session_uploaded = self.session_uploaded.saturating_add(uploaded);
        self.session_downloaded = self.session_downloaded.saturating_add(downloaded);
    }

    /// 累加运行时长（秒，饱和加法）。
    pub fn add_uptime(&mut self, seconds: u64) {
        self.total_uptime_seconds = self.total_uptime_seconds.saturating_add(seconds);
    }

    /// 记录添加了一个任务（饱和加一）。
    pub fn record_torrent_added(&mut self) {
        self.torrents_added = self.torrents_added.saturating_add(1);
    }

    /// 记录完成了一个任务（饱和加一）。
    pub fn record_torrent_completed(&mut self) {
        self.torrents_completed = self.torrents_completed.saturating_add(1);
    }

    /// 序列化为格式化 JSON（`stats.json`）。
    pub fn to_json_pretty(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    /// 从 JSON 文本反序列化。
    pub fn from_json(json: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(json)
    }
}

/// 导出/展示用的每任务统计行（任务 id + 名称 + 累计统计）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TaskStatsRow {
    pub id: TorrentId,
    pub name: String,
    pub stats: TaskStats,
}

impl TaskStatsRow {
    pub fn new(id: TorrentId, name: impl Into<String>, stats: TaskStats) -> Self {
        Self {
            id,
            name: name.into(),
            stats,
        }
    }
}

/// 文本导出中转义名称：包裹双引号，转义 `\`、`"`，并将换行/回车写成 `\n`/`\r`。
fn text_escape(field: &str) -> String {
    let mut out = String::with_capacity(field.len() + 2);
    out.push('"');
    for ch in field.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

/// RFC 4180 风格 CSV 字段转义：含逗号、双引号、CR、LF 时用双引号包裹并双写内部双引号。
fn csv_escape(field: &str) -> String {
    let needs_quotes = field
        .chars()
        .any(|ch| matches!(ch, ',' | '"' | '\n' | '\r'));
    if !needs_quotes {
        return field.to_owned();
    }
    let mut out = String::with_capacity(field.len() + 2);
    out.push('"');
    for ch in field.chars() {
        if ch == '"' {
            out.push('"');
        }
        out.push(ch);
    }
    out.push('"');
    out
}

fn format_last_completed_text(value: Option<i64>) -> String {
    value.map_or_else(|| "-".to_owned(), |ms| ms.to_string())
}

fn format_last_completed_csv(value: Option<i64>) -> String {
    value.map_or_else(String::new, |ms| ms.to_string())
}

/// 将全局与每任务统计导出为可读文本，包含全部字段。
///
/// 每任务名称使用 [`text_escape`] 转义；`last_completed_at` 为 `None` 时显示 `-`。
pub fn export_stats_text(global: &GlobalStats, tasks: &[TaskStatsRow]) -> String {
    let mut out = String::new();
    out.push_str("Rust Torrent Statistics\n");
    out.push_str(&format!(
        "session_downloaded: {}\n",
        global.session_downloaded
    ));
    out.push_str(&format!("session_uploaded: {}\n", global.session_uploaded));
    out.push_str(&format!(
        "total_uptime_seconds: {}\n",
        global.total_uptime_seconds
    ));
    out.push_str(&format!("torrents_added: {}\n", global.torrents_added));
    out.push_str(&format!(
        "torrents_completed: {}\n",
        global.torrents_completed
    ));
    out.push_str("\nTasks:\n");
    for row in tasks {
        out.push_str(&format!(
            "id={} name={} uploaded={} downloaded={} seeding_seconds={} completed_count={} last_completed_at={}\n",
            row.id.0,
            text_escape(&row.name),
            row.stats.uploaded,
            row.stats.downloaded,
            row.stats.seeding_seconds,
            row.stats.completed_count,
            format_last_completed_text(row.stats.last_completed_at),
        ));
    }
    out
}

/// CSV 表头；每个数据行共 13 列。
pub const STATS_CSV_HEADER: &str = "scope,id,name,uploaded,downloaded,seeding_seconds,completed_count,last_completed_at,session_downloaded,session_uploaded,total_uptime_seconds,torrents_added,torrents_completed";

/// 将全局与每任务统计导出为 CSV，包含全部字段。
///
/// 首行为 [`STATS_CSV_HEADER`]；随后是一行 `scope=global`（仅全局列有值），
/// 再按给定顺序为每个任务输出一行 `scope=task`（仅任务列有值）。
/// 任务名使用 [`csv_escape`] 转义；`last_completed_at` 为 `None` 时输出空字段。
pub fn export_stats_csv(global: &GlobalStats, tasks: &[TaskStatsRow]) -> String {
    let mut out = String::new();
    out.push_str(STATS_CSV_HEADER);
    out.push('\n');

    let global_fields = [
        "global".to_owned(),
        String::new(),
        String::new(),
        String::new(),
        String::new(),
        String::new(),
        String::new(),
        String::new(),
        global.session_downloaded.to_string(),
        global.session_uploaded.to_string(),
        global.total_uptime_seconds.to_string(),
        global.torrents_added.to_string(),
        global.torrents_completed.to_string(),
    ];
    out.push_str(&global_fields.join(","));
    out.push('\n');

    for row in tasks {
        let fields = [
            "task".to_owned(),
            row.id.0.to_string(),
            csv_escape(&row.name),
            row.stats.uploaded.to_string(),
            row.stats.downloaded.to_string(),
            row.stats.seeding_seconds.to_string(),
            row.stats.completed_count.to_string(),
            format_last_completed_csv(row.stats.last_completed_at),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
        ];
        out.push_str(&fields.join(","));
        out.push('\n');
    }
    out
}

/// 会话级统计快照：全局累计统计与每任务累计统计行。
///
/// 导出方法委托给 [`export_stats_text`] 与 [`export_stats_csv`]。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionStats {
    pub global: GlobalStats,
    pub tasks: Vec<TaskStatsRow>,
}

impl SessionStats {
    /// 导出为可读文本（格式同 [`export_stats_text`]）。
    pub fn export_text(&self) -> String {
        export_stats_text(&self.global, &self.tasks)
    }

    /// 导出为 CSV（格式同 [`export_stats_csv`]）。
    pub fn export_csv(&self) -> String {
        export_stats_csv(&self.global, &self.tasks)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stats_accumulate_and_persist_across_restart() {
        let mut global = GlobalStats::new();
        global.apply_delta(100, 250);
        global.add_uptime(60);
        global.record_torrent_added();
        global.record_torrent_added();
        global.record_torrent_completed();
        assert_eq!(global.session_uploaded, 100);
        assert_eq!(global.session_downloaded, 250);
        assert_eq!(global.total_uptime_seconds, 60);
        assert_eq!(global.torrents_added, 2);
        assert_eq!(global.torrents_completed, 1);

        // JSON 往返后继续累计（模拟重启恢复）
        let json = global.to_json_pretty().expect("serialize global json");
        let restored = GlobalStats::from_json(&json).expect("deserialize global json");
        assert_eq!(restored, global);
        let mut resumed = restored;
        resumed.apply_delta(5, 7);
        resumed.add_uptime(9);
        assert_eq!(resumed.session_uploaded, 105);
        assert_eq!(resumed.session_downloaded, 257);
        assert_eq!(resumed.total_uptime_seconds, 69);

        // TOML 往返
        let toml_text = toml::to_string(&resumed).expect("serialize global toml");
        let from_toml: GlobalStats = toml::from_str(&toml_text).expect("deserialize global toml");
        assert_eq!(from_toml, resumed);

        // 缺失字段使用默认值
        let partial: GlobalStats =
            serde_json::from_str(r#"{"torrents_added": 4}"#).expect("partial global json");
        assert_eq!(partial.torrents_added, 4);
        assert_eq!(partial.session_downloaded, 0);
        assert_eq!(partial.total_uptime_seconds, 0);
        let empty: GlobalStats = serde_json::from_str("{}").expect("empty global json");
        assert_eq!(empty, GlobalStats::default());

        // 每任务累计与持久化
        let mut task = TaskStats::new();
        task.apply_delta(10, 20);
        task.add_seeding_seconds(30);
        task.record_completed(1_700_000_000_000);
        assert_eq!(task.uploaded, 10);
        assert_eq!(task.downloaded, 20);
        assert_eq!(task.seeding_seconds, 30);
        assert_eq!(task.completed_count, 1);
        assert_eq!(task.last_completed_at, Some(1_700_000_000_000));
        assert_eq!(task.total_transferred(), 30);

        let task_json = serde_json::to_string(&task).expect("serialize task json");
        let task_back: TaskStats = serde_json::from_str(&task_json).expect("deserialize task json");
        assert_eq!(task_back, task);
        let task_toml = toml::to_string(&task).expect("serialize task toml");
        let task_from_toml: TaskStats = toml::from_str(&task_toml).expect("deserialize task toml");
        assert_eq!(task_from_toml, task);

        let task_partial: TaskStats =
            serde_json::from_str(r#"{"uploaded": 9}"#).expect("partial task json");
        assert_eq!(task_partial.uploaded, 9);
        assert_eq!(task_partial.downloaded, 0);
        assert_eq!(task_partial.last_completed_at, None);

        // 完成时间保持单调不减
        let mut monotonic = TaskStats::new();
        monotonic.record_completed(200);
        monotonic.record_completed(100);
        assert_eq!(monotonic.completed_count, 2);
        assert_eq!(monotonic.last_completed_at, Some(200));
        monotonic.record_completed_now();
        assert_eq!(monotonic.completed_count, 3);
        assert!(monotonic.last_completed_at.is_some());
    }

    #[test]
    fn stats_saturate_on_overflow() {
        let mut task = TaskStats {
            uploaded: u64::MAX - 5,
            downloaded: u64::MAX,
            seeding_seconds: u64::MAX - 1,
            completed_count: u64::MAX,
            last_completed_at: None,
        };
        task.apply_delta(100, 100);
        assert_eq!(task.uploaded, u64::MAX);
        assert_eq!(task.downloaded, u64::MAX);
        task.add_seeding_seconds(10);
        assert_eq!(task.seeding_seconds, u64::MAX);
        task.record_completed(42);
        assert_eq!(task.completed_count, u64::MAX);
        assert_eq!(task.last_completed_at, Some(42));
        assert_eq!(task.total_transferred(), u64::MAX);

        let mut global = GlobalStats {
            session_downloaded: u64::MAX,
            session_uploaded: u64::MAX - 1,
            total_uptime_seconds: u64::MAX - 2,
            torrents_added: u64::MAX,
            torrents_completed: u64::MAX - 1,
        };
        global.apply_delta(5, 5);
        global.add_uptime(10);
        global.record_torrent_added();
        global.record_torrent_completed();
        assert_eq!(global.session_uploaded, u64::MAX);
        assert_eq!(global.session_downloaded, u64::MAX);
        assert_eq!(global.total_uptime_seconds, u64::MAX);
        assert_eq!(global.torrents_added, u64::MAX);
        assert_eq!(global.torrents_completed, u64::MAX);
    }

    #[test]
    fn per_task_seeding_seconds_increases_only_while_seeding() {
        let mut stats = TaskStats::default();
        assert_eq!(stats.tick_seeding(true, 10), 10);
        assert_eq!(stats.seeding_seconds, 10);
        assert_eq!(stats.tick_seeding(false, 30), 0);
        assert_eq!(stats.seeding_seconds, 10);
        stats.add_seeding_seconds(5);
        assert_eq!(stats.seeding_seconds, 15);
        assert_eq!(stats.tick_seeding(true, 0), 0);
        assert_eq!(stats.seeding_seconds, 15);

        // 接近上限时返回实际增加量
        stats.seeding_seconds = u64::MAX - 3;
        assert_eq!(stats.tick_seeding(true, 10), 3);
        assert_eq!(stats.seeding_seconds, u64::MAX);
        assert_eq!(stats.tick_seeding(true, 10), 0);
        assert_eq!(stats.seeding_seconds, u64::MAX);
    }

    #[test]
    fn stats_export_matches_accumulated_values() {
        let mut global = GlobalStats::new();
        global.apply_delta(1_000, 2_000);
        global.add_uptime(3_600);
        global.record_torrent_added();
        global.record_torrent_added();
        global.record_torrent_completed();

        let mut task = TaskStats::new();
        task.apply_delta(500, 700);
        task.add_seeding_seconds(90);
        task.record_completed(1_700_000_123_456);
        let rows = vec![
            TaskStatsRow::new(TorrentId(7), "Comma, \"Quote\"\nLine", task.clone()),
            TaskStatsRow::new(TorrentId(8), "plain", TaskStats::default()),
        ];

        let text = export_stats_text(&global, &rows);
        assert!(text.contains("session_downloaded: 2000"));
        assert!(text.contains("session_uploaded: 1000"));
        assert!(text.contains("total_uptime_seconds: 3600"));
        assert!(text.contains("torrents_added: 2"));
        assert!(text.contains("torrents_completed: 1"));
        assert!(text.contains("id=7"));
        assert!(text.contains("uploaded=500"));
        assert!(text.contains("downloaded=700"));
        assert!(text.contains("seeding_seconds=90"));
        assert!(text.contains("completed_count=1"));
        assert!(text.contains("last_completed_at=1700000123456"));
        assert!(text.contains("name=\"Comma, \\\"Quote\\\"\\nLine\""));
        assert!(text.contains("id=8"));
        assert!(text.contains("name=\"plain\""));
        assert!(text.contains("last_completed_at=-"));

        let csv = export_stats_csv(&global, &rows);
        assert_eq!(
            csv.lines().next(),
            Some(STATS_CSV_HEADER),
            "CSV header must be complete"
        );
        let global_line = csv.lines().nth(1).expect("global csv row");
        assert_eq!(global_line, "global,,,,,,,,2000,1000,3600,2,1");
        assert!(
            csv.contains("task,7,\"Comma, \"\"Quote\"\"\nLine\",500,700,90,1,1700000123456,,,,,")
        );
        assert!(csv.contains("task,8,plain,0,0,0,0,,,,,,"));

        // 空任务列表也能导出全局字段
        let empty_text = export_stats_text(&global, &[]);
        assert!(empty_text.contains("torrents_completed: 1"));
        let empty_csv = export_stats_csv(&global, &[]);
        assert_eq!(empty_csv.lines().count(), 2);
    }

    #[test]
    fn session_stats_exports_accumulated_values() {
        let mut global = GlobalStats::new();
        global.apply_delta(123, 456);
        global.add_uptime(78);
        global.record_torrent_added();
        global.record_torrent_completed();

        let mut task = TaskStats::new();
        task.apply_delta(11, 22);
        task.add_seeding_seconds(33);
        task.record_completed(1_700_000_000_000);

        let stats = SessionStats {
            global,
            tasks: vec![TaskStatsRow::new(TorrentId(3), "alpha,beta", task)],
        };
        assert_eq!(stats.clone(), stats);
        assert_eq!(
            SessionStats::default(),
            SessionStats {
                global: GlobalStats::default(),
                tasks: Vec::new(),
            }
        );

        let text = stats.export_text();
        assert!(text.contains("session_downloaded: 456"));
        assert!(text.contains("session_uploaded: 123"));
        assert!(text.contains("total_uptime_seconds: 78"));
        assert!(text.contains("torrents_added: 1"));
        assert!(text.contains("torrents_completed: 1"));
        assert!(text.contains("id=3"));
        assert!(text.contains("name=\"alpha,beta\""));
        assert!(text.contains("uploaded=11"));
        assert!(text.contains("downloaded=22"));
        assert!(text.contains("seeding_seconds=33"));
        assert!(text.contains("completed_count=1"));
        assert!(text.contains("last_completed_at=1700000000000"));
        assert_eq!(text, export_stats_text(&stats.global, &stats.tasks));

        let csv = stats.export_csv();
        assert_eq!(csv.lines().next(), Some(STATS_CSV_HEADER));
        assert!(csv.contains("global,,,,,,,,456,123,78,1,1"));
        assert!(csv.contains("task,3,\"alpha,beta\",11,22,33,1,1700000000000,,,,,"));
        assert_eq!(csv, export_stats_csv(&stats.global, &stats.tasks));

        // 默认行与空统计同样可导出
        let empty_row = TaskStatsRow::default();
        assert_eq!(empty_row.id, TorrentId(0));
        assert_eq!(empty_row.name, "");
        assert_eq!(empty_row.stats, TaskStats::default());
    }
}
