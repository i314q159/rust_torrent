//! 日志面板与统计对话框：日志级别 / 关键字 / 任务过滤、虚拟化列表与文本导出；
//! 统计对话框展示全局累计、每任务表格与用 egui::Painter 绘制的简易柱状图
//! （不引入任何图表库）。

use std::path::PathBuf;

use chrono::{Local, TimeZone};
use eframe::egui;
use egui_extras::{Column, TableBuilder};
use tokio::sync::oneshot;
use tokio::sync::oneshot::error::TryRecvError;

use crate::session::{
    LogEntry, LogLevel, SessionClient, SessionError, SessionStats, TaskStatsRow, TorrentId,
};

use super::dialogs::UiNotice;
use super::format;
use super::paths;
use super::strings;
use super::theme;
use super::i18n::{t, t_static};

/// 日志列表行高（像素）。
const LOG_ROW_HEIGHT: f32 = 20.0;
/// 日志导出的文件名（写入应用数据目录）。
const LOG_EXPORT_FILE: &str = "rust_torrent_logs.txt";
/// 统计文本导出的文件名（写入应用数据目录）。
const STATS_TEXT_FILE: &str = "rust_torrent_stats.txt";
/// 统计 CSV 导出的文件名（写入应用数据目录）。
const STATS_CSV_FILE: &str = "rust_torrent_stats.csv";
/// 统计表格各列宽度（内部宽度，不含 cell margin）。
const STATS_COL_NAME_WIDTH: f32 = 220.0;
const STATS_COL_UPLOADED_WIDTH: f32 = 90.0;
const STATS_COL_DOWNLOADED_WIDTH: f32 = 90.0;
const STATS_COL_SEEDING_WIDTH: f32 = 90.0;
const STATS_COL_COMPLETED_WIDTH: f32 = 70.0;
/// 柱状图高度（像素）。
const CHART_HEIGHT: f32 = 140.0;

/// 日志级别显示文本。
fn level_text(level: LogLevel) -> &'static str {
    match level {
        LogLevel::Debug => t_static(strings::LOG_LEVEL_DEBUG),
        LogLevel::Info => t_static(strings::LOG_LEVEL_INFO),
        LogLevel::Warn => t_static(strings::LOG_LEVEL_WARN),
        LogLevel::Error => t_static(strings::LOG_LEVEL_ERROR),
    }
}

/// 日志时间戳格式化（本地时间）。
fn format_timestamp(ts_ms: i64) -> String {
    Local
        .timestamp_millis_opt(ts_ms)
        .single()
        .map(|value| value.format("%Y-%m-%d %H:%M:%S").to_string())
        .unwrap_or_default()
}

/// 日志面板状态：过滤条件、条目快照与在途回执。
pub struct LogPanelState {
    /// 日志条目（按 id 升序）。
    pub entries: Vec<LogEntry>,
    /// 最低显示级别（同时下发给会话，控制记录级别）。
    pub min_level: LogLevel,
    /// 关键字过滤（匹配消息 / 来源；留空表示不过滤）。
    pub keyword: String,
    /// 任务过滤（`None` 表示全部任务）。
    pub task_filter: Option<TorrentId>,
    /// 是否有命令在途。
    pub busy: bool,
    /// 已查询到的最大日志 id（下次增量查询的起点）。
    last_id: u64,
    /// 是否已执行过一次查询。
    loaded: bool,
    pending_logs: Option<oneshot::Receiver<Vec<LogEntry>>>,
    pending_level: Option<oneshot::Receiver<Result<(), SessionError>>>,
}

impl Default for LogPanelState {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            min_level: LogLevel::Info,
            keyword: String::new(),
            task_filter: None,
            busy: false,
            last_id: 0,
            loaded: false,
            pending_logs: None,
            pending_level: None,
        }
    }
}

impl LogPanelState {
    /// 是否有命令在途。
    fn has_pending(&self) -> bool {
        self.pending_logs.is_some() || self.pending_level.is_some()
    }

    /// 过滤后的日志条目（级别由会话侧过滤，这里再做关键字与任务过滤）。
    pub fn filtered(&self) -> Vec<&LogEntry> {
        let keyword = self.keyword.trim().to_lowercase();
        self.entries
            .iter()
            .filter(|entry| {
                if let Some(task) = self.task_filter
                    && entry.torrent != Some(task)
                {
                    return false;
                }
                if keyword.is_empty() {
                    return true;
                }
                entry.message.to_lowercase().contains(&keyword)
                    || entry.target.to_lowercase().contains(&keyword)
            })
            .collect()
    }

