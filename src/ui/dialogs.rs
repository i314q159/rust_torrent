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
    AddTorrentOptions, AddTorrentSource, AutoRule, BandwidthSchedule, FilePriority, ScheduleEntry,
    SessionClient, SessionConfig, SessionError, SessionSnapshot, TorrentId, TorrentInspection,
    parse_add_source,
};

use super::config;
use super::format;
use super::instance::StartupInput;
use super::integration;
use super::strings;
use super::theme;
use super::i18n::{self, Language, t, t_static};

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

/// 添加对话框校验失败时关联的出错字段（用于内联高亮与一次性聚焦）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AddErrorField {
    /// 磁力/URL 来源输入框。
    Source,
    /// 保存路径输入框。
    SavePath,
    /// 检视仍在进行（无对应文本输入框，仅展示全局错误）。
    Inspect,
}

/// 带字段归属的添加对话框校验错误；`message` 与旧版 `build_add_request` 完全一致。
struct AddValidationError {
    field: AddErrorField,
    message: String,
}

impl AddValidationError {
    fn new(field: AddErrorField, message: impl Into<String>) -> Self {
        Self {
            field,
            message: message.into(),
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
    /// 提交校验失败时关联的出错字段（驱动内联高亮与字段级错误文案）。
    error_field: Option<AddErrorField>,
    /// 一次性焦点请求：提交失败后的下一帧把焦点放到出错字段，消费后即清空。
    focus_field: Option<AddErrorField>,
    /// “粘贴”按钮已请求读取剪贴板，等待下一帧集成层注入 `Event::Paste`。
    paste_requested: bool,
}

fn new_torrent_file_dialog() -> FileDialog {
    FileDialog::new()
        .add_file_filter_extensions(&t(strings::ADD_FILE_FILTER), vec![strings::ADD_FILE_FILTER_EXT])
        .default_file_filter(&t(strings::ADD_FILE_FILTER))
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
            error_field: None,
            focus_field: None,
            paste_requested: false,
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
        self.error_field = None;
        self.focus_field = None;
        self.paste_requested = false;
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
            t(strings::NUMBER_TOO_LARGE).to_owned()
        } else {
            t(strings::INVALID_NON_NEGATIVE_INT).to_owned()
        }
    })?;
    if kib == 0 {
        return Ok(None);
    }
    kib.checked_mul(1024)
        .map(Some)
        .ok_or_else(|| t(strings::NUMBER_TOO_LARGE).to_owned())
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
            // 对话框仍打开时只显示内联错误，避免与右下角 toast 双显；
            // 仅在窗口已关闭（内联不可见）时推 toast。
            if !state.open {
                notices.push(UiNotice {
                    text: message,
                    is_error: true,
                });
            }
        }
        Err(TryRecvError::Closed) => {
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
    validate_add_request(state).map_err(|err| err.message)
}

/// 带字段归属的添加校验：错误文案与 [`build_add_request`] 完全一致，
/// 额外标记出错字段，供界面内联高亮与一次性聚焦。
fn validate_add_request(state: &AddDialogState) -> Result<AddRequest, AddValidationError> {
    let save_text = state.save_path.trim();
    if save_text.is_empty() {
        return Err(AddValidationError::new(
            AddErrorField::SavePath,
            t(strings::ADD_SAVE_PATH_REQUIRED),
        ));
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
        return Err(AddValidationError::new(
            AddErrorField::Inspect,
            t(strings::ADD_INSPECT_IN_PROGRESS),
        ));
    }
    let trimmed = state.text_source.trim();
    if trimmed.is_empty() {
        return Err(AddValidationError::new(
            AddErrorField::Source,
            t(strings::ADD_SOURCE_REQUIRED),
        ));
    }
    match parse_add_source(trimmed) {
        Ok(source) => Ok(AddRequest {
            source,
            options: options(Vec::new()),
        }),
        Err(detail) => {
            let message = if trimmed.to_ascii_lowercase().starts_with("magnet:") {
                // 磁力链接保留解析器给出的具体原因（已带中文前缀）。
                strings::add_source_invalid(&detail)
            } else {
                // 非磁力/HTTP(S) 输入：session 的解析提示为英文，这里使用本地化固定文案。
                t(strings::ADD_SOURCE_INVALID).to_owned()
            };
            Err(AddValidationError::new(AddErrorField::Source, message))
        }
    }
}

fn submit_add(state: &mut AddDialogState, client: &SessionClient) {
    state.error = None;
    state.error_field = None;
    state.focus_field = None;
    if state.pending_add.is_some() {
        return;
    }
    match validate_add_request(state) {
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
                    state.error_field = None;
                    state.focus_field = None;
                }
                Err(err) => {
                    // 命令发送失败不属于某个输入字段，仅展示全局错误。
                    state.error = Some(strings::command_failed(&err.to_string()));
                }
            }
        }
        Err(err) => {
            state.error = Some(err.message.clone());
            state.error_field = Some(err.field);
            state.focus_field = Some(err.field);
        }
    }
}

/// 出错输入框的淡红底色（仅用于内联高亮，不改变文本/边框语义）。
fn field_error_background() -> egui::Color32 {
    egui::Color32::from_rgba_unmultiplied(220, 80, 80, 42)
}

/// 添加任务窗口的稳定 Id（供居中定位与测试读取窗口矩形）。
pub fn add_dialog_id() -> egui::Id {
    egui::Id::unique("rust_torrent_add_dialog")
}
/// 设置窗口的稳定 Id。
pub fn settings_dialog_id() -> egui::Id {
    egui::Id::unique("rust_torrent_settings_dialog")
}
/// “从 URL 下载”窗口的稳定 Id。
pub fn url_dialog_id() -> egui::Id {
    egui::Id::unique("rust_torrent_url_dialog")
}

/// 对话框所在上下文当前主题的 qBittorrent 调色板
/// （用于 Window/Modal 外框等尚无可变 `Ui` 的构建阶段）。
fn context_palette(ctx: &egui::Context) -> theme::QbtPalette {
    theme::palette(ctx.style_of(ctx.theme()).visuals.dark_mode)
}

/// 对话框窗口外框：窗口底色、细边框、零圆角与紧凑内边距（qBittorrent 风格）。
fn dialog_window_frame(palette: theme::QbtPalette) -> egui::Frame {
    egui::Frame::new()
        .fill(palette.window_bg)
        .stroke(egui::Stroke::new(1.0, palette.border))
        .inner_margin(egui::Margin::same(8))
        .corner_radius(egui::CornerRadius::same(0))
}

/// 模态框外框：与对话框窗口一致，内边距略宽。
fn dialog_modal_frame(palette: theme::QbtPalette) -> egui::Frame {
    egui::Frame::new()
        .fill(palette.window_bg)
        .stroke(egui::Stroke::new(1.0, palette.border))
        .inner_margin(egui::Margin::same(10))
        .corner_radius(egui::CornerRadius::same(0))
}

/// 细水平分隔线（使用主题边框色）。
fn section_divider(ui: &mut egui::Ui, palette: theme::QbtPalette) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, 2.0), egui::Sense::hover());
    ui.painter().hline(
        rect.x_range(),
        rect.center().y,
        egui::Stroke::new(1.0, palette.border),
    );
}

/// 分区卡片：qBittorrent GroupBox 风格（细边框、面板底色、可选加粗小标题与细分隔线）。
fn dialog_section<R>(
    ui: &mut egui::Ui,
    title: Option<&str>,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let palette = theme::current(ui);
    egui::Frame::new()
        .fill(palette.panel_bg)
        .stroke(egui::Stroke::new(1.0, palette.border))
        .inner_margin(egui::Margin::symmetric(8, 6))
        .corner_radius(egui::CornerRadius::same(0))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            if let Some(title) = title {
                ui.label(egui::RichText::new(title).strong().color(palette.text));
                section_divider(ui, palette);
            }
            add_contents(ui)
        })
        .inner
}

/// 主按钮：accent 填充 + 高亮文字，用于确认/保存等主要操作；禁用时退化为普通按钮底色。
fn primary_button(ui: &mut egui::Ui, text: &str, enabled: bool) -> egui::Response {
    let palette = theme::current(ui);
    let (fill, stroke, text_color) = if enabled {
        (palette.accent, palette.accent, palette.accent_text)
    } else {
        (palette.button_bg, palette.border, palette.weak_text)
    };
    let button = egui::Button::new(
        egui::RichText::new(text).strong().color(text_color),
    )
    .fill(fill)
    .stroke(egui::Stroke::new(1.0, stroke))
    .corner_radius(egui::CornerRadius::same(2));
    ui.add_enabled(enabled, button)
}

/// 危险操作按钮：error 填充 + 高亮文字，用于删除确认等不可逆操作。
fn danger_button(ui: &mut egui::Ui, text: &str) -> egui::Response {
    let palette = theme::current(ui);
    let button = egui::Button::new(
        egui::RichText::new(text)
            .strong()
            .color(palette.accent_text),
    )
    .fill(palette.error)
    .stroke(egui::Stroke::new(1.0, palette.error))
    .corner_radius(egui::CornerRadius::same(2));
    ui.add(button)
}

/// 计算对话框主体滚动区的最大高度：优先跟随窗口可用高度（为底部按钮栏预留 `reserve`），
/// 窗口高度未知（自动尺寸首帧）时回退到 `max`，并限制在 `min..=max`。
fn dialog_scroll_max_height(ui: &egui::Ui, reserve: f32, min: f32, max: f32) -> f32 {
    let available = ui.available_height();
    if available.is_finite() {
        (available - reserve).clamp(min, max)
    } else {
        max
    }
}

/// 单行输入框在本帧因 Enter 失去焦点时返回 true（egui 单行 TextEdit 会在 Enter 时
/// 主动交出焦点）。若本帧存在输入法组合/上屏事件，则视为用户正在用 Enter 确认候选词，
/// 不触发提交，避免与中文输入法冲突。
fn field_enter_submit(ctx: &egui::Context, response: &egui::Response) -> bool {
    if !response.lost_focus() {
        return false;
    }
    let ime_composing = ctx.input(|input| {
        input.events.iter().any(|event| {
            matches!(
                event,
                egui::Event::Ime(
                    egui::ImeEvent::Preedit { .. } | egui::ImeEvent::Commit(_)
                )
            )
        })
    });
    if ime_composing {
        return false;
    }
    ctx.input(|input| input.key_pressed(egui::Key::Enter))
}

/// 消费本帧集成层注入的第一个 `Event::Paste`（“粘贴”按钮经 `RequestPaste` 异步触发）。
/// 仅在点击“粘贴”后的下一帧调用，避免抢走输入框原生 Ctrl+V 的粘贴事件。
fn take_pending_paste(ctx: &egui::Context) -> Option<String> {
    ctx.input_mut(|input| {
        let mut pasted = None;
        input.events.retain(|event| {
            if let egui::Event::Paste(text) = event {
                if pasted.is_none() {
                    pasted = Some(text.clone());
                }
                false
            } else {
                true
            }
        });
        pasted
    })
}

/// 来源输入框的即时校验提示（不阻塞提交）：返回 `(是否有效, 提示文案)`；
/// 空内容或已选定并检视 `.torrent` 文件（文件模式优先）时不显示提示。
fn source_live_hint(text: &str, has_inspection: bool) -> Option<(bool, String)> {
    if has_inspection {
        return None;
    }
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    match parse_add_source(trimmed) {
        Ok(AddTorrentSource::Magnet(_)) => Some((
            true,
            t(strings::ADD_SOURCE_HINT_VALID_MAGNET).to_owned(),
        )),
        Ok(AddTorrentSource::Url(_)) => Some((
            true,
            t(strings::ADD_SOURCE_HINT_VALID_URL).to_owned(),
        )),
        // 文本解析不会产生 File 变体；此处仅为穷尽匹配。
        Ok(AddTorrentSource::File(_)) => None,
        Err(_) => Some((false, t(strings::ADD_SOURCE_HINT_INVALID).to_owned())),
    }
}

/// 模态框主体滚动区的最大高度：仅依据恒定的屏幕内容高度计算（不读取
/// `ui.available_height()`，避免与自尺寸 Modal Area 形成逐帧尺寸反馈而抖动），
/// 为固定的标题与底部按钮栏预留 `reserve`，并限制在 `min..=max`。
fn modal_scroll_max_height(ui: &egui::Ui, reserve: f32, min: f32, max: f32) -> f32 {
    let screen_h = ui.ctx().content_rect().height();
    (screen_h - reserve).clamp(min, max)
}

/// 模态框打开后的首帧把焦点放到指定按钮（删除/注册表确认默认焦点放在“取消”，
/// 防止误触确认）。用 ctx 临时数据记录是否已聚焦，避免后续帧反复抢焦点；
/// 模态框关闭时调用 [`clear_modal_focus_marker`] 清除标记，使下次打开重新聚焦。
fn focus_button_on_open(ctx: &egui::Context, marker: egui::Id, response: &egui::Response) {
    let already = ctx.data(|data| data.get_temp::<bool>(marker).unwrap_or(false));
    if !already {
        response.request_focus();
        ctx.data_mut(|data| data.insert_temp(marker, true));
    }
}

/// 清除 [`focus_button_on_open`] 写入的一次性焦点标记。
fn clear_modal_focus_marker(ctx: &egui::Context, marker: egui::Id) {
    ctx.data_mut(|data| {
        data.remove_temp::<bool>(marker);
    });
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

    // “粘贴”按钮经 RequestPaste 在下一帧注入 Event::Paste；仅在等待期间消费，
    // 避免抢走输入框原生 Ctrl+V 的粘贴事件。
    if state.paste_requested {
        state.paste_requested = false;
        if let Some(text) = take_pending_paste(ctx) {
            state.text_source = text;
            state.error = None;
            state.error_field = None;
            state.focus_field = None;
        }
    }

    let mut open = true;
    let mut cancel = false;
    let mut submit = false;
    let mut clear_file = false;
    let window_palette = context_palette(ctx);
    let _ = egui::Window::new(egui::RichText::new(t(strings::ADD_DIALOG_TITLE)).strong())
        .id(add_dialog_id())
        .open(&mut open)
        .collapsible(false)
        .resizable(true)
        .default_width(560.0)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .frame(dialog_window_frame(window_palette))
        .show(ctx, |ui| {
            let palette = theme::current(ui);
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
                error_field,
                focus_field,
                paste_requested,
                ..
            } = state;

            // 主体内容整体可滚动；底部按钮栏固定在滚动区之外，小窗口高度下仍可操作。
            let scroll_max = dialog_scroll_max_height(ui, 58.0, 180.0, 470.0);
            egui::ScrollArea::vertical()
                .id_salt("add_dialog_scroll")
                .auto_shrink([false, true])
                .max_height(scroll_max)
                .show(ui, |ui| {
                    // ---- 来源区 ----
                    dialog_section(ui, Some(&t(strings::ADD_SOURCE_LABEL)), |ui| {
                        let source_invalid = *error_field == Some(AddErrorField::Source);
                        let live_hint = source_live_hint(text_source, inspection.is_some());
                        let source_edit = egui::TextEdit::singleline(text_source)
                            .hint_text(t(strings::ADD_SOURCE_HINT))
                            .desired_width(f32::INFINITY)
                            .text_color(palette.text)
                            .background_color(if source_invalid {
                                field_error_background()
                            } else {
                                palette.base_bg
                            });
                        let source_response = ui.add(source_edit);
                        #[cfg(test)]
                        probe::record_source_edit_id(source_response.id);
                        if *focus_field == Some(AddErrorField::Source) {
                            source_response.request_focus();
                        }
                        if field_enter_submit(ctx, &source_response) {
                            submit = true;
                        }
                        ui.horizontal(|ui| {
                            if ui.button(t(strings::ADD_PASTE)).clicked() {
                                *paste_requested = true;
                                ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaste);
                            }
                            if ui.button(t(strings::ADD_CLEAR)).clicked() {
                                text_source.clear();
                                *error = None;
                                *error_field = None;
                                *focus_field = None;
                            }
                        });
                        // 即时校验提示（非阻塞）：有效绿色、无效红色；
                        // 提交校验失败时以内联错误为准，避免重复。
                        if !source_invalid {
                            if let Some((valid, hint)) = live_hint {
                                let color = if valid {
                                    palette.success
                                } else {
                                    palette.error
                                };
                                ui.add(
                                    egui::Label::new(egui::RichText::new(hint).color(color))
                                        .wrap(),
                                );
                            }
                        }
                        if source_invalid {
                            if let Some(message) = error.as_ref() {
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(message.as_str())
                                            .color(palette.error),
                                    )
                                    .wrap(),
                                );
                            }
                        }
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(t(strings::ADD_SOURCE_HELP))
                                    .small()
                                    .color(palette.weak_text),
                            )
                            .wrap(),
                        );
                    });
                    ui.add_space(6.0);

                    // ---- 文件区 ----
                    dialog_section(ui, Some(&t(strings::ADD_FILE_LABEL)), |ui| {
                        let inspecting = pending_inspect.is_some();
                        ui.horizontal(|ui| {
                            if ui
                                .add_enabled(
                                    !inspecting,
                                    egui::Button::new(t(strings::ADD_CHOOSE_FILE)),
                                )
                                .clicked()
                            {
                                file_dialog.pick_file();
                            }
                            if inspecting {
                                ui.spinner();
                                ui.label(t(strings::ADD_INSPECTING));
                            }
                        });
                        if let Some(path) = selected_file.as_ref() {
                            ui.horizontal(|ui| {
                                ui.label(strings::add_selected_file(
                                    &path.display().to_string(),
                                ));
                                if ui.button(t(strings::ADD_CLEAR_FILE)).clicked() {
                                    clear_file = true;
                                }
                            });
                        }
                        if let Some(inspection) = inspection.as_ref() {
                            ui.add_space(4.0);
                            egui::Frame::new()
                                .fill(palette.base_bg)
                                .stroke(egui::Stroke::new(1.0, palette.border))
                                .inner_margin(egui::Margin::symmetric(6, 4))
                                .show(ui, |ui| {
                                    ui.set_min_width(ui.available_width());
                                    ui.label(strings::add_inspection_name(&inspection.name));
                                    ui.label(strings::add_inspection_size(
                                        &format::format_size(inspection.total_length),
                                    ));
                                    ui.label(strings::add_inspection_hash(
                                        &inspection.info_hash,
                                    ));
                                    let selected_count = file_checks
                                        .iter()
                                        .filter(|&&checked| checked)
                                        .count();
                                    ui.horizontal(|ui| {
                                        ui.label(strings::add_files_summary(
                                            selected_count,
                                            inspection.files.len(),
                                        ));
                                        if ui.button(t(strings::ADD_SELECT_ALL)).clicked() {
                                            for checked in file_checks.iter_mut() {
                                                *checked = true;
                                            }
                                        }
                                        if ui.button(t(strings::ADD_SELECT_NONE)).clicked() {
                                            for checked in file_checks.iter_mut() {
                                                *checked = false;
                                            }
                                        }
                                    });
                                    if inspection.files.is_empty() {
                                        ui.label(t(strings::ADD_NO_FILES));
                                    } else {
                                        // 固定行高虚拟化（egui show_rows）：无论文件数多少，
                                        // 每帧仅实例化可见范围内的文件行，保留复选框、路径、
                                        // 大小与全选/全不选行为。
                                        let row_height =
                                            ui.spacing().interact_size.y.max(18.0);
                                        egui::ScrollArea::vertical()
                                            .id_salt("add_dialog_file_list")
                                            .max_height(160.0)
                                            .auto_shrink([false, true])
                                            .show_rows(
                                                ui,
                                                row_height,
                                                inspection.files.len(),
                                                |ui, row_range| {
                                                    for index in row_range {
                                                        let Some(file) =
                                                            inspection.files.get(index)
                                                        else {
                                                            continue;
                                                        };
                                                        #[cfg(test)]
                                                        probe::record_file_row_draw();
                                                        ui.allocate_ui_with_layout(
                                                            egui::vec2(
                                                                ui.available_width(),
                                                                row_height,
                                                            ),
                                                            egui::Layout::left_to_right(
                                                                egui::Align::Center,
                                                            ),
                                                            |ui| {
                                                                if let Some(checked) =
                                                                    file_checks
                                                                        .get_mut(index)
                                                                {
                                                                    ui.checkbox(checked, "");
                                                                }
                                                                ui.add(
                                                                    egui::Label::new(
                                                                        file.path.as_str(),
                                                                    )
                                                                    .truncate(),
                                                                );
                                                                ui.with_layout(
                                                                    egui::Layout::right_to_left(
                                                                        egui::Align::Center,
                                                                    ),
                                                                    |ui| {
                                                                        ui.label(
                                                                            format::format_size(
                                                                                file.length,
                                                                            ),
                                                                        );
                                                                    },
                                                                );
                                                            },
                                                        );
                                                    }
                                                },
                                            );
                                    }
                                });
                        }
                    });
                    ui.add_space(6.0);

                    // ---- 保存路径区 ----
                    dialog_section(ui, Some(&t(strings::ADD_SAVE_PATH_LABEL)), |ui| {
                        let path_invalid = *error_field == Some(AddErrorField::SavePath);
                        let path_edit_width = (ui.available_width() - 80.0).max(160.0);
                        ui.horizontal(|ui| {
                            let path_edit = egui::TextEdit::singleline(save_path)
                                .desired_width(path_edit_width)
                                .text_color(palette.text)
                                .background_color(if path_invalid {
                                    field_error_background()
                                } else {
                                    palette.base_bg
                                });
                            let path_response = ui.add(path_edit);
                            if *focus_field == Some(AddErrorField::SavePath) {
                                path_response.request_focus();
                            }
                            if field_enter_submit(ctx, &path_response) {
                                submit = true;
                            }
                            if ui.button(t(strings::DIALOG_BROWSE)).clicked() {
                                dir_dialog.pick_directory();
                            }
                        });
                        if path_invalid {
                            if let Some(message) = error.as_ref() {
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(message.as_str())
                                            .color(palette.error),
                                    )
                                    .wrap(),
                                );
                            }
                        }
                    });
                    ui.add_space(6.0);

                    // ---- 选项区 ----
                    dialog_section(ui, None, |ui| {
                        ui.checkbox(start_now, t(strings::ADD_START_NOW));
                    });

                    // 检视进行中错误（无对应文本框）与无字段归属的全局错误在主体内展示；
                    // 来源/路径字段错误已内联到各自字段下方，避免重复。
                    if *error_field == Some(AddErrorField::Inspect) || error_field.is_none() {
                        if let Some(message) = error.as_ref() {
                            ui.add_space(6.0);
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(message.as_str())
                                        .color(palette.error),
                                )
                                .wrap(),
                            );
                        }
                    }
                    // 一次性焦点请求已消费，避免每帧重复抢焦点。
                    *focus_field = None;
                }); // 结束主体 ScrollArea

            // 固定底部按钮栏（不随主体滚动）。
            ui.add_space(4.0);
            ui.separator();
            ui.horizontal(|ui| {
                let busy = pending_add.is_some();
                ui.label(
                    egui::RichText::new(t(strings::DIALOG_KEYBOARD_HINT))
                        .weak()
                        .small(),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let cancel_button =
                        ui.add_enabled(!busy, egui::Button::new(t(strings::DIALOG_CANCEL)));
                    #[cfg(test)]
                    probe::record_cancel(cancel_button.rect);
                    if cancel_button.clicked() {
                        cancel = true;
                    }
                    let confirm_button = primary_button(ui, &t(strings::DIALOG_CONFIRM), !busy);
                    #[cfg(test)]
                    probe::record_confirm(confirm_button.rect);
                    if confirm_button.clicked() {
                        submit = true;
                    }
                    if busy {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(t(strings::ADD_SUBMITTING));
                        });
                    }
                });
            });
        });

    // 清除已选 .torrent（在窗口闭包外执行，避免与闭包内的可变借用冲突）。
    if clear_file {
        clear_inspection(state);
        state.error = None;
        state.error_field = None;
        state.focus_field = None;
    }

    // 先驱动文件/目录选择窗口：其 Esc 快捷键会消费 Esc 事件，避免误关添加对话框。
    state.file_dialog.update(ctx);
    if let Some(path) = state.file_dialog.take_picked() {
        begin_inspect(state, client, path);
    }
    state.dir_dialog.update(ctx);
    if let Some(dir) = state.dir_dialog.take_picked() {
        state.save_path = dir.display().to_string();
        state.error = None;
        state.error_field = None;
        state.focus_field = None;
    }

    // Esc 关闭添加对话框（文件/目录选择器未消费该键时才会到达这里）。
    let esc_pressed =
        ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));

    if cancel || !open || esc_pressed {
        state.reset_after_close();
        return;
    }
    if submit {
        submit_add(state, client);
    }
}

