//! 任务详情面板：常规信息、Peers、Trackers、文件优先级与分片进度网格。
//!
//! 纯渲染函数接收借用数据并返回可选动作，由 app 在渲染后统一处理，避免与
//! `TorrentApp` 自身字段产生借用冲突。

use eframe::egui;

use crate::session::{FilePriority, TorrentDetails, TorrentId, TorrentStatus};

use super::format;
use super::state::DetailTab;
use super::strings;

/// 分片网格最多绘制的色块数量。
const PIECE_MAP_MAX_CELLS: usize = 2048;
/// 分片色块边长与间隙（像素）。
const PIECE_CELL_SIZE: f32 = 8.0;
const PIECE_CELL_GAP: f32 = 2.0;
/// 分片网格最大列数（避免超宽面板上色块过小/过密）。
const PIECE_MAX_COLUMNS: usize = 64;
/// 分片未拥有与已拥有的基色（比例值在两者之间线性混合）。
const PIECE_EMPTY_COLOR: egui::Color32 = egui::Color32::from_rgb(58, 62, 70);
const PIECE_FULL_COLOR: egui::Color32 = egui::Color32::from_rgb(56, 132, 244);

/// 文件优先级下拉框选项（按展示顺序）。
const PRIORITY_OPTIONS: [FilePriority; 4] = [
    FilePriority::Skip,
    FilePriority::Low,
    FilePriority::Normal,
    FilePriority::High,
];

/// 虚拟化列表固定行高与表头高度（像素）。
const LIST_ROW_HEIGHT: f32 = 24.0;
const LIST_HEADER_HEIGHT: f32 = 20.0;
/// 虚拟化列表列间距（像素）。
const LIST_COLUMN_GAP: f32 = 12.0;
/// 虚拟化列表右侧滚动条预留宽度（像素）。
const LIST_SCROLLBAR_RESERVE: f32 = 16.0;

/// 详情面板产生的用户动作，由调用方在渲染后处理。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DetailsAction {
    SetFilePriorities {
        id: TorrentId,
        priorities: Vec<FilePriority>,
    },
}

/// 将已拥有分片布尔序列压缩为至多 `max_cells` 个 0.0..=1.0 比例值。
///
/// 空输入或 `max_cells == 0` 返回空；分片数不超过 `max_cells` 时逐片返回
/// `1.0`/`0.0`；超过时将连续分片尽量均匀地分为 `max_cells` 组，每组返回
/// 已拥有比例。
pub fn piece_cells(owned: &[bool], max_cells: usize) -> Vec<f32> {
    if owned.is_empty() || max_cells == 0 {
        return Vec::new();
    }
    if owned.len() <= max_cells {
        return owned
            .iter()
            .map(|&is_owned| if is_owned { 1.0 } else { 0.0 })
            .collect();
    }
    let total = owned.len();
    (0..max_cells)
        .map(|cell| {
            let start = (cell as u128 * total as u128 / max_cells as u128) as usize;
            let end = ((cell + 1) as u128 * total as u128 / max_cells as u128) as usize;
            let Some(group) = owned.get(start..end) else {
                return 0.0;
            };
            if group.is_empty() {
                return 0.0;
            }
            let have = group.iter().filter(|&&is_owned| is_owned).count();
            have as f32 / group.len() as f32
        })
        .collect()
}

/// 根据某文件优先级变化构造动作：以 `details.files` 当前优先级为基线，仅替换指定位置。
fn build_priority_action(
    details: &TorrentDetails,
    position: usize,
    priority: FilePriority,
) -> DetailsAction {
    let mut priorities: Vec<FilePriority> =
        details.files.iter().map(|file| file.priority).collect();
    if let Some(slot) = priorities.get_mut(position) {
        *slot = priority;
    }
    DetailsAction::SetFilePriorities {
        id: details.id,
        priorities,
    }
}

/// 渲染整个详情面板，返回本帧用户产生的动作（若有）。
pub fn show_details_panel(
    ui: &mut egui::Ui,
    details: Option<&TorrentDetails>,
    status: Option<&TorrentStatus>,
    tab: &mut DetailTab,
) -> Option<DetailsAction> {
    ui.horizontal_wrapped(|ui| {
        for candidate in DetailTab::ALL {
            ui.selectable_value(tab, candidate, candidate.label());
        }
    });
    ui.separator();
    match *tab {
        DetailTab::General => {
            show_scrolled(ui, "details_scroll_general", |ui| {
                show_general_tab(ui, details, status);
            });
            None
        }
        DetailTab::Peers => {
            show_peers_tab(ui, details);
            None
        }
        DetailTab::Trackers => {
            show_trackers_tab(ui, details);
            None
        }
        DetailTab::Files => show_files_tab(ui, details),
        DetailTab::Pieces => {
            show_pieces_tab(ui, details, status);
            None
        }
    }
}