    /// 把当前过滤后的日志导出为文本。
    pub fn export_text(&self) -> String {
        let mut lines = Vec::new();
        for entry in self.filtered() {
            lines.push(format!(
                "{} [{}] {} {}",
                format_timestamp(entry.ts_ms),
                level_text(entry.level),
                entry.target,
                entry.message
            ));
        }
        lines.join("\n")
    }
}

/// 统计对话框状态：统计快照与在途回执。
pub struct StatsDialogState {
    /// 对话框是否打开。
    pub open: bool,
    /// 统计快照。
    pub stats: SessionStats,
    /// 是否有命令在途。
    pub busy: bool,
    /// 是否已查询过一次。
    loaded: bool,
    pending_stats: Option<oneshot::Receiver<SessionStats>>,
    pending_export_text: Option<oneshot::Receiver<String>>,
    pending_export_csv: Option<oneshot::Receiver<String>>,
}

impl Default for StatsDialogState {
    fn default() -> Self {
        Self {
            open: false,
            stats: SessionStats::default(),
            busy: false,
            loaded: false,
            pending_stats: None,
            pending_export_text: None,
            pending_export_csv: None,
        }
    }
}

impl StatsDialogState {
    /// 打开统计对话框。
    pub fn open_new(&mut self) {
        self.open = true;
        self.loaded = false;
    }

    /// 是否有命令在途。
    fn has_pending(&self) -> bool {
        self.pending_stats.is_some()
            || self.pending_export_text.is_some()
            || self.pending_export_csv.is_some()
    }
}

/// 渲染日志面板。
pub fn show_log_panel(
    ui: &mut egui::Ui,
    state: &mut LogPanelState,
    client: &SessionClient,
    tasks: &[(TorrentId, String)],
    notices: &mut Vec<UiNotice>,
) {
    poll_log_pending(state, notices);
    if !state.loaded {
        state.loaded = true;
        request_logs(state, client);
    }
    ui.horizontal(|ui| {
        ui.label(t(strings::LOG_LEVEL));
        let selected = state.min_level;
        egui::ComboBox::from_id_salt("log_level_combo")
            .selected_text(level_text(selected))
            .show_ui(ui, |ui| {
                for level in [
                    LogLevel::Debug,
                    LogLevel::Info,
                    LogLevel::Warn,
                    LogLevel::Error,
                ] {
                    ui.selectable_value(&mut state.min_level, level, level_text(level));
                }
            });
        ui.label(t(strings::LOG_KEYWORD));
        ui.text_edit_singleline(&mut state.keyword);
        ui.label(t(strings::LOG_TASK));
        let task_label = state
            .task_filter
            .and_then(|id| tasks.iter().find(|(task, _)| *task == id))
            .map(|(_, name)| name.clone())
            .unwrap_or_else(|| t(strings::LOG_ALL_TASKS));
        egui::ComboBox::from_id_salt("log_task_combo")
            .selected_text(task_label)
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut state.task_filter, None, t(strings::LOG_ALL_TASKS));
                for (id, name) in tasks {
                    ui.selectable_value(&mut state.task_filter, Some(*id), name.as_str());
                }
            });
        if ui
            .add_enabled(!state.busy, egui::Button::new(t(strings::LOG_EXPORT)))
            .clicked()
        {
            export_logs(state, notices);
        }
    });
    if state.busy {
        ui.label(t(strings::LOG_BUSY));
    }
    let entries = state.filtered();
    if entries.is_empty() {
        ui.label(t(strings::LOG_NO_ENTRIES));
        return;
    }
    // 虚拟化：只渲染可见行。
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show_rows(ui, LOG_ROW_HEIGHT, entries.len(), |ui, range| {
            for index in range {
                let Some(entry) = entries.get(index) else {
                    continue;
                };
                ui.horizontal(|ui| {
                    ui.label(format_timestamp(entry.ts_ms));
                    ui.label(level_text(entry.level));
                    ui.label(entry.target);
                    ui.label(match entry.torrent {
                        Some(id) => id.0.to_string(),
                        None => t_static(strings::EMPTY_VALUE).to_owned(),
                    });
                    ui.label(entry.message.as_str());
                });
            }
        });
}

