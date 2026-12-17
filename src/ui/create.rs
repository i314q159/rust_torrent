//! 种子制作对话框：选择内容目录、版本、分片长度、tracker、web seed、私有标志与注释，
//! 并提供进度条、“保存 .torrent”与“保存并加入会话”。
//!
//! 哈希计算在会话侧的 `spawn_blocking` 中执行，UI 只下发命令并轮询 oneshot 回执，
//! 绘制路径不阻塞等待。

use std::path::{Path, PathBuf};

use eframe::egui;
use egui_file_dialog::FileDialog;
use tokio::sync::oneshot;
use tokio::sync::oneshot::error::TryRecvError;

// CreateOptions / TorrentVersion 是 SessionClient::create_torrent 命令的入参类型，
// 由 metainfo 定义；会话层尚未再导出，因此此处按命令签名直接引用该纯数据结构，
// 所有行为仍经 SessionClient 命令完成（未直接调用 metainfo 的任何函数）。
use crate::metainfo::{CreateOptions, TorrentVersion};

use crate::session::{
    AddTorrentOptions, CreatedTorrent, SessionClient, SessionError, TorrentId,
};

use super::dialogs::UiNotice;
use super::format;
use super::strings;
use super::theme;
use super::i18n::{t, t_static};

/// 可选的分片长度（字节）：2 的幂，范围与会话层一致（16 KiB..=32 MiB）。
const PIECE_LENGTHS: [u32; 12] = [
    16 * 1024,
    32 * 1024,
    64 * 1024,
    128 * 1024,
    256 * 1024,
    512 * 1024,
    1024 * 1024,
    2 * 1024 * 1024,
    4 * 1024 * 1024,
    8 * 1024 * 1024,
    16 * 1024 * 1024,
    32 * 1024 * 1024,
];
/// 进度条高度（像素）。
const PROGRESS_HEIGHT: f32 = 14.0;
/// 文件列表最多展示的行数（避免超长列表拖慢绘制）。
const FILE_PREVIEW_LIMIT: usize = 200;

/// 种子制作对话框状态。
pub struct CreateDialogState {
    /// 对话框是否打开。
    pub open: bool,
    /// 内容根目录（必须是目录）。
    pub root: Option<PathBuf>,
    /// 待制作的文件列表（相对 root 的路径 + 声明长度）。
    pub files: Vec<(PathBuf, u64)>,
    /// 文件总长度（字节）。
    pub total_length: u64,
    /// 目标种子版本。
    pub version: TorrentVersion,
    /// 分片长度（字节）。
    pub piece_length: u32,
    /// tracker 列表（每行一个）。
    pub trackers: String,
    /// web seed 列表（每行一个）。
    pub web_seeds: String,
    /// 是否为私有种子。
    pub private: bool,
    /// 注释（留空表示不写注释）。
    pub comment: String,
    /// 保存路径（.torrent 文件路径）。
    pub save_path: String,
    /// 内联错误提示。
    pub error: Option<String>,
    /// 制作完成后的结果。
    pub result: Option<CreatedTorrent>,
    /// 是否有命令在途。
    pub busy: bool,
    /// 制作完成后是否把种子加入会话。
    add_after_create: bool,
    dir_dialog: FileDialog,
    pending_create: Option<oneshot::Receiver<Result<CreatedTorrent, SessionError>>>,
    pending_add: Option<oneshot::Receiver<Result<TorrentId, SessionError>>>,
}

impl Default for CreateDialogState {
    fn default() -> Self {
        Self {
            open: false,
            root: None,
            files: Vec::new(),
            total_length: 0,
            version: TorrentVersion::Hybrid,
            piece_length: 256 * 1024,
            trackers: String::new(),
            web_seeds: String::new(),
            private: false,
            comment: String::new(),
            save_path: String::new(),
            error: None,
            result: None,
            busy: false,
            add_after_create: false,
            dir_dialog: FileDialog::new(),
            pending_create: None,
            pending_add: None,
        }
    }
}

impl CreateDialogState {
    /// 打开制作对话框（重置表单，保留在途回执）。
    pub fn open_new(&mut self) {
        self.open = true;
        self.error = None;
        self.result = None;
    }

    /// 是否有命令在途。
    fn has_pending(&self) -> bool {
        self.pending_create.is_some() || self.pending_add.is_some()
    }
}

/// 分片长度下拉项的显示文本。
fn piece_length_text(piece_length: u32) -> String {
    if piece_length >= 1024 * 1024 {
        format!("{} MiB", piece_length / (1024 * 1024))
    } else {
        format!("{} KiB", piece_length / 1024)
    }
}