fn show_scrolled(ui: &mut egui::Ui, id_salt: &'static str, content: impl FnOnce(&mut egui::Ui)) {
    egui::ScrollArea::vertical()
        .id_salt(id_salt)
        .auto_shrink([false, false])
        .show(ui, |ui| content(ui));
}

fn non_empty(value: &str) -> Option<&str> {
    if value.is_empty() { None } else { Some(value) }
}

fn or_empty(value: Option<String>) -> String {
    value.unwrap_or_else(|| strings::EMPTY_VALUE.to_owned())
}

fn label_row(ui: &mut egui::Ui, label: &str, value: &str) {
    ui.label(label);
    ui.label(value);
    ui.end_row();
}

fn yes_no(value: bool) -> &'static str {
    if value { strings::YES } else { strings::NO }
}

fn show_general_tab(
    ui: &mut egui::Ui,
    details: Option<&TorrentDetails>,
    status: Option<&TorrentStatus>,
) {
    let name = status
        .map(|status| status.name.as_str())
        .and_then(non_empty)
        .or_else(|| {
            details
                .map(|details| details.name.as_str())
                .and_then(non_empty)
        })
        .unwrap_or(strings::EMPTY_VALUE)
        .to_owned();
    let info_hash = details
        .and_then(|details| details.info_hash.as_deref())
        .and_then(non_empty)
        .unwrap_or(strings::EMPTY_VALUE)
        .to_owned();
    let state = status
        .map(|status| format::state_label(status.state).to_owned())
        .unwrap_or_else(|| strings::EMPTY_VALUE.to_owned());
    let save_path = details
        .map(|details| details.save_path.as_path())
        .filter(|path| !path.as_os_str().is_empty())
        .or_else(|| {
            status
                .map(|status| status.save_path.as_path())
                .filter(|path| !path.as_os_str().is_empty())
        })
        .map(|path| path.display().to_string())
        .unwrap_or_else(|| strings::EMPTY_VALUE.to_owned());
    // 优先使用 status.total_length；无 status 时回退到 details 文件总长度，缺失显示占位符。
    let total_size = if status.is_some() {
        or_empty(status.map(|status| format::format_size(status.total_length)))
    } else {
        or_empty(details.map(|details| {
            let bytes = details
                .files
                .iter()
                .fold(0u64, |total, file| total.saturating_add(file.length));
            format::format_size(bytes)
        }))
    };
    let downloaded = or_empty(status.map(|status| format::format_size(status.downloaded)));
    let uploaded = or_empty(status.map(|status| format::format_size(status.uploaded)));
    let selected_size = or_empty(status.map(|status| format::format_size(status.selected_length)));
    let selected_downloaded =
        or_empty(status.map(|status| format::format_size(status.selected_downloaded)));
    let download_rate = or_empty(status.map(|status| format::format_rate(status.download_rate)));
    let upload_rate = or_empty(status.map(|status| format::format_rate(status.upload_rate)));
    let ratio =
        or_empty(status.map(|status| format::format_ratio(status.uploaded, status.downloaded)));
    let pieces = or_empty(
        status
            .map(|status| {
                strings::piece_ratio(
                    status.completed_pieces as usize,
                    status.total_pieces as usize,
                )
            })
            .or_else(|| {
                details
                    .filter(|details| !details.pieces_owned.is_empty())
                    .map(|details| {
                        let completed = details
                            .pieces_owned
                            .iter()
                            .filter(|&&is_owned| is_owned)
                            .count();
                        strings::piece_ratio(completed, details.pieces_owned.len())
                    })
            }),
    );
    let seeds_peers =
        or_empty(status.map(|status| {
            strings::seed_peer_ratio(status.connected_seeds, status.connected_peers)
        }));
    let error = status
        .and_then(|status| status.error.as_deref())
        .and_then(non_empty);

    egui::Grid::new("details_general_grid")
        .num_columns(2)
        .spacing([16.0, 4.0])
        .show(ui, |ui| {
            label_row(ui, strings::DETAILS_LABEL_NAME, &name);
            label_row(ui, strings::DETAILS_LABEL_INFO_HASH, &info_hash);
            label_row(ui, strings::DETAILS_LABEL_STATE, &state);
            label_row(ui, strings::DETAILS_LABEL_SAVE_PATH, &save_path);
            label_row(ui, strings::DETAILS_LABEL_TOTAL_SIZE, &total_size);
            label_row(ui, strings::DETAILS_LABEL_DOWNLOADED, &downloaded);
            label_row(ui, strings::DETAILS_LABEL_UPLOADED, &uploaded);
            label_row(ui, strings::DETAILS_LABEL_SELECTED_SIZE, &selected_size);
            label_row(
                ui,
                strings::DETAILS_LABEL_SELECTED_DOWNLOADED,
                &selected_downloaded,
            );
            label_row(ui, strings::DETAILS_LABEL_DOWNLOAD_RATE, &download_rate);
            label_row(ui, strings::DETAILS_LABEL_UPLOAD_RATE, &upload_rate);
            label_row(ui, strings::DETAILS_LABEL_RATIO, &ratio);
            label_row(ui, strings::DETAILS_LABEL_PIECES, &pieces);
            label_row(ui, strings::DETAILS_LABEL_SEEDS_PEERS, &seeds_peers);
            if let Some(error) = error {
                ui.label(strings::DETAILS_LABEL_ERROR);
                let error_color = ui.visuals().error_fg_color;
                ui.colored_label(error_color, error);
                ui.end_row();
            }
        });
}