// ---------------------------------------------------------------------------
// “从 URL 下载”对话框（多行链接）
// ---------------------------------------------------------------------------

/// “从 URL 下载”对话框状态：多行链接输入、校验错误与在途添加回执。
pub struct UrlDialogState {
    pub open: bool,
    pub text: String,
    pub error: Option<String>,
    /// 已提交但尚未收到回执的添加命令（窗口关闭后仍继续轮询，失败以 toast 反馈）。
    pending: Vec<oneshot::Receiver<Result<TorrentId, SessionError>>>,
}

impl Default for UrlDialogState {
    fn default() -> Self {
        Self {
            open: false,
            text: String::new(),
            error: None,
            pending: Vec::new(),
        }
    }
}

impl UrlDialogState {
    /// 打开“从 URL 下载”对话框并清空输入。
    pub fn open_new(&mut self) {
        self.open = true;
        self.text.clear();
        self.error = None;
    }

    /// 关闭并清空输入（在途回执保留轮询）。
    fn reset_after_close(&mut self) {
        self.open = false;
        self.text.clear();
        self.error = None;
    }
}

/// 解析“从 URL 下载”输入中的一行：磁力链接、HTTP(S) 链接，或裸信息哈希（40 位十六进制 /
/// 32 位 base32），裸哈希自动包装为磁力链接。
pub fn parse_url_dialog_line(line: &str) -> Result<AddTorrentSource, String> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Err(t(strings::URL_DIALOG_INVALID).to_owned());
    }
    let is_hex_hash = trimmed.len() == 40 && trimmed.chars().all(|ch| ch.is_ascii_hexdigit());
    let is_base32_hash = trimmed.len() == 32
        && trimmed
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric());
    let parsed = if (is_hex_hash || is_base32_hash) && !trimmed.contains(':') {
        let magnet = format!("magnet:?xt=urn:btih:{trimmed}");
        parse_add_source(&magnet)
    } else {
        parse_add_source(trimmed)
    };
    parsed.map_err(|_| t(strings::URL_DIALOG_INVALID).to_owned())
}

/// 解析多行输入：返回全部有效来源；遇到第一行无效输入时返回带行号前缀的错误文案。
pub fn parse_url_dialog_lines(text: &str) -> Result<Vec<AddTorrentSource>, String> {
    let mut sources = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        match parse_url_dialog_line(trimmed) {
            Ok(source) => sources.push(source),
            Err(_) => return Err(strings::url_dialog_invalid(trimmed)),
        }
    }
    if sources.is_empty() {
        return Err(t(strings::URL_DIALOG_EMPTY).to_owned());
    }
    Ok(sources)
}

/// 渲染“从 URL 下载”对话框并推进在途添加回执；每帧调用。
pub fn show_url_dialog(
    ctx: &egui::Context,
    state: &mut UrlDialogState,
    client: &SessionClient,
    settings: &SessionConfig,
    notices: &mut Vec<UiNotice>,
) {
    // 轮询历史回执：失败以 toast 反馈，成功由会话事件 toast 反馈。
    let mut remaining = Vec::new();
    for mut receiver in state.pending.drain(..) {
        match receiver.try_recv() {
            Err(TryRecvError::Empty) => remaining.push(receiver),
            Ok(Ok(_)) => {}
            Ok(Err(err)) => notices.push(UiNotice {
                text: strings::add_failed(&err.to_string()),
                is_error: true,
            }),
            Err(TryRecvError::Closed) => notices.push(UiNotice {
                text: strings::add_failed(&SessionError::ChannelClosed.to_string()),
                is_error: true,
            }),
        }
    }
    state.pending = remaining;
    if !state.open {
        return;
    }

    let mut open = true;
    let mut download = false;
    let mut cancel = false;
    let window_palette = context_palette(ctx);
    let _ = egui::Window::new(egui::RichText::new(t(strings::URL_DIALOG_TITLE)).strong())
        .id(url_dialog_id())
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .default_width(520.0)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .frame(dialog_window_frame(window_palette))
        .show(ctx, |ui| {
            let palette = theme::current(ui);
            ui.set_min_width(504.0);
            ui.label(
                egui::RichText::new(t(strings::URL_DIALOG_LABEL))
                    .strong()
                    .color(palette.text),
            );
            ui.add_space(4.0);
            let edit = egui::TextEdit::multiline(&mut state.text)
                .desired_rows(7)
                .desired_width(f32::INFINITY)
                .text_color(palette.text)
                .background_color(palette.base_bg);
            let response = ui.add(edit);
            if response.changed() {
                state.error = None;
            }
            ui.add_space(4.0);
            if let Some(error) = state.error.as_ref() {
                ui.add(
                    egui::Label::new(egui::RichText::new(error.as_str()).color(palette.error))
                        .wrap(),
                );
            } else {
                ui.label(
                    egui::RichText::new(t(strings::URL_DIALOG_HINT)).color(palette.text),
                );
            }
            ui.add_space(8.0);
            // 居中按钮行：下载 / 取消。
            let download_width = measure_dialog_button_width(ui, &t(strings::URL_DIALOG_DOWNLOAD));
            let cancel_width = measure_dialog_button_width(ui, &t(strings::DIALOG_CANCEL));
            let spacing = ui.spacing().item_spacing.x;
            let total = download_width + cancel_width + spacing;
            ui.horizontal(|ui| {
                let pad = ((ui.available_width() - total) * 0.5).max(0.0);
                ui.add_space(pad);
                let download_button = ui.add_sized(
                    [download_width, 26.0],
                    egui::Button::new(t(strings::URL_DIALOG_DOWNLOAD)),
                );
                #[cfg(test)]
                probe::record_confirm(download_button.rect);
                if download_button.clicked() {
                    download = true;
                }
                let cancel_button = ui.add_sized(
                    [cancel_width, 26.0],
                    egui::Button::new(t(strings::DIALOG_CANCEL)),
                );
                #[cfg(test)]
                probe::record_cancel(cancel_button.rect);
                if cancel_button.clicked() {
                    cancel = true;
                }
            });
        });

    let esc_pressed =
        ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
    if cancel || !open || esc_pressed {
        state.reset_after_close();
        return;
    }
    if download {
        match parse_url_dialog_lines(&state.text) {
            Ok(sources) => {
                let save_path = format::effective_download_dir(settings);
                let mut first_error = None;
                for source in sources {
                    let options = AddTorrentOptions {
                        save_path: save_path.clone(),
                        ..Default::default()
                    };
                    let result = match source {
                        AddTorrentSource::Magnet(magnet) => client.add_magnet(magnet, options),
                        AddTorrentSource::Url(url) => client.add_torrent_url(url, options),
                        AddTorrentSource::File(path) => client.add_torrent_file(path, options),
                    };
                    match result {
                        Ok(receiver) => state.pending.push(receiver),
                        Err(err) => {
                            first_error =
                                Some(strings::command_failed(&err.to_string()));
                            break;
                        }
                    }
                }
                if let Some(message) = first_error {
                    state.error = Some(message);
                } else {
                    state.reset_after_close();
                }
            }
            Err(message) => state.error = Some(message),
        }
    }
}

/// 测量对话框按钮在当前样式下的近似占用宽度（文本 + 内边距 + 边框余量）。
fn measure_dialog_button_width(ui: &egui::Ui, text: &str) -> f32 {
    let font_id = egui::TextStyle::Button.resolve(ui.style());
    let text_width = ui
        .painter()
        .layout_no_wrap(text.to_owned(), font_id, egui::Color32::PLACEHOLDER)
        .size()
        .x;
    (text_width + ui.spacing().button_padding.x * 2.0 + 20.0).max(80.0)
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
        self.validate(base).map_err(|err| err.message)
    }

    /// 聚合校验：一次性收集全部字段错误（按固定字段顺序），全部合法时才构造完整配置。
    /// 错误文案与 [`SettingsDraft::to_config`] 完全一致，供界面按字段内联展示。
    fn validate_all(
        &self,
        base: &SessionConfig,
    ) -> Result<SessionConfig, Vec<SettingsValidationError>> {
        let mut errors = Vec::new();
        let tagged = |field: SettingsField, label: &'static str, detail: String| {
            SettingsValidationError {
                field,
                message: strings::settings_field_error(label, &detail),
            }
        };

        let listen_port = match parse_u16_in_range(&self.listen_port, 1, 65535) {
            Ok(value) => value,
            Err(err) => {
                errors.push(tagged(
                    SettingsField::ListenPort,
                    t_static(strings::SETTINGS_LISTEN_PORT),
                    err,
                ));
                0
            }
        };
        let max_connections = match parse_usize_in_range(&self.max_connections, 1, 200) {
            Ok(value) => value,
            Err(err) => {
                errors.push(tagged(
                    SettingsField::MaxConnections,
                    t_static(strings::SETTINGS_MAX_CONNECTIONS),
                    err,
                ));
                0
            }
        };
        let max_active_downloads =
            match parse_usize_in_range(&self.max_active_downloads, 1, 1024) {
                Ok(value) => value,
                Err(err) => {
                    errors.push(tagged(
                        SettingsField::MaxActiveDownloads,
                        t_static(strings::SETTINGS_MAX_ACTIVE_DOWNLOADS),
                        err,
                    ));
                    0
                }
            };
        let max_active_seeds = match parse_usize_in_range(&self.max_active_seeds, 1, 1024) {
            Ok(value) => value,
            Err(err) => {
                errors.push(tagged(
                    SettingsField::MaxActiveSeeds,
                    t_static(strings::SETTINGS_MAX_ACTIVE_SEEDS),
                    err,
                ));
                0
            }
        };
        // 文本未修改（忽略首尾空白）时沿用原始精确值，避免非 1024 整数倍限速被 KiB 取整截断。
        let download_limit = if self.download_limit_kib.trim() == self.original_download_limit_text {
            self.original_download_limit
        } else {
            match parse_kib_limit(&self.download_limit_kib) {
                Ok(value) => value,
                Err(err) => {
                    errors.push(tagged(
                        SettingsField::DownloadLimit,
                        t_static(strings::SETTINGS_DOWNLOAD_LIMIT),
                        err,
                    ));
                    None
                }
            }
        };
        let upload_limit = if self.upload_limit_kib.trim() == self.original_upload_limit_text {
            self.original_upload_limit
        } else {
            match parse_kib_limit(&self.upload_limit_kib) {
                Ok(value) => value,
                Err(err) => {
                    errors.push(tagged(
                        SettingsField::UploadLimit,
                        t_static(strings::SETTINGS_UPLOAD_LIMIT),
                        err,
                    ));
                    None
                }
            }
        };
        let download_dir = self.download_dir.trim();
        if download_dir.is_empty() {
            errors.push(SettingsValidationError {
                field: SettingsField::DownloadDir,
                message: t(strings::SETTINGS_ERR_DOWNLOAD_DIR).to_owned(),
            });
        }

        if !errors.is_empty() {
            return Err(errors);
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

    /// 带字段归属的单错误校验（返回首个出错字段）：错误文案与
    /// [`SettingsDraft::to_config`] 完全一致，供既有调用与测试使用。
    fn validate(
        &self,
        base: &SessionConfig,
    ) -> Result<SessionConfig, SettingsValidationError> {
        self.validate_all(base)
            .map_err(|mut errors| errors.remove(0))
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
            RegistryAction::TorrentAssociation => t_static(strings::REGISTRY_ACTION_TORRENT),
            RegistryAction::MagnetProtocol => t_static(strings::REGISTRY_ACTION_MAGNET),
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

/// 设置对话框校验失败时关联的字段（用于内联高亮、聚焦与 tooltip 定位）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SettingsField {
    ListenPort,
    MaxConnections,
    MaxActiveDownloads,
    MaxActiveSeeds,
    DownloadLimit,
    UploadLimit,
    DownloadDir,
}

/// 带字段归属的设置校验错误；`message` 与旧版 `SettingsDraft::to_config` 完全一致。
#[derive(Debug, Clone)]
struct SettingsValidationError {
    field: SettingsField,
    message: String,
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
    /// 提交校验失败时关联的首个出错字段（驱动全局错误行门控与一次性聚焦）。
    error_field: Option<SettingsField>,
    /// 一次性焦点请求：提交失败后的下一帧把焦点放到首个出错字段，消费后即清空。
    focus_field: Option<SettingsField>,
    /// 最近一次提交校验收集到的全部字段错误（按字段内联展示，支持一次报多个）。
    field_errors: Vec<SettingsValidationError>,
    /// 自动管理规则分区状态（规则列表 + 编辑草稿）。
    pub rules: AutoRulesState,
    /// 带宽调度分区状态（时段列表 + 替代限速值）。
    pub schedule: ScheduleState,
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
            error_field: None,
            focus_field: None,
            field_errors: Vec::new(),
            rules: AutoRulesState::default(),
            schedule: ScheduleState::from_config(config),
        }
    }

    /// 重新打开设置窗口：以当前配置重建草稿与目录选择器，并载入当前自动管理规则，
    /// 但保留在途保存回执，避免保存后立即重开窗口时丢弃回执、导致会话已生效而界面配置滞后。
    pub fn reopen(&mut self, config: &SessionConfig, rules: &[AutoRule]) {
        let pending_save = self.pending_save.take();
        *self = Self::from_config(config);
        self.pending_save = pending_save;
        self.rules = AutoRulesState::new(rules.to_vec());
    }
}

impl SettingsField {
    /// 是否为只接受非负整数的数字字段（下载目录是路径，不做数字过滤）。
    fn is_numeric(self) -> bool {
        !matches!(self, SettingsField::DownloadDir)
    }
}