/// 种子版本的显示文本。
fn version_text(version: TorrentVersion) -> &'static str {
    match version {
        TorrentVersion::V1 => t_static(strings::CREATE_VERSION_V1),
        TorrentVersion::Hybrid => t_static(strings::CREATE_VERSION_HYBRID),
        TorrentVersion::V2 => t_static(strings::CREATE_VERSION_V2),
    }
}

/// 拆分每行一个的 URL 列表（去空白、去空项）。
fn split_urls(text: &str) -> Vec<String> {
    text.lines()
        .map(|line| line.trim().to_owned())
        .filter(|line| !line.is_empty())
        .collect()
}

/// 递归收集目录下的文件（相对路径 + 长度），按路径排序保证制作顺序稳定。
fn collect_files(root: &Path) -> Result<Vec<(PathBuf, u64)>, String> {
    let mut files: Vec<(PathBuf, u64)> = Vec::new();
    let mut stack: Vec<PathBuf> = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = std::fs::read_dir(&dir).map_err(|err| err.to_string())?;
        for entry in entries {
            let entry = entry.map_err(|err| err.to_string())?;
            let path = entry.path();
            let metadata = entry.metadata().map_err(|err| err.to_string())?;
            if metadata.is_dir() {
                stack.push(path);
            } else if metadata.is_file() {
                let relative = path
                    .strip_prefix(root)
                    .map_err(|err| err.to_string())?
                    .to_path_buf();
                files.push((relative, metadata.len()));
            }
        }
    }
    files.sort();
    Ok(files)
}

/// 内容目录的默认 .torrent 保存路径（与内容目录同级）。
fn default_save_path(root: &Path) -> PathBuf {
    let mut path = root.to_path_buf();
    path.set_extension("torrent");
    path
}

/// 渲染种子制作对话框。
pub fn show_create_dialog(
    ctx: &egui::Context,
    state: &mut CreateDialogState,
    client: &SessionClient,
    download_dir: &Path,
    notices: &mut Vec<UiNotice>,
) {
    poll_pending(state, client, notices);
    // 目录选择窗口优先驱动：其 Esc 快捷键会消费 Esc 事件。
    state.dir_dialog.update(ctx);
    if let Some(dir) = state.dir_dialog.take_picked() {
        select_root(state, &dir);
    }
    if !state.open {
        return;
    }
    let mut save = false;
    let mut save_and_add = false;
    let mut close = false;
    let busy = state.busy;
    let root = state.root.clone();
    let files = state.files.clone();
    let total_length = state.total_length;
    let result = state.result.clone();
    egui::Window::new(t(strings::CREATE_DIALOG_TITLE))
        .id(egui::Id::unique("rust_torrent_create_dialog"))
        .collapsible(false)
        .resizable(true)
        .default_width(560.0)
        .default_height(520.0)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(t(strings::CREATE_ROOT_LABEL));
                let text = root
                    .as_ref()
                    .map(|path| path.display().to_string())
                    .unwrap_or_default();
                ui.label(text);
                if ui.button(t(strings::CREATE_CHOOSE_DIR)).clicked() {
                    state.dir_dialog.pick_directory();
                }
            });
            ui.horizontal(|ui| {
                ui.label(t(strings::CREATE_FILE_COUNT));
                ui.label(files.len().to_string());
                ui.label(t(strings::CREATE_TOTAL_SIZE));
                ui.label(format::format_size(total_length));
            });
            if files.is_empty() {
                ui.label(t(strings::CREATE_NO_FILES));
            } else {
                egui::ScrollArea::vertical()
                    .max_height(120.0)
                    .show(ui, |ui| {
                        for (path, length) in files.iter().take(FILE_PREVIEW_LIMIT) {
                            ui.horizontal(|ui| {
                                ui.label(path.display().to_string());
                                ui.label(format::format_size(*length));
                            });
                        }
                    });
            }
            ui.horizontal(|ui| {
                ui.label(t(strings::CREATE_VERSION));
                for version in [
                    TorrentVersion::V1,
                    TorrentVersion::Hybrid,
                    TorrentVersion::V2,
                ] {
                    ui.selectable_value(&mut state.version, version, version_text(version));
                }
            });
            ui.horizontal(|ui| {
                ui.label(t(strings::CREATE_PIECE_LENGTH));
                let selected = state.piece_length;
                egui::ComboBox::from_id_salt("create_piece_length")
                    .selected_text(piece_length_text(selected))
                    .show_ui(ui, |ui| {
                        for piece_length in PIECE_LENGTHS {
                            ui.selectable_value(
                                &mut state.piece_length,
                                piece_length,
                                piece_length_text(piece_length),
                            );
                        }
                    });
            });
            ui.horizontal(|ui| {
                ui.label(t(strings::CREATE_PRIVATE));
                ui.checkbox(&mut state.private, "");
            });
            ui.label(t(strings::CREATE_TRACKERS));
            ui.text_edit_multiline(&mut state.trackers);
            ui.label(t(strings::CREATE_WEB_SEEDS));
            ui.text_edit_multiline(&mut state.web_seeds);
            ui.label(t(strings::CREATE_COMMENT));
            ui.text_edit_singleline(&mut state.comment);
            ui.label(t(strings::CREATE_SAVE));
            ui.text_edit_singleline(&mut state.save_path);
            show_progress(ui, busy, result.is_some());
            if let Some(error) = state.error.as_deref() {
                ui.label(egui::RichText::new(error).color(theme::current(ui).error));
            }
            if let Some(created) = result.as_ref() {
                ui.label(strings::create_file_summary(
                    files.len(),
                    &format::format_size(total_length),
                ));
                if let Some(hash) = created.info_hash_v1.as_deref() {
                    ui.horizontal(|ui| {
                        ui.label(t(strings::CREATE_INFO_HASH_V1));
                        ui.label(hash);
                    });
                }
                if let Some(hash) = created.info_hash_v2.as_deref() {
                    ui.horizontal(|ui| {
                        ui.label(t(strings::CREATE_INFO_HASH_V2));
                        ui.label(hash);
                    });
                }
            }
            ui.horizontal(|ui| {
                let ready = state.root.is_some() && !state.files.is_empty() && !busy;
                if ui
                    .add_enabled(ready, egui::Button::new(t(strings::CREATE_SAVE)))
                    .clicked()
                {
                    save = true;
                }
                if ui
                    .add_enabled(ready, egui::Button::new(t(strings::CREATE_SAVE_AND_ADD)))
                    .clicked()
                {
                    save_and_add = true;
                }
                if ui.button(t(strings::DIALOG_CLOSE)).clicked() {
                    close = true;
                }
            });
        });
    if close {
        state.open = false;
    }
    if save || save_and_add {
        request_create(state, client, download_dir, save_and_add);
    }
}