fn header_cell(ui: &mut egui::Ui, width: f32, text: &str) {
    ui.allocate_ui_with_layout(
        egui::vec2(width, LIST_HEADER_HEIGHT),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.set_width(width);
            ui.add(egui::Label::new(egui::RichText::new(text).strong()).truncate());
        },
    );
}

fn header_row(ui: &mut egui::Ui, widths: &[f32], headers: &[&str]) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = LIST_COLUMN_GAP;
        for (width, header) in widths.iter().zip(headers.iter()) {
            header_cell(ui, *width, header);
        }
    });
}

fn text_cell(ui: &mut egui::Ui, width: f32, text: &str) {
    ui.allocate_ui_with_layout(
        egui::vec2(width, LIST_ROW_HEIGHT),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.set_width(width);
            ui.add(egui::Label::new(text).truncate());
        },
    );
}

/// 列表可用内容宽度（预留右侧滚动条，保证列总宽不越界）。
fn list_content_width(ui: &egui::Ui) -> f32 {
    (ui.available_width() - LIST_SCROLLBAR_RESERVE).max(200.0)
}

fn show_peers_tab(ui: &mut egui::Ui, details: Option<&TorrentDetails>) {
    let Some(peers) = details
        .map(|details| details.peers.as_slice())
        .filter(|peers| !peers.is_empty())
    else {
        ui.label(strings::NO_PEERS);
        return;
    };
    let widths = [200.0_f32, 160.0, 64.0, 100.0, 108.0];
    header_row(
        ui,
        &widths,
        &[
            strings::PEERS_COL_ADDR,
            strings::PEERS_COL_PROGRESS,
            strings::PEERS_COL_SEED,
            strings::PEERS_COL_CHOKED_BY_PEER,
            strings::PEERS_COL_CHOKING_PEER,
        ],
    );
    egui::ScrollArea::vertical()
        .id_salt("details_peers_scroll")
        .auto_shrink([false, false])
        .show_rows(ui, LIST_ROW_HEIGHT, peers.len(), |ui, row_range| {
            for position in row_range {
                let Some(peer) = peers.get(position) else {
                    continue;
                };
                let addr = peer.addr.to_string();
                let progress = strings::peer_progress(peer.pieces_have, peer.total_pieces);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = LIST_COLUMN_GAP;
                    text_cell(ui, widths[0], &addr);
                    text_cell(ui, widths[1], &progress);
                    text_cell(ui, widths[2], yes_no(peer.is_seed));
                    text_cell(ui, widths[3], yes_no(peer.is_choked));
                    text_cell(ui, widths[4], yes_no(peer.am_choking));
                });
            }
        });
}

fn show_trackers_tab(ui: &mut egui::Ui, details: Option<&TorrentDetails>) {
    let Some(trackers) = details
        .map(|details| details.trackers.as_slice())
        .filter(|trackers| !trackers.is_empty())
    else {
        ui.label(strings::NO_TRACKERS);
        return;
    };
    let content_width = list_content_width(ui);
    let message_width = 220.0_f32;
    let url_width = (content_width - message_width - LIST_COLUMN_GAP).max(120.0);
    let widths = [url_width, message_width];
    header_row(
        ui,
        &widths,
        &[strings::TRACKER_COL_URL, strings::TRACKER_COL_MESSAGE],
    );
    egui::ScrollArea::vertical()
        .id_salt("details_trackers_scroll")
        .auto_shrink([false, false])
        .show_rows(ui, LIST_ROW_HEIGHT, trackers.len(), |ui, row_range| {
            for position in row_range {
                let Some(tracker) = trackers.get(position) else {
                    continue;
                };
                let message = if tracker.message.is_empty() {
                    strings::EMPTY_VALUE
                } else {
                    tracker.message.as_str()
                };
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = LIST_COLUMN_GAP;
                    text_cell(ui, widths[0], tracker.url.as_str());
                    text_cell(ui, widths[1], message);
                });
            }
        });
}