/// 从聚合校验结果中查找某字段的错误文案（用于紧贴该字段内联展示）。
fn settings_field_error_for<'a>(
    errors: &'a [SettingsValidationError],
    field: SettingsField,
) -> Option<&'a str> {
    errors
        .iter()
        .find(|error| error.field == field)
        .map(|error| error.message.as_str())
}

/// 数字输入框过滤：仅保留 ASCII 数字字符。键入与粘贴都会经 TextEdit 变更绑定字符串，
/// 在 `ui.add` 之后统一 `retain` 即可同时覆盖键盘输入与剪贴板粘贴两条路径。
fn filter_numeric_input(value: &mut String) {
    value.retain(|c| c.is_ascii_digit());
}

/// 渲染设置网格中的一个字段：第一行为标签 + 输入框（均带悬停说明），出错时红底高亮、
/// 下一帧聚焦、数字字段即时过滤非数字字符，并支持单行输入框按 Enter 提交；
/// 若该字段有校验错误，第二行在输入框列内联展示错误文案。本函数自行结束网格行。
#[allow(clippy::too_many_arguments)]
fn settings_field_row(
    ui: &mut egui::Ui,
    label: &str,
    tooltip: &str,
    value: &mut String,
    field: SettingsField,
    field_errors: &[SettingsValidationError],
    focus_field: &mut Option<SettingsField>,
    enter_submit: &mut bool,
) {
    let palette = theme::current(ui);
    let error_message = settings_field_error_for(field_errors, field);
    let invalid = error_message.is_some();

    ui.label(egui::RichText::new(label).color(palette.text))
        .on_hover_text(tooltip);
    let edit = egui::TextEdit::singleline(value)
        .desired_width(140.0)
        .text_color(palette.text)
        .background_color(if invalid {
            field_error_background()
        } else {
            palette.base_bg
        });
    let response = ui.add(edit);
    #[cfg(test)]
    probe::record_settings_field_id(field, response.id);
    if *focus_field == Some(field) {
        response.request_focus();
    }
    if field_enter_submit(ui.ctx(), &response) {
        *enter_submit = true;
    }
    response.on_hover_text(tooltip);
    if field.is_numeric() {
        filter_numeric_input(value);
    }
    ui.end_row();

    // 错误文案放在第二列（输入框列），紧贴对应字段下方；第一列留空保持对齐。
    if let Some(message) = error_message {
        ui.label("");
        ui.colored_label(palette.error, message);
        ui.end_row();
    }
}

#[allow(clippy::too_many_arguments)]
fn show_settings_sections(
    ui: &mut egui::Ui,
    draft: &mut SettingsDraft,
    dir_dialog: &mut FileDialog,
    registry_click: &mut Option<RegistryAction>,
    field_errors: &[SettingsValidationError],
    focus_field: &mut Option<SettingsField>,
    enter_submit: &mut bool,
    rules: &mut AutoRulesState,
    schedule: &mut ScheduleState,
    client: &SessionClient,
    notices: &mut Vec<UiNotice>,
) {
    dialog_section(ui, Some(&t(strings::SETTINGS_SECTION_CONNECTION)), |ui| {
        egui::Grid::new("settings_connection_grid")
            .num_columns(2)
            .spacing([12.0, 6.0])
            .show(ui, |ui| {
                settings_field_row(
                    ui,
                    &t(strings::SETTINGS_LISTEN_PORT),
                    &t(strings::SETTINGS_TIP_LISTEN_PORT),
                    &mut draft.listen_port,
                    SettingsField::ListenPort,
                    field_errors,
                    focus_field,
                    enter_submit,
                );
                settings_field_row(
                    ui,
                    &t(strings::SETTINGS_MAX_CONNECTIONS),
                    &t(strings::SETTINGS_TIP_MAX_CONNECTIONS),
                    &mut draft.max_connections,
                    SettingsField::MaxConnections,
                    field_errors,
                    focus_field,
                    enter_submit,
                );
                settings_field_row(
                    ui,
                    &strings::settings_restart_hint(&t(strings::SETTINGS_MAX_ACTIVE_DOWNLOADS)),
                    &t(strings::SETTINGS_TIP_MAX_ACTIVE_DOWNLOADS),
                    &mut draft.max_active_downloads,
                    SettingsField::MaxActiveDownloads,
                    field_errors,
                    focus_field,
                    enter_submit,
                );
                settings_field_row(
                    ui,
                    &strings::settings_restart_hint(&t(strings::SETTINGS_MAX_ACTIVE_SEEDS)),
                    &t(strings::SETTINGS_TIP_MAX_ACTIVE_SEEDS),
                    &mut draft.max_active_seeds,
                    SettingsField::MaxActiveSeeds,
                    field_errors,
                    focus_field,
                    enter_submit,
                );
            });
    });
    ui.add_space(6.0);

    dialog_section(ui, Some(&t(strings::SETTINGS_SECTION_DIRECTORIES)), |ui| {
        let palette = theme::current(ui);
        let dir_error = settings_field_error_for(field_errors, SettingsField::DownloadDir);
        let dir_invalid = dir_error.is_some();
        ui.label(egui::RichText::new(t(strings::SETTINGS_DOWNLOAD_DIR)).color(palette.text))
            .on_hover_text(t(strings::SETTINGS_TIP_DOWNLOAD_DIR));
        let dir_edit_width = (ui.available_width() - 80.0).max(180.0);
        ui.horizontal(|ui| {
            let dir_edit = egui::TextEdit::singleline(&mut draft.download_dir)
                .desired_width(dir_edit_width)
                .text_color(palette.text)
                .background_color(if dir_invalid {
                    field_error_background()
                } else {
                    palette.base_bg
                });
            let dir_response = ui.add(dir_edit);
            #[cfg(test)]
            probe::record_settings_field_id(SettingsField::DownloadDir, dir_response.id);
            if *focus_field == Some(SettingsField::DownloadDir) {
                dir_response.request_focus();
            }
            if field_enter_submit(ui.ctx(), &dir_response) {
                *enter_submit = true;
            }
            dir_response.on_hover_text(t(strings::SETTINGS_TIP_DOWNLOAD_DIR));
            if ui.button(t(strings::DIALOG_BROWSE)).clicked() {
                seed_dir_dialog(dir_dialog, &draft.download_dir);
                dir_dialog.pick_directory();
            }
        });
        if let Some(message) = dir_error {
            ui.add(egui::Label::new(egui::RichText::new(message).color(palette.error)).wrap());
        }
    });
    ui.add_space(6.0);

    dialog_section(ui, Some(&t(strings::SETTINGS_SECTION_LIMITS)), |ui| {
        egui::Grid::new("settings_limits_grid")
            .num_columns(2)
            .spacing([12.0, 6.0])
            .show(ui, |ui| {
                settings_field_row(
                    ui,
                    &t(strings::SETTINGS_DOWNLOAD_LIMIT),
                    &t(strings::SETTINGS_TIP_DOWNLOAD_LIMIT),
                    &mut draft.download_limit_kib,
                    SettingsField::DownloadLimit,
                    field_errors,
                    focus_field,
                    enter_submit,
                );
                settings_field_row(
                    ui,
                    &t(strings::SETTINGS_UPLOAD_LIMIT),
                    &t(strings::SETTINGS_TIP_UPLOAD_LIMIT),
                    &mut draft.upload_limit_kib,
                    SettingsField::UploadLimit,
                    field_errors,
                    focus_field,
                    enter_submit,
                );
            });
        let palette = theme::current(ui);
        ui.label(
            egui::RichText::new(t(strings::SETTINGS_LIMIT_HINT)).color(palette.weak_text),
        );
    });
    ui.add_space(6.0);

    dialog_section(ui, Some(&t(strings::SETTINGS_SECTION_PROTOCOL)), |ui| {
        let palette = theme::current(ui);
        ui.checkbox(&mut draft.pex_enabled, t(strings::SETTINGS_ENABLE_PEX));
        ui.checkbox(&mut draft.dht_enabled, t(strings::SETTINGS_ENABLE_DHT));
        ui.add(
            egui::Label::new(
                egui::RichText::new(t(strings::SETTINGS_DHT_NOTE))
                    .small()
                    .color(palette.weak_text),
            )
            .wrap(),
        );
    });
    ui.add_space(6.0);

    // 界面语言：切换立即生效（当前帧之后的文案随之切换）并写入 UI 配置文件。
    dialog_section(ui, Some(&t(strings::SETTINGS_SECTION_APPEARANCE)), |ui| {
        let palette = theme::current(ui);
        let mut selected = i18n::current();
        egui::Grid::new("settings_appearance_grid")
            .num_columns(2)
            .spacing([12.0, 6.0])
            .show(ui, |ui| {
                ui.label(egui::RichText::new(t(strings::SETTINGS_LANGUAGE)).color(palette.text));
                egui::ComboBox::from_id_salt("settings_language_combo")
                    .selected_text(t(strings::language_label_key(selected)))
                    .show_ui(ui, |ui| {
                        for language in Language::ALL {
                            ui.selectable_value(
                                &mut selected,
                                language,
                                t(strings::language_label_key(language)),
                            );
                        }
                    });
                ui.end_row();
            });
        if selected != i18n::current() {
            config::set_ui_language(selected);
        }
    });
    ui.add_space(6.0);

    dialog_section(ui, Some(&t(strings::SETTINGS_SECTION_TRAY)), |ui| {
        ui.checkbox(
            &mut draft.start_minimized,
            t(strings::SETTINGS_START_MINIMIZED),
        );
        ui.checkbox(
            &mut draft.minimize_to_tray,
            t(strings::SETTINGS_MINIMIZE_TO_TRAY),
        );
        ui.checkbox(&mut draft.close_to_tray, t(strings::SETTINGS_CLOSE_TO_TRAY));
    });
    ui.add_space(6.0);

    dialog_section(ui, Some(&t(strings::SETTINGS_SECTION_ASSOCIATION)), |ui| {
        let palette = theme::current(ui);
        ui.add(
            egui::Label::new(
                egui::RichText::new(t(strings::SETTINGS_ASSOCIATION_HINT))
                    .small()
                    .color(palette.weak_text),
            )
            .wrap(),
        );
        ui.horizontal(|ui| {
            if ui.button(t(strings::REGISTRY_BUTTON_TORRENT)).clicked() {
                *registry_click = Some(RegistryAction::TorrentAssociation);
            }
            if ui.button(t(strings::REGISTRY_BUTTON_MAGNET)).clicked() {
                *registry_click = Some(RegistryAction::MagnetProtocol);
            }
        });
    });
    ui.add_space(6.0);

    // 自动管理规则：规则列表 + 新建 / 编辑 / 删除 + 对现有任务重新应用。
    dialog_section(ui, Some(&t(strings::SETTINGS_SECTION_RULES)), |ui| {
        show_auto_rules_section(ui, rules, client, notices);
    });
    ui.add_space(6.0);

    // 带宽调度：时段表格 + 新建 / 编辑 / 删除 + 替代限速值。
    dialog_section(ui, Some(&t(strings::SETTINGS_SECTION_SCHEDULE)), |ui| {
        show_schedule_section(ui, schedule, client, notices);
    });
}

/// 校验草稿并提交保存：校验失败时一次收集全部字段错误并按字段内联展示（首个字段高亮聚焦）；
/// 对话框仍打开时错误只走内联、不推 toast，仅在窗口已关闭（内联不可见）时才补通知。
fn submit_settings(
    state: &mut SettingsDialogState,
    client: &SessionClient,
    settings: &SessionConfig,
    notices: &mut Vec<UiNotice>,
) {
    state.error_field = None;
    state.focus_field = None;
    state.field_errors.clear();
    match state.draft.validate_all(settings) {
        Ok(config) => match client.update_config(config) {
            Ok(receiver) => {
                state.pending_save = Some(receiver);
                state.error = None;
                state.error_field = None;
                state.focus_field = None;
                state.field_errors.clear();
            }
            Err(err) => {
                // 命令发送失败不属于某个输入字段，仅展示全局错误。
                let message = strings::command_failed(&err.to_string());
                state.error = Some(message.clone());
                // 对话框仍打开时只内联，避免与 toast 双显；关闭后才推通知。
                if !state.open {
                    notices.push(UiNotice {
                        text: message,
                        is_error: true,
                    });
                }
            }
        },
        Err(errors) => {
            // 一次收集全部字段错误：全部按字段内联展示，首个字段红底高亮并聚焦。
            if let Some(first) = errors.first().cloned() {
                state.field_errors = errors;
                state.error = Some(first.message.clone());
                state.error_field = Some(first.field);
                state.focus_field = Some(first.field);
                if !state.open {
                    notices.push(UiNotice {
                        text: first.message,
                        is_error: true,
                    });
                }
            }
        }
    }
}

/// 轮询自动管理规则的保存 / 重新应用回执，结果转为通知（toast）。
fn poll_pending_rules(state: &mut SettingsDialogState, notices: &mut Vec<UiNotice>) {
    if let Some(mut receiver) = state.rules.pending_save.take() {
        match receiver.try_recv() {
            Err(TryRecvError::Empty) => state.rules.pending_save = Some(receiver),
            Ok(Ok(())) => notices.push(UiNotice {
                text: t(strings::RULES_SAVED).to_owned(),
                is_error: false,
            }),
            Ok(Err(err)) => notices.push(UiNotice {
                text: strings::command_failed(&err.to_string()),
                is_error: true,
            }),
            Err(TryRecvError::Closed) => notices.push(UiNotice {
                text: strings::command_failed(&SessionError::ChannelClosed.to_string()),
                is_error: true,
            }),
        }
    }
    if let Some(mut receiver) = state.rules.pending_apply.take() {
        match receiver.try_recv() {
            Err(TryRecvError::Empty) => state.rules.pending_apply = Some(receiver),
            Ok(Ok(count)) => notices.push(UiNotice {
                text: strings::rules_applied(count),
                is_error: false,
            }),
            Ok(Err(err)) => notices.push(UiNotice {
                text: strings::command_failed(&err.to_string()),
                is_error: true,
            }),
            Err(TryRecvError::Closed) => notices.push(UiNotice {
                text: strings::command_failed(&SessionError::ChannelClosed.to_string()),
                is_error: true,
            }),
        }
    }
}

