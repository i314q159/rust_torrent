//! 任务 7 对话框：添加任务、设置与删除确认。
//!
//! 渲染函数与状态分离：每帧由 `TorrentApp::show_dialogs` 调用，异步命令均通过
//! `SessionClient` 的 oneshot 回执轮询完成，不阻塞 UI 线程；结果以 `UiNotice`
//! 返回给调用方转为 toast。

use std::path::PathBuf;

use eframe::egui;
use egui_file_dialog::FileDialog;
use tokio::sync::oneshot;
use tokio::sync::oneshot::error::TryRecvError;

use crate::session::{
    AddTorrentOptions, AddTorrentSource, FilePriority, SessionClient, SessionConfig, SessionError,
    TorrentId, TorrentInspection, parse_add_source,
};

use super::format;
use super::instance::StartupInput;
use super::integration;
use super::strings;

/// 对话框内联校验/错误文字颜色。
const ERROR_TEXT: egui::Color32 = egui::Color32::from_rgb(230, 100, 100);

/// 一条由对话框渲染产生的界面通知（由调用方转为 toast）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UiNotice {
    pub text: String,
    pub is_error: bool,
}

// ---------------------------------------------------------------------------
// 添加任务对话框
// ---------------------------------------------------------------------------

/// 启动参数/单实例转发预填入内容（Task 8 使用）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AddPrefill {
    pub text: Option<String>,
    pub file: Option<PathBuf>,
}

impl AddPrefill {
    /// 由启动参数/单实例转发的输入构造添加对话框预填内容。
    pub fn from_startup_input(input: &StartupInput) -> Self {
        match input {
            StartupInput::Magnet(text) | StartupInput::Url(text) => Self {
                text: Some(text.clone()),
                file: None,
            },
            StartupInput::TorrentFile(path) => Self {
                text: None,
                file: Some(path.clone()),
            },
        }
    }
}

/// 添加任务对话框状态。
pub struct AddDialogState {
    pub open: bool,
    pub text_source: String,
    pub selected_file: Option<PathBuf>,
    pub inspection: Option<TorrentInspection>,
    pub inspection_path: Option<PathBuf>,
    pub file_checks: Vec<bool>,
    pub save_path: String,
    pub start_now: bool,
    pub error: Option<String>,
    pub pending_add: Option<oneshot::Receiver<Result<TorrentId, SessionError>>>,
    pub pending_inspect: Option<oneshot::Receiver<Result<TorrentInspection, SessionError>>>,
    /// 重新打开对话框时从 `pending_add` 转存的历史在途回执：继续每帧轮询，
    /// 失败以通知（toast）反馈，成功不重复通知（由 TorrentAdded 事件 toast 反馈），
    /// 且不改动当前新对话框的表单/错误状态。
    detached_adds: Vec<oneshot::Receiver<Result<TorrentId, SessionError>>>,
    /// 重新打开对话框时从 `pending_inspect` 转存的历史在途回执：继续每帧轮询，
    /// 失败以通知反馈，成功结果直接丢弃（不覆盖新对话框的检视状态）。
    detached_inspects: Vec<oneshot::Receiver<Result<TorrentInspection, SessionError>>>,
    pub file_dialog: FileDialog,
    pub dir_dialog: FileDialog,
    /// 当前在途检视请求对应的文件路径（用于回包校验与记录 inspection_path）。
    pending_inspect_path: Option<PathBuf>,
    /// 预填文件时待下一帧发起的检视请求（避免在 open_with_prefill 中直接发命令）。
    pending_inspect_request: Option<PathBuf>,
}

fn new_torrent_file_dialog() -> FileDialog {
    FileDialog::new()
        .add_file_filter_extensions(strings::ADD_FILE_FILTER, vec![strings::ADD_FILE_FILTER_EXT])
        .default_file_filter(strings::ADD_FILE_FILTER)
}

impl Default for AddDialogState {
    fn default() -> Self {
        Self {
            open: false,
            text_source: String::new(),
            selected_file: None,
            inspection: None,
            inspection_path: None,
            file_checks: Vec::new(),
            save_path: String::new(),
            start_now: true,
            error: None,
            pending_add: None,
            pending_inspect: None,
            detached_adds: Vec::new(),
            detached_inspects: Vec::new(),
            file_dialog: new_torrent_file_dialog(),
            dir_dialog: FileDialog::new(),
            pending_inspect_path: None,
            pending_inspect_request: None,
        }
    }
}

impl AddDialogState {
    /// 重置表单字段；保留在途的 `pending_add` / `pending_inspect` 回执，
    /// 窗口关闭后仍由 `show_add_dialog` 继续轮询。
    fn reset_fields(&mut self) {
        self.text_source.clear();
        self.selected_file = None;
        self.inspection = None;
        self.inspection_path = None;
        self.file_checks.clear();
        self.save_path.clear();
        self.start_now = true;
        self.error = None;
        self.pending_inspect_request = None;
    }

    /// 关闭并重置表单；重建内部文件对话框以关闭可能仍显示的文件/目录选择窗口。
    /// 不丢弃在途回执，避免关闭窗口后丢失添加/检视结果（失败仍会以 toast 反馈）。
    fn reset_after_close(&mut self) {
        self.open = false;
        self.reset_fields();
        self.file_dialog = new_torrent_file_dialog();
        self.dir_dialog = FileDialog::new();
    }

    /// 打开添加对话框：重置表单字段；若上一轮添加/检视仍在途，把回执移入
    /// `detached_adds` / `detached_inspects` 继续轮询（失败仍以 toast 反馈），不丢弃。
    /// 保存路径取当前生效下载目录，默认立即开始。
    pub fn open_new(&mut self, settings: &SessionConfig) {
        if let Some(receiver) = self.pending_add.take() {
            self.detached_adds.push(receiver);
        }
        if let Some(receiver) = self.pending_inspect.take() {
            self.detached_inspects.push(receiver);
        }
        self.pending_inspect_path = None;
        self.reset_fields();
        self.open = true;
        let initial_dir = format::effective_download_dir(settings);
        self.save_path = initial_dir.display().to_string();
        if !initial_dir.as_os_str().is_empty() {
            self.file_dialog.config_mut().initial_directory = initial_dir.clone();
            self.dir_dialog.config_mut().initial_directory = initial_dir;
        }
    }

    /// 以启动参数/单实例转发内容预填并打开；文件预填在下一帧渲染时发起检视。
    pub fn open_with_prefill(&mut self, settings: &SessionConfig, prefill: AddPrefill) {
        self.open_new(settings);
        if let Some(file) = prefill.file {
            self.selected_file = Some(file.clone());
            self.pending_inspect_request = Some(file);
        }
        if let Some(text) = prefill.text {
            self.text_source = text;
        }
    }

    /// 已检视完成且与当前选择一致的文件路径（文件模式提交使用）。
    fn inspected_file(&self) -> Option<&PathBuf> {
        match (&self.selected_file, &self.inspection, &self.inspection_path) {
            (Some(selected), Some(_), Some(inspected)) if selected == inspected => Some(selected),
            _ => None,
        }
    }
}

/// 文件复选框勾选状态转文件优先级：勾选 → Normal，未勾选 → Skip。
pub fn priorities_from_checks(checks: &[bool]) -> Vec<FilePriority> {
    checks
        .iter()
        .map(|&checked| {
            if checked {
                FilePriority::Normal
            } else {
                FilePriority::Skip
            }
        })
        .collect()
}

/// 解析 `min..=max` 范围内的 u16 整数字段。
pub fn parse_u16_in_range(text: &str, min: u16, max: u16) -> Result<u16, String> {
    let trimmed = text.trim();
    let invalid = || strings::invalid_int_range(min, max);
    if trimmed.is_empty() {
        return Err(invalid());
    }
    let value: u16 = trimmed.parse().map_err(|_| invalid())?;
    if value < min || value > max {
        return Err(invalid());
    }
    Ok(value)
}

/// 解析 `min..=max` 范围内的 usize 整数字段。
pub fn parse_usize_in_range(text: &str, min: usize, max: usize) -> Result<usize, String> {
    let trimmed = text.trim();
    let invalid = || strings::invalid_int_range(min, max);
    if trimmed.is_empty() {
        return Err(invalid());
    }
    let value: usize = trimmed.parse().map_err(|_| invalid())?;
    if value < min || value > max {
        return Err(invalid());
    }
    Ok(value)
}

/// 解析 KiBL/s 限速：空串或 `0` 视为不限速（`None`）；非负整数 KiB/s 换算为字节/秒，
/// 乘法溢出、负数或非数字均报错。
pub fn parse_kib_limit(text: &str) -> Result<Option<u64>, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed == "0" {
        return Ok(None);
    }
    let kib: u64 = trimmed.parse().map_err(|err: std::num::ParseIntError| {
        if matches!(err.kind(), std::num::IntErrorKind::PosOverflow) {
            strings::NUMBER_TOO_LARGE.to_owned()
        } else {
            strings::INVALID_NON_NEGATIVE_INT.to_owned()
        }
    })?;
    if kib == 0 {
        return Ok(None);
    }
    kib.checked_mul(1024)
        .map(Some)
        .ok_or_else(|| strings::NUMBER_TOO_LARGE.to_owned())
}

fn clear_inspection(state: &mut AddDialogState) {
    state.selected_file = None;
    state.inspection = None;
    state.inspection_path = None;
    state.file_checks.clear();
    state.pending_inspect = None;
    state.pending_inspect_path = None;
}

fn begin_inspect(state: &mut AddDialogState, client: &SessionClient, path: PathBuf) {
    state.inspection = None;
    state.inspection_path = None;
    state.file_checks.clear();
    state.selected_file = Some(path.clone());
    state.error = None;
    match client.inspect_torrent(path.clone()) {
        Ok(receiver) => {
            state.pending_inspect = Some(receiver);
            state.pending_inspect_path = Some(path);
        }
        Err(err) => {
            clear_inspection(state);
            state.error = Some(strings::inspect_failed(&err.to_string()));
        }
    }
}

fn poll_inspect(state: &mut AddDialogState, notices: &mut Vec<UiNotice>) {
    let Some(mut receiver) = state.pending_inspect.take() else {
        return;
    };
    let path = state.pending_inspect_path.take();
    match receiver.try_recv() {
        Err(TryRecvError::Empty) => {
            state.pending_inspect = Some(receiver);
            state.pending_inspect_path = path;
        }
        Ok(Ok(inspection)) => {
            let Some(path) = path else {
                return;
            };
            // 窗口已关闭或用户已切换文件：丢弃过期的检视结果。
            if !state.open || state.selected_file.as_ref() != Some(&path) {
                return;
            }
            state.file_checks = vec![true; inspection.files.len()];
            state.inspection = Some(inspection);
            state.inspection_path = Some(path);
            state.error = None;
        }
        Ok(Err(err)) => {
            clear_inspection(state);
            let message = strings::inspect_failed(&err.to_string());
            state.error = Some(message.clone());
            // 窗口关闭时内联错误不可见，改为通知（toast）反馈。
            if !state.open {
                notices.push(UiNotice {
                    text: message,
                    is_error: true,
                });
            }
        }
        Err(TryRecvError::Closed) => {
            clear_inspection(state);
            let message = strings::command_failed(&SessionError::ChannelClosed.to_string());
            state.error = Some(message.clone());
            if !state.open {
                notices.push(UiNotice {
                    text: message,
                    is_error: true,
                });
            }
        }
    }
}