/// 选择内容目录并扫描其中的文件。
fn select_root(state: &mut CreateDialogState, root: &Path) {
    state.root = Some(root.to_path_buf());
    state.error = None;
    state.result = None;
    match collect_files(root) {
        Ok(files) => {
            state.total_length = files.iter().map(|(_, length)| *length).sum();
            state.files = files;
            state.save_path = default_save_path(root).display().to_string();
        }
        Err(err) => {
            state.files.clear();
            state.total_length = 0;
            state.error = Some(err);
        }
    }
}

/// 渲染制作进度条。
///
/// 会话命令未回传字节级进度（进度回调在命令层被丢弃），因此制作期间显示
/// 不确定进度（来回扫动的色块），完成后显示满格；不伪造具体百分比。
fn show_progress(ui: &mut egui::Ui, busy: bool, done: bool) {
    let palette = theme::current(ui);
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), PROGRESS_HEIGHT),
        egui::Sense::hover(),
    );
    let painter = ui.painter();
    painter.rect_filled(rect, 3.0, palette.base_bg);
    if done {
        painter.rect_filled(rect, 3.0, palette.accent);
        return;
    }
    if !busy {
        return;
    }
    let phase = (ui.ctx().time() as f32 * 0.6).fract();
    let width = (rect.width() * 0.3).max(4.0);
    let start = (rect.width() + width) * phase - width;
    let left = (rect.left() + start).clamp(rect.left(), rect.right() - width);
    let bar = egui::Rect::from_min_max(
        egui::pos2(left, rect.top()),
        egui::pos2(left + width, rect.bottom()),
    );
    painter.rect_filled(bar, 3.0, palette.accent);
}

/// 由对话框状态构造制作选项。
fn build_options(state: &CreateDialogState) -> CreateOptions {
    let comment = state.comment.trim();
    CreateOptions {
        piece_length: state.piece_length,
        private: state.private,
        trackers: split_urls(&state.trackers),
        web_seeds: split_urls(&state.web_seeds),
        comment: if comment.is_empty() {
            None
        } else {
            Some(comment.to_owned())
        },
        created_by: format!("rust_torrent {}", env!("CARGO_PKG_VERSION")),
        source: None,
        version: state.version,
    }
}