/// 轮询带宽调度与替代限速的保存回执，结果转为通知（toast）。
fn poll_pending_schedule(state: &mut SettingsDialogState, notices: &mut Vec<UiNotice>) {
    if let Some(mut receiver) = state.schedule.pending_save.take() {
        match receiver.try_recv() {
            Err(TryRecvError::Empty) => state.schedule.pending_save = Some(receiver),
            Ok(Ok(())) => notices.push(UiNotice {
                text: t(strings::SCHEDULE_SAVED).to_owned(),
                is_error: false,
            }),
            Ok(Err(err)) => notices.push(UiNotice {
                text: strings::command_failed(&err.to_string()),
                is_error: true,
            }),
            Err(TryRecvError::Closed) => notices.push(UiNotice {
                text: strings::command_failed(&SessionError::ChannelClosed.to_string()),
                is_error: true,
            }),
        }
    }
    if let Some(mut receiver) = state.schedule.pending_alt.take() {
        match receiver.try_recv() {
            Err(TryRecvError::Empty) => state.schedule.pending_alt = Some(receiver),
            Ok(Ok(())) => {}
            Ok(Err(err)) => notices.push(UiNotice {
                text: strings::command_failed(&err.to_string()),
                is_error: true,
            }),
            Err(TryRecvError::Closed) => notices.push(UiNotice {
                text: strings::command_failed(&SessionError::ChannelClosed.to_string()),
                is_error: true,
            }),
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
                    text: t(strings::SETTINGS_SAVED).to_owned(),
                    is_error: false,
                });
                saved = Some(effective);
            }
            Ok(Err(err)) => {
                let message = strings::settings_save_failed(&err.to_string());
                state.error = Some(message.clone());
                // 对话框仍打开时只内联显示，避免与 toast 双显；关闭后内联不可见才 toast。
                if !state.open {
                    notices.push(UiNotice {
                        text: message,
                        is_error: true,
                    });
                }
            }
            Err(TryRecvError::Closed) => {
                let message =
                    strings::settings_save_failed(&SessionError::ChannelClosed.to_string());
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
    // 自动管理规则与带宽调度的在途命令同样按帧轮询（窗口关闭后也不丢弃回执）。
    poll_pending_rules(state, notices);
    poll_pending_schedule(state, notices);
    if saved.is_some() || !state.open {
        state.registry_confirm = None;
        return saved;
    }

    let mut open = true;
    let mut save_clicked = false;
    let mut cancel_clicked = false;
    let mut enter_submit = false;
    let mut registry_click: Option<RegistryAction> = None;
    let window_palette = context_palette(ctx);
    let _ = egui::Window::new(egui::RichText::new(t(strings::SETTINGS_DIALOG_TITLE)).strong())
        .id(settings_dialog_id())
        .open(&mut open)
        .collapsible(false)
        .resizable(true)
        .default_width(520.0)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .frame(dialog_window_frame(window_palette))
        .show(ctx, |ui| {
            let palette = theme::current(ui);
            let SettingsDialogState {
                draft,
                error,
                pending_save,
                dir_dialog,
                error_field,
                focus_field,
                field_errors,
                rules,
                schedule,
                ..
            } = state;
            // 主体滚动区高度跟随窗口可用高度，为底部错误行与按钮栏预留空间。
            let scroll_max = dialog_scroll_max_height(ui, 92.0, 180.0, 480.0);
            egui::ScrollArea::vertical()
                .id_salt("settings_dialog_scroll")
                .auto_shrink([false, true])
                .max_height(scroll_max)
                .show(ui, |ui| {
                    show_settings_sections(
                        ui,
                        draft,
                        dir_dialog,
                        &mut registry_click,
                        field_errors.as_slice(),
                        &mut *focus_field,
                        &mut enter_submit,
                        rules,
                        schedule,
                        client,
                        notices,
                    );
                });
            // 字段级校验错误已内联到对应分组；这里仅展示无字段归属的错误（如保存命令失败）。
            if error_field.is_none() {
                if let Some(message) = error.as_ref() {
                    ui.add_space(4.0);
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(message.as_str()).color(palette.error),
                        )
                        .wrap(),
                    );
                }
            }
            // 一次性焦点请求已消费，避免每帧重复抢焦点。
            *focus_field = None;
            ui.add_space(4.0);
            ui.separator();
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new(t(strings::DIALOG_KEYBOARD_HINT))
                        .weak()
                        .small(),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let saving = pending_save.is_some();
                    let cancel_button =
                        ui.add_enabled(!saving, egui::Button::new(t(strings::DIALOG_CANCEL)));
                    #[cfg(test)]
                    probe::record_cancel(cancel_button.rect);
                    if cancel_button.clicked() {
                        cancel_clicked = true;
                    }
                    let save_button =
                        primary_button(ui, &t(strings::SETTINGS_SAVE), !saving);
                    #[cfg(test)]
                    probe::record_confirm(save_button.rect);
                    if save_button.clicked() {
                        save_clicked = true;
                    }
                    if saving {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(t(strings::SETTINGS_SAVING));
                        });
                    }
                });
            });
        });

    if cancel_clicked || !open {
        state.open = false;
        state.error = None;
        state.error_field = None;
        state.focus_field = None;
        state.field_errors.clear();
        state.registry_confirm = None;
        state.dir_dialog = FileDialog::new();
        return None;
    }
    if let Some(action) = registry_click {
        state.registry_confirm = Some(action);
    }
    // 注册表确认弹窗打开时，Enter 不触发设置保存（弹窗优先处理键盘）。
    if (save_clicked || enter_submit) && state.registry_confirm.is_none() {
        submit_settings(state, client, settings, notices);
    }

    state.dir_dialog.update(ctx);
    if let Some(dir) = state.dir_dialog.take_picked() {
        state.draft.download_dir = dir.display().to_string();
        state.error = None;
        state.error_field = None;
        state.focus_field = None;
        state.field_errors.clear();
    }
    // 注册表确认弹窗在最上层：其 should_close 会先消费 Esc；仅当弹窗未打开时，
    // Esc 才关闭设置窗口。
    show_registry_confirm(ctx, state);
    if state.registry_confirm.is_none() {
        let esc_pressed =
            ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        if esc_pressed {
            state.open = false;
            state.error = None;
            state.error_field = None;
            state.focus_field = None;
            state.field_errors.clear();
            state.registry_confirm = None;
            state.dir_dialog = FileDialog::new();
            return None;
        }
    }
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
        Err(_) => t(strings::EMPTY_VALUE).to_owned(),
    };
    let focus_marker = egui::Id::unique("rust_torrent_registry_confirm_focus");
    let mut confirm = false;
    let mut cancel = false;
    let modal_palette = context_palette(ctx);
    let modal = egui::Modal::new(egui::Id::unique("rust_torrent_registry_confirm"))
        .frame(dialog_modal_frame(modal_palette))
        .show(ctx, |ui| {
            let palette = theme::current(ui);
            ui.set_min_width(420.0);
            ui.set_max_width(520.0);
            ui.label(
                egui::RichText::new(t(strings::REGISTRY_CONFIRM_TITLE))
                    .strong()
                    .color(palette.text),
            );
            ui.add_space(4.0);
            // 主体内容超高时在滚动区内查看，底部按钮栏固定可见。
            let scroll_max = modal_scroll_max_height(ui, 128.0, 120.0, 360.0);
            egui::ScrollArea::vertical()
                .id_salt("registry_confirm_scroll")
                .auto_shrink([false, true])
                .max_height(scroll_max)
                .show(ui, |ui| {
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(t(strings::REGISTRY_CONFIRM_INTRO))
                                .color(palette.text),
                        )
                        .wrap(),
                    );
                    ui.add_space(6.0);
                    ui.label(
                        egui::RichText::new(action.label())
                            .strong()
                            .color(palette.accent),
                    );
                    ui.label(
                        egui::RichText::new(t(strings::REGISTRY_CONFIRM_TARGETS_LABEL))
                            .color(palette.weak_text),
                    );
                    egui::Frame::new()
                        .fill(palette.base_bg)
                        .stroke(egui::Stroke::new(1.0, palette.border))
                        .inner_margin(egui::Margin::symmetric(6, 4))
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            for line in action.target_lines(&command_line) {
                                ui.monospace(line);
                            }
                        });
                    if let Err(err) = &exe {
                        ui.add_space(6.0);
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(err.as_str()).color(palette.error),
                            )
                            .wrap(),
                        );
                    }
                });
            ui.add_space(8.0);
            ui.separator();
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let cancel_button = ui.button(t(strings::DIALOG_CANCEL));
                    #[cfg(test)]
                    probe::record_cancel(cancel_button.rect);
                    // 默认焦点放在“取消”，避免回车/误触直接写入注册表；
                    // 只有点击“确认写入”按钮才会调用注册函数。
                    focus_button_on_open(ctx, focus_marker, &cancel_button);
                    if cancel_button.clicked() {
                        cancel = true;
                    }
                    let confirm_button =
                        primary_button(ui, &t(strings::REGISTRY_CONFIRM_BUTTON), true);
                    #[cfg(test)]
                    probe::record_confirm(confirm_button.rect);
                    if confirm_button.clicked() {
                        confirm = true;
                    }
                });
            });
        });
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
        clear_modal_focus_marker(ctx, focus_marker);
    } else if cancel || modal.should_close() {
        state.registry_confirm = None;
        clear_modal_focus_marker(ctx, focus_marker);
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
    let focus_marker = egui::Id::unique("rust_torrent_delete_confirm_focus");
    let mut outcome = None;
    let modal_palette = context_palette(ctx);
    let modal = egui::Modal::new(egui::Id::unique("rust_torrent_delete_confirm"))
        .frame(dialog_modal_frame(modal_palette))
        .show(ctx, |ui| {
            let palette = theme::current(ui);
            ui.set_min_width(340.0);
            ui.label(
                egui::RichText::new(t(strings::DELETE_CONFIRM_TITLE))
                    .strong()
                    .color(palette.text),
            );
            ui.add_space(4.0);
            // 主体（数量说明 / 删除文件选项 / 风险提示）超高时在滚动区内查看，底部按钮栏固定。
            let scroll_max = modal_scroll_max_height(ui, 128.0, 120.0, 360.0);
            egui::ScrollArea::vertical()
                .id_salt("delete_confirm_scroll")
                .auto_shrink([false, true])
                .max_height(scroll_max)
                .show(ui, |ui| {
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(strings::delete_confirm_count_line(
                                state.ids.len(),
                            ))
                            .color(palette.text),
                        )
                        .wrap(),
                    );
                    ui.add_space(4.0);
                    ui.checkbox(&mut state.delete_files, t(strings::DELETE_CONFIRM_FILES));
                    ui.add_space(4.0);
                    if state.delete_files {
                        egui::Frame::new()
                            .fill(palette.panel_bg)
                            .stroke(egui::Stroke::new(1.0, palette.error))
                            .inner_margin(egui::Margin::symmetric(6, 4))
                            .show(ui, |ui| {
                                ui.set_min_width(ui.available_width());
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(
                                            t(strings::DELETE_CONFIRM_FILES_DELETE_WARNING),
                                        )
                                        .color(palette.error),
                                    )
                                    .wrap(),
                                );
                            });
                    } else {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(t(strings::DELETE_CONFIRM_FILES_KEEP_NOTE))
                                    .color(palette.weak_text),
                            )
                            .wrap(),
                        );
                    }
                });
            ui.add_space(8.0);
            ui.separator();
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let cancel = ui.button(t(strings::DIALOG_CANCEL));
                    #[cfg(test)]
                    probe::record_cancel(cancel.rect);
                    // 删除为不可逆操作：默认焦点放在“取消”，防止回车误删。
                    focus_button_on_open(ctx, focus_marker, &cancel);
                    if cancel.clicked() {
                        outcome = Some(DeleteConfirmOutcome::Cancel);
                    }
                    let confirm = danger_button(ui, &t(strings::DELETE_CONFIRM_BUTTON));
                    #[cfg(test)]
                    probe::record_confirm(confirm.rect);
                    if confirm.clicked() {
                        outcome = Some(DeleteConfirmOutcome::Confirm {
                            ids: state.ids.clone(),
                            delete_files: state.delete_files,
                        });
                    }
                });
            });
        });
    if outcome.is_none() && modal.should_close() {
        outcome = Some(DeleteConfirmOutcome::Cancel);
    }
    if outcome.is_some() {
        clear_modal_focus_marker(ctx, focus_marker);
    }
    outcome
}

// ---------------------------------------------------------------------------
// 类别 / 标签批量操作对话框（Task 1）
// ---------------------------------------------------------------------------

/// 类别 / 标签批量操作对话框的种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MetaDialogKind {
    /// 设置类别：选择已有类别、新建类别或清除类别。
    SetCategory,
    /// 添加标签：输入逗号或空格分隔的标签列表。
    AddTags,
    /// 移除标签：勾选要移除的标签。
    RemoveTags,
}

impl MetaDialogKind {
    /// 对话框标题。
    pub fn title(self) -> &'static str {
        match self {
            MetaDialogKind::SetCategory => t_static(strings::META_SET_CATEGORY_TITLE),
            MetaDialogKind::AddTags => t_static(strings::META_ADD_TAGS_TITLE),
            MetaDialogKind::RemoveTags => t_static(strings::META_REMOVE_TAGS_TITLE),
        }
    }
}

/// 类别 / 标签批量操作对话框状态。
pub struct MetaDialogState {
    /// 对话框种类。
    pub kind: MetaDialogKind,
    /// 目标任务 id（多选时为整个选择集）。
    pub ids: Vec<TorrentId>,
    /// 类别名（`SetCategory`）或标签列表文本（`AddTags`）。
    pub input: String,
    /// 待移除的标签（`RemoveTags`）。
    pub selected_tags: Vec<String>,
    /// 内联校验错误。
    pub error: Option<String>,
    /// 对话框是否仍然打开。
    pub open: bool,
    /// 已发出但尚未收到回执的命令。
    pending: Vec<oneshot::Receiver<Result<(), SessionError>>>,
}

impl MetaDialogState {
    /// 为一批任务打开对话框。
    pub fn open(kind: MetaDialogKind, ids: Vec<TorrentId>) -> Self {
        Self {
            kind,
            ids,
            input: String::new(),
            selected_tags: Vec::new(),
            error: None,
            open: true,
            pending: Vec::new(),
        }
    }
}

/// 解析标签输入：按逗号或空白分隔，去重（保持输入顺序）并忽略空项。
pub fn parse_tag_input(text: &str) -> Vec<String> {
    let mut tags: Vec<String> = Vec::new();
    for part in text.split([',', '，', ' ', '\t', '\n']) {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        if !tags.iter().any(|tag| tag == trimmed) {
            tags.push(trimmed.to_owned());
        }
    }
    tags
}

/// 当前已知类别：全局类别列表 + 各任务实际使用的类别（升序去重）。
fn known_categories(snapshot: &SessionSnapshot) -> Vec<String> {
    let mut categories: Vec<String> = snapshot.categories.clone();
    for status in &snapshot.torrents {
        if let Some(category) = status.category.as_deref()
            && !categories.iter().any(|item| item == category)
        {
            categories.push(category.to_owned());
        }
    }
    categories.sort();
    categories
}

/// 所选任务的标签并集（升序去重）。
fn selected_tags(snapshot: &SessionSnapshot, ids: &[TorrentId]) -> Vec<String> {
    let mut tags: Vec<String> = Vec::new();
    for status in &snapshot.torrents {
        if !ids.contains(&status.id) {
            continue;
        }
        for tag in &status.tags {
            if !tags.iter().any(|item| item == tag) {
                tags.push(tag.clone());
            }
        }
    }
    tags.sort();
    tags
}

/// 类别 / 标签对话框的窗口 id（同一时刻只显示一个）。
pub fn meta_dialog_id() -> egui::Id {
    egui::Id::unique("rust_torrent.meta_dialog")
}

/// 渲染类别 / 标签批量操作对话框并下发会话命令。
///
/// 命令按任务逐个下发（与既有批量暂停/删除一致），回执在下一帧轮询；
/// 失败以 toast 提示，界面不阻塞。
pub fn show_meta_dialog(
    ctx: &egui::Context,
    state: &mut MetaDialogState,
    snapshot: &SessionSnapshot,
    client: &SessionClient,
    notices: &mut Vec<UiNotice>,
) {
    // 轮询在途命令回执：失败转 toast，成功不打扰用户。
    let pending = std::mem::take(&mut state.pending);
    let mut remaining = Vec::with_capacity(pending.len());
    for mut receiver in pending {
        match receiver.try_recv() {
            Ok(Ok(())) => {}
            Ok(Err(err)) => {
                notices.push(UiNotice {
                    text: strings::command_failed(&err.to_string()),
                    is_error: true,
                });
            }
            Err(oneshot::error::TryRecvError::Empty) => remaining.push(receiver),
            Err(oneshot::error::TryRecvError::Closed) => {
                notices.push(UiNotice {
                    text: strings::command_failed(&SessionError::ChannelClosed.to_string()),
                    is_error: true,
                });
            }
        }
    }
    state.pending = remaining;

    if !state.open {
        return;
    }

    let mut open = true;
    let mut confirm = false;
    let palette = context_palette(ctx);
    let _ = egui::Window::new(egui::RichText::new(state.kind.title()).strong())
        .id(meta_dialog_id())
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .default_width(360.0)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .frame(dialog_window_frame(palette))
        .show(ctx, |ui| {
            ui.label(
                egui::RichText::new(strings::meta_target_hint(state.ids.len()))
                    .small()
                    .color(palette.weak_text),
            );
            ui.add_space(4.0);

            match state.kind {
                MetaDialogKind::SetCategory => {
                    ui.label(egui::RichText::new(t(strings::META_CATEGORY_LABEL)).color(palette.text));
                    // 已有类别下拉：选中即填入输入框，便于快速复用。
                    let mut current = state.input.clone();
                    egui::ComboBox::from_id_salt("meta_category_combo")
                        .selected_text(if current.is_empty() {
                            t(strings::META_CATEGORY_NEW).to_owned()
                        } else {
                            current.clone()
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut current,
                                String::new(),
                                t(strings::META_CATEGORY_NONE),
                            );
                            for category in known_categories(snapshot) {
                                ui.selectable_value(
                                    &mut current,
                                    category.clone(),
                                    category.clone(),
                                );
                            }
                        });
                    if current != state.input {
                        state.input = current;
                        state.error = None;
                    }
                    ui.add(
                        egui::TextEdit::singleline(&mut state.input)
                            .hint_text(t(strings::META_CATEGORY_NEW))
                            .desired_width(280.0)
                            .text_color(palette.text),
                    );
                }
                MetaDialogKind::AddTags => {
                    ui.label(egui::RichText::new(t(strings::META_TAGS_LABEL)).color(palette.text));
                    ui.add(
                        egui::TextEdit::singleline(&mut state.input)
                            .hint_text(t(strings::META_TAGS_HINT))
                            .desired_width(280.0)
                            .text_color(palette.text),
                    );
                }
                MetaDialogKind::RemoveTags => {
                    let tags = selected_tags(snapshot, &state.ids);
                    if tags.is_empty() {
                        ui.label(
                            egui::RichText::new(t(strings::META_NO_TAGS))
                                .small()
                                .color(palette.weak_text),
                        );
                    } else {
                        for tag in &tags {
                            let mut selected = state.selected_tags.iter().any(|item| item == tag);
                            if ui
                                .checkbox(&mut selected, tag.as_str())
                                .changed()
                                && selected
                            {
                                state.selected_tags.push(tag.clone());
                            } else if !selected {
                                state.selected_tags.retain(|item| item != tag);
                            }
                        }
                    }
                }
            }

            if let Some(message) = state.error.as_deref() {
                ui.add(
                    egui::Label::new(egui::RichText::new(message).color(palette.error)).wrap(),
                );
            }

            ui.add_space(8.0);
            ui.separator();
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button(t(strings::DIALOG_CANCEL)).clicked() {
                        state.open = false;
                    }
                    if primary_button(ui, &t(strings::DIALOG_CONFIRM), true).clicked() {
                        confirm = true;
                    }
                });
            });
        });

    if !open {
        state.open = false;
    }
    if !confirm {
        return;
    }

    match state.kind {
        MetaDialogKind::SetCategory => {
            let category = state.input.trim();
            if category.is_empty() {
                // 空输入表示清除类别。
                for id in &state.ids {
                    match client.set_category(*id, None) {
                        Ok(receiver) => state.pending.push(receiver),
                        Err(err) => notices.push(UiNotice {
                            text: strings::command_failed(&err.to_string()),
                            is_error: true,
                        }),
                    }
                }
            } else {
                // 新类别：同步登记到全局类别列表（侧栏“类别”分组据此展示）。
                if !known_categories(snapshot)
                    .iter()
                    .any(|item| item == category)
                {
                    let mut categories = known_categories(snapshot);
                    categories.push(category.to_owned());
                    match client.set_categories(categories) {
                        Ok(receiver) => state.pending.push(receiver),
                        Err(err) => notices.push(UiNotice {
                            text: strings::command_failed(&err.to_string()),
                            is_error: true,
                        }),
                    }
                }
                for id in &state.ids {
                    match client.set_category(*id, Some(category.to_owned())) {
                        Ok(receiver) => state.pending.push(receiver),
                        Err(err) => notices.push(UiNotice {
                            text: strings::command_failed(&err.to_string()),
                            is_error: true,
                        }),
                    }
                }
            }
            state.open = false;
        }
        MetaDialogKind::AddTags => {
            let tags = parse_tag_input(&state.input);
            if tags.is_empty() {
                state.error = Some(t(strings::META_ERR_EMPTY).to_owned());
                return;
            }
            for id in &state.ids {
                match client.add_tags(*id, tags.clone()) {
                    Ok(receiver) => state.pending.push(receiver),
                    Err(err) => notices.push(UiNotice {
                        text: strings::command_failed(&err.to_string()),
                        is_error: true,
                    }),
                }
            }
            state.open = false;
        }
        MetaDialogKind::RemoveTags => {
            let tags: Vec<String> = state.selected_tags.clone();
            if tags.is_empty() {
                state.error = Some(t(strings::META_ERR_EMPTY).to_owned());
                return;
            }
            for id in &state.ids {
                match client.remove_tags(*id, tags.clone()) {
                    Ok(receiver) => state.pending.push(receiver),
                    Err(err) => notices.push(UiNotice {
                        text: strings::command_failed(&err.to_string()),
                        is_error: true,
                    }),
                }
            }
            state.open = false;
        }
    }
}

// ---------------------------------------------------------------------------
// 自动管理规则（Task 2）与带宽调度 / 替代限速（Task 5）的设置分区
// ---------------------------------------------------------------------------

/// 规则编辑草稿：文本字段以字符串保存，提交时统一裁剪与校验。
#[derive(Debug, Clone, Default)]
struct AutoRuleEditor {
    /// 正在编辑的规则在列表中的下标（`None` 表示新建）。
    index: Option<usize>,
    name: String,
    match_tracker: String,
    match_save_path: String,
    match_name: String,
    match_name_regex: String,
    category: String,
    save_path: String,
    /// 启动方式：0 = 不改变，1 = 暂停，2 = 立即开始。
    start_mode: usize,
    add_tags: String,
    enabled: bool,
    apply_to_existing: bool,
    error: Option<String>,
}

impl AutoRuleEditor {
    /// 由已有规则构造编辑草稿。
    fn from_rule(index: usize, rule: &AutoRule) -> Self {
        Self {
            index: Some(index),
            name: rule.name.clone(),
            match_tracker: rule.match_tracker.clone().unwrap_or_default(),
            match_save_path: rule.match_save_path.clone().unwrap_or_default(),
            match_name: rule.match_name.clone().unwrap_or_default(),
            match_name_regex: rule.match_name_regex.clone().unwrap_or_default(),
            category: rule.category.clone().unwrap_or_default(),
            save_path: rule
                .save_path
                .as_ref()
                .map(|path| path.display().to_string())
                .unwrap_or_default(),
            start_mode: match rule.start_paused {
                Some(true) => 1,
                Some(false) => 2,
                None => 0,
            },
            add_tags: rule.add_tags.join(", "),
            enabled: rule.enabled,
            apply_to_existing: rule.apply_to_existing,
            error: None,
        }
    }

