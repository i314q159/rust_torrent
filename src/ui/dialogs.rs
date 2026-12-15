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
            file_dialog: new_torrent_file_dialog(),
            dir_dialog: FileDialog::new(),
            pending_inspect_path: None,
            pending_inspect_request: None,
        }
    }
}

impl AddDialogState {
    fn reset_fields(&mut self) {
        self.text_source.clear();
        self.selected_file = None;
        self.inspection = None;
        self.inspection_path = None;
        self.file_checks.clear();
        self.save_path.clear();
        self.start_now = true;
        self.error = None;
        self.pending_add = None;
        self.pending_inspect = None;
        self.pending_inspect_path = None;
        self.pending_inspect_request = None;
    }

    /// 关闭并重置状态；重建内部文件对话框以关闭可能仍显示的文件/目录选择窗口。
    fn reset_after_close(&mut self) {
        self.open = false;
        self.reset_fields();
        self.file_dialog = new_torrent_file_dialog();
        self.dir_dialog = FileDialog::new();
    }

    /// 打开添加对话框：重置全部字段，保存路径取当前生效下载目录，默认立即开始。
    pub fn open_new(&mut self, settings: &SessionConfig) {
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
    let kib: u64 = trimmed
        .parse()
        .map_err(|_| strings::INVALID_NON_NEGATIVE_INT.to_owned())?;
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

fn poll_inspect(state: &mut AddDialogState) {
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
            if state.selected_file.as_ref() != Some(&path) {
                return;
            }
            state.file_checks = vec![true; inspection.files.len()];
            state.inspection = Some(inspection);
            state.inspection_path = Some(path);
            state.error = None;
        }
        Ok(Err(err)) => {
            clear_inspection(state);
            state.error = Some(strings::inspect_failed(&err.to_string()));
        }
        Err(TryRecvError::Closed) => {
            clear_inspection(state);
            state.error = Some(strings::command_failed(
                &SessionError::ChannelClosed.to_string(),
            ));
        }
    }
}