fn poll_add(state: &mut AddDialogState, notices: &mut Vec<UiNotice>) {
    let Some(mut receiver) = state.pending_add.take() else {
        return;
    };
    match receiver.try_recv() {
        Err(TryRecvError::Empty) => state.pending_add = Some(receiver),
        // 添加成功：关闭并重置表单；成功反馈统一由会话的 TorrentAdded 事件 toast 提供，
        // 这里不再重复推送对话框通知。窗口关闭后才到达的成功回执也按此处理。
        Ok(Ok(_id)) => state.reset_after_close(),
        Ok(Err(err)) => {
            let message = strings::add_failed(&err.to_string());
            state.error = Some(message.clone());
            notices.push(UiNotice {
                text: message,
                is_error: true,
            });
        }
        Err(TryRecvError::Closed) => {
            let message = strings::command_failed(&SessionError::ChannelClosed.to_string());
            state.error = Some(message.clone());
            notices.push(UiNotice {
                text: message,
                is_error: true,
            });
        }
    }
}

/// 轮询重新打开对话框时转存的历史添加回执：就绪项消费，未就绪项保留继续轮询。
/// 成功不推送对话框通知（统一由会话 TorrentAdded 事件 toast 反馈），
/// 失败/通道关闭以错误通知（toast）反馈；不改动当前对话框的表单或内联错误。
fn poll_detached_adds(state: &mut AddDialogState, notices: &mut Vec<UiNotice>) {
    let mut remaining = Vec::new();
    for mut receiver in state.detached_adds.drain(..) {
        match receiver.try_recv() {
            Err(TryRecvError::Empty) => remaining.push(receiver),
            Ok(Ok(_id)) => {}
            Ok(Err(err)) => notices.push(UiNotice {
                text: strings::add_failed(&err.to_string()),
                is_error: true,
            }),
            Err(TryRecvError::Closed) => notices.push(UiNotice {
                text: strings::command_failed(&SessionError::ChannelClosed.to_string()),
                is_error: true,
            }),
        }
    }
    state.detached_adds = remaining;
}

/// 轮询重新打开对话框时转存的历史检视回执：就绪项消费，未就绪项保留继续轮询。
/// 成功结果丢弃（不覆盖新对话框的检视状态），失败/通道关闭以错误通知（toast）反馈。
fn poll_detached_inspects(state: &mut AddDialogState, notices: &mut Vec<UiNotice>) {
    let mut remaining = Vec::new();
    for mut receiver in state.detached_inspects.drain(..) {
        match receiver.try_recv() {
            Err(TryRecvError::Empty) => remaining.push(receiver),
            Ok(Ok(_inspection)) => {}
            Ok(Err(err)) => notices.push(UiNotice {
                text: strings::inspect_failed(&err.to_string()),
                is_error: true,
            }),
            Err(TryRecvError::Closed) => notices.push(UiNotice {
                text: strings::command_failed(&SessionError::ChannelClosed.to_string()),
                is_error: true,
            }),
        }
    }
    state.detached_inspects = remaining;
}

/// 添加任务提交意图：来源（文件/磁力/URL）与已确定的选项。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddRequest {
    pub source: AddTorrentSource,
    pub options: AddTorrentOptions,
}

/// 由添加对话框状态构造提交意图并完成全部校验（不发送命令，便于单元测试）。
///
/// - 保存路径去空白后不能为空；
/// - 已检视完成的文件优先走文件模式：`file_priorities = priorities_from_checks(file_checks)`；
/// - 否则要求文本源非空并解析为磁力链接或 http(s) URL，文件优先级为空向量；
/// - `start_paused = !start_now`；
/// - 检视仍在进行时阻止提交。
pub fn build_add_request(state: &AddDialogState) -> Result<AddRequest, String> {
    let save_text = state.save_path.trim();
    if save_text.is_empty() {
        return Err(strings::ADD_SAVE_PATH_REQUIRED.to_owned());
    }
    let options = |file_priorities: Vec<FilePriority>| AddTorrentOptions {
        save_path: PathBuf::from(save_text),
        file_priorities,
        start_paused: !state.start_now,
        ..Default::default()
    };
    if let Some(path) = state.inspected_file().cloned() {
        let priorities = priorities_from_checks(&state.file_checks);
        return Ok(AddRequest {
            source: AddTorrentSource::File(path),
            options: options(priorities),
        });
    }
    if state.pending_inspect.is_some() {
        return Err(strings::ADD_INSPECT_IN_PROGRESS.to_owned());
    }
    let trimmed = state.text_source.trim();
    if trimmed.is_empty() {
        return Err(strings::ADD_SOURCE_REQUIRED.to_owned());
    }
    match parse_add_source(trimmed) {
        Ok(source) => Ok(AddRequest {
            source,
            options: options(Vec::new()),
        }),
        Err(detail) => {
            if trimmed.to_ascii_lowercase().starts_with("magnet:") {
                // 磁力链接保留解析器给出的具体原因（已带中文前缀）。
                Err(strings::add_source_invalid(&detail))
            } else {
                // 非磁力/HTTP(S) 输入：session 的解析提示为英文，这里使用本地化固定文案。
                Err(strings::ADD_SOURCE_INVALID.to_owned())
            }
        }
    }
}

fn submit_add(state: &mut AddDialogState, client: &SessionClient) {
    state.error = None;
    if state.pending_add.is_some() {
        return;
    }
    match build_add_request(state) {
        Ok(request) => {
            let result = match request.source {
                AddTorrentSource::Magnet(magnet) => client.add_magnet(magnet, request.options),
                AddTorrentSource::Url(url) => client.add_torrent_url(url, request.options),
                AddTorrentSource::File(path) => client.add_torrent_file(path, request.options),
            };
            match result {
                Ok(receiver) => {
                    state.pending_add = Some(receiver);
                    state.error = None;
                }
                Err(err) => {
                    state.error = Some(strings::command_failed(&err.to_string()));
                }
            }
        }
        Err(message) => {
            state.error = Some(message);
        }
    }
}

/// 渲染添加任务对话框并推进其异步检视/添加命令；每帧调用。
///
/// 窗口关闭后仍继续轮询在途的 `pending_add` / `pending_inspect` 回执（关闭窗口不取消
/// 会话侧命令）：失败通过 `notices` 以 toast 反馈，检视结果在关闭状态下丢弃，
/// 添加成功由会话 `TorrentAdded` 事件 toast 反馈并静默关闭。
/// 重新打开对话框时转存到 detached 列表的历史回执同样每帧在此轮询（无论当前是否打开），
/// 旧添加失败会继续以错误 toast 反馈，旧添加成功不重复通知、不关闭/重置新对话框。
pub fn show_add_dialog(
    ctx: &egui::Context,
    state: &mut AddDialogState,
    client: &SessionClient,
    notices: &mut Vec<UiNotice>,
) {
    if let Some(path) = state.pending_inspect_request.take() {
        begin_inspect(state, client, path);
    }
    poll_inspect(state, notices);
    poll_add(state, notices);
    poll_detached_inspects(state, notices);
    poll_detached_adds(state, notices);
    if !state.open {
        return;
    }

    let mut open = true;
    let mut cancel = false;
    let mut submit = false;
    let _ = egui::Window::new(strings::ADD_DIALOG_TITLE)
        .open(&mut open)
        .collapsible(false)
        .resizable(true)
        .default_width(560.0)
        .show(ctx, |ui| {
            let AddDialogState {
                text_source,
                selected_file,
                inspection,
                file_checks,
                save_path,
                start_now,
                error,
                pending_add,
                pending_inspect,
                file_dialog,
                dir_dialog,
                ..
            } = state;

            ui.label(strings::ADD_SOURCE_LABEL);
            ui.add(
                egui::TextEdit::singleline(text_source)
                    .hint_text(strings::ADD_SOURCE_HINT)
                    .desired_width(f32::INFINITY),
            );
            ui.label(strings::ADD_SOURCE_HELP);
            ui.add_space(8.0);

            ui.horizontal(|ui| {
                ui.label(strings::ADD_FILE_LABEL);
                let inspecting = pending_inspect.is_some();
                if ui
                    .add_enabled(!inspecting, egui::Button::new(strings::ADD_CHOOSE_FILE))
                    .clicked()
                {
                    file_dialog.pick_file();
                }
                if inspecting {
                    ui.spinner();
                    ui.label(strings::ADD_INSPECTING);
                }
            });
            if let Some(path) = selected_file.as_ref() {
                ui.label(strings::add_selected_file(&path.display().to_string()));
            }
            if let Some(inspection) = inspection.as_ref() {
                ui.add_space(4.0);
                ui.label(strings::add_inspection_name(&inspection.name));
                ui.label(strings::add_inspection_size(&format::format_size(
                    inspection.total_length,
                )));
                ui.label(strings::add_inspection_hash(&inspection.info_hash));
                let selected_count = file_checks.iter().filter(|&&checked| checked).count();
                ui.horizontal(|ui| {
                    ui.label(strings::add_files_summary(
                        selected_count,
                        inspection.files.len(),
                    ));
                    if ui.button(strings::ADD_SELECT_ALL).clicked() {
                        for checked in file_checks.iter_mut() {
                            *checked = true;
                        }
                    }
                    if ui.button(strings::ADD_SELECT_NONE).clicked() {
                        for checked in file_checks.iter_mut() {
                            *checked = false;
                        }
                    }
                });
                if inspection.files.is_empty() {
                    ui.label(strings::ADD_NO_FILES);
                } else {
                    // 固定行高虚拟化（egui show_rows）：无论文件数多少，每帧仅实例化可见范围内的
                    // 文件行，保留复选框、路径、大小与全选/全不选行为。
                    let row_height = ui.spacing().interact_size.y.max(18.0);
                    egui::ScrollArea::vertical()
                        .id_salt("add_dialog_file_list")
                        .max_height(160.0)
                        .auto_shrink([false, true])
                        .show_rows(ui, row_height, inspection.files.len(), |ui, row_range| {
                            for index in row_range {
                                let Some(file) = inspection.files.get(index) else {
                                    continue;
                                };
                                #[cfg(test)]
                                probe::record_file_row_draw();
                                ui.allocate_ui_with_layout(
                                    egui::vec2(ui.available_width(), row_height),
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| {
                                        if let Some(checked) = file_checks.get_mut(index) {
                                            ui.checkbox(checked, "");
                                        }
                                        ui.add(egui::Label::new(file.path.as_str()).truncate());
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                ui.label(format::format_size(file.length));
                                            },
                                        );
                                    },
                                );
                            }
                        });
                }
            }
            ui.add_space(8.0);
            ui.separator();
            ui.horizontal(|ui| {
                ui.label(strings::ADD_SAVE_PATH_LABEL);
                ui.add(egui::TextEdit::singleline(save_path).desired_width(360.0));
                if ui.button(strings::DIALOG_BROWSE).clicked() {
                    dir_dialog.pick_directory();
                }
            });
            ui.checkbox(start_now, strings::ADD_START_NOW);
            if let Some(message) = error.as_ref() {
                ui.add_space(4.0);
                ui.colored_label(ERROR_TEXT, message.as_str());
            }
            ui.add_space(4.0);
            ui.separator();
            ui.horizontal(|ui| {
                let busy = pending_add.is_some();
                if ui
                    .add_enabled(!busy, egui::Button::new(strings::DIALOG_CONFIRM))
                    .clicked()
                {
                    submit = true;
                }
                if ui
                    .add_enabled(!busy, egui::Button::new(strings::DIALOG_CANCEL))
                    .clicked()
                {
                    cancel = true;
                }
                if busy {
                    ui.spinner();
                    ui.label(strings::ADD_SUBMITTING);
                }
            });
        });

    if cancel || !open {
        state.reset_after_close();
        return;
    }
    if submit {
        submit_add(state, client);
    }

    // 文件/目录选择窗口在同一帧内驱动并消费选择结果（选择窗口为模态，覆盖在添加窗口之上）。
    state.file_dialog.update(ctx);
    if let Some(path) = state.file_dialog.take_picked() {
        begin_inspect(state, client, path);
    }
    state.dir_dialog.update(ctx);
    if let Some(dir) = state.dir_dialog.take_picked() {
        state.save_path = dir.display().to_string();
        state.error = None;
    }
}