/// 渲染统计对话框。
pub fn show_stats_dialog(
    ctx: &egui::Context,
    state: &mut StatsDialogState,
    client: &SessionClient,
    notices: &mut Vec<UiNotice>,
) {
    poll_stats_pending(state, notices);
    if state.open && !state.loaded {
        state.loaded = true;
        if let Ok(receiver) = client.stats() {
            state.pending_stats = Some(receiver);
            state.busy = true;
        }
    }
    if !state.open {
        return;
    }
    let mut export_text = false;
    let mut export_csv = false;
    let mut close = false;
    let stats = state.stats.clone();
    egui::Window::new(t(strings::STATS_DIALOG_TITLE))
        .id(egui::Id::unique("rust_torrent_stats_dialog"))
        .collapsible(false)
        .resizable(true)
        .default_width(640.0)
        .default_height(520.0)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            show_global_stats(ui, &stats);
            ui.separator();
            show_task_stats(ui, &stats.tasks);
            ui.separator();
            show_bar_chart(ui, &stats.tasks);
            ui.horizontal(|ui| {
                if ui.button(t(strings::STATS_EXPORT_TEXT)).clicked() {
                    export_text = true;
                }
                if ui.button(t(strings::STATS_EXPORT_CSV)).clicked() {
                    export_csv = true;
                }
                if ui.button(t(strings::DIALOG_CLOSE)).clicked() {
                    close = true;
                }
            });
        });
    if close {
        state.open = false;
    }
    if export_text {
        request_export(state, client, ExportKind::Text, notices);
    }
    if export_csv {
        request_export(state, client, ExportKind::Csv, notices);
    }
}

/// 统计导出类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExportKind {
    Text,
    Csv,
}

/// 渲染全局累计统计。
fn show_global_stats(ui: &mut egui::Ui, stats: &SessionStats) {
    ui.strong(t(strings::STATS_GLOBAL));
    egui::Grid::new("stats_global_grid")
        .num_columns(2)
        .striped(true)
        .show(ui, |ui| {
            ui.label(t(strings::STATS_SESSION_DOWNLOADED));
            ui.label(format::format_size(stats.global.session_downloaded));
            ui.end_row();
            ui.label(t(strings::STATS_SESSION_UPLOADED));
            ui.label(format::format_size(stats.global.session_uploaded));
            ui.end_row();
            ui.label(t(strings::STATS_TOTAL_UPTIME));
            ui.label(format_duration(stats.global.total_uptime_seconds));
            ui.end_row();
            ui.label(t(strings::STATS_TORRENTS_ADDED));
            ui.label(stats.global.torrents_added.to_string());
            ui.end_row();
            ui.label(t(strings::STATS_TORRENTS_COMPLETED));
            ui.label(stats.global.torrents_completed.to_string());
            ui.end_row();
        });
}

/// 渲染每任务统计表格。
fn show_task_stats(ui: &mut egui::Ui, rows: &[TaskStatsRow]) {
    ui.strong(t(strings::STATS_TASKS));
    if rows.is_empty() {
        ui.label(t(strings::STATS_NO_TASKS));
        return;
    }
    let builder = TableBuilder::new(ui)
        .id_salt("stats_task_table")
        .striped(true)
        .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
        .column(Column::exact(STATS_COL_NAME_WIDTH))
        .column(Column::exact(STATS_COL_UPLOADED_WIDTH))
        .column(Column::exact(STATS_COL_DOWNLOADED_WIDTH))
        .column(Column::exact(STATS_COL_SEEDING_WIDTH))
        .column(Column::exact(STATS_COL_COMPLETED_WIDTH));
    builder
        .header(22.0, |mut header| {
            header.col(|ui| {
                ui.strong(t_static(strings::SEARCH_COL_NAME));
            });
            header.col(|ui| {
                ui.strong(t_static(strings::STATS_COL_UPLOADED));
            });
            header.col(|ui| {
                ui.strong(t_static(strings::STATS_COL_DOWNLOADED));
            });
            header.col(|ui| {
                ui.strong(t_static(strings::STATS_COL_SEEDING));
            });
            header.col(|ui| {
                ui.strong(t_static(strings::STATS_COL_COMPLETED));
            });
        })
        .body(|body| {
            body.rows(22.0, rows.len(), |mut row| {
                let index = row.index();
                let Some(entry) = rows.get(index) else {
                    return;
                };
                row.col(|ui| {
                    ui.label(entry.name.as_str());
                });
                row.col(|ui| {
                    ui.label(format::format_size(entry.stats.uploaded));
                });
                row.col(|ui| {
                    ui.label(format::format_size(entry.stats.downloaded));
                });
                row.col(|ui| {
                    ui.label(format_duration(entry.stats.seeding_seconds));
                });
                row.col(|ui| {
                    ui.label(entry.stats.completed_count.to_string());
                });
            });
        });
}