fn poll_add(state: &mut AddDialogState, notices: &mut Vec<UiNotice>) {
    let Some(mut receiver) = state.pending_add.take() else {
        return;
    };
    match receiver.try_recv() {
        Err(TryRecvError::Empty) => state.pending_add = Some(receiver),
        Ok(Ok(_id)) => {
            state.reset_after_close();
            notices.push(UiNotice {
                text: strings::ADD_SUCCESS.to_owned(),
                is_error: false,
            });
        }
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

fn submit_add(state: &mut AddDialogState, client: &SessionClient) {
    state.error = None;
    if state.pending_add.is_some() {
        return;
    }
    let save_text = state.save_path.trim();
    if save_text.is_empty() {
        state.error = Some(strings::ADD_SAVE_PATH_REQUIRED.to_owned());
        return;
    }
    let mut options = AddTorrentOptions {
        save_path: PathBuf::from(save_text),
        file_priorities: Vec::new(),
        start_paused: !state.start_now,
    };
    let result = if let Some(path) = state.inspected_file().cloned() {
        options.file_priorities = priorities_from_checks(&state.file_checks);
        client.add_torrent_file(path, options)
    } else {
        if state.pending_inspect.is_some() {
            state.error = Some(strings::ADD_INSPECT_IN_PROGRESS.to_owned());
            return;
        }
        if state.text_source.trim().is_empty() {
            state.error = Some(strings::ADD_SOURCE_REQUIRED.to_owned());
            return;
        }
        match parse_add_source(&state.text_source) {
            Ok(AddTorrentSource::Magnet(magnet)) => client.add_magnet(magnet, options),
            Ok(AddTorrentSource::Url(url)) => client.add_torrent_url(url, options),
            Ok(AddTorrentSource::File(path)) => client.add_torrent_file(path, options),
            Err(message) => {
                state.error = Some(strings::add_source_invalid(&message));
                return;
            }
        }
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

/// 渲染添加任务对话框并推进其异步检视/添加命令；每帧调用（窗口关闭时为空操作）。
pub fn show_add_dialog(
    ctx: &egui::Context,
    state: &mut AddDialogState,
    client: &SessionClient,
    notices: &mut Vec<UiNotice>,
) {
    if !state.open {
        return;
    }
    if let Some(path) = state.pending_inspect_request.take() {
        begin_inspect(state, client, path);
    }
    poll_inspect(state);
    poll_add(state, notices);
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
                    egui::ScrollArea::vertical()
                        .id_salt("add_dialog_file_list")
                        .max_height(160.0)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            for (index, file) in inspection.files.iter().enumerate() {
                                ui.horizontal(|ui| {
                                    if let Some(checked) = file_checks.get_mut(index) {
                                        ui.checkbox(checked, "");
                                    }
                                    ui.label(file.path.as_str());
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            ui.label(format::format_size(file.length));
                                        },
                                    );
                                });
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
        Self {
            listen_port: config.listen_port.to_string(),
            max_connections: config.max_connections.to_string(),
            max_active_downloads: config.max_active_downloads.to_string(),
            max_active_seeds: config.max_active_seeds.to_string(),
            download_limit_kib: limit_to_kib_text(config.download_limit),
            upload_limit_kib: limit_to_kib_text(config.upload_limit),
            download_dir: download_dir.display().to_string(),
            pex_enabled: config.pex_enabled,
            dht_enabled: config.dht_enabled,
            minimize_to_tray: config.minimize_to_tray,
            close_to_tray: config.close_to_tray,
            start_minimized: config.start_minimized,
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
        let download_limit = parse_kib_limit(&self.download_limit_kib)
            .map_err(|err| strings::settings_field_error(strings::SETTINGS_DOWNLOAD_LIMIT, &err))?;
        let upload_limit = parse_kib_limit(&self.upload_limit_kib)
            .map_err(|err| strings::settings_field_error(strings::SETTINGS_UPLOAD_LIMIT, &err))?;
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

/// 设置对话框状态（Task 8 将在此追加注册表确认状态与按钮）。
pub struct SettingsDialogState {
    pub open: bool,
    pub draft: SettingsDraft,
    pub error: Option<String>,
    pub pending_save: Option<oneshot::Receiver<Result<SessionConfig, SessionError>>>,
    /// 下载目录选择窗口（Task 8 扩展时可复用）。
    pub(crate) dir_dialog: FileDialog,
}

impl Default for SettingsDialogState {
    fn default() -> Self {
        Self {
            open: false,
            draft: SettingsDraft::from_config(&SessionConfig::default()),
            error: None,
            pending_save: None,
            dir_dialog: FileDialog::new(),
        }
    }
}

impl SettingsDialogState {
    /// 以当前配置重建草稿并打开设置对话框。
    pub fn from_config(config: &SessionConfig) -> Self {
        Self {
            open: true,
            draft: SettingsDraft::from_config(config),
            error: None,
            pending_save: None,
            dir_dialog: FileDialog::new(),
        }
    }
}

fn show_settings_sections(
    ui: &mut egui::Ui,
    draft: &mut SettingsDraft,
    dir_dialog: &mut FileDialog,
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
        return saved;
    }

    let mut open = true;
    let mut save_clicked = false;
    let mut cancel_clicked = false;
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
                    show_settings_sections(ui, draft, dir_dialog);
                    // Task 8：在此追加注册表确认状态与按钮。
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
        state.dir_dialog = FileDialog::new();
        return None;
    }
    if save_clicked {
        match state.draft.to_config(settings) {
            Ok(config) => match client.update_config(config) {
                Ok(receiver) => {
                    state.pending_save = Some(receiver);
                    state.error = None;
                }
                Err(err) => {
                    state.error = Some(strings::command_failed(&err.to_string()));
                }
            },
            Err(message) => {
                state.error = Some(message);
            }
        }
    }

    state.dir_dialog.update(ctx);
    if let Some(dir) = state.dir_dialog.take_picked() {
        state.draft.download_dir = dir.display().to_string();
        state.error = None;
    }
    saved
}

// ---------------------------------------------------------------------------
// 删除确认
// ---------------------------------------------------------------------------

/// 删除确认模态框状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeleteConfirmState {
    pub ids: Vec<TorrentId>,
    pub delete_files: bool,
    pub error: Option<String>,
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
        if let Some(message) = state.error.as_ref() {
            ui.add_space(4.0);
            ui.colored_label(ERROR_TEXT, message.as_str());
        }
        ui.add_space(8.0);
        ui.separator();
        ui.horizontal(|ui| {
            if ui.button(strings::DELETE_CONFIRM_BUTTON).clicked() {
                outcome = Some(DeleteConfirmOutcome::Confirm {
                    ids: state.ids.clone(),
                    delete_files: state.delete_files,
                });
            }
            if ui.button(strings::DIALOG_CANCEL).clicked() {
                outcome = Some(DeleteConfirmOutcome::Cancel);
            }
        });
    });
    if outcome.is_none() && modal.should_close() {
        outcome = Some(DeleteConfirmOutcome::Cancel);
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{FilePriority, SessionConfig};
    use std::path::PathBuf;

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
}