// ---------------------------------------------------------------------------
// 设置对话框
// ---------------------------------------------------------------------------

/// 设置对话框编辑草稿：数字字段以字符串保存，保存时统一校验。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SettingsDraft {
    pub listen_port: String,
    pub max_connections: String,
    pub max_active_downloads: String,
    pub max_active_seeds: String,
    pub download_limit_kib: String,
    pub upload_limit_kib: String,
    pub download_dir: String,
    pub pex_enabled: bool,
    pub dht_enabled: bool,
    pub minimize_to_tray: bool,
    pub close_to_tray: bool,
    pub start_minimized: bool,
    /// 原始限速值与对应显示文本：文本未修改时保留精确字节/秒，避免 KiB 取整截断。
    original_download_limit: Option<u64>,
    original_upload_limit: Option<u64>,
    original_download_limit_text: String,
    original_upload_limit_text: String,
}

fn limit_to_kib_text(limit: Option<u64>) -> String {
    limit.map_or_else(|| "0".to_owned(), |bytes| (bytes / 1024).to_string())
}

impl SettingsDraft {
    /// 由会话配置生成草稿：限速换算为 KiB/s（不限速显示 `0`）；
    /// 下载目录为空时展示实际生效目录，便于用户看到当前默认位置。
    pub fn from_config(config: &SessionConfig) -> Self {
        let download_dir = if config.download_dir.as_os_str().is_empty() {
            format::effective_download_dir(config)
        } else {
            config.download_dir.clone()
        };
        let download_limit_kib = limit_to_kib_text(config.download_limit);
        let upload_limit_kib = limit_to_kib_text(config.upload_limit);
        Self {
            listen_port: config.listen_port.to_string(),
            max_connections: config.max_connections.to_string(),
            max_active_downloads: config.max_active_downloads.to_string(),
            max_active_seeds: config.max_active_seeds.to_string(),
            download_limit_kib: download_limit_kib.clone(),
            upload_limit_kib: upload_limit_kib.clone(),
            download_dir: download_dir.display().to_string(),
            pex_enabled: config.pex_enabled,
            dht_enabled: config.dht_enabled,
            minimize_to_tray: config.minimize_to_tray,
            close_to_tray: config.close_to_tray,
            start_minimized: config.start_minimized,
            original_download_limit: config.download_limit,
            original_upload_limit: config.upload_limit,
            original_download_limit_text: download_limit_kib,
            original_upload_limit_text: upload_limit_kib,
        }
    }

    /// 校验草稿并以 `base` 为底生成完整配置（保留未来新增字段）。
    pub fn to_config(&self, base: &SessionConfig) -> Result<SessionConfig, String> {
        let listen_port = parse_u16_in_range(&self.listen_port, 1, 65535)
            .map_err(|err| strings::settings_field_error(strings::SETTINGS_LISTEN_PORT, &err))?;
        let max_connections =
            parse_usize_in_range(&self.max_connections, 1, 200).map_err(|err| {
                strings::settings_field_error(strings::SETTINGS_MAX_CONNECTIONS, &err)
            })?;
        let max_active_downloads = parse_usize_in_range(&self.max_active_downloads, 1, 1024)
            .map_err(|err| {
                strings::settings_field_error(strings::SETTINGS_MAX_ACTIVE_DOWNLOADS, &err)
            })?;
        let max_active_seeds =
            parse_usize_in_range(&self.max_active_seeds, 1, 1024).map_err(|err| {
                strings::settings_field_error(strings::SETTINGS_MAX_ACTIVE_SEEDS, &err)
            })?;
        // 文本未修改（忽略首尾空白）时沿用原始精确值，避免非 1024 整数倍限速被 KiB 取整截断。
        let download_limit = if self.download_limit_kib.trim() == self.original_download_limit_text
        {
            self.original_download_limit
        } else {
            parse_kib_limit(&self.download_limit_kib).map_err(|err| {
                strings::settings_field_error(strings::SETTINGS_DOWNLOAD_LIMIT, &err)
            })?
        };
        let upload_limit = if self.upload_limit_kib.trim() == self.original_upload_limit_text {
            self.original_upload_limit
        } else {
            parse_kib_limit(&self.upload_limit_kib).map_err(|err| {
                strings::settings_field_error(strings::SETTINGS_UPLOAD_LIMIT, &err)
            })?
        };
        let download_dir = self.download_dir.trim();
        if download_dir.is_empty() {
            return Err(strings::SETTINGS_ERR_DOWNLOAD_DIR.to_owned());
        }
        Ok(SessionConfig {
            listen_port,
            download_limit,
            upload_limit,
            max_active_downloads,
            max_active_seeds,
            max_connections,
            download_dir: PathBuf::from(download_dir),
            dht_enabled: self.dht_enabled,
            pex_enabled: self.pex_enabled,
            minimize_to_tray: self.minimize_to_tray,
            close_to_tray: self.close_to_tray,
            start_minimized: self.start_minimized,
            ..base.clone()
        })
    }
}

/// 设置对话框中可请求写入的 Windows 注册表关联。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegistryAction {
    TorrentAssociation,
    MagnetProtocol,
}

impl RegistryAction {
    /// 动作显示名（用于确认弹窗与结果通知）。
    pub fn label(self) -> &'static str {
        match self {
            RegistryAction::TorrentAssociation => strings::REGISTRY_ACTION_TORRENT,
            RegistryAction::MagnetProtocol => strings::REGISTRY_ACTION_MAGNET,
        }
    }

    /// 确认弹窗中列出的目标注册表项与值。
    pub fn target_lines(self, command: &str) -> Vec<String> {
        match self {
            RegistryAction::TorrentAssociation => strings::registry_torrent_target_lines(command),
            RegistryAction::MagnetProtocol => strings::registry_magnet_target_lines(command),
        }
    }
}

/// 设置对话框状态。
pub struct SettingsDialogState {
    pub open: bool,
    pub draft: SettingsDraft,
    pub error: Option<String>,
    pub pending_save: Option<oneshot::Receiver<Result<SessionConfig, SessionError>>>,
    /// 待确认的注册表写入动作（`Some` 时显示确认弹窗；确认前绝不写注册表）。
    pub registry_confirm: Option<RegistryAction>,
    /// 注册表写入结果通知 `(文本, 是否错误)`，由 app 每帧取走并转为 toast。
    pub notice: Option<(String, bool)>,
    /// 下载目录选择窗口（Task 8 扩展时可复用）。
    pub(crate) dir_dialog: FileDialog,
}

/// 以草稿中的下载目录作为目录选择器的初始目录（空白时不覆盖 crate 默认值）。
fn seed_dir_dialog(dir_dialog: &mut FileDialog, download_dir: &str) {
    let dir = download_dir.trim();
    if !dir.is_empty() {
        dir_dialog.config_mut().initial_directory = PathBuf::from(dir);
    }
}

impl Default for SettingsDialogState {
    fn default() -> Self {
        let mut state = Self::from_config(&SessionConfig::default());
        state.open = false;
        state
    }
}

impl SettingsDialogState {
    /// 以当前配置重建草稿、从草稿下载目录初始化目录选择器并打开设置对话框。
    pub fn from_config(config: &SessionConfig) -> Self {
        let draft = SettingsDraft::from_config(config);
        let mut dir_dialog = FileDialog::new();
        seed_dir_dialog(&mut dir_dialog, &draft.download_dir);
        Self {
            open: true,
            draft,
            error: None,
            pending_save: None,
            registry_confirm: None,
            notice: None,
            dir_dialog,
        }
    }

    /// 重新打开设置窗口：以当前配置重建草稿与目录选择器，但保留在途保存回执，
    /// 避免保存后立即重开窗口时丢弃回执、导致会话已生效而界面配置滞后。
    pub fn reopen(&mut self, config: &SessionConfig) {
        let pending_save = self.pending_save.take();
        *self = Self::from_config(config);
        self.pending_save = pending_save;
    }
}