fn show_files_tab(ui: &mut egui::Ui, details: Option<&TorrentDetails>) -> Option<DetailsAction> {
    let Some(details) = details else {
        ui.label(strings::NO_FILES);
        return None;
    };
    if details.files.is_empty() {
        ui.label(strings::NO_FILES);
        return None;
    }
    let content_width = list_content_width(ui);
    let size_width = 88.0_f32;
    let downloaded_width = 152.0_f32;
    let priority_width = 104.0_f32;
    let path_width =
        (content_width - size_width - downloaded_width - priority_width - LIST_COLUMN_GAP * 3.0)
            .max(80.0);
    let widths = [path_width, size_width, downloaded_width, priority_width];
    header_row(
        ui,
        &widths,
        &[
            strings::FILES_COL_PATH,
            strings::FILES_COL_SIZE,
            strings::FILES_COL_DOWNLOADED,
            strings::FILES_COL_PRIORITY,
        ],
    );
    let mut changed: Option<(usize, FilePriority)> = None;
    egui::ScrollArea::vertical()
        .id_salt("details_files_scroll")
        .auto_shrink([false, false])
        .show_rows(ui, LIST_ROW_HEIGHT, details.files.len(), |ui, row_range| {
            for position in row_range {
                let Some(file) = details.files.get(position) else {
                    continue;
                };
                let size = format::format_size(file.length);
                let downloaded = format::format_size(file.downloaded);
                let progress = strings::file_progress(&downloaded, file.downloaded, file.length);
                let mut selected = file.priority;
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = LIST_COLUMN_GAP;
                    text_cell(ui, widths[0], file.path.as_str());
                    text_cell(ui, widths[1], &size);
                    text_cell(ui, widths[2], &progress);
                    ui.allocate_ui_with_layout(
                        egui::vec2(priority_width, LIST_ROW_HEIGHT),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.set_width(priority_width);
                            egui::ComboBox::from_id_salt(("details_file_priority", position))
                                .width(priority_width - 16.0)
                                .selected_text(format::file_priority_label(selected))
                                .show_ui(ui, |ui| {
                                    for priority in PRIORITY_OPTIONS {
                                        ui.selectable_value(
                                            &mut selected,
                                            priority,
                                            format::file_priority_label(priority),
                                        );
                                    }
                                });
                        },
                    );
                });
                if selected != file.priority && changed.is_none() {
                    changed = Some((position, selected));
                }
            }
        });
    let (position, priority) = changed?;
    Some(build_priority_action(details, position, priority))
}

fn piece_cell_color(ratio: f32) -> egui::Color32 {
    let t = ratio.clamp(0.0, 1.0);
    let mix = |from: u8, to: u8| -> u8 {
        let value = f32::from(from) + (f32::from(to) - f32::from(from)) * t;
        value.round().clamp(0.0, 255.0) as u8
    };
    egui::Color32::from_rgb(
        mix(PIECE_EMPTY_COLOR.r(), PIECE_FULL_COLOR.r()),
        mix(PIECE_EMPTY_COLOR.g(), PIECE_FULL_COLOR.g()),
        mix(PIECE_EMPTY_COLOR.b(), PIECE_FULL_COLOR.b()),
    )
}