/// 渲染简易柱状图（用 egui::Painter 直接绘制，不引入图表库）。
///
/// 柱高按各任务累计下载量相对最大值缩放；无数据时显示空态提示。
fn show_bar_chart(ui: &mut egui::Ui, rows: &[TaskStatsRow]) {
    ui.strong(t(strings::STATS_CHART));
    if rows.is_empty() {
        ui.label(t(strings::STATS_NO_TASKS));
        return;
    }
    let palette = theme::current(ui);
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), CHART_HEIGHT),
        egui::Sense::hover(),
    );
    // 悬停提示一次性给出全部任务的下载量（避免在循环内移动 response）。
    response.on_hover_text(
        rows.iter()
            .map(|row| {
                format!(
                    "{}: {}",
                    row.name,
                    format::format_size(row.stats.downloaded)
                )
            })
            .collect::<Vec<String>>()
            .join("\n"),
    );
    let painter = ui.painter();
    painter.rect_filled(rect, 0.0, palette.base_bg);
    let max = rows
        .iter()
        .map(|row| row.stats.downloaded)
        .max()
        .unwrap_or(0);
    if max == 0 {
        ui.label(t(strings::STATS_NO_TASKS));
        return;
    }
    let slot = rect.width() / rows.len() as f32;
    let bar_width = (slot * 0.6).max(2.0);
    let baseline = rect.bottom();
    for (index, row) in rows.iter().enumerate() {
        let ratio = row.stats.downloaded as f32 / max as f32;
        let height = (ratio * (rect.height() - 18.0)).max(1.0);
        let center = rect.left() + slot * index as f32 + slot / 2.0;
        let bar = egui::Rect::from_min_max(
            egui::pos2(center - bar_width / 2.0, baseline - height),
            egui::pos2(center + bar_width / 2.0, baseline),
        );
        painter.rect_filled(bar, 2.0, palette.accent);
    }
    painter.hline(
        rect.x_range(),
        baseline,
        egui::Stroke::new(1.0, palette.border),
    );
}

/// 把秒数格式化为“时:分:秒”。
fn format_duration(seconds: u64) -> String {
    let hours = seconds / 3600;
    let minutes = (seconds % 3600) / 60;
    let secs = seconds % 60;
    format!("{hours}:{minutes:02}:{secs:02}")
}

/// 下发日志查询命令（按当前最低级别增量查询）。
fn request_logs(state: &mut LogPanelState, client: &SessionClient) {
    if let Ok(receiver) = client.logs(state.last_id, state.min_level) {
        state.pending_logs = Some(receiver);
        state.busy = true;
    }
    if let Ok(receiver) = client.set_log_level(state.min_level) {
        state.pending_level = Some(receiver);
    }
}

/// 把过滤后的日志写入应用数据目录。
fn export_logs(state: &LogPanelState, notices: &mut Vec<UiNotice>) {
    let path = paths::data_dir().join(LOG_EXPORT_FILE);
    match std::fs::write(&path, state.export_text()) {
        Ok(()) => notices.push(UiNotice {
            text: strings::logs_exported(&path.display().to_string()),
            is_error: false,
        }),
        Err(err) => notices.push(UiNotice {
            text: err.to_string(),
            is_error: true,
        }),
    }
}

/// 下发统计导出命令。
fn request_export(
    state: &mut StatsDialogState,
    client: &SessionClient,
    kind: ExportKind,
    notices: &mut Vec<UiNotice>,
) {
    let result = match kind {
        ExportKind::Text => client.export_stats_text(),
        ExportKind::Csv => client.export_stats_csv(),
    };
    match result {
        Ok(receiver) => {
            if kind == ExportKind::Text {
                state.pending_export_text = Some(receiver);
            } else {
                state.pending_export_csv = Some(receiver);
            }
            state.busy = true;
        }
        Err(err) => {
            state.busy = false;
            notices.push(UiNotice {
                text: err.to_string(),
                is_error: true,
            });
        }
    }
}

/// 轮询日志面板的在途回执。
fn poll_log_pending(state: &mut LogPanelState, notices: &mut Vec<UiNotice>) {
    if let Some(mut receiver) = state.pending_logs.take() {
        match receiver.try_recv() {
            Err(TryRecvError::Empty) => state.pending_logs = Some(receiver),
            Ok(entries) => {
                if let Some(last) = entries.iter().map(|entry| entry.id).max() {
                    state.last_id = state.last_id.max(last);
                }
                state.entries.extend(entries);
            }
            Err(TryRecvError::Closed) => {}
        }
    }
    if let Some(mut receiver) = state.pending_level.take() {
        match receiver.try_recv() {
            Err(TryRecvError::Empty) => state.pending_level = Some(receiver),
            Ok(Ok(())) => {}
            Ok(Err(err)) => {
                notices.push(UiNotice {
                    text: err.to_string(),
                    is_error: true,
                });
            }
            Err(TryRecvError::Closed) => {}
        }
    }
    state.busy = state.has_pending();
}