    /// 新建规则的编辑草稿（默认启用，id 在保存时分配）。
    fn new_rule() -> Self {
        Self {
            index: None,
            enabled: true,
            ..Default::default()
        }
    }

    /// 裁剪文本：空白视为未设置。
    fn trimmed(value: &str) -> Option<String> {
        let trimmed = value.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_owned())
        }
    }

    /// 构造规则并做界面级校验（名称非空、保存路径为绝对路径）。
    fn build_rule(&self, id: u64) -> Result<AutoRule, String> {
        let name = self.name.trim();
        if name.is_empty() {
            return Err(t(strings::RULES_ERR_NAME).to_owned());
        }
        let save_path = Self::trimmed(&self.save_path);
        if let Some(path) = save_path.as_ref()
            && !PathBuf::from(path).is_absolute()
        {
            return Err(t(strings::RULES_ERR_SAVE_PATH).to_owned());
        }
        Ok(AutoRule {
            id,
            name: name.to_owned(),
            enabled: self.enabled,
            match_tracker: Self::trimmed(&self.match_tracker),
            match_save_path: Self::trimmed(&self.match_save_path),
            match_name: Self::trimmed(&self.match_name),
            match_name_regex: Self::trimmed(&self.match_name_regex),
            category: Self::trimmed(&self.category),
            save_path: save_path.map(PathBuf::from),
            start_paused: match self.start_mode {
                1 => Some(true),
                2 => Some(false),
                _ => None,
            },
            add_tags: parse_tag_input(&self.add_tags),
            apply_to_existing: self.apply_to_existing,
        })
    }
}

/// 自动管理规则的界面状态：规则列表、编辑草稿与在途命令。
#[derive(Debug, Default)]
pub struct AutoRulesState {
    /// 规则列表（按 id 升序）。
    pub rules: Vec<AutoRule>,
    /// 正在编辑的规则（`None` 表示列表视图）。
    editor: Option<AutoRuleEditor>,
    /// 保存规则命令的回执。
    pending_save: Option<oneshot::Receiver<Result<(), SessionError>>>,
    /// “对现有任务重新应用”命令的回执。
    pending_apply: Option<oneshot::Receiver<Result<usize, SessionError>>>,
}

impl AutoRulesState {
    /// 以给定规则列表初始化。
    fn new(rules: Vec<AutoRule>) -> Self {
        Self {
            rules,
            ..Default::default()
        }
    }

    /// 新规则的自增 id（按现有最大 id + 1）。
    fn next_id(&self) -> u64 {
        self.rules
            .iter()
            .map(|rule| rule.id)
            .max()
            .unwrap_or(0)
            .saturating_add(1)
    }

    /// 删除指定规则（连同正在编辑的草稿）。
    fn remove(&mut self, index: usize) {
        if index >= self.rules.len() {
            return;
        }
        self.rules.remove(index);
        if self.editor.as_ref().and_then(|editor| editor.index) == Some(index) {
            self.editor = None;
        }
    }
}

/// 渲染自动管理规则分区：规则列表 + 新建 / 编辑 / 删除 + 对现有任务重新应用。
fn show_auto_rules_section(
    ui: &mut egui::Ui,
    state: &mut AutoRulesState,
    client: &SessionClient,
    notices: &mut Vec<UiNotice>,
) {
    let palette = theme::current(ui);
    ui.label(
        egui::RichText::new(t(strings::RULES_TITLE))
            .strong()
            .color(palette.text),
    );
    if state.rules.is_empty() {
        ui.label(
            egui::RichText::new(t(strings::RULES_EMPTY))
                .small()
                .color(palette.weak_text),
        );
    }
    // 先复制列表快照再渲染：按钮回调需要可变访问 state（避免借用冲突）。
    let rows: Vec<(usize, String, bool, String)> = state
        .rules
        .iter()
        .enumerate()
        .map(|(index, rule)| (index, rule.name.clone(), rule.enabled, rule_summary(rule)))
        .collect();
    let mut delete_index: Option<usize> = None;
    let mut edit_index: Option<usize> = None;
    for (index, name, enabled, summary) in rows {
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(name).color(palette.text));
            if !enabled {
                ui.label(
                    egui::RichText::new(t(strings::RULES_ENABLED))
                        .small()
                        .color(palette.weak_text),
                );
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button(t(strings::RULES_DELETE)).clicked() {
                    delete_index = Some(index);
                }
                if ui.button(t(strings::RULES_EDIT)).clicked() {
                    edit_index = Some(index);
                }
            });
        });
        ui.label(
            egui::RichText::new(summary)
                .small()
                .color(palette.weak_text),
        );
    }
    if let Some(index) = delete_index {
        state.remove(index);
    }
    if let Some(index) = edit_index
        && let Some(rule) = state.rules.get(index)
    {
        state.editor = Some(AutoRuleEditor::from_rule(index, rule));
    }

    ui.horizontal(|ui| {
        if ui.button(t(strings::RULES_NEW)).clicked() {
            state.editor = Some(AutoRuleEditor::new_rule());
        }
        if ui.button(t(strings::RULES_SAVE)).clicked() {
            match client.set_auto_rules(state.rules.clone()) {
                Ok(receiver) => state.pending_save = Some(receiver),
                Err(err) => notices.push(UiNotice {
                    text: strings::command_failed(&err.to_string()),
                    is_error: true,
                }),
            }
        }
        if ui.button(t(strings::RULES_APPLY_EXISTING)).clicked() {
            match client.apply_auto_rules() {
                Ok(receiver) => state.pending_apply = Some(receiver),
                Err(err) => notices.push(UiNotice {
                    text: strings::command_failed(&err.to_string()),
                    is_error: true,
                }),
            }
        }
    });

    // 编辑草稿先从 state 取出（渲染结束后再写回），避免与 state 的可变借用冲突。
    let mut editor = state.editor.take();
    let mut save_requested = false;
    let mut cancel_requested = false;
    if let Some(editor) = editor.as_mut() {
        ui.separator();
        egui::Grid::new("auto_rule_editor_grid")
            .num_columns(2)
            .spacing([12.0, 6.0])
            .show(ui, |ui| {
                ui.label(egui::RichText::new(t(strings::RULES_NAME)).color(palette.text));
                ui.add(egui::TextEdit::singleline(&mut editor.name).desired_width(220.0));
                ui.end_row();

                ui.label(
                    egui::RichText::new(t(strings::RULES_MATCH_TRACKER)).color(palette.text),
                );
                ui.add(
                    egui::TextEdit::singleline(&mut editor.match_tracker).desired_width(220.0),
                );
                ui.end_row();

                ui.label(
                    egui::RichText::new(t(strings::RULES_MATCH_SAVE_PATH)).color(palette.text),
                );
                ui.add(
                    egui::TextEdit::singleline(&mut editor.match_save_path).desired_width(220.0),
                );
                ui.end_row();

                ui.label(
                    egui::RichText::new(t(strings::RULES_MATCH_NAME)).color(palette.text),
                );
                ui.add(egui::TextEdit::singleline(&mut editor.match_name).desired_width(220.0));
                ui.end_row();

                ui.label(
                    egui::RichText::new(t(strings::RULES_MATCH_NAME_REGEX)).color(palette.text),
                );
                ui.add(
                    egui::TextEdit::singleline(&mut editor.match_name_regex).desired_width(220.0),
                );
                ui.end_row();

                ui.label(egui::RichText::new(t(strings::RULES_CATEGORY)).color(palette.text));
                ui.add(egui::TextEdit::singleline(&mut editor.category).desired_width(220.0));
                ui.end_row();

                ui.label(egui::RichText::new(t(strings::RULES_SAVE_PATH)).color(palette.text));
                ui.add(egui::TextEdit::singleline(&mut editor.save_path).desired_width(220.0));
                ui.end_row();

                ui.label(egui::RichText::new(t(strings::RULES_START_PAUSED)).color(palette.text));
                egui::ComboBox::from_id_salt("auto_rule_start_mode")
                    .selected_text(t(strings::RULES_START_KEEP))
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut editor.start_mode, 0, t(strings::RULES_START_KEEP));
                        ui.selectable_value(
                            &mut editor.start_mode,
                            1,
                            t(strings::RULES_START_PAUSED_VALUE),
                        );
                        ui.selectable_value(
                            &mut editor.start_mode,
                            2,
                            t(strings::RULES_START_ACTIVE),
                        );
                    });
                ui.end_row();

                ui.label(egui::RichText::new(t(strings::RULES_ADD_TAGS)).color(palette.text));
                ui.add(egui::TextEdit::singleline(&mut editor.add_tags).desired_width(220.0));
                ui.end_row();

                ui.label(egui::RichText::new(t(strings::RULES_ENABLED)).color(palette.text));
                ui.checkbox(&mut editor.enabled, "");
                ui.end_row();

                ui.label(
                    egui::RichText::new(t(strings::RULES_APPLY_TO_EXISTING)).color(palette.text),
                );
                ui.checkbox(&mut editor.apply_to_existing, "");
                ui.end_row();
            });
        if let Some(message) = editor.error.as_deref() {
            ui.colored_label(palette.error, message);
        }
        ui.horizontal(|ui| {
            if ui.button(t(strings::DIALOG_CONFIRM)).clicked() {
                save_requested = true;
            }
            if ui.button(t(strings::DIALOG_CANCEL)).clicked() {
                cancel_requested = true;
            }
        });
    }
    if save_requested {
        let built = match editor.as_ref() {
            Some(editor) => {
                let id = match editor.index {
                    Some(index) => state
                        .rules
                        .get(index)
                        .map(|rule| rule.id)
                        .unwrap_or_else(|| state.next_id()),
                    None => state.next_id(),
                };
                Some(editor.build_rule(id))
            }
            None => None,
        };
        match built {
            Some(Ok(rule)) => {
                match editor.as_ref().and_then(|editor| editor.index) {
                    Some(index) if index < state.rules.len() => state.rules[index] = rule,
                    _ => state.rules.push(rule),
                }
                state.rules.sort_by_key(|rule| rule.id);
                editor = None;
            }
            Some(Err(message)) => {
                if let Some(editor) = editor.as_mut() {
                    editor.error = Some(message);
                }
            }
            None => {}
        }
    }
    if cancel_requested {
        editor = None;
    }
    state.editor = editor;

}

/// 规则的匹配条件与执行动作摘要（用于列表展示）。
fn rule_summary(rule: &AutoRule) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(tracker) = rule.match_tracker.as_deref() {
        parts.push(format!("{}={tracker}", t(strings::RULES_MATCH_TRACKER)));
    }
    if let Some(path) = rule.match_save_path.as_deref() {
        parts.push(format!("{}={path}", t(strings::RULES_MATCH_SAVE_PATH)));
    }
    if let Some(name) = rule.match_name.as_deref() {
        parts.push(format!("{}={name}", t(strings::RULES_MATCH_NAME)));
    }
    if let Some(pattern) = rule.match_name_regex.as_deref() {
        parts.push(format!("{}={pattern}", t(strings::RULES_MATCH_NAME_REGEX)));
    }
    if let Some(category) = rule.category.as_deref() {
        parts.push(format!("{}={category}", t(strings::RULES_CATEGORY)));
    }
    if !rule.add_tags.is_empty() {
        parts.push(format!(
            "{}={}",
            t(strings::RULES_ADD_TAGS),
            rule.add_tags.join(",")
        ));
    }
    parts.join(" · ")
}

/// 调度生效日的显示名（周一..周日）。
fn schedule_day_labels() -> [&'static str; 7] {
    [
        t_static(strings::SCHEDULE_DAY_MON),
        t_static(strings::SCHEDULE_DAY_TUE),
        t_static(strings::SCHEDULE_DAY_WED),
        t_static(strings::SCHEDULE_DAY_THU),
        t_static(strings::SCHEDULE_DAY_FRI),
        t_static(strings::SCHEDULE_DAY_SAT),
        t_static(strings::SCHEDULE_DAY_SUN),
    ]
}

/// 选中星期的摘要文本（以 “/” 分隔）。
fn schedule_days_summary(days: &[bool; 7]) -> String {
    let labels = schedule_day_labels();
    days.iter()
        .enumerate()
        .filter(|(_, selected)| **selected)
        .map(|(index, _)| labels[index])
        .collect::<Vec<&str>>()
        .join("/")
}

/// 限速值文本（字节/秒 → 展示文本；`None` 表示不限速）。
fn schedule_limit_text(limit: Option<u64>) -> String {
    match limit {
        Some(bytes) => format!("{} KiB/s", bytes / 1024),
        None => t(strings::SCHEDULE_UNLIMITED).to_owned(),
    }
}

/// 带宽调度条目的编辑草稿。
#[derive(Debug, Clone, Default)]
struct ScheduleEntryEditor {
    /// 正在编辑的条目下标（`None` 表示新建）。
    index: Option<usize>,
    days: [bool; 7],
    start: String,
    end: String,
    download_limit_kib: String,
    upload_limit_kib: String,
    use_alt_limits: bool,
}

impl ScheduleEntryEditor {
    /// 由已有条目构造编辑草稿。
    fn from_entry(index: usize, entry: &ScheduleEntry) -> Self {
        Self {
            index: Some(index),
            days: entry.days,
            start: entry.start.clone(),
            end: entry.end.clone(),
            download_limit_kib: limit_to_kib_text(entry.download_limit),
            upload_limit_kib: limit_to_kib_text(entry.upload_limit),
            use_alt_limits: entry.use_alt_limits,
        }
    }

    /// 构造条目并做界面级校验（时间格式与至少选择一天）。
    fn build_entry(&self) -> Result<ScheduleEntry, String> {
        let entry = ScheduleEntry {
            days: self.days,
            start: self.start.trim().to_owned(),
            end: self.end.trim().to_owned(),
            download_limit: parse_kib_limit(&self.download_limit_kib)?,
            upload_limit: parse_kib_limit(&self.upload_limit_kib)?,
            use_alt_limits: self.use_alt_limits,
        };
        entry
            .validate()
            .map_err(|_| t(strings::SCHEDULE_ERR_TIME).to_owned())?;
        if !entry.days.iter().any(|day| *day) {
            return Err(t(strings::SCHEDULE_ERR_DAYS).to_owned());
        }
        Ok(entry)
    }
}

/// 带宽调度的界面状态：启用开关、时段列表、替代限速值与在途命令。
#[derive(Debug, Default)]
pub struct ScheduleState {
    /// 是否启用带宽调度。
    pub enabled: bool,
    /// 时段条目。
    pub entries: Vec<ScheduleEntry>,
    /// 正在编辑的条目（`None` 表示列表视图）。
    editor: Option<ScheduleEntryEditor>,
    /// 替代下载限速（KiB/s 文本）。
    pub alt_download_kib: String,
    /// 替代上传限速（KiB/s 文本）。
    pub alt_upload_kib: String,
    /// 校验错误。
    pub error: Option<String>,
    /// 保存调度命令的回执。
    pending_save: Option<oneshot::Receiver<Result<(), SessionError>>>,
    /// 保存替代限速值的命令回执。
    pending_alt: Option<oneshot::Receiver<Result<(), SessionError>>>,
}

impl ScheduleState {
    /// 由会话配置初始化草稿。
    fn from_config(config: &SessionConfig) -> Self {
        Self {
            enabled: config.schedule.enabled,
            entries: config.schedule.entries.clone(),
            editor: None,
            alt_download_kib: limit_to_kib_text(config.alt_download_limit),
            alt_upload_kib: limit_to_kib_text(config.alt_upload_limit),
            error: None,
            pending_save: None,
            pending_alt: None,
        }
    }

    /// 构造待保存的调度配置。
    fn to_schedule(&self) -> Result<BandwidthSchedule, String> {
        let schedule = BandwidthSchedule {
            enabled: self.enabled,
            entries: self.entries.clone(),
        };
        schedule
            .validate()
            .map_err(|err| err.to_string())
            .map(|()| schedule)
    }
}