fn show_pieces_tab(
    ui: &mut egui::Ui,
    details: Option<&TorrentDetails>,
    status: Option<&TorrentStatus>,
) {
    let pieces = details
        .map(|details| details.pieces_owned.as_slice())
        .unwrap_or(&[]);
    if pieces.is_empty() {
        if let Some(status) = status {
            ui.label(strings::pieces_summary(
                status.completed_pieces as usize,
                status.total_pieces as usize,
            ));
        }
        ui.label(strings::NO_PIECE_MAP);
        return;
    }
    let completed = pieces.iter().filter(|&&is_owned| is_owned).count();
    ui.label(strings::pieces_summary(completed, pieces.len()));
    ui.add_space(4.0);

    let cells = piece_cells(pieces, PIECE_MAP_MAX_CELLS);
    let stride = PIECE_CELL_SIZE + PIECE_CELL_GAP;
    // 预留垂直滚动条宽度，避免最右列色块被滚动条遮挡。
    let available = (ui.available_width() - 12.0).max(PIECE_CELL_SIZE);
    let columns =
        (((available + PIECE_CELL_GAP) / stride).floor().max(1.0) as usize).min(PIECE_MAX_COLUMNS);
    egui::ScrollArea::vertical()
        .id_salt("details_pieces_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let rows = cells.len().div_ceil(columns);
            let grid_width = columns as f32 * stride - PIECE_CELL_GAP;
            let grid_height = rows as f32 * stride - PIECE_CELL_GAP;
            let (rect, _response) = ui.allocate_exact_size(
                egui::vec2(
                    grid_width.max(PIECE_CELL_SIZE),
                    grid_height.max(PIECE_CELL_SIZE),
                ),
                egui::Sense::hover(),
            );
            let painter = ui.painter_at(rect);
            for (index, &ratio) in cells.iter().enumerate() {
                let column = index % columns;
                let row = index / columns;
                let min = egui::pos2(
                    rect.left() + column as f32 * stride,
                    rect.top() + row as f32 * stride,
                );
                let cell_rect =
                    egui::Rect::from_min_size(min, egui::vec2(PIECE_CELL_SIZE, PIECE_CELL_SIZE));
                painter.rect_filled(cell_rect, 1.0, piece_cell_color(ratio));
            }
        });
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::session::{FileDetails, PeerDetails, TrackerDetails};

    fn sample_details(id: TorrentId) -> TorrentDetails {
        TorrentDetails {
            id,
            name: "sample".to_owned(),
            info_hash: Some("abcdef0123456789".to_owned()),
            save_path: PathBuf::from(r"C:\downloads"),
            files: vec![
                FileDetails {
                    index: 0,
                    path: "movie/file1.bin".to_owned(),
                    length: 1024,
                    downloaded: 512,
                    priority: FilePriority::Normal,
                },
                FileDetails {
                    index: 1,
                    path: "movie/file2.bin".to_owned(),
                    length: 2048,
                    downloaded: 2048,
                    priority: FilePriority::Low,
                },
            ],
            trackers: vec![TrackerDetails {
                url: "udp://tracker.example:80/announce".to_owned(),
                message: "ok".to_owned(),
            }],
            peers: vec![PeerDetails {
                addr: "127.0.0.1:6881".parse().expect("valid socket addr"),
                pieces_have: 2,
                total_pieces: 4,
                is_seed: false,
                is_choked: false,
                am_choking: true,
                ..Default::default()
            }],
            pieces_owned: vec![true, false, true, true],
        }
    }

    fn sample_status(id: TorrentId) -> TorrentStatus {
        TorrentStatus {
            id,
            state: crate::session::TorrentState::Downloading,
            name: "sample".to_owned(),
            total_length: 3072,
            downloaded: 2560,
            uploaded: 1280,
            total_pieces: 4,
            completed_pieces: 3,
            connected_peers: 2,
            error: Some("simulated error".to_owned()),
            download_rate: 2048,
            upload_rate: 1024,
            connected_seeds: 1,
            selected_length: 3072,
            selected_downloaded: 2560,
            save_path: PathBuf::from(r"C:\downloads"),
            ..Default::default()
        }
    }

    fn collect_shape_text(shape: &egui::Shape, out: &mut Vec<String>) {
        match shape {
            egui::Shape::Text(text) => out.push(text.galley.text().to_owned()),
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    collect_shape_text(shape, out);
                }
            }
            _ => {}
        }
    }

    fn collect_rect_fills(shape: &egui::Shape, out: &mut Vec<egui::Color32>) {
        match shape {
            egui::Shape::Rect(rect) => out.push(rect.fill),
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    collect_rect_fills(shape, out);
                }
            }
            _ => {}
        }
    }

    /// 渲染详情面板并收集 FullOutput 形状中的文本与矩形填充色，供断言使用。
    fn render_panel_with_text(
        ctx: &egui::Context,
        details: Option<&TorrentDetails>,
        status: Option<&TorrentStatus>,
        tab: &mut DetailTab,
    ) -> (Option<DetailsAction>, Vec<String>, Vec<egui::Color32>) {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(900.0, 600.0),
            )),
            ..Default::default()
        };
        let mut action = None;
        let output = ctx.run_ui(input, |ui| {
            action = show_details_panel(ui, details, status, tab);
        });
        let mut texts = Vec::new();
        let mut fills = Vec::new();
        for clipped in &output.shapes {
            collect_shape_text(&clipped.shape, &mut texts);
            collect_rect_fills(&clipped.shape, &mut fills);
        }
        output.drop_without_applying_deltas();
        (action, texts, fills)
    }

    fn render_panel(
        ctx: &egui::Context,
        details: Option<&TorrentDetails>,
        status: Option<&TorrentStatus>,
        tab: &mut DetailTab,
    ) -> Option<DetailsAction> {
        render_panel_with_text(ctx, details, status, tab).0
    }

    fn assert_has(texts: &[String], needle: &str) {
        assert!(
            texts.iter().any(|text| text == needle),
            "missing text {needle:?}; rendered texts: {texts:?}"
        );
    }

    fn assert_lacks(texts: &[String], needle: &str) {
        assert!(
            texts.iter().all(|text| text != needle),
            "unexpected text {needle:?} in rendered texts: {texts:?}"
        );
    }

    #[test]
    fn piece_cells_empty_and_zero_max() {
        assert!(piece_cells(&[], 2048).is_empty());
        assert!(piece_cells(&[], 0).is_empty());
        assert!(piece_cells(&[true, false, true], 0).is_empty());
    }

    #[test]
    fn piece_cells_each_piece_when_fits() {
        assert_eq!(piece_cells(&[false, false], 4), vec![0.0, 0.0]);
        assert_eq!(piece_cells(&[true, true], 4), vec![1.0, 1.0]);
        assert_eq!(
            piece_cells(&[true, false, true, true, false], 5),
            vec![1.0, 0.0, 1.0, 1.0, 0.0]
        );
        // 恰好等于上限时仍逐片返回 0/1。
        assert_eq!(piece_cells(&[true, false, true], 3), vec![1.0, 0.0, 1.0]);
    }

    #[test]
    fn piece_cells_aggregates_into_groups() {
        let owned = [true, true, false, false, true, false, false, false];
        assert_eq!(piece_cells(&owned, 4), vec![1.0, 0.0, 0.5, 0.0]);

        let owned = [true, false, true, true, false, false];
        assert_eq!(piece_cells(&owned, 3), vec![0.5, 1.0, 0.0]);

        // 10 片分成 4 组（2/3/2/3 片），每组比例分别计算。
        let owned = [
            true, true, // 组 0：2/2
            true, true, false, // 组 1：2/3
            true, false, // 组 2：1/2
            false, false, true, // 组 3：1/3
        ];
        let cells = piece_cells(&owned, 4);
        assert_eq!(cells.len(), 4);
        assert!((cells[0] - 1.0).abs() < 1e-6, "cell0={}", cells[0]);
        assert!((cells[1] - 2.0 / 3.0).abs() < 1e-6, "cell1={}", cells[1]);
        assert!((cells[2] - 0.5).abs() < 1e-6, "cell2={}", cells[2]);
        assert!((cells[3] - 1.0 / 3.0).abs() < 1e-6, "cell3={}", cells[3]);
    }

    #[test]
    fn piece_cells_caps_large_input() {
        let all_owned = vec![true; 5000];
        let cells = piece_cells(&all_owned, 2048);
        assert_eq!(cells.len(), 2048);
        assert!(cells.iter().all(|&ratio| (ratio - 1.0).abs() < 1e-6));

        let all_missing = vec![false; 5000];
        let cells = piece_cells(&all_missing, 2048);
        assert_eq!(cells.len(), 2048);
        assert!(cells.iter().all(|&ratio| ratio == 0.0));

        let mixed: Vec<bool> = (0..10_000).map(|index| index % 3 == 0).collect();
        let cells = piece_cells(&mixed, 2048);
        assert_eq!(cells.len(), 2048);
        assert!(cells.iter().all(|&ratio| (0.0..=1.0).contains(&ratio)));
        assert!(cells.iter().any(|&ratio| ratio > 0.0 && ratio < 1.0));
    }

    #[test]
    fn priority_action_replaces_only_selected_slot() {
        let details = sample_details(TorrentId(7));
        let Some(DetailsAction::SetFilePriorities { id, priorities }) =
            Some(build_priority_action(&details, 1, FilePriority::High))
        else {
            panic!("expected SetFilePriorities action");
        };
        assert_eq!(id, TorrentId(7));
        assert_eq!(priorities, vec![FilePriority::Normal, FilePriority::High]);

        let DetailsAction::SetFilePriorities { priorities, .. } =
            build_priority_action(&details, 0, FilePriority::Skip);
        assert_eq!(priorities, vec![FilePriority::Skip, FilePriority::Low]);

        // 越界位置不 panic 且保持当前优先级。
        let DetailsAction::SetFilePriorities { priorities, .. } =
            build_priority_action(&details, 99, FilePriority::High);
        assert_eq!(priorities, vec![FilePriority::Normal, FilePriority::Low]);
    }

    #[test]
    fn headless_render_details_tabs() {
        let ctx = egui::Context::default();
        let details = sample_details(TorrentId(1));
        let status = sample_status(TorrentId(1));
        for tab in DetailTab::ALL {
            let mut current = tab;
            for _ in 0..2 {
                assert!(render_panel(&ctx, Some(&details), Some(&status), &mut current).is_none());
            }
            assert_eq!(current, tab);
        }

        // 无 details / 无 status 的所有页签。
        for tab in DetailTab::ALL {
            let mut current = tab;
            render_panel(&ctx, None, None, &mut current);
            let mut current = tab;
            render_panel(&ctx, None, Some(&status), &mut current);
            let mut current = tab;
            render_panel(&ctx, Some(&details), None, &mut current);
        }

        // 磁力任务：尚未获取元数据，文件/节点/Tracker/分片列表均为空。
        let mut magnet = sample_details(TorrentId(2));
        magnet.files.clear();
        magnet.peers.clear();
        magnet.trackers.clear();
        magnet.pieces_owned.clear();
        magnet.info_hash = None;
        let mut magnet_status = sample_status(TorrentId(2));
        magnet_status.total_length = 0;
        magnet_status.total_pieces = 0;
        magnet_status.completed_pieces = 0;
        magnet_status.error = None;
        for tab in DetailTab::ALL {
            let mut current = tab;
            render_panel(&ctx, Some(&magnet), Some(&magnet_status), &mut current);
        }
    }

    #[test]
    fn headless_render_details_tabs_show_expected_text() {
        let ctx = egui::Context::default();
        let details = sample_details(TorrentId(1));
        let status = sample_status(TorrentId(1));

        // 每个页签顶部都显示 5 个页签按钮。
        for tab in DetailTab::ALL {
            let mut current = tab;
            let (action, texts, _) =
                render_panel_with_text(&ctx, Some(&details), Some(&status), &mut current);
            assert!(action.is_none());
            for label in [
                strings::DETAILS_TAB_GENERAL,
                strings::DETAILS_TAB_PEERS,
                strings::DETAILS_TAB_TRACKERS,
                strings::DETAILS_TAB_FILES,
                strings::DETAILS_TAB_PIECES,
            ] {
                assert_has(&texts, label);
            }
        }

        // 常规页签：标签与真实值。
        let mut tab = DetailTab::General;
        let (_, texts, _) = render_panel_with_text(&ctx, Some(&details), Some(&status), &mut tab);
        for expected in [
            strings::DETAILS_LABEL_NAME,
            "sample",
            strings::DETAILS_LABEL_INFO_HASH,
            "abcdef0123456789",
            strings::DETAILS_LABEL_STATE,
            format::state_label(status.state),
            strings::DETAILS_LABEL_SAVE_PATH,
            r"C:\downloads",
            strings::DETAILS_LABEL_TOTAL_SIZE,
            "3.00 KiB",
            strings::DETAILS_LABEL_DOWNLOADED,
            "2.50 KiB",
            strings::DETAILS_LABEL_UPLOADED,
            "1.25 KiB",
            strings::DETAILS_LABEL_SELECTED_SIZE,
            strings::DETAILS_LABEL_SELECTED_DOWNLOADED,
            strings::DETAILS_LABEL_DOWNLOAD_RATE,
            "2.00 KiB/s",
            strings::DETAILS_LABEL_UPLOAD_RATE,
            "1.00 KiB/s",
            strings::DETAILS_LABEL_RATIO,
            "0.50",
            strings::DETAILS_LABEL_PIECES,
            "3/4",
            strings::DETAILS_LABEL_SEEDS_PEERS,
            "1/2",
            strings::DETAILS_LABEL_ERROR,
            "simulated error",
        ] {
            assert_has(&texts, expected);
        }

        // Peers 页签：列头、地址、进度与是否值。
        let mut tab = DetailTab::Peers;
        let (_, texts, _) = render_panel_with_text(&ctx, Some(&details), Some(&status), &mut tab);
        for expected in [
            strings::PEERS_COL_ADDR,
            strings::PEERS_COL_PROGRESS,
            strings::PEERS_COL_SEED,
            strings::PEERS_COL_CHOKED_BY_PEER,
            strings::PEERS_COL_CHOKING_PEER,
            "127.0.0.1:6881",
            "2/4 (50.0%)",
            strings::NO,
            strings::YES,
        ] {
            assert_has(&texts, expected);
        }

        // Trackers 页签：URL 与 message。
        let mut tab = DetailTab::Trackers;
        let (_, texts, _) = render_panel_with_text(&ctx, Some(&details), Some(&status), &mut tab);
        for expected in [
            strings::TRACKER_COL_URL,
            strings::TRACKER_COL_MESSAGE,
            "udp://tracker.example:80/announce",
            "ok",
        ] {
            assert_has(&texts, expected);
        }

        // 文件页签：路径、大小、已下载/百分比与优先级文案。
        let mut tab = DetailTab::Files;
        let (_, texts, _) = render_panel_with_text(&ctx, Some(&details), Some(&status), &mut tab);
        for expected in [
            strings::FILES_COL_PATH,
            strings::FILES_COL_SIZE,
            strings::FILES_COL_DOWNLOADED,
            strings::FILES_COL_PRIORITY,
            "movie/file1.bin",
            "movie/file2.bin",
            "1.00 KiB",
            "2.00 KiB",
            "512 B (50.0%)",
            "2.00 KiB (100.0%)",
            strings::PRIORITY_NORMAL,
            strings::PRIORITY_LOW,
        ] {
            assert_has(&texts, expected);
        }

        // 分片页签：摘要文本 + 已拥有/未拥有色块均已绘制。
        let mut tab = DetailTab::Pieces;
        let (_, texts, fills) =
            render_panel_with_text(&ctx, Some(&details), Some(&status), &mut tab);
        assert_has(&texts, &strings::pieces_summary(3, 4));
        let full_cells = fills
            .iter()
            .filter(|&&fill| fill == PIECE_FULL_COLOR)
            .count();
        let empty_cells = fills
            .iter()
            .filter(|&&fill| fill == PIECE_EMPTY_COLOR)
            .count();
        assert!(full_cells >= 3, "expected >=3 full cells, got {full_cells}");
        assert!(
            empty_cells >= 1,
            "expected >=1 empty cell, got {empty_cells}"
        );
    }

    #[test]
    fn headless_render_details_empty_states_show_messages() {
        let ctx = egui::Context::default();
        for tab in DetailTab::ALL {
            let mut current = tab;
            let (_, texts, _) = render_panel_with_text(&ctx, None, None, &mut current);
            match tab {
                DetailTab::General => {
                    assert_has(&texts, strings::DETAILS_LABEL_NAME);
                    assert_has(&texts, strings::DETAILS_LABEL_TOTAL_SIZE);
                    assert_has(&texts, strings::EMPTY_VALUE);
                }
                DetailTab::Peers => assert_has(&texts, strings::NO_PEERS),
                DetailTab::Trackers => assert_has(&texts, strings::NO_TRACKERS),
                DetailTab::Files => assert_has(&texts, strings::NO_FILES),
                DetailTab::Pieces => assert_has(&texts, strings::NO_PIECE_MAP),
            }
        }

        // 磁力任务：未获取元数据时文件/节点/Tracker/分片均为空提示，分片摘要 0/0。
        let mut magnet = sample_details(TorrentId(2));
        magnet.files.clear();
        magnet.peers.clear();
        magnet.trackers.clear();
        magnet.pieces_owned.clear();
        magnet.info_hash = None;
        let mut magnet_status = sample_status(TorrentId(2));
        magnet_status.total_length = 0;
        magnet_status.total_pieces = 0;
        magnet_status.completed_pieces = 0;
        magnet_status.error = None;
        for (tab, expected) in [
            (DetailTab::Peers, strings::NO_PEERS),
            (DetailTab::Trackers, strings::NO_TRACKERS),
            (DetailTab::Files, strings::NO_FILES),
            (DetailTab::Pieces, strings::NO_PIECE_MAP),
        ] {
            let mut current = tab;
            let (_, texts, _) =
                render_panel_with_text(&ctx, Some(&magnet), Some(&magnet_status), &mut current);
            assert_has(&texts, expected);
        }
        let mut pieces_tab = DetailTab::Pieces;
        let (_, texts, _) =
            render_panel_with_text(&ctx, Some(&magnet), Some(&magnet_status), &mut pieces_tab);
        assert_has(&texts, &strings::pieces_summary(0, 0));
    }

    #[test]
    fn headless_render_virtualized_large_lists() {
        let ctx = egui::Context::default();
        let mut large = sample_details(TorrentId(4));
        large.files = (0..2000)
            .map(|index| FileDetails {
                index,
                path: format!("big/file-{index:04}.bin"),
                length: 1024,
                downloaded: if index % 2 == 0 { 512 } else { 0 },
                priority: PRIORITY_OPTIONS[index % PRIORITY_OPTIONS.len()],
            })
            .collect();
        large.peers = (0..500)
            .map(|index| PeerDetails {
                addr: format!("10.0.{}.{}:6881", index / 256, index % 256)
                    .parse()
                    .expect("valid socket addr"),
                pieces_have: 1,
                total_pieces: 4,
                is_seed: index % 2 == 0,
                is_choked: false,
                am_choking: true,
                ..Default::default()
            })
            .collect();
        large.trackers = (0..300)
            .map(|index| TrackerDetails {
                url: format!("udp://tracker-{index:03}.example:80/announce"),
                message: "ok".to_owned(),
            })
            .collect();
        let status = sample_status(TorrentId(4));

        let started = std::time::Instant::now();
        let mut tab = DetailTab::Files;
        let (action, texts, _) =
            render_panel_with_text(&ctx, Some(&large), Some(&status), &mut tab);
        assert!(action.is_none());
        assert_has(&texts, strings::FILES_COL_PRIORITY);
        assert_has(&texts, "big/file-0000.bin");
        // 虚拟化：仅可见行被实例化，末尾行不在本帧输出中。
        assert_lacks(&texts, "big/file-1999.bin");

        tab = DetailTab::Peers;
        let (_, texts, _) = render_panel_with_text(&ctx, Some(&large), Some(&status), &mut tab);
        assert_has(&texts, strings::PEERS_COL_ADDR);
        assert_has(&texts, "10.0.0.0:6881");
        assert_lacks(&texts, "10.0.1.243:6881");

        tab = DetailTab::Trackers;
        let (_, texts, _) = render_panel_with_text(&ctx, Some(&large), Some(&status), &mut tab);
        assert_has(&texts, strings::TRACKER_COL_URL);
        assert_has(&texts, "udp://tracker-000.example:80/announce");
        assert_lacks(&texts, "udp://tracker-299.example:80/announce");

        assert!(
            started.elapsed() < std::time::Duration::from_secs(5),
            "virtualized list rendering took {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn headless_render_pieces_many_cells() {
        let ctx = egui::Context::default();
        let mut details = sample_details(TorrentId(3));
        details.pieces_owned = (0..5000).map(|index| index % 4 != 0).collect();
        let status = sample_status(TorrentId(3));
        let mut tab = DetailTab::Pieces;
        for _ in 0..2 {
            assert!(render_panel(&ctx, Some(&details), Some(&status), &mut tab).is_none());
        }
        assert_eq!(tab, DetailTab::Pieces);
    }

    #[test]
    fn detail_tab_default_is_general() {
        assert_eq!(DetailTab::default(), DetailTab::General);
        assert_eq!(
            DetailTab::ALL.map(DetailTab::label),
            [
                strings::DETAILS_TAB_GENERAL,
                strings::DETAILS_TAB_PEERS,
                strings::DETAILS_TAB_TRACKERS,
                strings::DETAILS_TAB_FILES,
                strings::DETAILS_TAB_PIECES,
            ]
        );
    }
}