/// 轮询统计对话框的在途回执。
fn poll_stats_pending(state: &mut StatsDialogState, notices: &mut Vec<UiNotice>) {
    if let Some(mut receiver) = state.pending_stats.take() {
        match receiver.try_recv() {
            Err(TryRecvError::Empty) => state.pending_stats = Some(receiver),
            Ok(stats) => state.stats = stats,
            Err(TryRecvError::Closed) => {}
        }
    }
    if let Some(mut receiver) = state.pending_export_text.take() {
        match receiver.try_recv() {
            Err(TryRecvError::Empty) => state.pending_export_text = Some(receiver),
            Ok(text) => {
                let path = paths::data_dir().join(STATS_TEXT_FILE);
                match std::fs::write(&path, text) {
                    Ok(()) => notices.push(UiNotice {
                        text: strings::stats_exported(&path.display().to_string()),
                        is_error: false,
                    }),
                    Err(err) => notices.push(UiNotice {
                        text: err.to_string(),
                        is_error: true,
                    }),
                }
            }
            Err(TryRecvError::Closed) => {}
        }
    }
    if let Some(mut receiver) = state.pending_export_csv.take() {
        match receiver.try_recv() {
            Err(TryRecvError::Empty) => state.pending_export_csv = Some(receiver),
            Ok(text) => {
                let path = paths::data_dir().join(STATS_CSV_FILE);
                match std::fs::write(&path, text) {
                    Ok(()) => notices.push(UiNotice {
                        text: strings::stats_exported(&path.display().to_string()),
                        is_error: false,
                    }),
                    Err(err) => notices.push(UiNotice {
                        text: err.to_string(),
                        is_error: true,
                    }),
                }
            }
            Err(TryRecvError::Closed) => {}
        }
    }
    state.busy = state.has_pending();
}

/// 统计对话框的默认路径（供测试与外部调用检查）。
pub fn stats_export_paths() -> (PathBuf, PathBuf) {
    (
        paths::data_dir().join(STATS_TEXT_FILE),
        paths::data_dir().join(STATS_CSV_FILE),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{Session, SessionConfig};

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("build tokio runtime")
    }

    #[test]
    fn duration_is_formatted_as_hms() {
        assert_eq!(format_duration(0), "0:00:00");
        assert_eq!(format_duration(3661), "1:01:01");
        assert_eq!(format_duration(86_400), "24:00:00");
    }

    #[test]
    fn log_entries_are_filtered_by_keyword_and_task() {
        let mut state = LogPanelState::default();
        state.entries = vec![
            LogEntry {
                id: 1,
                ts_ms: 0,
                level: LogLevel::Info,
                target: "session",
                torrent: Some(TorrentId(7)),
                message: "task added: alpha".to_owned(),
            },
            LogEntry {
                id: 2,
                ts_ms: 0,
                level: LogLevel::Error,
                target: "tracker",
                torrent: None,
                message: "announce failed".to_owned(),
            },
        ];
        assert_eq!(state.filtered().len(), 2);
        state.keyword = "announce".to_owned();
        assert_eq!(state.filtered().len(), 1);
        state.keyword.clear();
        state.task_filter = Some(TorrentId(7));
        assert_eq!(state.filtered().len(), 1);
        state.task_filter = Some(TorrentId(9));
        assert!(state.filtered().is_empty());
    }

    #[test]
    fn exported_log_text_contains_filtered_entries_only() {
        let mut state = LogPanelState::default();
        state.entries = vec![LogEntry {
            id: 1,
            ts_ms: 0,
            level: LogLevel::Info,
            target: "session",
            torrent: None,
            message: "hello".to_owned(),
        }];
        let text = state.export_text();
        assert!(text.contains("hello"));
        assert!(text.contains("session"));
        state.keyword = "missing".to_owned();
        assert!(state.export_text().is_empty());
    }

    #[test]
    fn log_panel_and_stats_dialog_render_without_panic() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let client = SessionClient::spawn(Session::new(SessionConfig::default()));
        let ctx = egui::Context::default();
        let mut log_state = LogPanelState::default();
        let mut stats_state = StatsDialogState::default();
        stats_state.open_new();
        let mut notices: Vec<UiNotice> = Vec::new();
        let output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1120.0, 720.0),
                )),
                ..Default::default()
            },
            |ui| {
                show_log_panel(ui, &mut log_state, &client, &[], &mut notices);
                show_stats_dialog(ui.ctx(), &mut stats_state, &client, &mut notices);
            },
        );
        output.drop_without_applying_deltas();
    }
}