/// 渲染带宽调度分区：时段表格 + 新建 / 编辑 / 删除 + 替代限速值。
fn show_schedule_section(
    ui: &mut egui::Ui,
    state: &mut ScheduleState,
    client: &SessionClient,
    notices: &mut Vec<UiNotice>,
) {
    let palette = theme::current(ui);
    ui.checkbox(&mut state.enabled, t(strings::SCHEDULE_ENABLE));
    ui.label(
        egui::RichText::new(t(strings::SCHEDULE_TITLE))
            .strong()
            .color(palette.text),
    );
    if state.entries.is_empty() {
        ui.label(
            egui::RichText::new(t(strings::SCHEDULE_EMPTY))
                .small()
                .color(palette.weak_text),
        );
    }
    // 先复制列表快照再渲染：按钮回调需要可变访问 state（避免借用冲突）。
    let rows: Vec<(usize, String)> = state
        .entries
        .iter()
        .enumerate()
        .map(|(index, entry)| (index, schedule_entry_summary_text(entry)))
        .collect();
    let mut delete_index: Option<usize> = None;
    let mut edit_index: Option<usize> = None;
    for (index, summary) in rows {
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new(summary)
                    .small()
                    .color(palette.text),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button(t(strings::SCHEDULE_DELETE)).clicked() {
                    delete_index = Some(index);
                }
                if ui.button(t(strings::SCHEDULE_EDIT)).clicked() {
                    edit_index = Some(index);
                }
            });
        });
    }
    if let Some(index) = delete_index {
        if index < state.entries.len() {
            state.entries.remove(index);
        }
        if state.editor.as_ref().and_then(|editor| editor.index) == Some(index) {
            state.editor = None;
        }
    }
    if let Some(index) = edit_index
        && let Some(entry) = state.entries.get(index)
    {
        state.editor = Some(ScheduleEntryEditor::from_entry(index, entry));
    }

    egui::Grid::new("schedule_alt_limits_grid")
        .num_columns(2)
        .spacing([12.0, 6.0])
        .show(ui, |ui| {
            ui.label(
                egui::RichText::new(t(strings::SCHEDULE_ALT_DOWNLOAD)).color(palette.text),
            );
            ui.add(
                egui::TextEdit::singleline(&mut state.alt_download_kib).desired_width(140.0),
            );
            ui.end_row();
            ui.label(
                egui::RichText::new(t(strings::SCHEDULE_ALT_UPLOAD)).color(palette.text),
            );
            ui.add(egui::TextEdit::singleline(&mut state.alt_upload_kib).desired_width(140.0));
            ui.end_row();
        });

    ui.horizontal(|ui| {
        if ui.button(t(strings::SCHEDULE_NEW)).clicked() {
            state.editor = Some(ScheduleEntryEditor {
                days: [true; 7],
                start: "00:00".to_owned(),
                end: "00:00".to_owned(),
                ..Default::default()
            });
        }
        if ui.button(t(strings::SCHEDULE_SAVE)).clicked() {
            match state.to_schedule() {
                Ok(schedule) => {
                    state.error = None;
                    match client.set_schedule(schedule) {
                        Ok(receiver) => state.pending_save = Some(receiver),
                        Err(err) => notices.push(UiNotice {
                            text: strings::command_failed(&err.to_string()),
                            is_error: true,
                        }),
                    }
                    match parse_kib_limit(&state.alt_download_kib)
                        .and_then(|download| {
                            parse_kib_limit(&state.alt_upload_kib).map(|upload| (download, upload))
                        })
                    {
                        Ok((download, upload)) => match client.set_alt_limits_values(download, upload)
                        {
                            Ok(receiver) => state.pending_alt = Some(receiver),
                            Err(err) => notices.push(UiNotice {
                                text: strings::command_failed(&err.to_string()),
                                is_error: true,
                            }),
                        },
                        Err(err) => {
                            state.error = Some(err);
                        }
                    }
                }
                Err(message) => state.error = Some(message),
            }
        }
    });

    if let Some(message) = state.error.as_deref() {
        ui.colored_label(palette.error, message);
    }

    // 编辑草稿先从 state 取出（渲染结束后再写回），避免与 state 的可变借用冲突。
    let mut editor = state.editor.take();
    let mut save_requested = false;
    let mut cancel_requested = false;
    if let Some(editor) = editor.as_mut() {
        ui.separator();
        ui.label(
            egui::RichText::new(t(strings::SCHEDULE_DAYS))
                .strong()
                .color(palette.text),
        );
        ui.horizontal(|ui| {
            for (index, label) in schedule_day_labels().iter().enumerate() {
                ui.checkbox(&mut editor.days[index], *label);
            }
        });
        egui::Grid::new("schedule_entry_editor_grid")
            .num_columns(2)
            .spacing([12.0, 6.0])
            .show(ui, |ui| {
                ui.label(egui::RichText::new(t(strings::SCHEDULE_START)).color(palette.text));
                ui.add(egui::TextEdit::singleline(&mut editor.start).desired_width(120.0));
                ui.end_row();
                ui.label(egui::RichText::new(t(strings::SCHEDULE_END)).color(palette.text));
                ui.add(egui::TextEdit::singleline(&mut editor.end).desired_width(120.0));
                ui.end_row();
                ui.label(
                    egui::RichText::new(t(strings::SCHEDULE_DOWNLOAD_LIMIT)).color(palette.text),
                );
                ui.add(
                    egui::TextEdit::singleline(&mut editor.download_limit_kib)
                        .desired_width(120.0),
                );
                ui.end_row();
                ui.label(
                    egui::RichText::new(t(strings::SCHEDULE_UPLOAD_LIMIT)).color(palette.text),
                );
                ui.add(
                    egui::TextEdit::singleline(&mut editor.upload_limit_kib)
                        .desired_width(120.0),
                );
                ui.end_row();
                ui.label(egui::RichText::new(t(strings::SCHEDULE_USE_ALT)).color(palette.text));
                ui.checkbox(&mut editor.use_alt_limits, "");
                ui.end_row();
            });
        ui.horizontal(|ui| {
            if ui.button(t(strings::DIALOG_CONFIRM)).clicked() {
                save_requested = true;
            }
            if ui.button(t(strings::DIALOG_CANCEL)).clicked() {
                cancel_requested = true;
            }
        });
    }
    if save_requested {
        let built = editor.as_ref().map(|editor| editor.build_entry());
        match built {
            Some(Ok(entry)) => {
                match editor.as_ref().and_then(|editor| editor.index) {
                    Some(index) if index < state.entries.len() => {
                        state.entries[index] = entry;
                    }
                    _ => state.entries.push(entry),
                }
                editor = None;
            }
            Some(Err(message)) => state.error = Some(message),
            None => {}
        }
    }
    if cancel_requested {
        editor = None;
    }
    state.editor = editor;
}

/// 带宽调度条目的摘要文本（星期 / 时间窗 / 限速）。
fn schedule_entry_summary_text(entry: &ScheduleEntry) -> String {
    let days = schedule_days_summary(&entry.days);
    let time_range = strings::schedule_time_range(&entry.start, &entry.end);
    let limits = strings::schedule_limits(
        &schedule_limit_text(entry.download_limit),
        &schedule_limit_text(entry.upload_limit),
    );
    strings::schedule_entry_summary(&days, &time_range, &limits)
}

/// 测试专用几何探针：记录删除确认框“删除/取消”按钮矩形，供无头点击测试定位。
#[cfg(test)]
pub(crate) mod probe {
    use std::cell::RefCell;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use eframe::egui::Rect;

    thread_local! {
        static RECTS: RefCell<(Option<Rect>, Option<Rect>)> = const { RefCell::new((None, None)) };
        /// 添加对话框“来源”单行输入框的 Id，供键盘提交测试注入焦点。
        static SOURCE_EDIT_ID: RefCell<Option<eframe::egui::Id>> =
            const { RefCell::new(None) };
        /// 设置对话框各字段输入框的 Id，供键盘提交测试注入焦点。
        static SETTINGS_FIELD_IDS: RefCell<Vec<(super::SettingsField, eframe::egui::Id)>> =
            const { RefCell::new(Vec::new()) };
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
        SOURCE_EDIT_ID.with(|id| *id.borrow_mut() = None);
        SETTINGS_FIELD_IDS.with(|ids| ids.borrow_mut().clear());
    }

    pub(crate) fn record_source_edit_id(id: eframe::egui::Id) {
        SOURCE_EDIT_ID.with(|cell| *cell.borrow_mut() = Some(id));
    }

    pub(crate) fn take_source_edit_id() -> Option<eframe::egui::Id> {
        SOURCE_EDIT_ID.with(|cell| cell.borrow_mut().take())
    }

    pub(crate) fn record_settings_field_id(
        field: super::SettingsField,
        id: eframe::egui::Id,
    ) {
        SETTINGS_FIELD_IDS.with(|ids| ids.borrow_mut().push((field, id)));
    }

    pub(crate) fn take_settings_field_id(
        field: super::SettingsField,
    ) -> Option<eframe::egui::Id> {
        SETTINGS_FIELD_IDS.with(|ids| {
            let mut guard = ids.borrow_mut();
            guard
                .iter()
                .position(|(candidate, _)| *candidate == field)
                .map(|index| guard.remove(index).1)
        })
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
        assert!(!t(strings::SETTINGS_DHT_NOTE).is_empty());
        assert!(t(strings::SETTINGS_DHT_NOTE).contains("DHT"));
        assert!(t(strings::SETTINGS_DHT_NOTE).contains("状态栏"));
    }