fn show_settings_sections(
    ui: &mut egui::Ui,
    draft: &mut SettingsDraft,
    dir_dialog: &mut FileDialog,
    registry_click: &mut Option<RegistryAction>,
) {
    ui.strong(strings::SETTINGS_SECTION_CONNECTION);
    egui::Grid::new("settings_connection_grid")
        .num_columns(2)
        .spacing([12.0, 6.0])
        .show(ui, |ui| {
            ui.label(strings::SETTINGS_LISTEN_PORT);
            ui.add(egui::TextEdit::singleline(&mut draft.listen_port).desired_width(140.0));
            ui.end_row();
            ui.label(strings::SETTINGS_MAX_CONNECTIONS);
            ui.add(egui::TextEdit::singleline(&mut draft.max_connections).desired_width(140.0));
            ui.end_row();
            ui.label(strings::settings_restart_hint(
                strings::SETTINGS_MAX_ACTIVE_DOWNLOADS,
            ));
            ui.add(
                egui::TextEdit::singleline(&mut draft.max_active_downloads).desired_width(140.0),
            );
            ui.end_row();
            ui.label(strings::settings_restart_hint(
                strings::SETTINGS_MAX_ACTIVE_SEEDS,
            ));
            ui.add(egui::TextEdit::singleline(&mut draft.max_active_seeds).desired_width(140.0));
            ui.end_row();
        });

    ui.add_space(10.0);
    ui.strong(strings::SETTINGS_SECTION_DIRECTORIES);
    ui.label(strings::SETTINGS_DOWNLOAD_DIR);
    ui.horizontal(|ui| {
        ui.add(egui::TextEdit::singleline(&mut draft.download_dir).desired_width(380.0));
        if ui.button(strings::DIALOG_BROWSE).clicked() {
            seed_dir_dialog(dir_dialog, &draft.download_dir);
            dir_dialog.pick_directory();
        }
    });

    ui.add_space(10.0);
    ui.strong(strings::SETTINGS_SECTION_LIMITS);
    egui::Grid::new("settings_limits_grid")
        .num_columns(2)
        .spacing([12.0, 6.0])
        .show(ui, |ui| {
            ui.label(strings::SETTINGS_DOWNLOAD_LIMIT);
            ui.add(egui::TextEdit::singleline(&mut draft.download_limit_kib).desired_width(140.0));
            ui.end_row();
            ui.label(strings::SETTINGS_UPLOAD_LIMIT);
            ui.add(egui::TextEdit::singleline(&mut draft.upload_limit_kib).desired_width(140.0));
            ui.end_row();
        });
    ui.label(strings::SETTINGS_LIMIT_HINT);

    ui.add_space(10.0);
    ui.strong(strings::SETTINGS_SECTION_PROTOCOL);
    ui.checkbox(&mut draft.pex_enabled, strings::SETTINGS_ENABLE_PEX);
    ui.checkbox(&mut draft.dht_enabled, strings::SETTINGS_ENABLE_DHT);
    ui.label(strings::SETTINGS_DHT_NOTE);

    ui.add_space(10.0);
    ui.strong(strings::SETTINGS_SECTION_TRAY);
    ui.checkbox(
        &mut draft.start_minimized,
        strings::SETTINGS_START_MINIMIZED,
    );
    ui.checkbox(
        &mut draft.minimize_to_tray,
        strings::SETTINGS_MINIMIZE_TO_TRAY,
    );
    ui.checkbox(&mut draft.close_to_tray, strings::SETTINGS_CLOSE_TO_TRAY);

    ui.add_space(10.0);
    ui.strong(strings::SETTINGS_SECTION_ASSOCIATION);
    ui.label(strings::SETTINGS_ASSOCIATION_HINT);
    ui.horizontal(|ui| {
        if ui.button(strings::REGISTRY_BUTTON_TORRENT).clicked() {
            *registry_click = Some(RegistryAction::TorrentAssociation);
        }
        if ui.button(strings::REGISTRY_BUTTON_MAGNET).clicked() {
            *registry_click = Some(RegistryAction::MagnetProtocol);
        }
    });
}

/// 校验草稿并提交保存；校验或发送失败同时写入内联错误与通知（toast）。
fn submit_settings(
    state: &mut SettingsDialogState,
    client: &SessionClient,
    settings: &SessionConfig,
    notices: &mut Vec<UiNotice>,
) {
    match state.draft.to_config(settings) {
        Ok(config) => match client.update_config(config) {
            Ok(receiver) => {
                state.pending_save = Some(receiver);
                state.error = None;
            }
            Err(err) => {
                let message = strings::command_failed(&err.to_string());
                state.error = Some(message.clone());
                notices.push(UiNotice {
                    text: message,
                    is_error: true,
                });
            }
        },
        Err(message) => {
            state.error = Some(message.clone());
            notices.push(UiNotice {
                text: message,
                is_error: true,
            });
        }
    }
}

/// 渲染设置对话框并推进保存命令。
///
/// 保存回执返回 `Ok(effective)` 时关闭窗口并在返回值中给出新配置，由调用方更新
/// `TorrentApp::settings`；即使窗口已被关闭（X），在途保存回执仍会被轮询并返回，
/// 避免会话已生效而界面配置滞后。
pub fn show_settings_dialog(
    ctx: &egui::Context,
    state: &mut SettingsDialogState,
    client: &SessionClient,
    settings: &SessionConfig,
    notices: &mut Vec<UiNotice>,
) -> Option<SessionConfig> {
    let mut saved = None;
    if let Some(mut receiver) = state.pending_save.take() {
        match receiver.try_recv() {
            Err(TryRecvError::Empty) => state.pending_save = Some(receiver),
            Ok(Ok(effective)) => {
                state.open = false;
                state.error = None;
                state.registry_confirm = None;
                state.dir_dialog = FileDialog::new();
                notices.push(UiNotice {
                    text: strings::SETTINGS_SAVED.to_owned(),
                    is_error: false,
                });
                saved = Some(effective);
            }
            Ok(Err(err)) => {
                let message = strings::settings_save_failed(&err.to_string());
                state.error = Some(message.clone());
                notices.push(UiNotice {
                    text: message,
                    is_error: true,
                });
            }
            Err(TryRecvError::Closed) => {
                let message =
                    strings::settings_save_failed(&SessionError::ChannelClosed.to_string());
                state.error = Some(message.clone());
                notices.push(UiNotice {
                    text: message,
                    is_error: true,
                });
            }
        }
    }
    if saved.is_some() || !state.open {
        state.registry_confirm = None;
        return saved;
    }

    let mut open = true;
    let mut save_clicked = false;
    let mut cancel_clicked = false;
    let mut registry_click: Option<RegistryAction> = None;
    let _ = egui::Window::new(strings::SETTINGS_DIALOG_TITLE)
        .open(&mut open)
        .collapsible(false)
        .resizable(true)
        .default_width(520.0)
        .show(ctx, |ui| {
            let SettingsDialogState {
                draft,
                error,
                pending_save,
                dir_dialog,
                ..
            } = state;
            egui::ScrollArea::vertical()
                .id_salt("settings_dialog_scroll")
                .auto_shrink([false, true])
                .max_height(460.0)
                .show(ui, |ui| {
                    show_settings_sections(ui, draft, dir_dialog, &mut registry_click);
                });
            if let Some(message) = error.as_ref() {
                ui.add_space(4.0);
                ui.colored_label(ERROR_TEXT, message.as_str());
            }
            ui.add_space(4.0);
            ui.separator();
            ui.horizontal(|ui| {
                let saving = pending_save.is_some();
                if ui
                    .add_enabled(!saving, egui::Button::new(strings::SETTINGS_SAVE))
                    .clicked()
                {
                    save_clicked = true;
                }
                if ui
                    .add_enabled(!saving, egui::Button::new(strings::DIALOG_CANCEL))
                    .clicked()
                {
                    cancel_clicked = true;
                }
                if saving {
                    ui.spinner();
                    ui.label(strings::SETTINGS_SAVING);
                }
            });
        });

    if cancel_clicked || !open {
        state.open = false;
        state.error = None;
        state.registry_confirm = None;
        state.dir_dialog = FileDialog::new();
        return None;
    }
    if let Some(action) = registry_click {
        state.registry_confirm = Some(action);
    }
    if save_clicked {
        submit_settings(state, client, settings, notices);
    }

    state.dir_dialog.update(ctx);
    if let Some(dir) = state.dir_dialog.take_picked() {
        state.draft.download_dir = dir.display().to_string();
        state.error = None;
    }
    show_registry_confirm(ctx, state);
    saved
}

/// 渲染注册表写入确认模态框：Modal 背景拦截其余界面交互，确认期间不能误点设置窗口；
/// 只有用户点击“确认写入”才调用对应注册函数。取消/背景点击/Esc 仅关闭确认框。
/// 确认结果写入 state.notice 并清除 state.registry_confirm，由 app 取走并转为 toast。
fn show_registry_confirm(ctx: &egui::Context, state: &mut SettingsDialogState) {
    let Some(action) = state.registry_confirm else {
        return;
    };
    let exe = integration::current_exe_path();
    // target_lines 已包含打开命令（第三种/最后一行）；获取 exe 失败时用占位符并在下方显示错误。
    let command_line = match &exe {
        Ok(path) => integration::open_command_value(path),
        Err(_) => strings::EMPTY_VALUE.to_owned(),
    };
    let mut confirm = false;
    let mut cancel = false;
    let modal = egui::Modal::new(egui::Id::unique("rust_torrent_registry_confirm")).show(
        ctx,
        |ui| {
            ui.set_min_width(420.0);
            ui.set_max_width(520.0);
            ui.heading(strings::REGISTRY_CONFIRM_TITLE);
            ui.add_space(4.0);
            ui.label(strings::REGISTRY_CONFIRM_INTRO);
            ui.add_space(6.0);
            ui.strong(action.label());
            ui.label(strings::REGISTRY_CONFIRM_TARGETS_LABEL);
            for line in action.target_lines(&command_line) {
                ui.monospace(line);
            }
            if let Err(err) = &exe {
                ui.add_space(6.0);
                ui.colored_label(ERROR_TEXT, err.as_str());
            }
            ui.add_space(8.0);
            ui.separator();
            ui.horizontal(|ui| {
                let confirm_button = ui.button(strings::REGISTRY_CONFIRM_BUTTON);
                #[cfg(test)]
                probe::record_confirm(confirm_button.rect);
                if confirm_button.clicked() {
                    confirm = true;
                }
                let cancel_button = ui.button(strings::DIALOG_CANCEL);
                #[cfg(test)]
                probe::record_cancel(cancel_button.rect);
                if cancel_button.clicked() {
                    cancel = true;
                }
            });
        },
    );
    if confirm {
        let result = match (&exe, action) {
            (Ok(path), RegistryAction::TorrentAssociation) => {
                integration::register_torrent_association(path)
            }
            (Ok(path), RegistryAction::MagnetProtocol) => {
                integration::register_magnet_protocol(path)
            }
            (Err(err), _) => Err(err.clone()),
        };
        state.notice = Some(match result {
            Ok(()) => (strings::registry_success(action.label()), false),
            Err(err) => (strings::registry_failed(&err), true),
        });
        state.registry_confirm = None;
    } else if cancel || modal.should_close() {
        state.registry_confirm = None;
    }
}

// ---------------------------------------------------------------------------
// 删除确认
// ---------------------------------------------------------------------------