/// 下发制作命令（可选在完成后加入会话）。
fn request_create(
    state: &mut CreateDialogState,
    client: &SessionClient,
    download_dir: &Path,
    also_add: bool,
) {
    let Some(root) = state.root.clone() else {
        state.error = Some(t(strings::CREATE_SELECT_DIR));
        return;
    };
    if state.files.is_empty() {
        state.error = Some(t(strings::CREATE_NO_FILES));
        return;
    }
    if !PIECE_LENGTHS.contains(&state.piece_length) {
        state.error = Some(t(strings::CREATE_PIECE_LENGTH_INVALID));
        return;
    }
    state.error = None;
    state.result = None;
    state.add_after_create = also_add;
    let options = build_options(state);
    match client.create_torrent(root, state.files.clone(), options) {
        Ok(receiver) => {
            state.pending_create = Some(receiver);
            state.busy = true;
        }
        Err(err) => {
            state.busy = false;
            state.error = Some(err.to_string());
        }
    }
    let _ = download_dir;
}

/// 轮询在途回执。
fn poll_pending(
    state: &mut CreateDialogState,
    client: &SessionClient,
    notices: &mut Vec<UiNotice>,
) {

    if let Some(mut receiver) = state.pending_create.take() {
        match receiver.try_recv() {
            Err(TryRecvError::Empty) => state.pending_create = Some(receiver),
            Ok(Ok(created)) => {
                let path = state.save_path.trim().to_owned();
                let bytes = created.bytes.clone();
                state.result = Some(created);
                if !path.is_empty() {
                    match std::fs::write(&path, &bytes) {
                        Ok(()) => notices.push(UiNotice {
                            text: strings::create_saved(&path),
                            is_error: false,
                        }),
                        Err(err) => state.error = Some(err.to_string()),
                    }
                }
                if state.add_after_create {
                    let options = AddTorrentOptions::new(state.root.clone().unwrap_or_default());
                    match client.add_torrent_bytes(bytes, options) {
                        Ok(receiver) => state.pending_add = Some(receiver),
                        Err(err) => state.error = Some(err.to_string()),
                    }
                }
            }
            Ok(Err(err)) => {
                state.error = Some(err.to_string());
                notices.push(UiNotice {
                    text: err.to_string(),
                    is_error: true,
                });
            }
            Err(TryRecvError::Closed) => state.error = Some(t(strings::CREATE_BUSY)),
        }
    }
    if let Some(mut receiver) = state.pending_add.take() {
        match receiver.try_recv() {
            Err(TryRecvError::Empty) => state.pending_add = Some(receiver),
            Ok(Ok(_id)) => {
                notices.push(UiNotice {
                    text: t(strings::CREATE_SAVED),
                    is_error: false,
                });
            }
            Ok(Err(err)) => {
                state.error = Some(err.to_string());
                notices.push(UiNotice {
                    text: err.to_string(),
                    is_error: true,
                });
            }
            Err(TryRecvError::Closed) => state.error = Some(t(strings::CREATE_BUSY)),
        }
    }
    state.busy = state.has_pending();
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
    fn url_lists_are_split_by_line() {
        assert_eq!(
            split_urls("udp://tracker.example:6969/announce\n  \nhttp://a/b "),
            vec![
                "udp://tracker.example:6969/announce".to_owned(),
                "http://a/b".to_owned()
            ]
        );
        assert!(split_urls("   ").is_empty());
    }

    #[test]
    fn default_save_path_uses_torrent_extension() {
        let path = default_save_path(Path::new("/data/mydata"));
        assert_eq!(path, PathBuf::from("/data/mydata.torrent"));
    }

    #[test]
    fn collect_files_returns_relative_paths_and_lengths() {
        let root = std::env::temp_dir().join("rust_torrent_create_files_test");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("sub")).expect("create temp dir");
        std::fs::write(root.join("a.bin"), b"1234").expect("write file");
        std::fs::write(root.join("sub").join("b.bin"), b"123456").expect("write file");
        let files = collect_files(&root).expect("collect files");
        assert_eq!(
            files,
            vec![
                (PathBuf::from("a.bin"), 4),
                (PathBuf::from("sub").join("b.bin"), 6)
            ]
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn create_options_follow_editor_state() {
        let mut state = CreateDialogState::default();
        state.trackers = "udp://a\nudp://b".to_owned();
        state.web_seeds = "https://c".to_owned();
        state.comment = " 备注 ".to_owned();
        state.private = true;
        let options = build_options(&state);
        assert_eq!(options.trackers.len(), 2);
        assert_eq!(options.web_seeds, vec!["https://c".to_owned()]);
        assert_eq!(options.comment.as_deref(), Some("备注"));
        assert!(options.private);
    }

    #[test]
    fn create_dialog_renders_without_panic() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let client = SessionClient::spawn(Session::new(SessionConfig::default()));
        let ctx = egui::Context::default();
        let mut state = CreateDialogState::default();
        state.open_new();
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
                show_create_dialog(
                    ui.ctx(),
                    &mut state,
                    &client,
                    Path::new("C:/downloads"),
                    &mut notices,
                )
            },
        );
        output.drop_without_applying_deltas();
    }
}