    #[test]
    fn parse_kib_limit_reports_overflow_and_non_numeric_with_distinct_messages() {
        // 超过 u64::MAX 的数字：PosOverflow → 数值过大。
        assert_eq!(
            parse_kib_limit("18446744073709551616"),
            Err(t(strings::NUMBER_TOO_LARGE).to_owned())
        );
        assert_eq!(
            parse_kib_limit("99999999999999999999999999999999999999"),
            Err(t(strings::NUMBER_TOO_LARGE).to_owned())
        );
        // 乘法溢出（u64::MAX KiB）同样提示数值过大。
        assert_eq!(
            parse_kib_limit("18446744073709551615"),
            Err(t(strings::NUMBER_TOO_LARGE).to_owned())
        );
        // 负数与非数字仍提示非负整数。
        assert_eq!(
            parse_kib_limit("-1"),
            Err(t(strings::INVALID_NON_NEGATIVE_INT).to_owned())
        );
        assert_eq!(
            parse_kib_limit("abc"),
            Err(t(strings::INVALID_NON_NEGATIVE_INT).to_owned())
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
        state.reopen(&reopened_config, &[]);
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
    fn submit_settings_validation_error_is_inline_without_toast_while_open() {
        let (_runtime, client) = test_client();
        let config = sample_config();
        let mut state = SettingsDialogState::from_config(&config);
        state.draft.listen_port = "0".to_owned();
        let mut notices = Vec::new();
        submit_settings(&mut state, &client, &config, &mut notices);
        assert!(state.pending_save.is_none());
        let error = state.error.as_ref().expect("inline error");
        assert!(error.contains("监听端口"));
        // P2-24：对话框仍打开时只保留内联错误，不再同时推送 toast（避免双显）。
        assert!(notices.is_empty());
        // 字段级错误已收集，首个出错字段为监听端口并被高亮/聚焦。
        assert_eq!(state.field_errors.len(), 1);
        assert_eq!(state.field_errors[0].field, SettingsField::ListenPort);
        assert_eq!(state.error_field, Some(SettingsField::ListenPort));
        assert_eq!(state.focus_field, Some(SettingsField::ListenPort));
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
            Err(t(strings::ADD_SAVE_PATH_REQUIRED).to_owned())
        );

        // 文本源为空。
        state.save_path = r"C:\downloads".to_owned();
        state.text_source = "   ".to_owned();
        assert_eq!(
            build_add_request(&state),
            Err(t(strings::ADD_SOURCE_REQUIRED).to_owned())
        );

        // 检视进行中阻止提交。
        state.text_source = "https://example.com/a.torrent".to_owned();
        let (_tx, rx) = oneshot::channel();
        state.pending_inspect = Some(rx);
        assert_eq!(
            build_add_request(&state),
            Err(t(strings::ADD_INSPECT_IN_PROGRESS).to_owned())
        );
        state.pending_inspect = None;

        // 非磁力/HTTP(S) 输入：本地化固定文案，不泄露 session 英文提示。
        state.text_source = "ftp://example.com/a.torrent".to_owned();
        let err = build_add_request(&state).expect_err("invalid source");
        assert_eq!(err, t(strings::ADD_SOURCE_INVALID));
        assert!(!err.contains("source must be"));
        assert!(err.contains("磁力链接"));

        // 畸形磁力链接：保留解析细节（仍带中文前缀）。
        state.text_source = "magnet:?xt=urn:btih:not-a-valid-hash".to_owned();
        let err = build_add_request(&state).expect_err("invalid magnet");
        assert!(err.starts_with("无效的添加来源: "));
        assert_ne!(err, t(strings::ADD_SOURCE_INVALID));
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
        assert_eq!(
            invalid.error.as_deref(),
            Some(t_static(strings::ADD_SOURCE_INVALID))
        );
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
        run_modal_frame_sized(ctx, state, events, egui::vec2(800.0, 600.0))
    }

    fn run_modal_frame_sized(
        ctx: &egui::Context,
        state: &mut DeleteConfirmState,
        events: Vec<egui::Event>,
        size: egui::Vec2,
    ) -> Option<DeleteConfirmOutcome> {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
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
            line.contains(t_static(strings::REGISTRY_TORRENT_DESC))
                && line.contains(strings::REGISTRY_TORRENT_PROG_ID)
        }));
        assert!(torrent_lines.iter().any(|line| {
            line.contains(r"rust_torrent.torrent\shell\open\command") && line.contains(command)
        }));

        let magnet_lines = RegistryAction::MagnetProtocol.target_lines(command);
        assert!(magnet_lines.iter().any(|line| {
            line.contains(r"HKCU\Software\Classes\magnet = ")
                && line.contains(t_static(strings::REGISTRY_MAGNET_DESC))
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
            t(strings::REGISTRY_ACTION_TORRENT)
        );
        assert_eq!(
            RegistryAction::MagnetProtocol.label(),
            t(strings::REGISTRY_ACTION_MAGNET)
        );
    }

    fn run_settings_frame(
        ctx: &egui::Context,
        state: &mut SettingsDialogState,
        client: &SessionClient,
        settings: &SessionConfig,
        events: Vec<egui::Event>,
    ) -> (Option<SessionConfig>, Vec<UiNotice>) {
        run_settings_frame_sized(
            ctx,
            state,
            client,
            settings,
            events,
            egui::vec2(800.0, 600.0),
        )
    }

    fn run_settings_frame_sized(
        ctx: &egui::Context,
        state: &mut SettingsDialogState,
        client: &SessionClient,
        settings: &SessionConfig,
        events: Vec<egui::Event>,
        size: egui::Vec2,
    ) -> (Option<SessionConfig>, Vec<UiNotice>) {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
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

    /// 以指定窗口尺寸驱动一帧添加对话框，返回本帧产生的通知。
    fn run_add_dialog_frame(
        ctx: &egui::Context,
        state: &mut AddDialogState,
        client: &SessionClient,
        events: Vec<egui::Event>,
        size: egui::Vec2,
    ) -> Vec<UiNotice> {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
            events,
            ..Default::default()
        };
        let mut notices = Vec::new();
        let output = ctx.run_ui(input, |ui| {
            let ctx = ui.ctx().clone();
            show_add_dialog(&ctx, state, client, &mut notices);
        });
        output.drop_without_applying_deltas();
        notices
    }

    /// 构造一个无修饰的 Esc 按下事件。
    fn escape_key_event() -> egui::Event {
        egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }

    /// 构造一个无修饰的 Enter 按下事件。
    fn enter_key_event() -> egui::Event {
        egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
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
        state.notice = Some((t(strings::REGISTRY_ACTION_TORRENT).to_owned(), false));
        state.reopen(&SessionConfig::default(), &[]);
        assert!(state.registry_confirm.is_none());
        assert!(state.notice.is_none());
    }

    // ---- [UI-POLISH: dialogs] 交互打磨新增测试 ----

    /// 断言按钮矩形完整落在给定屏幕尺寸内（小窗口下固定按钮栏仍可见）。
    fn assert_rect_within(rect: egui::Rect, width: f32, height: f32, label: &str) {
        assert!(
            rect.min.x >= 0.0
                && rect.min.y >= 0.0
                && rect.max.x <= width
                && rect.max.y <= height,
            "{label} rect {rect:?} outside {width}x{height}"
        );
    }

    #[test]
    fn source_live_hint_covers_empty_valid_and_invalid_states() {
        // 空内容不提示。
        assert!(source_live_hint("", false).is_none());
        assert!(source_live_hint("   ", false).is_none());
        // 已选定并检视 .torrent 文件（文件模式）时不显示文本来源提示。
        assert!(source_live_hint(
            "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567",
            true
        )
        .is_none());

        let (valid, message) = source_live_hint(
            "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567",
            false,
        )
        .expect("magnet hint");
        assert!(valid);
        assert_eq!(message, t(strings::ADD_SOURCE_HINT_VALID_MAGNET));

        let (valid, message) =
            source_live_hint("https://example.com/a.torrent", false).expect("url hint");
        assert!(valid);
        assert_eq!(message, t(strings::ADD_SOURCE_HINT_VALID_URL));

        // 无效内容仅即时提示、不阻塞提交。
        let (valid, message) = source_live_hint("not-a-source", false).expect("invalid hint");
        assert!(!valid);
        assert_eq!(message, t(strings::ADD_SOURCE_HINT_INVALID));
    }

    #[test]
    fn validate_add_request_attributes_error_to_field() {
        let mut state = AddDialogState::default();
        state.open_new(&SessionConfig::default());

        // 保存路径为空 -> SavePath。
        state.save_path = "   ".to_owned();
        state.text_source = "https://example.com/a.torrent".to_owned();
        let err = validate_add_request(&state).expect_err("empty save path");
        assert_eq!(err.field, AddErrorField::SavePath);
        assert_eq!(err.message, t(strings::ADD_SAVE_PATH_REQUIRED));

        // 来源为空 -> Source。
        state.save_path = r"C:\downloads".to_owned();
        state.text_source = "   ".to_owned();
        let err = validate_add_request(&state).expect_err("empty source");
        assert_eq!(err.field, AddErrorField::Source);
        assert_eq!(err.message, t(strings::ADD_SOURCE_REQUIRED));

        // 检视进行中 -> Inspect（无对应文本框）。
        state.text_source = "https://example.com/a.torrent".to_owned();
        let (_tx, rx) = oneshot::channel();
        state.pending_inspect = Some(rx);
        let err = validate_add_request(&state).expect_err("inspect in progress");
        assert_eq!(err.field, AddErrorField::Inspect);
        assert_eq!(err.message, t(strings::ADD_INSPECT_IN_PROGRESS));
        state.pending_inspect = None;

        // 非法来源 -> Source。
        state.text_source = "ftp://example.com/a.torrent".to_owned();
        let err = validate_add_request(&state).expect_err("invalid source");
        assert_eq!(err.field, AddErrorField::Source);
        assert_eq!(err.message, t(strings::ADD_SOURCE_INVALID));

        // 合法输入通过。
        state.text_source = "https://example.com/a.torrent".to_owned();
        assert!(validate_add_request(&state).is_ok());
    }

    #[test]
    fn settings_draft_validate_attributes_error_to_field() {
        let config = SessionConfig::default();
        let base = SettingsDraft::from_config(&config);

        let mut draft = base.clone();
        draft.listen_port = "0".to_owned();
        assert_eq!(
            draft.validate(&config).expect_err("port").field,
            SettingsField::ListenPort
        );

        let mut draft = base.clone();
        draft.max_connections = "0".to_owned();
        assert_eq!(
            draft.validate(&config).expect_err("connections").field,
            SettingsField::MaxConnections
        );

        let mut draft = base.clone();
        draft.max_active_downloads = "0".to_owned();
        assert_eq!(
            draft.validate(&config).expect_err("downloads").field,
            SettingsField::MaxActiveDownloads
        );

        let mut draft = base.clone();
        draft.max_active_seeds = "0".to_owned();
        assert_eq!(
            draft.validate(&config).expect_err("seeds").field,
            SettingsField::MaxActiveSeeds
        );

        let mut draft = base.clone();
        draft.download_limit_kib = "abc".to_owned();
        assert_eq!(
            draft.validate(&config).expect_err("dl limit").field,
            SettingsField::DownloadLimit
        );

        let mut draft = base.clone();
        draft.upload_limit_kib = "-5".to_owned();
        assert_eq!(
            draft.validate(&config).expect_err("ul limit").field,
            SettingsField::UploadLimit
        );

        let mut draft = base.clone();
        draft.download_dir = "   ".to_owned();
        assert_eq!(
            draft.validate(&config).expect_err("dir").field,
            SettingsField::DownloadDir
        );

        // 默认草稿合法。
        assert!(base.validate(&config).is_ok());
    }

    #[test]
    fn settings_validate_all_collects_every_field_error() {
        let config = SessionConfig::default();
        let mut draft = SettingsDraft::from_config(&config);
        // 同时把 7 个字段都改成非法值，验证一次收集全部错误而非只报第一个。
        draft.listen_port = "0".to_owned();
        draft.max_connections = "0".to_owned();
        draft.max_active_downloads = "0".to_owned();
        draft.max_active_seeds = "0".to_owned();
        draft.download_limit_kib = "-1".to_owned();
        draft.upload_limit_kib = "abc".to_owned();
        draft.download_dir = "   ".to_owned();

        let errors = draft
            .validate_all(&config)
            .expect_err("all seven fields invalid");
        let fields: Vec<SettingsField> = errors.iter().map(|error| error.field).collect();
        assert_eq!(
            fields,
            vec![
                SettingsField::ListenPort,
                SettingsField::MaxConnections,
                SettingsField::MaxActiveDownloads,
                SettingsField::MaxActiveSeeds,
                SettingsField::DownloadLimit,
                SettingsField::UploadLimit,
                SettingsField::DownloadDir,
            ],
            "errors must be collected in fixed field order"
        );

        // 单错误入口仍返回首个错误（监听端口），且文案与聚合结果首项一致，
        // 保证 to_config 的首错行为不变。
        let first = draft.validate(&config).expect_err("first error");
        assert_eq!(first.field, SettingsField::ListenPort);
        assert_eq!(first.message, errors[0].message);

        // 全部合法时聚合校验通过并构造配置。
        let valid = SettingsDraft::from_config(&config);
        assert!(valid.validate_all(&config).is_ok());
    }

    #[test]
    fn filter_numeric_input_keeps_digits_only() {
        let mut empty = String::new();
        filter_numeric_input(&mut empty);
        assert_eq!(empty, "");

        let mut mixed = "12a3-4 5".to_owned();
        filter_numeric_input(&mut mixed);
        assert_eq!(mixed, "12345");

        let mut zero = "0".to_owned();
        filter_numeric_input(&mut zero);
        assert_eq!(zero, "0");

        let mut port = "65535".to_owned();
        filter_numeric_input(&mut port);
        assert_eq!(port, "65535");
    }

    #[test]
    fn delete_confirm_count_line_includes_selected_count() {
        assert_eq!(
            strings::delete_confirm_count_line(1),
            "将删除选中的 1 个任务。"
        );
        assert_eq!(
            strings::delete_confirm_count_line(12),
            "将删除选中的 12 个任务。"
        );
    }

    #[test]
    fn delete_confirm_escape_returns_cancel() {
        let ctx = egui::Context::default();
        let mut state = DeleteConfirmState {
            ids: vec![TorrentId(1)],
            delete_files: false,
        };
        // 预热一帧完成布局，再发送 Esc。
        assert_eq!(run_modal_frame(&ctx, &mut state, Vec::new()), None);
        let outcome = run_modal_frame(&ctx, &mut state, vec![escape_key_event()]);
        assert_eq!(outcome, Some(DeleteConfirmOutcome::Cancel));
    }

    #[test]
    fn registry_confirm_escape_closes_modal_but_keeps_settings_open() {
        let (_runtime, client) = test_client();
        let config = SessionConfig::default();
        let mut state = SettingsDialogState::from_config(&config);
        state.registry_confirm = Some(RegistryAction::MagnetProtocol);
        let ctx = egui::Context::default();

        let _ = run_settings_frame(&ctx, &mut state, &client, &config, Vec::new());
        let _ = run_settings_frame(
            &ctx,
            &mut state,
            &client,
            &config,
            vec![escape_key_event()],
        );

        // Esc 仅关闭注册表确认框；设置窗口保持打开，且不产生注册结果通知。
        assert!(state.registry_confirm.is_none());
        assert!(state.open);
        assert!(state.notice.is_none());
    }

    #[test]
    fn settings_dialog_escape_closes_window() {
        let (_runtime, client) = test_client();
        let config = SessionConfig::default();
        let mut state = SettingsDialogState::from_config(&config);
        let ctx = egui::Context::default();

        let _ = run_settings_frame(&ctx, &mut state, &client, &config, Vec::new());
        let (saved, _) = run_settings_frame(
            &ctx,
            &mut state,
            &client,
            &config,
            vec![escape_key_event()],
        );

        assert!(saved.is_none());
        assert!(!state.open);
    }

    #[test]
    fn add_dialog_escape_closes_window() {
        let (_runtime, client) = test_client();
        let ctx = egui::Context::default();
        let mut state = AddDialogState::default();
        state.open_new(&SessionConfig::default());
        state.save_path = r"C:\downloads".to_owned();

        let _ = run_add_dialog_frame(
            &ctx,
            &mut state,
            &client,
            Vec::new(),
            egui::vec2(800.0, 600.0),
        );
        let _ = run_add_dialog_frame(
            &ctx,
            &mut state,
            &client,
            vec![escape_key_event()],
            egui::vec2(800.0, 600.0),
        );

        assert!(!state.open);
    }

    #[test]
    fn add_dialog_paste_request_fills_source_from_paste_event() {
        let (_runtime, client) = test_client();
        let ctx = egui::Context::default();
        let mut state = AddDialogState::default();
        state.open_new(&SessionConfig::default());
        state.save_path = r"C:\downloads".to_owned();
        state.paste_requested = true;
        let pasted = "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567";

        let _ = run_add_dialog_frame(
            &ctx,
            &mut state,
            &client,
            vec![egui::Event::Paste(pasted.to_owned())],
            egui::vec2(800.0, 600.0),
        );

        assert_eq!(state.text_source, pasted);
        // 一次性粘贴请求已消费，避免后续帧重复覆盖。
        assert!(!state.paste_requested);
    }

    #[test]
    fn add_dialog_enter_in_focused_source_field_submits() {
        let (_runtime, client) = test_client();
        let ctx = egui::Context::default();
        let mut state = AddDialogState::default();
        state.open_new(&SessionConfig::default());
        state.save_path = r"C:\downloads".to_owned();
        state.text_source = "https://example.com/a.torrent".to_owned();
        probe::reset();

        // 第一帧完成布局并记录来源输入框 Id。
        let _ = run_add_dialog_frame(
            &ctx,
            &mut state,
            &client,
            Vec::new(),
            egui::vec2(800.0, 600.0),
        );
        let source_id = probe::take_source_edit_id().expect("source edit id");

        // 注入焦点（等价于鼠标点击该单行输入框）。
        ctx.memory_mut(|memory| memory.request_focus(source_id));

        // 第二帧在聚焦的来源框按 Enter：单行框交出焦点 -> 触发提交 -> 入队添加命令。
        let _ = run_add_dialog_frame(
            &ctx,
            &mut state,
            &client,
            vec![enter_key_event()],
            egui::vec2(800.0, 600.0),
        );
        assert!(
            state.pending_add.is_some(),
            "Enter in a focused single-line source field should submit"
        );
    }

    #[test]
    fn add_dialog_enter_without_focus_does_not_submit() {
        let (_runtime, client) = test_client();
        let ctx = egui::Context::default();
        let mut state = AddDialogState::default();
        state.open_new(&SessionConfig::default());
        state.save_path = r"C:\downloads".to_owned();
        state.text_source = "https://example.com/a.torrent".to_owned();

        // 无任何输入框聚焦时按 Enter：不应触发提交（pending_add 保持 None）。
        let _ = run_add_dialog_frame(
            &ctx,
            &mut state,
            &client,
            vec![enter_key_event()],
            egui::vec2(800.0, 600.0),
        );
        assert!(state.pending_add.is_none());
    }

    #[test]
    fn settings_dialog_enter_in_focused_field_submits() {
        let (_runtime, client) = test_client();
        let config = SessionConfig::default();
        let mut state = SettingsDialogState::from_config(&config);
        let ctx = egui::Context::default();
        probe::reset();

        // 第一帧布局并记录“监听端口”输入框 Id（默认值合法，可直接保存）。
        let _ = run_settings_frame(&ctx, &mut state, &client, &config, Vec::new());
        let port_id = probe::take_settings_field_id(SettingsField::ListenPort)
            .expect("listen port field id");

        // 注入焦点后按 Enter：触发保存提交，进入在途保存回执状态。
        ctx.memory_mut(|memory| memory.request_focus(port_id));
        let _ = run_settings_frame(
            &ctx,
            &mut state,
            &client,
            &config,
            vec![enter_key_event()],
        );
        assert!(
            state.pending_save.is_some(),
            "Enter in a focused settings field should submit the settings form"
        );
        assert!(state.error.is_none());
    }

    #[test]
    fn settings_numeric_field_filters_pasted_text() {
        let (_runtime, client) = test_client();
        let config = SessionConfig::default();
        let mut state = SettingsDialogState::from_config(&config);
        state.draft.listen_port.clear();
        let ctx = egui::Context::default();
        probe::reset();

        // 第一帧记录“监听端口”输入框 Id 并注入焦点。
        let _ = run_settings_frame(&ctx, &mut state, &client, &config, Vec::new());
        let port_id = probe::take_settings_field_id(SettingsField::ListenPort)
            .expect("listen port field id");
        ctx.memory_mut(|memory| memory.request_focus(port_id));

        // 粘贴含字母/符号的内容：TextEdit 接收后由数字过滤仅保留数字。
        let _ = run_settings_frame(
            &ctx,
            &mut state,
            &client,
            &config,
            vec![egui::Event::Paste("12abc34".to_owned())],
        );
        assert_eq!(state.draft.listen_port, "1234");
    }

    #[test]
    fn settings_numeric_field_filters_typed_text() {
        let (_runtime, client) = test_client();
        let config = SessionConfig::default();
        let mut state = SettingsDialogState::from_config(&config);
        state.draft.listen_port.clear();
        let ctx = egui::Context::default();
        probe::reset();

        let _ = run_settings_frame(&ctx, &mut state, &client, &config, Vec::new());
        let port_id = probe::take_settings_field_id(SettingsField::ListenPort)
            .expect("listen port field id");
        ctx.memory_mut(|memory| memory.request_focus(port_id));

        // 键入文本事件同样经过数字过滤。
        let _ = run_settings_frame(
            &ctx,
            &mut state,
            &client,
            &config,
            vec![egui::Event::Text("12a3".to_owned())],
        );
        assert_eq!(state.draft.listen_port, "123");
    }

    #[test]
    fn add_dialog_open_failure_shows_inline_without_toast() {
        let (_runtime, client) = test_client();
        let ctx = egui::Context::default();
        let mut state = AddDialogState::default();
        state.open_new(&SessionConfig::default());
        assert!(state.open);

        let (tx, rx) = oneshot::channel();
        state.pending_add = Some(rx);
        let _ = tx.send(Err(SessionError::DuplicateTorrent("dup".to_owned())));

        let notices = run_add_dialog_frame(
            &ctx,
            &mut state,
            &client,
            Vec::new(),
            egui::vec2(800.0, 600.0),
        );
        // 对话框仍打开：内联错误可见，且不重复弹 toast，也不关闭对话框。
        let error = state.error.as_ref().expect("inline error");
        assert!(error.contains("添加任务失败"));
        assert!(notices.is_empty());
        assert!(state.open);
    }

    #[test]
    fn add_dialog_closed_failure_still_toasts() {
        let (_runtime, client) = test_client();
        let ctx = egui::Context::default();
        let mut state = AddDialogState::default();
        state.open_new(&SessionConfig::default());

        let (tx, rx) = oneshot::channel();
        state.pending_add = Some(rx);
        // 用户已关闭对话框（在途回执继续轮询）。
        state.reset_after_close();
        assert!(!state.open);
        let _ = tx.send(Err(SessionError::DuplicateTorrent("dup".to_owned())));

        let notices = run_add_dialog_frame(
            &ctx,
            &mut state,
            &client,
            Vec::new(),
            egui::vec2(800.0, 600.0),
        );
        assert!(state.error.is_some());
        assert_eq!(notices.len(), 1, "closed dialog failure must still toast");
        assert!(notices[0].is_error);
        assert!(notices[0].text.contains("添加任务失败"));
    }

    #[test]
    fn settings_save_receipt_failure_while_open_is_inline_without_toast() {
        let (_runtime, client) = test_client();
        let config = SessionConfig::default();
        let mut state = SettingsDialogState::from_config(&config);
        assert!(state.open);
        let ctx = egui::Context::default();

        let (tx, rx) = oneshot::channel::<Result<SessionConfig, SessionError>>();
        state.pending_save = Some(rx);
        let _ = tx.send(Err(SessionError::ChannelClosed));

        let (saved, notices) =
            run_settings_frame(&ctx, &mut state, &client, &config, Vec::new());
        assert!(saved.is_none());
        assert!(state.error.is_some(), "open settings should show inline error");
        assert!(notices.is_empty(), "open settings must not double-toast");
        assert!(state.open);
    }

    #[test]
    fn settings_save_receipt_failure_after_close_still_toasts() {
        let (_runtime, client) = test_client();
        let config = SessionConfig::default();
        let mut state = SettingsDialogState::from_config(&config);
        let ctx = egui::Context::default();

        let (tx, rx) = oneshot::channel::<Result<SessionConfig, SessionError>>();
        state.pending_save = Some(rx);
        // 用户在保存回执到达前关闭设置框：关闭后在途回执失败仍需 toast。
        state.open = false;
        let _ = tx.send(Err(SessionError::ChannelClosed));

        let (saved, notices) =
            run_settings_frame(&ctx, &mut state, &client, &config, Vec::new());
        assert!(saved.is_none());
        assert!(state.error.is_some());
        assert_eq!(notices.len(), 1, "closed settings failure must still toast");
        assert!(notices[0].is_error);
    }

    #[test]
    fn delete_confirm_keeps_buttons_visible_on_short_window() {
        let ctx = egui::Context::default();
        let mut state = DeleteConfirmState {
            ids: vec![TorrentId(1), TorrentId(2), TorrentId(3)],
            delete_files: true,
        };
        probe::reset();
        let size = egui::vec2(800.0, 320.0);
        let _ = run_modal_frame_sized(&ctx, &mut state, Vec::new(), size);
        let _ = run_modal_frame_sized(&ctx, &mut state, Vec::new(), size);
        let (confirm, cancel) = probe::take().expect("delete button rects");
        assert_rect_within(confirm, size.x, size.y, "delete confirm");
        assert_rect_within(cancel, size.x, size.y, "delete cancel");
    }

    #[test]
    fn registry_confirm_keeps_buttons_visible_on_short_window() {
        let (_runtime, client) = test_client();
        let config = SessionConfig::default();
        let mut state = SettingsDialogState::from_config(&config);
        state.registry_confirm = Some(RegistryAction::MagnetProtocol);
        let ctx = egui::Context::default();
        probe::reset();
        let size = egui::vec2(800.0, 320.0);
        let _ = run_settings_frame_sized(&ctx, &mut state, &client, &config, Vec::new(), size);
        let _ = run_settings_frame_sized(&ctx, &mut state, &client, &config, Vec::new(), size);
        let (confirm, cancel) = probe::take().expect("registry button rects");
        assert_rect_within(confirm, size.x, size.y, "registry confirm");
        assert_rect_within(cancel, size.x, size.y, "registry cancel");
    }

    #[test]
    fn add_and_settings_dialogs_render_on_short_window_without_panic() {
        let (_runtime, client) = test_client();
        let config = SessionConfig::default();
        let size = egui::vec2(800.0, 320.0);

        let ctx = egui::Context::default();
        let mut add = AddDialogState::default();
        add.open_new(&config);
        add.save_path = r"C:\downloads".to_owned();
        let _ = run_add_dialog_frame(&ctx, &mut add, &client, Vec::new(), size);
        assert!(add.open);

        let ctx = egui::Context::default();
        let mut settings = SettingsDialogState::from_config(&config);
        let _ = run_settings_frame_sized(&ctx, &mut settings, &client, &config, Vec::new(), size);
        assert!(settings.open);
    }

    /// 构造指定浅/深主题并应用 qBittorrent 主题样式的无头上下文。
    fn themed_ctx(dark_mode: bool) -> egui::Context {
        let ctx = egui::Context::default();
        ctx.set_theme(if dark_mode {
            egui::Theme::Dark
        } else {
            egui::Theme::Light
        });
        theme::apply(&ctx);
        ctx
    }

    /// 递归收集一帧渲染输出中的全部文本（用于断言按钮/标题文案存在）。
    fn collect_shape_texts(shapes: &[egui::epaint::ClippedShape]) -> Vec<String> {
        fn walk(shape: &egui::epaint::Shape, out: &mut Vec<String>) {
            match shape {
                egui::epaint::Shape::Text(text) => {
                    out.push(text.galley.text().to_owned());
                }
                egui::epaint::Shape::Vec(inner) => {
                    for shape in inner {
                        walk(shape, out);
                    }
                }
                _ => {}
            }
        }
        let mut out = Vec::new();
        for clipped in shapes {
            walk(&clipped.shape, &mut out);
        }
        out
    }

    /// 通过探针矩形在添加对话框上执行一次完整的“移动 -> 按下 -> 抬起”点击。
    fn click_add_dialog_at(
        ctx: &egui::Context,
        state: &mut AddDialogState,
        client: &SessionClient,
        pos: egui::Pos2,
    ) -> Vec<UiNotice> {
        let size = egui::vec2(900.0, 700.0);
        let _ = run_add_dialog_frame(
            ctx,
            state,
            client,
            vec![egui::Event::PointerMoved(pos)],
            size,
        );
        let _ = run_add_dialog_frame(
            ctx,
            state,
            client,
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
            size,
        );
        run_add_dialog_frame(
            ctx,
            state,
            client,
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
            size,
        )
    }

    #[test]
    fn dialogs_render_in_light_and_dark_themes_without_panic() {
        let (_runtime, client) = test_client();
        let config = sample_config();
        for dark_mode in [false, true] {
            // 添加对话框（含检视结果、文件列表与即时校验提示）。
            let ctx = themed_ctx(dark_mode);
            let mut add = AddDialogState::default();
            add.open_new(&config);
            add.selected_file = Some(PathBuf::from(r"C:\torrents\sample.torrent"));
            add.inspection_path = add.selected_file.clone();
            add.inspection = Some(inspection_fixture());
            add.file_checks = vec![true, false];
            add.text_source =
                "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567".to_owned();
            let mut notices = Vec::new();
            for _ in 0..2 {
                let input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1024.0, 768.0),
                    )),
                    ..Default::default()
                };
                let out = ctx.run_ui(input, |ui| {
                    let ctx = ui.ctx().clone();
                    show_add_dialog(&ctx, &mut add, &client, &mut notices);
                });
                out.drop_without_applying_deltas();
            }
            assert!(add.open);
            assert!(notices.is_empty());

            // 设置对话框（含字段级错误红底与错误文案）。
            let ctx = themed_ctx(dark_mode);
            let mut settings_state = SettingsDialogState::from_config(&config);
            settings_state.draft.listen_port = "0".to_owned();
            let mut settings_notices = Vec::new();
            submit_settings(
                &mut settings_state,
                &client,
                &config,
                &mut settings_notices,
            );
            for _ in 0..2 {
                let input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1024.0, 768.0),
                    )),
                    ..Default::default()
                };
                let mut saved = None;
                let out = ctx.run_ui(input, |ui| {
                    let ctx = ui.ctx().clone();
                    saved = show_settings_dialog(
                        &ctx,
                        &mut settings_state,
                        &client,
                        &config,
                        &mut settings_notices,
                    );
                });
                out.drop_without_applying_deltas();
                assert!(saved.is_none());
            }
            assert!(settings_state.open);

            // 删除确认（未勾选/勾选“同时删除文件”两种警示状态）。
            for delete_files in [false, true] {
                let ctx = themed_ctx(dark_mode);
                let mut delete_state = DeleteConfirmState {
                    ids: vec![TorrentId(1), TorrentId(2)],
                    delete_files,
                };
                for _ in 0..2 {
                    let input = egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(1024.0, 768.0),
                        )),
                        ..Default::default()
                    };
                    let mut outcome = None;
                    let out = ctx.run_ui(input, |ui| {
                        let ctx = ui.ctx().clone();
                        outcome = show_delete_confirm(&ctx, &mut delete_state);
                    });
                    out.drop_without_applying_deltas();
                    assert!(outcome.is_none());
                }
            }
        }
    }

    #[test]
    fn add_dialog_confirm_and_cancel_buttons_are_clickable_via_probe_rects() {
        let (_runtime, client) = test_client();
        let size = egui::vec2(900.0, 700.0);

        // 确认按钮：点击后提交添加命令（进入在途状态，对话框保持打开）。
        let ctx = egui::Context::default();
        let mut state = AddDialogState::default();
        state.open_new(&SessionConfig::default());
        state.save_path = r"C:\downloads".to_owned();
        state.text_source = "https://example.com/a.torrent".to_owned();
        probe::reset();
        let _ = run_add_dialog_frame(&ctx, &mut state, &client, Vec::new(), size);
        let _ = run_add_dialog_frame(&ctx, &mut state, &client, Vec::new(), size);
        let (confirm, cancel) = probe::take().expect("add dialog button rects");
        assert_ne!(confirm, cancel);
        let notices = click_add_dialog_at(&ctx, &mut state, &client, confirm.center());
        assert!(
            state.pending_add.is_some(),
            "clicking confirm should submit the add request"
        );
        assert!(state.open);
        assert!(notices.is_empty());

        // 取消按钮：点击后关闭并重置表单。
        let ctx = egui::Context::default();
        let mut cancel_state = AddDialogState::default();
        cancel_state.open_new(&SessionConfig::default());
        cancel_state.save_path = r"C:\downloads".to_owned();
        cancel_state.text_source = "https://example.com/a.torrent".to_owned();
        probe::reset();
        let _ = run_add_dialog_frame(&ctx, &mut cancel_state, &client, Vec::new(), size);
        let _ = run_add_dialog_frame(&ctx, &mut cancel_state, &client, Vec::new(), size);
        let (_confirm, cancel) = probe::take().expect("add dialog button rects");
        let notices = click_add_dialog_at(&ctx, &mut cancel_state, &client, cancel.center());
        assert!(!cancel_state.open, "clicking cancel should close the dialog");
        assert!(cancel_state.pending_add.is_none());
        assert!(notices.is_empty());
    }

    #[test]
    fn settings_dialog_renders_save_and_cancel_button_texts() {
        let (_runtime, client) = test_client();
        let config = SessionConfig::default();
        let mut state = SettingsDialogState::from_config(&config);
        let ctx = themed_ctx(false);
        let mut notices = Vec::new();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(900.0, 700.0),
            )),
            ..Default::default()
        };
        let mut texts = Vec::new();
        for _ in 0..2 {
            let out = ctx.run_ui(input.clone(), |ui| {
                let ctx = ui.ctx().clone();
                let _ = show_settings_dialog(&ctx, &mut state, &client, &config, &mut notices);
            });
            texts = collect_shape_texts(&out.shapes);
            out.drop_without_applying_deltas();
        }
        assert!(texts.iter().any(|text| text == t_static(strings::SETTINGS_SAVE)));
        assert!(texts.iter().any(|text| text == t_static(strings::DIALOG_CANCEL)));
        assert!(
            texts
                .iter()
                .any(|text| text == t_static(strings::DIALOG_KEYBOARD_HINT))
        );
        // 滚动区首屏可见的分区标题与字段（其余分区在滚动区下方按需渲染）。
        for section in [
            t_static(strings::SETTINGS_SECTION_CONNECTION),
            t_static(strings::SETTINGS_SECTION_DIRECTORIES),
            t_static(strings::SETTINGS_SECTION_LIMITS),
        ] {
            assert!(
                texts.iter().any(|text| text == section),
                "settings section title {section:?} should be rendered"
            );
        }
        assert!(state.open);
        assert!(notices.is_empty());
    }

    #[test]
    fn settings_sections_render_interface_language_selector() {
        let ctx = themed_ctx(false);
        let mut draft = SettingsDraft::from_config(&SessionConfig::default());
        let mut dir_dialog = FileDialog::new();
        let mut registry_click = None;
        let mut focus_field = None;
        let mut enter_submit = false;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(700.0, 900.0),
            )),
            ..Default::default()
        };
        let (_runtime, client) = test_client();
        let mut rules = AutoRulesState::default();
        let mut schedule = ScheduleState::default();
        let mut notices = Vec::new();
        // 直接渲染设置分区（不经滚动区）：界面语言下拉位于“外观”分区。
        let out = ctx.run_ui(input, |ui| {
            show_settings_sections(
                ui,
                &mut draft,
                &mut dir_dialog,
                &mut registry_click,
                &[],
                &mut focus_field,
                &mut enter_submit,
                &mut rules,
                &mut schedule,
                &client,
                &mut notices,
            );
        });
        let texts = collect_shape_texts(&out.shapes);
        out.drop_without_applying_deltas();
        assert!(
            texts.iter().any(|text| text == t_static(strings::SETTINGS_LANGUAGE)),
            "interface language label should be rendered: {texts:?}"
        );
        assert!(
            texts
                .iter()
                .any(|text| text == t_static(strings::SETTINGS_LANGUAGE_ZH_CN)),
            "current language name should be rendered: {texts:?}"
        );
    }

    fn run_url_dialog_frame(
        ctx: &egui::Context,
        state: &mut UrlDialogState,
        client: &SessionClient,
        settings: &SessionConfig,
        events: Vec<egui::Event>,
        size: egui::Vec2,
    ) -> (Vec<UiNotice>, Vec<String>, Option<egui::Rect>) {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
            events,
            ..Default::default()
        };
        let mut notices = Vec::new();
        let output = ctx.run_ui(input, |ui| {
            let ctx = ui.ctx().clone();
            show_url_dialog(&ctx, state, client, settings, &mut notices);
        });
        let texts = collect_shape_texts(&output.shapes);
        let rect = ctx.memory(|memory| memory.area_rect(url_dialog_id()));
        output.drop_without_applying_deltas();
        (notices, texts, rect)
    }

    fn click_url_dialog_at(
        ctx: &egui::Context,
        state: &mut UrlDialogState,
        client: &SessionClient,
        settings: &SessionConfig,
        pos: egui::Pos2,
    ) -> Vec<UiNotice> {
        let size = egui::vec2(1024.0, 768.0);
        let _ = run_url_dialog_frame(
            ctx,
            state,
            client,
            settings,
            vec![egui::Event::PointerMoved(pos)],
            size,
        );
        let _ = run_url_dialog_frame(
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
            size,
        );
        let (notices, _, _) = run_url_dialog_frame(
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
            size,
        );
        notices
    }

    #[test]
    fn parse_url_dialog_lines_accepts_magnets_urls_and_bare_hashes() {
        let hex = "0123456789abcdef0123456789abcdef01234567";
        let base32 = "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
        // 单行：磁力链接、HTTP(S) 链接与裸哈希。
        assert!(matches!(
            parse_url_dialog_line(&format!("magnet:?xt=urn:btih:{hex}")),
            Ok(AddTorrentSource::Magnet(_))
        ));
        assert_eq!(
            parse_url_dialog_line("https://example.com/a.torrent"),
            Ok(AddTorrentSource::Url(
                "https://example.com/a.torrent".to_owned()
            ))
        );
        assert_eq!(
            parse_url_dialog_line("http://example.com/b.torrent"),
            Ok(AddTorrentSource::Url(
                "http://example.com/b.torrent".to_owned()
            ))
        );
        assert!(matches!(
            parse_url_dialog_line(hex),
            Ok(AddTorrentSource::Magnet(_))
        ));
        assert!(matches!(
            parse_url_dialog_line(base32),
            Ok(AddTorrentSource::Magnet(_))
        ));
        assert_eq!(
            parse_url_dialog_line("   "),
            Err(t(strings::URL_DIALOG_INVALID).to_owned())
        );
        assert_eq!(
            parse_url_dialog_line("not a link"),
            Err(t(strings::URL_DIALOG_INVALID).to_owned())
        );

        // 多行：跳过空行，按顺序返回全部来源。
        let text = format!(
            "magnet:?xt=urn:btih:{hex}\n\n  https://example.com/a.torrent  \n{hex}\n"
        );
        let sources = parse_url_dialog_lines(&text).expect("valid lines");
        assert_eq!(sources.len(), 3);
        assert!(matches!(sources[0], AddTorrentSource::Magnet(_)));
        assert_eq!(
            sources[1],
            AddTorrentSource::Url("https://example.com/a.torrent".to_owned())
        );
        assert!(matches!(sources[2], AddTorrentSource::Magnet(_)));

        // 空输入与含无效行的输入返回对应错误文案。
        assert_eq!(
            parse_url_dialog_lines("  \n\n "),
            Err(t(strings::URL_DIALOG_EMPTY).to_owned())
        );
        let err = parse_url_dialog_lines("https://example.com/a.torrent\nbad line")
            .expect_err("invalid line should fail");
        assert_eq!(err, strings::url_dialog_invalid("bad line"));
    }

    #[test]
    fn url_dialog_renders_centered_and_handles_cancel() {
        let (_runtime, client) = test_client();
        let settings = SessionConfig::default();
        let ctx = themed_ctx(false);
        let size = egui::vec2(1024.0, 768.0);
        let mut state = UrlDialogState::default();
        state.open_new();
        probe::reset();
        let mut texts = Vec::new();
        let mut rect = None;
        for _ in 0..4 {
            let (notices, frame_texts, frame_rect) =
                run_url_dialog_frame(&ctx, &mut state, &client, &settings, Vec::new(), size);
            assert!(notices.is_empty());
            texts = frame_texts;
            rect = frame_rect;
        }
        for expected in [
            t_static(strings::URL_DIALOG_TITLE),
            t_static(strings::URL_DIALOG_LABEL),
            t_static(strings::URL_DIALOG_HINT),
            t_static(strings::URL_DIALOG_DOWNLOAD),
            t_static(strings::DIALOG_CANCEL),
        ] {
            assert!(
                texts.iter().any(|text| text == expected),
                "missing {expected:?} in URL dialog; texts={texts:?}"
            );
        }
        // 窗口居中于主窗口内容区。
        let rect = rect.expect("URL dialog area rect should be recorded");
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
        assert!(
            (rect.center().x - screen.center().x).abs() <= 1.0,
            "url dialog x not centered: {rect:?}"
        );
        assert!(
            (rect.center().y - screen.center().y).abs() <= 1.0,
            "url dialog y not centered: {rect:?}"
        );

        // 取消按钮关闭并清空输入。
        let (confirm, cancel) = probe::take().expect("url dialog button rects");
        assert_ne!(confirm, cancel);
        state.text = "https://example.com/a.torrent".to_owned();
        let notices = click_url_dialog_at(&ctx, &mut state, &client, &settings, cancel.center());
        assert!(!state.open);
        assert!(state.text.is_empty());
        assert!(state.pending.is_empty());
        assert!(notices.is_empty());

        // Esc 同样关闭对话框。
        let ctx = themed_ctx(false);
        let mut esc_state = UrlDialogState::default();
        esc_state.open_new();
        esc_state.text = "https://example.com/a.torrent".to_owned();
        let _ = run_url_dialog_frame(
            &ctx,
            &mut esc_state,
            &client,
            &settings,
            vec![escape_key_event()],
            size,
        );
        assert!(!esc_state.open);
        assert!(esc_state.text.is_empty());
    }

    #[test]
    fn url_dialog_download_submits_links_or_shows_inline_error() {
        let (_runtime, client) = test_client();
        let settings = SessionConfig::default();
        let size = egui::vec2(1024.0, 768.0);

        // 无效输入：显示行内错误且对话框保持打开，不提交命令。
        let ctx = themed_ctx(false);
        let mut invalid_state = UrlDialogState::default();
        invalid_state.open_new();
        invalid_state.text = "not a link".to_owned();
        probe::reset();
        let _ =
            run_url_dialog_frame(&ctx, &mut invalid_state, &client, &settings, Vec::new(), size);
        let _ =
            run_url_dialog_frame(&ctx, &mut invalid_state, &client, &settings, Vec::new(), size);
        let (confirm, _cancel) = probe::take().expect("url dialog button rects");
        let notices =
            click_url_dialog_at(&ctx, &mut invalid_state, &client, &settings, confirm.center());
        assert!(invalid_state.open);
        assert_eq!(
            invalid_state.error.as_deref(),
            Some(strings::url_dialog_invalid("not a link").as_str())
        );
        assert!(invalid_state.pending.is_empty());
        assert!(notices.is_empty());
        // 错误文案渲染在提示位置。
        let (_, texts, _) =
            run_url_dialog_frame(&ctx, &mut invalid_state, &client, &settings, Vec::new(), size);
        assert!(
            texts
                .iter()
                .any(|text| text == &strings::url_dialog_invalid("not a link")),
            "inline error should be rendered; texts={texts:?}"
        );

        // 有效输入：提交全部链接并关闭对话框。
        let ctx = themed_ctx(false);
        let mut valid_state = UrlDialogState::default();
        valid_state.open_new();
        valid_state.text =
            "https://example.com/a.torrent\nmagnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567"
                .to_owned();
        probe::reset();
        let _ =
            run_url_dialog_frame(&ctx, &mut valid_state, &client, &settings, Vec::new(), size);
        let _ =
            run_url_dialog_frame(&ctx, &mut valid_state, &client, &settings, Vec::new(), size);
        let (confirm, _cancel) = probe::take().expect("url dialog button rects");
        let notices =
            click_url_dialog_at(&ctx, &mut valid_state, &client, &settings, confirm.center());
        assert!(!valid_state.open, "valid submission should close dialog");
        assert!(valid_state.text.is_empty());
        assert_eq!(valid_state.pending.len(), 2);
        assert!(valid_state.error.is_none());
        assert!(notices.is_empty());
    }

    #[test]
    fn add_and_settings_dialogs_open_centered_in_main_window() {
        let (_runtime, client) = test_client();
        let config = sample_config();
        let size = egui::vec2(1024.0, 768.0);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
        for dark_mode in [false, true] {
            // 添加对话框。
            let ctx = themed_ctx(dark_mode);
            let mut add = AddDialogState::default();
            add.open_new(&config);
            let mut notices = Vec::new();
            let mut rect = None;
            for _ in 0..2 {
                let input = egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                };
                let out = ctx.run_ui(input, |ui| {
                    let ctx = ui.ctx().clone();
                    show_add_dialog(&ctx, &mut add, &client, &mut notices);
                });
                rect = ctx.memory(|memory| memory.area_rect(add_dialog_id()));
                out.drop_without_applying_deltas();
            }
            let rect = rect.expect("add dialog area rect should be recorded");
            assert!(
                (rect.center().x - screen.center().x).abs() <= 1.0
                    && (rect.center().y - screen.center().y).abs() <= 1.0,
                "add dialog not centered ({dark_mode}): {rect:?}"
            );

            // 设置对话框。
            let ctx = themed_ctx(dark_mode);
            let mut settings_state = SettingsDialogState::from_config(&config);
            let mut notices = Vec::new();
            let mut rect = None;
            for _ in 0..2 {
                let input = egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                };
                let out = ctx.run_ui(input, |ui| {
                    let ctx = ui.ctx().clone();
                    let _ = show_settings_dialog(
                        &ctx,
                        &mut settings_state,
                        &client,
                        &config,
                        &mut notices,
                    );
                });
                rect = ctx.memory(|memory| memory.area_rect(settings_dialog_id()));
                out.drop_without_applying_deltas();
            }
            let rect = rect.expect("settings dialog area rect should be recorded");
            assert!(
                (rect.center().x - screen.center().x).abs() <= 1.0
                    && (rect.center().y - screen.center().y).abs() <= 1.0,
                "settings dialog not centered ({dark_mode}): {rect:?}"
            );
        }
    }

    #[test]
    fn parse_tag_input_splits_dedupes_and_ignores_empty_items() {
        assert_eq!(parse_tag_input("a, b  c"), vec!["a", "b", "c"]);
        assert_eq!(parse_tag_input("a, a ,b"), vec!["a", "b"]);
        assert_eq!(parse_tag_input("  "), Vec::<String>::new());
        assert_eq!(parse_tag_input(""), Vec::<String>::new());
        assert_eq!(parse_tag_input("中文，标签"), vec!["中文", "标签"]);
    }

    #[test]
    fn auto_rule_editor_rejects_empty_name_and_relative_save_path() {
        let mut editor = AutoRuleEditor::new_rule();
        editor.name = "   ".to_owned();
        assert!(editor.build_rule(1).is_err());

        editor.name = "规则".to_owned();
        editor.save_path = "relative/path".to_owned();
        assert!(editor.build_rule(1).is_err());

        editor.save_path = std::env::temp_dir().join("downloads").display().to_string();
        let rule = editor.build_rule(7).expect("valid rule");
        assert_eq!(rule.id, 7);
        assert_eq!(rule.name, "规则");
        assert!(rule.enabled);
        assert!(rule.save_path.is_some_and(|path| path.is_absolute()));
        assert_eq!(rule.match_tracker, None);
        assert_eq!(rule.start_paused, None);
    }

    #[test]
    fn auto_rule_editor_maps_start_mode_and_tags() {
        let mut editor = AutoRuleEditor::new_rule();
        editor.name = "规则".to_owned();
        editor.start_mode = 1;
        editor.add_tags = "a, b".to_owned();
        editor.match_tracker = " tracker ".to_owned();
        let rule = editor.build_rule(2).expect("valid rule");
        assert_eq!(rule.start_paused, Some(true));
        assert_eq!(rule.add_tags, vec!["a".to_owned(), "b".to_owned()]);
        assert_eq!(rule.match_tracker.as_deref(), Some("tracker"));
    }

    #[test]
    fn schedule_entry_editor_validates_time_and_days() {
        let mut editor = ScheduleEntryEditor {
            days: [true; 7],
            start: "09:00".to_owned(),
            end: "17:00".to_owned(),
            ..Default::default()
        };
        let entry = editor.build_entry().expect("valid entry");
        assert_eq!(entry.start, "09:00");
        assert_eq!(entry.end, "17:00");
        assert!(entry.download_limit.is_none());

        editor.start = "9:00".to_owned();
        assert!(editor.build_entry().is_err());

        editor.start = "09:00".to_owned();
        editor.days = [false; 7];
        assert!(editor.build_entry().is_err());
    }

    #[test]
    fn schedule_days_summary_lists_selected_days() {
        let mut days = [false; 7];
        days[0] = true;
        days[6] = true;
        let summary = schedule_days_summary(&days);
        assert!(summary.contains(t_static(strings::SCHEDULE_DAY_MON)));
        assert!(summary.contains(t_static(strings::SCHEDULE_DAY_SUN)));
        assert!(!summary.contains(t_static(strings::SCHEDULE_DAY_TUE)));
    }

    #[test]
    fn known_categories_merges_global_list_and_task_categories() {
        use crate::session::{TorrentId, TorrentState, TorrentStatus};
        let mut status = TorrentStatus {
            id: TorrentId(1),
            state: TorrentState::Downloading,
            name: "a".to_owned(),
            ..Default::default()
        };
        status.category = Some("电影".to_owned());
        let snapshot = SessionSnapshot {
            torrents: vec![status],
            categories: vec!["书籍".to_owned()],
            ..Default::default()
        };
        let categories = known_categories(&snapshot);
        assert!(categories.contains(&"书籍".to_owned()));
        assert!(categories.contains(&"电影".to_owned()));
    }
}