/// 删除确认模态框状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeleteConfirmState {
    pub ids: Vec<TorrentId>,
    pub delete_files: bool,
}

/// 删除确认框的用户决定。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeleteConfirmOutcome {
    Cancel,
    Confirm {
        ids: Vec<TorrentId>,
        delete_files: bool,
    },
}

/// 渲染删除确认模态框；本帧未作出决定时返回 `None`（对话框保持打开）。
pub fn show_delete_confirm(
    ctx: &egui::Context,
    state: &mut DeleteConfirmState,
) -> Option<DeleteConfirmOutcome> {
    if state.ids.is_empty() {
        return Some(DeleteConfirmOutcome::Cancel);
    }
    let mut outcome = None;
    let modal = egui::Modal::new(egui::Id::unique("rust_torrent_delete_confirm")).show(ctx, |ui| {
        ui.set_min_width(320.0);
        ui.heading(strings::DELETE_CONFIRM_TITLE);
        ui.add_space(4.0);
        ui.label(strings::delete_confirm_message(state.ids.len()));
        ui.add_space(4.0);
        ui.checkbox(&mut state.delete_files, strings::DELETE_CONFIRM_FILES);
        ui.add_space(8.0);
        ui.separator();
        ui.horizontal(|ui| {
            let confirm = ui.button(strings::DELETE_CONFIRM_BUTTON);
            #[cfg(test)]
            probe::record_confirm(confirm.rect);
            if confirm.clicked() {
                outcome = Some(DeleteConfirmOutcome::Confirm {
                    ids: state.ids.clone(),
                    delete_files: state.delete_files,
                });
            }
            let cancel = ui.button(strings::DIALOG_CANCEL);
            #[cfg(test)]
            probe::record_cancel(cancel.rect);
            if cancel.clicked() {
                outcome = Some(DeleteConfirmOutcome::Cancel);
            }
        });
    });
    if outcome.is_none() && modal.should_close() {
        outcome = Some(DeleteConfirmOutcome::Cancel);
    }
    outcome
}

/// 测试专用几何探针：记录删除确认框“删除/取消”按钮矩形，供无头点击测试定位。
#[cfg(test)]
pub(crate) mod probe {
    use std::cell::RefCell;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use eframe::egui::Rect;

    thread_local! {
        static RECTS: RefCell<(Option<Rect>, Option<Rect>)> = const { RefCell::new((None, None)) };
    }

    /// 添加对话框文件列表每帧实际实例化的行数（用于验证虚拟化只绘制可见行）。
    static FILE_ROW_DRAWS: AtomicUsize = AtomicUsize::new(0);

    pub(crate) fn reset_file_row_draws() {
        FILE_ROW_DRAWS.store(0, Ordering::Relaxed);
    }

    pub(crate) fn record_file_row_draw() {
        FILE_ROW_DRAWS.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn file_row_draws() -> usize {
        FILE_ROW_DRAWS.load(Ordering::Relaxed)
    }

    pub(crate) fn reset() {
        RECTS.with(|rects| *rects.borrow_mut() = (None, None));
    }

    pub(crate) fn record_confirm(rect: Rect) {
        RECTS.with(|rects| rects.borrow_mut().0 = Some(rect));
    }

    pub(crate) fn record_cancel(rect: Rect) {
        RECTS.with(|rects| rects.borrow_mut().1 = Some(rect));
    }

    /// 取出最近一帧记录的（确认按钮, 取消按钮）矩形。
    pub(crate) fn take() -> Option<(Rect, Rect)> {
        RECTS.with(|rects| {
            let mut guard = rects.borrow_mut();
            match (guard.0.take(), guard.1.take()) {
                (Some(confirm), Some(cancel)) => Some((confirm, cancel)),
                _ => None,
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{FilePreview, FilePriority, Session, SessionConfig};
    use std::path::PathBuf;

    fn test_client() -> (tokio::runtime::Runtime, SessionClient) {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("build tokio runtime");
        let client = {
            let _enter = runtime.enter();
            SessionClient::spawn(Session::new(SessionConfig::default()))
        };
        (runtime, client)
    }

    fn inspection_fixture() -> TorrentInspection {
        TorrentInspection {
            name: "sample".to_owned(),
            info_hash: "0123456789abcdef0123456789abcdef01234567".to_owned(),
            total_length: 300,
            piece_length: 16384,
            files: vec![
                FilePreview {
                    path: "a.bin".to_owned(),
                    length: 100,
                },
                FilePreview {
                    path: "b.bin".to_owned(),
                    length: 200,
                },
            ],
            trackers: Vec::new(),
        }
    }

    fn sample_config() -> SessionConfig {
        SessionConfig {
            listen_port: 6889,
            download_limit: Some(128 * 1024),
            upload_limit: Some(32 * 1024),
            max_active_downloads: 5,
            max_active_seeds: 7,
            max_connections: 80,
            download_dir: PathBuf::from(r"C:\downloads\rt"),
            dht_enabled: false,
            pex_enabled: false,
            minimize_to_tray: false,
            close_to_tray: true,
            start_minimized: true,
            ..SessionConfig::default()
        }
    }

    #[test]
    fn priorities_from_checks_maps_normal_and_skip() {
        let checks = [true, false, true];
        assert_eq!(
            priorities_from_checks(&checks),
            vec![
                FilePriority::Normal,
                FilePriority::Skip,
                FilePriority::Normal
            ]
        );
        assert!(priorities_from_checks(&[]).is_empty());
    }

    #[test]
    fn parse_u16_in_range_accepts_bounds_and_rejects_invalid() {
        assert_eq!(parse_u16_in_range("1", 1, 65535), Ok(1));
        assert_eq!(parse_u16_in_range(" 65535 ", 1, 65535), Ok(65535));
        assert!(parse_u16_in_range("0", 1, 65535).is_err());
        assert!(parse_u16_in_range("65536", 1, 65535).is_err());
        assert!(parse_u16_in_range("abc", 1, 65535).is_err());
        assert!(parse_u16_in_range("", 1, 65535).is_err());
        assert!(parse_u16_in_range("   ", 1, 65535).is_err());
        assert!(parse_u16_in_range("-1", 1, 65535).is_err());
        let err = parse_u16_in_range("0", 1, 65535).expect_err("out of range");
        assert!(err.contains("1") && err.contains("65535"));
    }

    #[test]
    fn parse_usize_in_range_accepts_bounds_and_rejects_invalid() {
        assert_eq!(parse_usize_in_range("1", 1, 200), Ok(1));
        assert_eq!(parse_usize_in_range("200", 1, 200), Ok(200));
        assert!(parse_usize_in_range("0", 1, 200).is_err());
        assert!(parse_usize_in_range("201", 1, 200).is_err());
        assert!(parse_usize_in_range("-3", 1, 200).is_err());
        assert!(parse_usize_in_range("1.5", 1, 200).is_err());
        assert!(parse_usize_in_range("x", 1, 200).is_err());
        assert_eq!(parse_usize_in_range("1024", 1, 1024), Ok(1024));
    }

    #[test]
    fn parse_kib_limit_maps_zero_and_empty_to_unlimited() {
        assert_eq!(parse_kib_limit(""), Ok(None));
        assert_eq!(parse_kib_limit("   "), Ok(None));
        assert_eq!(parse_kib_limit("0"), Ok(None));
        assert_eq!(parse_kib_limit(" 64 "), Ok(Some(64 * 1024)));
        assert_eq!(parse_kib_limit("1"), Ok(Some(1024)));
    }

    #[test]
    fn parse_kib_limit_rejects_negative_non_numeric_and_overflow() {
        assert!(parse_kib_limit("-1").is_err());
        assert!(parse_kib_limit("abc").is_err());
        assert!(parse_kib_limit("1.5").is_err());
        assert!(parse_kib_limit("18446744073709551615").is_err());
        let max_kib = u64::MAX / 1024;
        assert_eq!(
            parse_kib_limit(&max_kib.to_string()),
            Ok(Some(max_kib * 1024))
        );
        assert!(parse_kib_limit(&(max_kib + 1).to_string()).is_err());
    }

    #[test]
    fn settings_draft_roundtrip_preserves_all_fields() {
        let config = sample_config();
        let draft = SettingsDraft::from_config(&config);
        assert_eq!(draft.listen_port, "6889");
        assert_eq!(draft.max_connections, "80");
        assert_eq!(draft.max_active_downloads, "5");
        assert_eq!(draft.max_active_seeds, "7");
        assert_eq!(draft.download_limit_kib, "128");
        assert_eq!(draft.upload_limit_kib, "32");
        assert_eq!(draft.download_dir, r"C:\downloads\rt");
        assert!(!draft.pex_enabled);
        assert!(!draft.dht_enabled);
        assert!(!draft.minimize_to_tray);
        assert!(draft.close_to_tray);
        assert!(draft.start_minimized);

        let base = SessionConfig::default();
        let rebuilt = draft.to_config(&base).expect("valid draft");
        assert_eq!(rebuilt, config);
    }

    #[test]
    fn settings_draft_unlimited_limits_display_zero_and_roundtrip_none() {
        let mut config = sample_config();
        config.download_limit = None;
        config.upload_limit = None;
        let draft = SettingsDraft::from_config(&config);
        assert_eq!(draft.download_limit_kib, "0");
        assert_eq!(draft.upload_limit_kib, "0");
        let rebuilt = draft.to_config(&config).expect("valid draft");
        assert_eq!(rebuilt.download_limit, None);
        assert_eq!(rebuilt.upload_limit, None);
    }

    #[test]
    fn settings_draft_empty_download_dir_shows_effective_dir() {
        let mut config = SessionConfig::default();
        config.download_dir = PathBuf::new();
        let draft = SettingsDraft::from_config(&config);
        let expected = crate::ui::format::effective_download_dir(&config)
            .display()
            .to_string();
        assert_eq!(draft.download_dir, expected);
        if !expected.is_empty() {
            let rebuilt = draft.to_config(&config).expect("valid draft");
            assert_eq!(rebuilt.download_dir, PathBuf::from(expected));
        }
    }

    #[test]
    fn settings_draft_to_config_rejects_invalid_values() {
        let config = sample_config();
        let base = SessionConfig::default();

        let mut draft = SettingsDraft::from_config(&config);
        draft.listen_port = "0".to_owned();
        assert!(draft.to_config(&base).is_err());

        let mut draft = SettingsDraft::from_config(&config);
        draft.listen_port = "65536".to_owned();
        assert!(draft.to_config(&base).is_err());

        let mut draft = SettingsDraft::from_config(&config);
        draft.max_connections = "201".to_owned();
        assert!(draft.to_config(&base).is_err());

        let mut draft = SettingsDraft::from_config(&config);
        draft.max_active_downloads = "0".to_owned();
        assert!(draft.to_config(&base).is_err());

        let mut draft = SettingsDraft::from_config(&config);
        draft.max_active_seeds = "1025".to_owned();
        assert!(draft.to_config(&base).is_err());

        let mut draft = SettingsDraft::from_config(&config);
        draft.download_limit_kib = "-1".to_owned();
        assert!(draft.to_config(&base).is_err());

        let mut draft = SettingsDraft::from_config(&config);
        draft.upload_limit_kib = "abc".to_owned();
        assert!(draft.to_config(&base).is_err());

        let mut draft = SettingsDraft::from_config(&config);
        draft.download_dir = "   ".to_owned();
        assert!(draft.to_config(&base).is_err());
    }

    #[test]
    fn add_dialog_open_new_resets_and_uses_effective_download_dir() {
        let mut settings = SessionConfig::default();
        settings.download_dir = PathBuf::from(r"C:\custom\downloads");
        let mut state = AddDialogState::default();
        state.text_source = "magnet:?xt=urn:btih:deadbeef".to_owned();
        state.error = Some("old error".to_owned());
        state.start_now = false;
        state.open_new(&settings);
        assert!(state.open);
        assert!(state.text_source.is_empty());
        assert!(state.selected_file.is_none());
        assert!(state.inspection.is_none());
        assert!(state.inspection_path.is_none());
        assert!(state.file_checks.is_empty());
        assert!(state.error.is_none());
        assert!(state.pending_add.is_none());
        assert!(state.pending_inspect.is_none());
        assert!(state.start_now);
        assert_eq!(state.save_path, r"C:\custom\downloads");
    }

    #[test]
    fn add_dialog_open_with_prefill_sets_fields_and_requests_inspect() {
        let mut settings = SessionConfig::default();
        settings.download_dir = PathBuf::from(r"C:\custom\downloads");
        let mut state = AddDialogState::default();
        state.open_with_prefill(
            &settings,
            AddPrefill {
                text: Some("https://example.com/a.torrent".to_owned()),
                file: Some(PathBuf::from(r"C:\torrents\a.torrent")),
            },
        );
        assert!(state.open);
        assert_eq!(state.save_path, r"C:\custom\downloads");
        assert!(state.start_now);
        assert_eq!(
            state.selected_file,
            Some(PathBuf::from(r"C:\torrents\a.torrent"))
        );
        assert_eq!(
            state.pending_inspect_request,
            Some(PathBuf::from(r"C:\torrents\a.torrent"))
        );
        assert_eq!(state.text_source, "https://example.com/a.torrent");

        state.open_with_prefill(
            &settings,
            AddPrefill {
                text: Some(
                    "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567".to_owned(),
                ),
                file: None,
            },
        );
        assert!(state.selected_file.is_none());
        assert!(state.pending_inspect_request.is_none());
        assert!(state.text_source.starts_with("magnet:"));
    }

    #[test]
    fn dht_note_explains_save_only_behavior() {
        assert!(!strings::SETTINGS_DHT_NOTE.is_empty());
        assert!(strings::SETTINGS_DHT_NOTE.contains("DHT"));
        assert!(strings::SETTINGS_DHT_NOTE.contains("后续里程碑"));
    }

    #[test]
    fn parse_kib_limit_reports_overflow_and_non_numeric_with_distinct_messages() {
        // 超过 u64::MAX 的数字：PosOverflow → 数值过大。
        assert_eq!(
            parse_kib_limit("18446744073709551616"),
            Err(strings::NUMBER_TOO_LARGE.to_owned())
        );
        assert_eq!(
            parse_kib_limit("99999999999999999999999999999999999999"),
            Err(strings::NUMBER_TOO_LARGE.to_owned())
        );
        // 乘法溢出（u64::MAX KiB）同样提示数值过大。
        assert_eq!(
            parse_kib_limit("18446744073709551615"),
            Err(strings::NUMBER_TOO_LARGE.to_owned())
        );
        // 负数与非数字仍提示非负整数。
        assert_eq!(
            parse_kib_limit("-1"),
            Err(strings::INVALID_NON_NEGATIVE_INT.to_owned())
        );
        assert_eq!(
            parse_kib_limit("abc"),
            Err(strings::INVALID_NON_NEGATIVE_INT.to_owned())
        );
    }

    #[test]
    fn settings_draft_preserves_exact_non_kib_multiple_limits_when_unchanged() {
        let mut config = sample_config();
        config.download_limit = Some(500);
        config.upload_limit = Some(1536);
        let draft = SettingsDraft::from_config(&config);
        assert_eq!(draft.download_limit_kib, "0");
        assert_eq!(draft.upload_limit_kib, "1");

        // 未修改限速字段而保存其他设置：保留精确字节/秒，不截断。
        let mut edited = draft.clone();
        edited.listen_port = "7000".to_owned();
        let saved = edited.to_config(&config).expect("valid draft");
        assert_eq!(saved.listen_port, 7000);
        assert_eq!(saved.download_limit, Some(500));
        assert_eq!(saved.upload_limit, Some(1536));

        // 仅首尾空白变化仍视为未修改。
        let mut spaced = draft.clone();
        spaced.download_limit_kib = " 0 ".to_owned();
        let saved = spaced.to_config(&config).expect("valid draft");
        assert_eq!(saved.download_limit, Some(500));

        // 修改后的字段按 KiB/s 重新解析。
        let mut changed = draft.clone();
        changed.download_limit_kib = "2".to_owned();
        changed.upload_limit_kib = "0".to_owned();
        let saved = changed.to_config(&config).expect("valid draft");
        assert_eq!(saved.download_limit, Some(2048));
        assert_eq!(saved.upload_limit, None);

        // 原始 None 在不修改时保持 None。
        let mut unlimited = sample_config();
        unlimited.download_limit = None;
        unlimited.upload_limit = None;
        let draft = SettingsDraft::from_config(&unlimited);
        let mut edited = draft.clone();
        edited.max_connections = "90".to_owned();
        let saved = edited.to_config(&unlimited).expect("valid draft");
        assert_eq!(saved.download_limit, None);
        assert_eq!(saved.upload_limit, None);
    }

    #[test]
    fn settings_dialog_seeds_dir_picker_and_reopen_preserves_pending_save() {
        let config = sample_config();
        let mut state = SettingsDialogState::from_config(&config);
        assert_eq!(
            state.dir_dialog.config_mut().initial_directory,
            PathBuf::from(r"C:\downloads\rt")
        );

        let (tx, rx) = oneshot::channel();
        state.pending_save = Some(rx);
        state.draft.listen_port = "1234".to_owned();
        state.error = Some("stale".to_owned());

        let mut reopened_config = config.clone();
        reopened_config.download_dir = PathBuf::from(r"C:\downloads\other");
        state.reopen(&reopened_config);
        assert!(state.open);
        assert!(state.pending_save.is_some());
        assert!(state.error.is_none());
        assert_eq!(state.draft.listen_port, "6889");
        assert_eq!(
            state.dir_dialog.config_mut().initial_directory,
            PathBuf::from(r"C:\downloads\other")
        );
        // 在途回执的发送端未被丢弃，仍可送达。
        assert!(tx.send(Ok(reopened_config)).is_ok());
    }

    #[test]
    fn submit_settings_validation_error_is_inline_and_noticed() {
        let (_runtime, client) = test_client();
        let config = sample_config();
        let mut state = SettingsDialogState::from_config(&config);
        state.draft.listen_port = "0".to_owned();
        let mut notices = Vec::new();
        submit_settings(&mut state, &client, &config, &mut notices);
        assert!(state.pending_save.is_none());
        let error = state.error.as_ref().expect("inline error");
        assert!(error.contains("监听端口"));
        assert_eq!(notices.len(), 1);
        assert!(notices[0].is_error);
        assert_eq!(&notices[0].text, error);
    }

    #[test]
    fn build_add_request_file_mode_uses_checks_and_start_paused() {
        let mut settings = SessionConfig::default();
        settings.download_dir = PathBuf::from(r"C:\dl");
        let mut state = AddDialogState::default();
        state.open_new(&settings);
        let path = PathBuf::from(r"C:\torrents\a.torrent");
        state.selected_file = Some(path.clone());
        state.inspection = Some(inspection_fixture());
        state.inspection_path = Some(path.clone());
        state.file_checks = vec![false, true];
        state.text_source = "https://ignored.example/x.torrent".to_owned();
        state.save_path = "  C:\\downloads\\out  ".to_owned();
        state.start_now = false;

        let request = build_add_request(&state).expect("valid file request");
        assert_eq!(request.source, AddTorrentSource::File(path));
        assert_eq!(
            request.options,
            AddTorrentOptions {
                save_path: PathBuf::from(r"C:\downloads\out"),
                file_priorities: vec![FilePriority::Skip, FilePriority::Normal],
                start_paused: true,
                ..Default::default()
            }
        );

        // 全部勾选时全部为 Normal；勾选“立即开始”时 start_paused = false。
        state.file_checks = vec![true, true];
        state.start_now = true;
        let request = build_add_request(&state).expect("valid file request");
        assert_eq!(
            request.options.file_priorities,
            vec![FilePriority::Normal, FilePriority::Normal]
        );
        assert!(!request.options.start_paused);
    }

    #[test]
    fn build_add_request_text_mode_routes_magnet_and_url_with_empty_priorities() {
        let mut state = AddDialogState::default();
        state.open_new(&SessionConfig::default());
        state.save_path = r"C:\downloads".to_owned();
        state.start_now = true;
        state.text_source = "  https://example.com/a.torrent  ".to_owned();
        let request = build_add_request(&state).expect("url request");
        assert_eq!(
            request.source,
            AddTorrentSource::Url("https://example.com/a.torrent".to_owned())
        );
        assert!(request.options.file_priorities.is_empty());
        assert!(!request.options.start_paused);
        assert_eq!(request.options.save_path, PathBuf::from(r"C:\downloads"));

        state.text_source =
            "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567".to_owned();
        state.start_now = false;
        let request = build_add_request(&state).expect("magnet request");
        assert!(matches!(request.source, AddTorrentSource::Magnet(_)));
        assert!(request.options.file_priorities.is_empty());
        assert!(request.options.start_paused);
    }

    #[test]
    fn build_add_request_validates_save_path_source_and_pending_inspect() {
        let mut state = AddDialogState::default();
        state.open_new(&SessionConfig::default());

        // 保存路径为空。
        state.save_path = "   ".to_owned();
        state.text_source = "https://example.com/a.torrent".to_owned();
        assert_eq!(
            build_add_request(&state),
            Err(strings::ADD_SAVE_PATH_REQUIRED.to_owned())
        );

        // 文本源为空。
        state.save_path = r"C:\downloads".to_owned();
        state.text_source = "   ".to_owned();
        assert_eq!(
            build_add_request(&state),
            Err(strings::ADD_SOURCE_REQUIRED.to_owned())
        );

        // 检视进行中阻止提交。
        state.text_source = "https://example.com/a.torrent".to_owned();
        let (_tx, rx) = oneshot::channel();
        state.pending_inspect = Some(rx);
        assert_eq!(
            build_add_request(&state),
            Err(strings::ADD_INSPECT_IN_PROGRESS.to_owned())
        );
        state.pending_inspect = None;

        // 非磁力/HTTP(S) 输入：本地化固定文案，不泄露 session 英文提示。
        state.text_source = "ftp://example.com/a.torrent".to_owned();
        let err = build_add_request(&state).expect_err("invalid source");
        assert_eq!(err, strings::ADD_SOURCE_INVALID);
        assert!(!err.contains("source must be"));
        assert!(err.contains("磁力链接"));

        // 畸形磁力链接：保留解析细节（仍带中文前缀）。
        state.text_source = "magnet:?xt=urn:btih:not-a-valid-hash".to_owned();
        let err = build_add_request(&state).expect_err("invalid magnet");
        assert!(err.starts_with("无效的添加来源: "));
        assert_ne!(err, strings::ADD_SOURCE_INVALID);
    }

    #[test]
    fn submit_add_queues_command_or_records_validation_error() {
        let (_runtime, client) = test_client();
        let mut state = AddDialogState::default();
        state.open_new(&SessionConfig::default());
        state.save_path = r"C:\downloads".to_owned();
        state.text_source = "https://127.0.0.1:1/a.torrent".to_owned();
        submit_add(&mut state, &client);
        assert!(state.pending_add.is_some());
        assert!(state.error.is_none());

        let mut invalid = AddDialogState::default();
        invalid.open_new(&SessionConfig::default());
        invalid.save_path = r"C:\downloads".to_owned();
        invalid.text_source = "not a source".to_owned();
        submit_add(&mut invalid, &client);
        assert!(invalid.pending_add.is_none());
        assert_eq!(invalid.error.as_deref(), Some(strings::ADD_SOURCE_INVALID));
    }

    #[test]
    fn closed_add_dialog_keeps_polling_pending_receipts_and_surfaces_errors() {
        let (_runtime, client) = test_client();
        let ctx = egui::Context::default();
        let mut state = AddDialogState::default();
        state.open_new(&SessionConfig::default());

        // 关闭窗口（X / 取消）只重置表单，不丢弃在途的 pending_add / pending_inspect。
        let (add_tx, add_rx) = oneshot::channel();
        let (inspect_tx, inspect_rx) = oneshot::channel();
        state.pending_add = Some(add_rx);
        state.pending_inspect = Some(inspect_rx);
        state.pending_inspect_path = Some(PathBuf::from(r"C:\torrents\a.torrent"));
        state.selected_file = Some(PathBuf::from(r"C:\torrents\a.torrent"));
        state.reset_after_close();
        assert!(!state.open);
        assert!(state.pending_add.is_some());
        assert!(state.pending_inspect.is_some());
        assert!(state.selected_file.is_none());

        // 回执未就绪：保持轮询。
        let mut notices = Vec::new();
        show_add_dialog(&ctx, &mut state, &client, &mut notices);
        assert!(state.pending_add.is_some());
        assert!(state.pending_inspect.is_some());
        assert!(notices.is_empty());

        // 窗口关闭后检视/添加失败：错误通过通知（toast）返回。
        let _ = inspect_tx.send(Err(SessionError::InvalidTorrent("bad torrent".to_owned())));
        let _ = add_tx.send(Err(SessionError::DuplicateTorrent("dup".to_owned())));
        show_add_dialog(&ctx, &mut state, &client, &mut notices);
        assert!(state.pending_add.is_none());
        assert!(state.pending_inspect.is_none());
        assert_eq!(notices.len(), 2);
        assert!(notices.iter().all(|notice| notice.is_error));
        assert!(
            notices
                .iter()
                .any(|notice| notice.text.contains("读取种子失败"))
        );
        assert!(
            notices
                .iter()
                .any(|notice| notice.text.contains("添加任务失败"))
        );
        assert!(!state.open);

        // 关闭状态下检视成功：结果丢弃，不产生错误通知。
        let (ok_inspect_tx, ok_inspect_rx) = oneshot::channel();
        state.pending_inspect = Some(ok_inspect_rx);
        state.pending_inspect_path = Some(PathBuf::from(r"C:\torrents\a.torrent"));
        let _ = ok_inspect_tx.send(Ok(inspection_fixture()));
        let mut notices = Vec::new();
        show_add_dialog(&ctx, &mut state, &client, &mut notices);
        assert!(state.pending_inspect.is_none());
        assert!(state.inspection.is_none());
        assert!(notices.is_empty());

        // 再次打开会把遗留回执移入 detached 列表继续轮询（不再丢弃）；
        // 未就绪前保持轮询且不产生通知。
        let (_left_tx, left_rx) = oneshot::channel();
        state.pending_add = Some(left_rx);
        state.open_new(&SessionConfig::default());
        assert!(state.pending_add.is_none());
        assert_eq!(state.detached_adds.len(), 1);
        assert!(state.open);
        let mut notices = Vec::new();
        show_add_dialog(&ctx, &mut state, &client, &mut notices);
        assert_eq!(
            state.detached_adds.len(),
            1,
            "unresolved detached receipt must stay polled"
        );
        assert!(notices.is_empty());
        state.detached_adds.clear();
        state.reset_after_close();

        // 关闭状态下到达的成功添加回执：静默关闭，不重复推送成功通知
        // （成功反馈统一由会话 TorrentAdded 事件 toast 提供）。
        let (ok_tx, ok_rx) = oneshot::channel();
        state.pending_add = Some(ok_rx);
        state.reset_after_close();
        let mut notices = Vec::new();
        let _ = ok_tx.send(Ok(TorrentId(5)));
        show_add_dialog(&ctx, &mut state, &client, &mut notices);
        assert!(state.pending_add.is_none());
        assert!(!state.open);
        assert!(notices.is_empty());
    }

    #[test]
    fn reopening_add_dialog_keeps_in_flight_receipts_and_surfaces_failure() {
        let (_runtime, client) = test_client();
        let ctx = egui::Context::default();
        let mut state = AddDialogState::default();
        state.open_new(&SessionConfig::default());
        state.save_path = r"C:\downloads".to_owned();

        // 第一次提交（模拟慢速 URL 添加仍在途）与文件检视，随后关闭并重新打开对话框。
        let (add_tx, add_rx) = oneshot::channel();
        state.pending_add = Some(add_rx);
        let (inspect_tx, inspect_rx) = oneshot::channel();
        state.pending_inspect = Some(inspect_rx);
        state.pending_inspect_path = Some(PathBuf::from(r"C:\torrents\old.torrent"));
        state.reset_after_close();
        state.open_new(&SessionConfig::default());
        state.save_path = r"C:\downloads\new".to_owned();
        state.text_source = "https://example.com/new.torrent".to_owned();
        assert_eq!(state.detached_adds.len(), 1);
        assert_eq!(state.detached_inspects.len(), 1);
        assert!(state.pending_add.is_none());
        assert!(state.pending_inspect.is_none());

        // 旧回执未就绪：继续保留轮询，不产生通知。
        let mut notices = Vec::new();
        show_add_dialog(&ctx, &mut state, &client, &mut notices);
        assert_eq!(state.detached_adds.len(), 1);
        assert_eq!(state.detached_inspects.len(), 1);
        assert!(notices.is_empty());

        // 旧添加/检视失败：即使新对话框已打开且表单被编辑，仍以错误通知反馈；
        // 不改动新对话框的表单/内联错误，也不关闭新对话框。
        let add_message = strings::add_failed(
            &SessionError::TorrentFetch("timed out".to_owned()).to_string(),
        );
        let inspect_message = strings::inspect_failed(
            &SessionError::InvalidTorrent("bad torrent".to_owned()).to_string(),
        );
        let _ = add_tx.send(Err(SessionError::TorrentFetch("timed out".to_owned())));
        let _ = inspect_tx.send(Err(SessionError::InvalidTorrent(
            "bad torrent".to_owned(),
        )));
        show_add_dialog(&ctx, &mut state, &client, &mut notices);
        assert!(state.detached_adds.is_empty());
        assert!(state.detached_inspects.is_empty());
        assert!(state.open, "new dialog must stay open");
        assert_eq!(state.save_path, r"C:\downloads\new");
        assert_eq!(state.text_source, "https://example.com/new.torrent");
        assert!(
            state.error.is_none(),
            "old failure must not overwrite the new form error"
        );
        // 轮询顺序：先 detached 检视回执，再 detached 添加回执。
        assert_eq!(
            notices,
            vec![
                UiNotice {
                    text: inspect_message,
                    is_error: true,
                },
                UiNotice {
                    text: add_message,
                    is_error: true,
                },
            ]
        );

        // 旧添加成功：不产生任何通知（成功统一由 TorrentAdded 事件 toast 反馈），
        // 也不关闭/重置当前新对话框。
        let (ok_tx, ok_rx) = oneshot::channel();
        state.detached_adds.push(ok_rx);
        let _ = ok_tx.send(Ok(TorrentId(9)));
        let mut notices = Vec::new();
        show_add_dialog(&ctx, &mut state, &client, &mut notices);
        assert!(state.detached_adds.is_empty());
        assert!(state.open);
        assert_eq!(state.text_source, "https://example.com/new.torrent");
        assert!(
            notices.is_empty(),
            "detached success must not duplicate toast"
        );

        // 旧检视成功：结果丢弃，不覆盖新对话框的检视状态，也不产生通知。
        let (ok_inspect_tx, ok_inspect_rx) = oneshot::channel();
        state.detached_inspects.push(ok_inspect_rx);
        let _ = ok_inspect_tx.send(Ok(inspection_fixture()));
        show_add_dialog(&ctx, &mut state, &client, &mut notices);
        assert!(state.detached_inspects.is_empty());
        assert!(state.inspection.is_none());
        assert!(notices.is_empty());

        // 旧回执通道关闭：以通道关闭错误通知反馈。
        let (dropped_tx, dropped_rx) = oneshot::channel::<Result<TorrentId, SessionError>>();
        drop(dropped_tx);
        state.detached_adds.push(dropped_rx);
        let mut notices = Vec::new();
        show_add_dialog(&ctx, &mut state, &client, &mut notices);
        assert!(state.detached_adds.is_empty());
        assert_eq!(
            notices,
            vec![UiNotice {
                text: strings::command_failed(&SessionError::ChannelClosed.to_string()),
                is_error: true,
            }]
        );
    }

    #[test]
    fn add_dialog_file_list_virtualizes_large_inspection() {
        let (_runtime, client) = test_client();
        let ctx = egui::Context::default();
        let mut state = AddDialogState::default();
        state.open_new(&SessionConfig::default());
        state.save_path = r"C:\downloads".to_owned();
        let mut inspection = inspection_fixture();
        inspection.files = (0..2000)
            .map(|index| FilePreview {
                path: format!("bundle/dir/file-{index:04}.bin"),
                length: 1024 + index as u64,
            })
            .collect();
        let expected_checks = inspection.files.len();
        state.selected_file = Some(PathBuf::from(r"C:\torrents\big.torrent"));
        state.inspection_path = state.selected_file.clone();
        state.inspection = Some(inspection);
        state.file_checks = vec![true; expected_checks];

        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1024.0, 768.0),
            )),
            ..Default::default()
        };
        let mut notices = Vec::new();
        probe::reset_file_row_draws();
        for _ in 0..2 {
            let output = ctx.run_ui(input.clone(), |ui| {
                let ctx = ui.ctx().clone();
                show_add_dialog(&ctx, &mut state, &client, &mut notices);
            });
            output.drop_without_applying_deltas();
        }
        let drawn = probe::file_row_draws();
        assert!(drawn > 0, "visible file rows must be rendered");
        assert!(
            drawn < 200,
            "virtualized file list must only instantiate visible rows, drew {drawn} of {}",
            state.file_checks.len()
        );
        // 勾选状态与首个文件保持不变，渲染无 panic。
        assert_eq!(state.file_checks.len(), expected_checks);
        assert!(state.file_checks.iter().all(|checked| *checked));
        assert_eq!(
            state.inspection.as_ref().unwrap().files[0].path,
            "bundle/dir/file-0000.bin"
        );
        assert!(state.open);
        assert!(notices.is_empty());
    }

    fn run_modal_frame(
        ctx: &egui::Context,
        state: &mut DeleteConfirmState,
        events: Vec<egui::Event>,
    ) -> Option<DeleteConfirmOutcome> {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800.0, 600.0),
            )),
            events,
            ..Default::default()
        };
        let mut outcome = None;
        let output = ctx.run_ui(input, |ui| {
            let ctx = ui.ctx().clone();
            outcome = show_delete_confirm(&ctx, state);
        });
        output.drop_without_applying_deltas();
        outcome
    }

    fn click_modal_at(
        ctx: &egui::Context,
        state: &mut DeleteConfirmState,
        pos: egui::Pos2,
    ) -> Option<DeleteConfirmOutcome> {
        let _ = run_modal_frame(ctx, state, vec![egui::Event::PointerMoved(pos)]);
        let _ = run_modal_frame(
            ctx,
            state,
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        run_modal_frame(
            ctx,
            state,
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        )
    }

    #[test]
    fn delete_confirm_clicks_map_to_confirm_and_cancel_outcomes() {
        let ctx = egui::Context::default();
        let mut state = DeleteConfirmState {
            ids: vec![TorrentId(1), TorrentId(2)],
            delete_files: true,
        };

        // 预热两帧完成布局后取按钮矩形；点击“删除”返回 Confirm（含当前勾选状态）。
        probe::reset();
        assert_eq!(run_modal_frame(&ctx, &mut state, Vec::new()), None);
        assert_eq!(run_modal_frame(&ctx, &mut state, Vec::new()), None);
        let (confirm, cancel) = probe::take().expect("delete confirm button rects");
        assert_ne!(confirm, cancel);
        let outcome = click_modal_at(&ctx, &mut state, confirm.center());
        assert_eq!(
            outcome,
            Some(DeleteConfirmOutcome::Confirm {
                ids: vec![TorrentId(1), TorrentId(2)],
                delete_files: true,
            })
        );

        // 未勾选“同时删除下载的文件”时 Confirm.delete_files = false。
        state.delete_files = false;
        probe::reset();
        let _ = run_modal_frame(&ctx, &mut state, Vec::new());
        let (confirm, _cancel) = probe::take().expect("rects after reset");
        let outcome = click_modal_at(&ctx, &mut state, confirm.center());
        assert_eq!(
            outcome,
            Some(DeleteConfirmOutcome::Confirm {
                ids: vec![TorrentId(1), TorrentId(2)],
                delete_files: false,
            })
        );

        // 点击“取消”映射为 Cancel。
        probe::reset();
        let _ = run_modal_frame(&ctx, &mut state, Vec::new());
        let (_confirm, cancel) = probe::take().expect("rects for cancel");
        let outcome = click_modal_at(&ctx, &mut state, cancel.center());
        assert_eq!(outcome, Some(DeleteConfirmOutcome::Cancel));

        // 空 id 列表直接映射为 Cancel 并清理状态。
        let mut empty = DeleteConfirmState {
            ids: Vec::new(),
            delete_files: false,
        };
        assert_eq!(
            run_modal_frame(&ctx, &mut empty, Vec::new()),
            Some(DeleteConfirmOutcome::Cancel)
        );
    }

    #[test]
    fn add_prefill_from_startup_input_maps_text_and_file() {
        assert_eq!(
            AddPrefill::from_startup_input(&StartupInput::Magnet("magnet:?xt=1".to_owned())),
            AddPrefill {
                text: Some("magnet:?xt=1".to_owned()),
                file: None,
            }
        );
        assert_eq!(
            AddPrefill::from_startup_input(&StartupInput::Url("https://example.com/a".to_owned())),
            AddPrefill {
                text: Some("https://example.com/a".to_owned()),
                file: None,
            }
        );
        assert_eq!(
            AddPrefill::from_startup_input(&StartupInput::TorrentFile(PathBuf::from(
                r"C:\torrents\a.torrent"
            ))),
            AddPrefill {
                text: None,
                file: Some(PathBuf::from(r"C:\torrents\a.torrent")),
            }
        );
    }

    #[test]
    fn registry_actions_list_target_keys_and_open_command() {
        let command = r#""C:\Program Files\rust_torrent\rust_torrent.exe" "%1""#;
        let torrent_lines = RegistryAction::TorrentAssociation.target_lines(command);
        assert!(torrent_lines.iter().any(|line| {
            line.contains(r"HKCU\Software\Classes\.torrent")
                && line.contains(strings::REGISTRY_TORRENT_PROG_ID)
        }));
        assert!(torrent_lines.iter().any(|line| {
            line.contains(strings::REGISTRY_TORRENT_DESC)
                && line.contains(strings::REGISTRY_TORRENT_PROG_ID)
        }));
        assert!(torrent_lines.iter().any(|line| {
            line.contains(r"rust_torrent.torrent\shell\open\command") && line.contains(command)
        }));

        let magnet_lines = RegistryAction::MagnetProtocol.target_lines(command);
        assert!(magnet_lines.iter().any(|line| {
            line.contains(r"HKCU\Software\Classes\magnet = ")
                && line.contains(strings::REGISTRY_MAGNET_DESC)
        }));
        assert!(
            magnet_lines
                .iter()
                .any(|line| line.contains(r#"magnet\URL Protocol = """#))
        );
        assert!(magnet_lines.iter().any(|line| {
            line.contains(r"magnet\shell\open\command") && line.contains(command)
        }));
        assert_eq!(
            RegistryAction::TorrentAssociation.label(),
            strings::REGISTRY_ACTION_TORRENT
        );
        assert_eq!(
            RegistryAction::MagnetProtocol.label(),
            strings::REGISTRY_ACTION_MAGNET
        );
    }

    fn run_settings_frame(
        ctx: &egui::Context,
        state: &mut SettingsDialogState,
        client: &SessionClient,
        settings: &SessionConfig,
        events: Vec<egui::Event>,
    ) -> (Option<SessionConfig>, Vec<UiNotice>) {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800.0, 600.0),
            )),
            events,
            ..Default::default()
        };
        let mut saved = None;
        let mut notices = Vec::new();
        let output = ctx.run_ui(input, |ui| {
            let ctx = ui.ctx().clone();
            saved = show_settings_dialog(&ctx, state, client, settings, &mut notices);
        });
        output.drop_without_applying_deltas();
        (saved, notices)
    }

    fn click_settings_at(
        ctx: &egui::Context,
        state: &mut SettingsDialogState,
        client: &SessionClient,
        settings: &SessionConfig,
        pos: egui::Pos2,
    ) {
        let _ = run_settings_frame(
            ctx,
            state,
            client,
            settings,
            vec![egui::Event::PointerMoved(pos)],
        );
        let _ = run_settings_frame(
            ctx,
            state,
            client,
            settings,
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        let _ = run_settings_frame(
            ctx,
            state,
            client,
            settings,
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
    }

    #[test]
    fn registry_confirm_modal_renders_without_executing_registration() {
        let (_runtime, client) = test_client();
        let config = SessionConfig::default();
        let mut state = SettingsDialogState::from_config(&config);
        state.registry_confirm = Some(RegistryAction::MagnetProtocol);
        let ctx = egui::Context::default();
        probe::reset();
        let (saved, notices) = run_settings_frame(&ctx, &mut state, &client, &config, Vec::new());
        assert!(saved.is_none());
        // 无指针点击：确认框仅渲染，不写注册表、不产生通知。
        assert_eq!(state.registry_confirm, Some(RegistryAction::MagnetProtocol));
        assert!(state.notice.is_none());
        assert!(notices.is_empty());
        assert!(state.open);
    }

    #[test]
    fn registry_confirm_cancel_closes_dialog_without_registration() {
        let (_runtime, client) = test_client();
        let config = SessionConfig::default();
        let mut state = SettingsDialogState::from_config(&config);
        state.registry_confirm = Some(RegistryAction::TorrentAssociation);
        let ctx = egui::Context::default();
        probe::reset();
        let _ = run_settings_frame(&ctx, &mut state, &client, &config, Vec::new());
        let _ = run_settings_frame(&ctx, &mut state, &client, &config, Vec::new());
        let (confirm_rect, cancel_rect) = probe::take().expect("registry confirm button rects");
        assert_ne!(confirm_rect, cancel_rect);

        // 点击“取消”只关闭确认框，不触发注册、不产生 notice，设置窗口保持打开。
        click_settings_at(&ctx, &mut state, &client, &config, cancel_rect.center());
        assert!(state.registry_confirm.is_none());
        assert!(state.notice.is_none());
        assert!(state.open);
    }

    #[test]
    fn reopen_clears_pending_registry_confirm_and_notice() {
        let mut state = SettingsDialogState::from_config(&SessionConfig::default());
        state.registry_confirm = Some(RegistryAction::TorrentAssociation);
        state.notice = Some((strings::REGISTRY_ACTION_TORRENT.to_owned(), false));
        state.reopen(&SessionConfig::default());
        assert!(state.registry_confirm.is_none());
        assert!(state.notice.is_none());
    }
}
