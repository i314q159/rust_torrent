//! 任务详情面板：常规信息、Peers、Trackers、文件优先级与分片进度网格。
//!
//! 纯渲染函数接收借用数据并返回可选动作，由 app 在渲染后统一处理，避免与
//! `TorrentApp` 自身字段产生借用冲突。

use std::time::{Duration, Instant};

use eframe::egui;

use crate::session::{FilePriority, TorrentDetails, TorrentId, TorrentStatus};

use super::format;
use super::icons::{self, Icon};
use super::state::DetailTab;
use super::strings;
use super::theme::{self, QbtPalette};
use super::i18n::{t, t_static};

/// 分片网格最多绘制的色块数量。
const PIECE_MAP_MAX_CELLS: usize = 2048;
/// 分片色块边长与间隙（像素）。
const PIECE_CELL_SIZE: f32 = 8.0;
const PIECE_CELL_GAP: f32 = 2.0;
/// 分片网格最大列数（避免超宽面板上色块过小/过密）。
const PIECE_MAX_COLUMNS: usize = 64;

/// 详情页签栏高度、页签水平内边距、页签间距、分隔线与选中下划线高度（像素）。
const TAB_BAR_HEIGHT: f32 = 26.0;
const TAB_HORIZONTAL_PADDING: f32 = 10.0;
const TAB_SPACING: f32 = 2.0;
const TAB_SEPARATOR_HEIGHT: f32 = 1.0;
const TAB_UNDERLINE_HEIGHT: f32 = 2.0;
/// 模拟加粗时第二遍文字的微小偏移量（像素）。
const TAB_BOLD_OFFSET: f32 = 0.4;
/// 页签栏右端“速度”按钮的右侧留白（像素）。
const TAB_CLOSE_MARGIN: f32 = 4.0;
/// 页签图标边长与图标-文字间距（像素）。
const TAB_ICON_SIZE: f32 = 14.0;
const TAB_ICON_GAP: f32 = 4.0;
/// 速度面板高度（像素）。
const SPEED_STRIP_HEIGHT: f32 = 64.0;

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
/// 常规页签复制后“已复制”反馈的展示时长。
const COPY_FEEDBACK_WINDOW: Duration = Duration::from_secs(2);
/// 单元格文本相对测量宽度的额外留白（像素），避免截断临界处贴边。
const CELL_TEXT_PADDING: f32 = 8.0;
/// 自适应列宽的最小/最大宽度（像素）。
const COLUMN_MIN_WIDTH: f32 = 72.0;
const COLUMN_MAX_WIDTH: f32 = 420.0;
/// Tracker 状态消息列占可用宽度的最大比例。
const TRACKER_MESSAGE_MAX_RATIO: f32 = 0.42;

/// 详情面板产生的用户动作，由调用方在渲染后处理。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DetailsAction {
    SetFilePriorities {
        id: TorrentId,
        priorities: Vec<FilePriority>,
    },
    /// 点击页签栏右端关闭按钮：隐藏详情面板（保留选择集）。
    ClosePanel,
}

/// 常规页签复制按钮的页内反馈状态。
///
/// 仅保存在 egui Context 的临时数据中（不跨进程持久化、不经过 app.rs），
/// 记录各字段最近一次复制的时刻，用于短暂展示“已复制”。
#[derive(Clone, Default)]
struct CopyFeedback {
    hash_copied_at: Option<Instant>,
    path_copied_at: Option<Instant>,
}

/// 复制反馈在 Context 临时数据中的键。
fn copy_feedback_id() -> egui::Id {
    egui::Id::unique("details_copy_feedback")
}

/// 反馈是否仍处于展示窗口内（纯函数，便于确定性测试）。
fn copy_feedback_visible(at: Option<Instant>, now: Instant) -> bool {
    at.is_some_and(|at| now.duration_since(at) <= COPY_FEEDBACK_WINDOW)
}

/// 用当前正文字体测量单行文本的像素宽度（不换行）。
fn measure_text_width(ui: &egui::Ui, text: &str) -> f32 {
    let font_id = egui::TextStyle::Body.resolve(ui.style());
    ui.painter()
        .layout_no_wrap(text.to_owned(), font_id, egui::Color32::PLACEHOLDER)
        .size()
        .x
}

/// 测量按钮在当前样式下的近似占用宽度（文本 + 内边距 + 边框余量）。
fn measure_button_width(ui: &egui::Ui, text: &str) -> f32 {
    let text_width = measure_text_width(ui, text);
    let padding_x = ui.spacing().button_padding.x * 2.0;
    text_width + padding_x + 6.0
}

/// 按一组文本的最大测量宽度计算自适应列宽，并夹取到 `[min, max]`。
fn adaptive_column_width(
    ui: &egui::Ui,
    texts: impl IntoIterator<Item = String>,
    header: &str,
    min_width: f32,
    max_width: f32,
) -> f32 {
    let mut widest = measure_text_width(ui, header) + CELL_TEXT_PADDING;
    for text in texts {
        widest = widest.max(measure_text_width(ui, &text) + CELL_TEXT_PADDING);
    }
    widest.clamp(min_width, max_width)
}

/// 空态文案水平居中展示（文案保持与既有空态常量完全一致），使用弱文本色。
fn centered_empty(ui: &mut egui::Ui, text: &str, palette: &QbtPalette) {
    ui.with_layout(egui::Layout::top_down(egui::Align::Center), |ui| {
        ui.add_space(LIST_ROW_HEIGHT / 2.0);
        ui.label(egui::RichText::new(text).color(palette.weak_text));
        ui.add_space(LIST_ROW_HEIGHT / 2.0);
    });
}

/// 分片网格中一个色块对应的原始分片区间与完成情况。
#[derive(Debug, Clone, PartialEq)]
struct PieceCellGroup {
    /// 区间起始分片下标（0-based，含）。
    start: usize,
    /// 区间结束分片下标（0-based，不含）。
    end: usize,
    /// 区间内已拥有分片数。
    owned: usize,
    /// 区间内分片总数。
    total: usize,
    /// 已拥有比例 0.0..=1.0。
    ratio: f32,
}

/// 将已拥有分片布尔序列压缩为至多 `max_cells` 个带区间信息的分组。
///
/// 空输入或 `max_cells == 0` 返回空；分片数不超过 `max_cells` 时逐片成组；
/// 超过时将连续分片尽量均匀地分为 `max_cells` 组。
fn piece_cell_groups(owned: &[bool], max_cells: usize) -> Vec<PieceCellGroup> {
    if owned.is_empty() || max_cells == 0 {
        return Vec::new();
    }
    let total = owned.len();
    if total <= max_cells {
        return owned
            .iter()
            .enumerate()
            .map(|(index, &is_owned)| PieceCellGroup {
                start: index,
                end: index + 1,
                owned: usize::from(is_owned),
                total: 1,
                ratio: if is_owned { 1.0 } else { 0.0 },
            })
            .collect();
    }
    (0..max_cells)
        .map(|cell| {
            let start = (cell as u128 * total as u128 / max_cells as u128) as usize;
            let end = ((cell + 1) as u128 * total as u128 / max_cells as u128) as usize;
            let group = owned.get(start..end).unwrap_or(&[]);
            let group_total = group.len();
            let owned_count = group.iter().filter(|&&is_owned| is_owned).count();
            let ratio = if group_total == 0 {
                0.0
            } else {
                owned_count as f32 / group_total as f32
            };
            PieceCellGroup {
                start,
                end,
                owned: owned_count,
                total: group_total,
                ratio,
            }
        })
        .collect()
}

/// 将已拥有分片布尔序列压缩为至多 `max_cells` 个 0.0..=1.0 比例值。
///
/// 空输入或 `max_cells == 0` 返回空；分片数不超过 `max_cells` 时逐片返回
/// `1.0`/`0.0`；超过时将连续分片尽量均匀地分为 `max_cells` 组，每组返回
/// 已拥有比例。
pub fn piece_cells(owned: &[bool], max_cells: usize) -> Vec<f32> {
    piece_cell_groups(owned, max_cells)
        .into_iter()
        .map(|group| group.ratio)
        .collect()
}

/// 构造单个分片色块的悬停提示文案（序号/区间与完成情况）。
fn piece_cell_tooltip(group: &PieceCellGroup) -> String {
    if group.total <= 1 {
        strings::piece_tooltip_single(group.start + 1, group.owned == 1)
    } else {
        strings::piece_tooltip_range(
            group.start + 1,
            group.end,
            group.owned,
            group.total,
        )
    }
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

/// 构造“全部文件设为同一优先级”的批量动作：以 `details.files` 长度生成等长向量，
/// 复用既有 `SetFilePriorities` 通道，不新增动作变体。
fn build_batch_priority_action(
    details: &TorrentDetails,
    priority: FilePriority,
) -> DetailsAction {
    DetailsAction::SetFilePriorities {
        id: details.id,
        priorities: vec![priority; details.files.len()],
    }
}

/// 详情页签对应的彩色图标。
fn tab_icon(tab: DetailTab) -> Icon {
    match tab {
        DetailTab::General => Icon::DetailsGeneral,
        DetailTab::Trackers => Icon::DetailsTracker,
        DetailTab::Peers => Icon::DetailsPeers,
        DetailTab::HttpSources => Icon::DetailsHttp,
        DetailTab::Files => Icon::DetailsFiles,
        DetailTab::Pieces => Icon::DetailsFiles,
    }
}

/// qBittorrent 风格页签栏：浅灰整行底色 + 带图标的圆角页签按钮（选中高亮、底部 accent 下划线）
/// + 右端“速度”按钮（切换速度面板）。返回 `true` 表示本帧点击了“速度”按钮。
fn show_tab_bar(
    ui: &mut egui::Ui,
    tab: &mut DetailTab,
    speed_open: &mut bool,
    palette: &QbtPalette,
) -> bool {
    let full_width = ui.available_width();
    let (bar_rect, _) = ui.allocate_exact_size(
        egui::vec2(full_width, TAB_BAR_HEIGHT + TAB_SEPARATOR_HEIGHT),
        egui::Sense::hover(),
    );
    ui.painter().rect_filled(bar_rect, 0.0, palette.details_tab_bg);
    // 页签栏底部整体 1px 分隔线。
    let separator_rect = egui::Rect::from_min_max(
        egui::pos2(bar_rect.left(), bar_rect.bottom() - TAB_SEPARATOR_HEIGHT),
        bar_rect.max,
    );
    ui.painter().rect_filled(separator_rect, 0.0, palette.border);

    let font_id = egui::TextStyle::Button.resolve(ui.style());
    let mut x = bar_rect.left() + 4.0;
    let tab_top = bar_rect.top() + 2.0;
    let tab_height = TAB_BAR_HEIGHT - 2.0;
    for candidate in DetailTab::ALL {
        let label = candidate.label();
        let galley = ui.painter().layout_no_wrap(
            label.to_owned(),
            font_id.clone(),
            egui::Color32::PLACEHOLDER,
        );
        let width = TAB_HORIZONTAL_PADDING * 2.0
            + TAB_ICON_SIZE
            + TAB_ICON_GAP
            + galley.size().x;
        let tab_rect = egui::Rect::from_min_size(
            egui::pos2(x, tab_top),
            egui::vec2(width, tab_height),
        );
        let response = ui.interact(
            tab_rect,
            ui.scope_id().with(("details_tab", candidate)),
            egui::Sense::click(),
        );
        let selected = *tab == candidate;
        let painter = ui.painter_at(tab_rect);
        let fill = if selected {
            palette.details_tab_selected_bg
        } else if response.hovered() {
            palette.hover_bg
        } else {
            palette.base_bg
        };
        painter.rect_filled(tab_rect, egui::CornerRadius::same(3), fill);
        painter.rect_stroke(
            tab_rect,
            egui::CornerRadius::same(3),
            egui::Stroke::new(1.0, palette.border),
            egui::StrokeKind::Inside,
        );
        if selected {
            let underline = egui::Rect::from_min_max(
                egui::pos2(tab_rect.left() + 2.0, tab_rect.bottom() - TAB_UNDERLINE_HEIGHT),
                egui::pos2(tab_rect.right() - 2.0, tab_rect.bottom()),
            );
            painter.rect_filled(underline, 0.0, palette.accent);
        }
        let icon_rect = egui::Rect::from_min_size(
            egui::pos2(
                tab_rect.left() + TAB_HORIZONTAL_PADDING,
                tab_rect.center().y - TAB_ICON_SIZE / 2.0,
            ),
            egui::vec2(TAB_ICON_SIZE, TAB_ICON_SIZE),
        );
        icons::paint_colored_icon(&painter, icon_rect, tab_icon(candidate), true);
        let text_color = palette.text;
        let text_pos = egui::pos2(
            icon_rect.right() + TAB_ICON_GAP,
            tab_rect.center().y - galley.size().y / 2.0,
        );
        painter.galley(text_pos, galley.clone(), text_color);
        if selected {
            // 默认字体无独立粗体字形，用微小偏移的第二遍绘制模拟加粗。
            painter.galley(
                text_pos + egui::vec2(TAB_BOLD_OFFSET, 0.0),
                galley,
                text_color,
            );
        }
        if response.clicked() {
            *tab = candidate;
        }
        x += width + TAB_SPACING;
    }

    // 右端“速度”按钮（柱状图图标 + 文本），点击切换速度面板。
    let speed_label = t(strings::DETAILS_SPEED_BUTTON);
    let speed_galley = ui.painter().layout_no_wrap(
        speed_label.to_owned(),
        font_id,
        egui::Color32::PLACEHOLDER,
    );
    let speed_width =
        TAB_HORIZONTAL_PADDING * 2.0 + TAB_ICON_SIZE + TAB_ICON_GAP + speed_galley.size().x;
    let speed_rect = egui::Rect::from_min_size(
        egui::pos2(bar_rect.right() - speed_width - TAB_CLOSE_MARGIN, tab_top),
        egui::vec2(speed_width, tab_height),
    );
    let speed_response = ui.interact(
        speed_rect,
        ui.scope_id().with("details_speed_toggle"),
        egui::Sense::click(),
    );
    let speed_response = speed_response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(t(strings::DETAILS_SPEED_TITLE));
    let speed_painter = ui.painter_at(speed_rect);
    let speed_fill = if *speed_open {
        palette.pressed_bg
    } else if speed_response.hovered() {
        palette.hover_bg
    } else {
        palette.base_bg
    };
    speed_painter.rect_filled(speed_rect, egui::CornerRadius::same(3), speed_fill);
    speed_painter.rect_stroke(
        speed_rect,
        egui::CornerRadius::same(3),
        egui::Stroke::new(1.0, palette.border),
        egui::StrokeKind::Inside,
    );
    let speed_icon_rect = egui::Rect::from_min_size(
        egui::pos2(
            speed_rect.left() + TAB_HORIZONTAL_PADDING,
            speed_rect.center().y - TAB_ICON_SIZE / 2.0,
        ),
        egui::vec2(TAB_ICON_SIZE, TAB_ICON_SIZE),
    );
    icons::paint_colored_icon(&speed_painter, speed_icon_rect, Icon::Speed, true);
    speed_painter.galley(
        egui::pos2(
            speed_icon_rect.right() + TAB_ICON_GAP,
            speed_rect.center().y - speed_galley.size().y / 2.0,
        ),
        speed_galley,
        palette.text,
    );
    if speed_response.clicked() {
        *speed_open = !*speed_open;
        return true;
    }
    false
}

/// 速度面板：展开时显示当前上下行速率（无数据时显示空态文案）。
fn show_speed_strip(
    ui: &mut egui::Ui,
    status: Option<&TorrentStatus>,
    palette: &QbtPalette,
) {
    let width = ui.available_width();
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(width, SPEED_STRIP_HEIGHT), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, palette.panel_bg);
    painter.rect_stroke(
        rect,
        egui::CornerRadius::same(0),
        egui::Stroke::new(1.0, palette.border),
        egui::StrokeKind::Inside,
    );
    let has_data = status.is_some_and(|status| {
        status.download_rate > 0
            || status.upload_rate > 0
            || status.downloaded > 0
            || status.uploaded > 0
    });
    let font_id = egui::TextStyle::Body.resolve(ui.style());
    let title_pos = egui::pos2(rect.left() + 8.0, rect.top() + 6.0);
    painter.text(
        title_pos,
        egui::Align2::LEFT_TOP,
        t(strings::DETAILS_SPEED_TITLE),
        font_id.clone(),
        palette.text,
    );
    let line_pos = egui::pos2(rect.left() + 8.0, rect.top() + 28.0);
    if has_data {
        let status = status.expect("has_data implies status");
        let text = format!(
            "{}: {}    {}: {}",
            t(strings::DETAILS_SPEED_DOWNLOAD),
            format::format_rate(status.download_rate),
            t(strings::DETAILS_SPEED_UPLOAD),
            format::format_rate(status.upload_rate),
        );
        painter.text(line_pos, egui::Align2::LEFT_TOP, text, font_id, palette.text);
    } else {
        painter.text(
            line_pos,
            egui::Align2::LEFT_TOP,
            t(strings::DETAILS_SPEED_EMPTY),
            font_id,
            palette.weak_text,
        );
    }
}

/// 渲染整个详情面板，返回本帧用户产生的动作（若有）。
pub fn show_details_panel(
    ui: &mut egui::Ui,
    details: Option<&TorrentDetails>,
    status: Option<&TorrentStatus>,
    tab: &mut DetailTab,
    speed_open: &mut bool,
) -> Option<DetailsAction> {
    let palette = theme::current(ui);
    let _ = show_tab_bar(ui, tab, speed_open, &palette);
    if *speed_open {
        show_speed_strip(ui, status, &palette);
    }
    match *tab {
        DetailTab::General => {
            show_scrolled(ui, "details_scroll_general", |ui| {
                show_general_tab(ui, details, status, &palette);
            });
            None
        }
        DetailTab::Peers => {
            show_peers_tab(ui, details, &palette);
            None
        }
        DetailTab::Trackers => {
            show_trackers_tab(ui, details, &palette);
            None
        }
        DetailTab::HttpSources => {
            centered_empty(ui, &t(strings::NO_HTTP_SOURCES), &palette);
            None
        }
        DetailTab::Files => show_files_tab(ui, details, &palette),
        DetailTab::Pieces => {
            show_pieces_tab(ui, details, status, &palette);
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
    value.unwrap_or_else(|| t(strings::EMPTY_VALUE).to_owned())
}

/// 占位符使用弱文本色，真实值使用正文色。
fn value_color(palette: &QbtPalette, value: &str) -> egui::Color32 {
    if value == t(strings::EMPTY_VALUE) {
        palette.weak_text
    } else {
        palette.text
    }
}

/// 常规页签一行的固定两列骨架：标签列与值列宽度由调用方统一测量，保证各行对齐。
fn general_row_shell(
    ui: &mut egui::Ui,
    palette: &QbtPalette,
    label_width: f32,
    value_width: f32,
    label: &str,
    add_value: impl FnOnce(&mut egui::Ui, f32),
) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = LIST_COLUMN_GAP;
        ui.allocate_ui_with_layout(
            egui::vec2(label_width, LIST_ROW_HEIGHT),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.set_width(label_width);
                ui.label(egui::RichText::new(label).color(palette.weak_text));
            },
        );
        ui.allocate_ui_with_layout(
            egui::vec2(value_width, LIST_ROW_HEIGHT),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.set_width(value_width);
                add_value(ui, value_width);
            },
        );
    });
}

/// 普通文本行：值超长时截断，hover 显示全文（占位符不弹提示）。
fn general_text_row(
    ui: &mut egui::Ui,
    palette: &QbtPalette,
    label_width: f32,
    value_width: f32,
    label: &str,
    value: &str,
) {
    let color = value_color(palette, value);
    general_row_shell(ui, palette, label_width, value_width, label, |ui, _| {
        let response = ui.add(
            egui::Label::new(egui::RichText::new(value).color(color)).truncate(),
        );
        if value != t(strings::EMPTY_VALUE) {
            response.on_hover_text(value);
        }
    });
}

/// 可复制字段的标识，用于区分页内反馈状态。
#[derive(Clone, Copy)]
enum CopySlot {
    InfoHash,
    SavePath,
}

/// 带一键复制按钮的文本行：复制后在按钮旁短暂显示“已复制”，不依赖 app.rs toast。
#[allow(clippy::too_many_arguments)]
fn general_copy_row(
    ui: &mut egui::Ui,
    palette: &QbtPalette,
    label_width: f32,
    value_width: f32,
    label: &str,
    value: &str,
    hint: &str,
    slot: CopySlot,
    feedback: &mut CopyFeedback,
    feedback_id: egui::Id,
    now: Instant,
) {
    let has_value = value != t(strings::EMPTY_VALUE);
    let copied = match slot {
        CopySlot::InfoHash => copy_feedback_visible(feedback.hash_copied_at, now),
        CopySlot::SavePath => copy_feedback_visible(feedback.path_copied_at, now),
    };
    let color = value_color(palette, value);
    general_row_shell(ui, palette, label_width, value_width, label, |ui, value_width| {
        let button_width = measure_button_width(ui, &t(strings::DETAILS_COPY_BUTTON));
        let feedback_width = if copied {
            measure_text_width(ui, &t(strings::DETAILS_COPIED)) + CELL_TEXT_PADDING
        } else {
            0.0
        };
        let text_width =
            (value_width - button_width - feedback_width - LIST_COLUMN_GAP * 2.0).max(48.0);
        ui.allocate_ui_with_layout(
            egui::vec2(text_width, LIST_ROW_HEIGHT),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.set_width(text_width);
                let response = ui.add(
                    egui::Label::new(egui::RichText::new(value).color(color)).truncate(),
                );
                if has_value {
                    response.on_hover_text(value);
                }
            },
        );
        if has_value {
            let button = ui
                .add(
                    egui::Button::new(
                        egui::RichText::new(t(strings::DETAILS_COPY_BUTTON)).color(palette.text),
                    )
                    .small()
                    .frame(false),
                )
                .on_hover_text(hint);
            if button.clicked() {
                ui.ctx().copy_text(value.to_owned());
                let copied_at = Instant::now();
                match slot {
                    CopySlot::InfoHash => feedback.hash_copied_at = Some(copied_at),
                    CopySlot::SavePath => feedback.path_copied_at = Some(copied_at),
                }
                ui.ctx().data_mut(|data| {
                    *data.get_temp_mut_or_default::<CopyFeedback>(feedback_id) =
                        feedback.clone();
                });
            }
        }
        if copied {
            ui.label(egui::RichText::new(t(strings::DETAILS_COPIED)).color(palette.success));
        }
    });
}

/// 错误信息行：在值列宽度内自动换行，同时 hover 显示完整原文，避免被截断后无法查看。
fn general_error_row(
    ui: &mut egui::Ui,
    palette: &QbtPalette,
    label_width: f32,
    value_width: f32,
    error: &str,
) {
    let font_id = egui::TextStyle::Body.resolve(ui.style());
    let color = palette.error;
    let galley = ui
        .painter()
        .layout(error.to_owned(), font_id, color, value_width);
    let error_height = galley.size().y.max(LIST_ROW_HEIGHT);
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = LIST_COLUMN_GAP;
        ui.allocate_ui_with_layout(
            egui::vec2(label_width, error_height),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.set_width(label_width);
                ui.label(egui::RichText::new(t(strings::DETAILS_LABEL_ERROR)).color(palette.weak_text));
            },
        );
        ui.allocate_ui_with_layout(
            egui::vec2(value_width, error_height),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.set_width(value_width);
                let response = ui.add(
                    egui::Label::new(egui::RichText::new(error).color(color)).wrap(),
                );
                response.on_hover_text(error);
            },
        );
    });
}

fn show_general_tab(
    ui: &mut egui::Ui,
    details: Option<&TorrentDetails>,
    status: Option<&TorrentStatus>,
    palette: &QbtPalette,
) {
    let name = status
        .map(|status| status.name.as_str())
        .and_then(non_empty)
        .or_else(|| {
            details
                .map(|details| details.name.as_str())
                .and_then(non_empty)
        })
        .unwrap_or(&t(strings::EMPTY_VALUE))
        .to_owned();
    let info_hash = details
        .and_then(|details| details.info_hash.as_deref())
        .and_then(non_empty)
        .unwrap_or(&t(strings::EMPTY_VALUE))
        .to_owned();
    let state = status
        .map(|status| format::state_label(status.state).to_owned())
        .unwrap_or_else(|| t(strings::EMPTY_VALUE).to_owned());
    let save_path = details
        .map(|details| details.save_path.as_path())
        .filter(|path| !path.as_os_str().is_empty())
        .or_else(|| {
            status
                .map(|status| status.save_path.as_path())
                .filter(|path| !path.as_os_str().is_empty())
        })
        .map(|path| path.display().to_string())
        .unwrap_or_else(|| t(strings::EMPTY_VALUE).to_owned());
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

    // 复制反馈状态：每帧从 Context 临时数据读出，点击后写回，页内自洽。
    let feedback_id = copy_feedback_id();
    let mut feedback = ui.ctx().data_mut(|data| {
        data.get_temp_mut_or_default::<CopyFeedback>(feedback_id).clone()
    });
    let now = Instant::now();

    // 标签列按最长标签测量，保证所有行标签列宽度一致、值列左缘对齐。
    let label_width = [
        t(strings::DETAILS_LABEL_NAME),
        t(strings::DETAILS_LABEL_INFO_HASH),
        t(strings::DETAILS_LABEL_STATE),
        t(strings::DETAILS_LABEL_SAVE_PATH),
        t(strings::DETAILS_LABEL_TOTAL_SIZE),
        t(strings::DETAILS_LABEL_DOWNLOADED),
        t(strings::DETAILS_LABEL_UPLOADED),
        t(strings::DETAILS_LABEL_SELECTED_SIZE),
        t(strings::DETAILS_LABEL_SELECTED_DOWNLOADED),
        t(strings::DETAILS_LABEL_DOWNLOAD_RATE),
        t(strings::DETAILS_LABEL_UPLOAD_RATE),
        t(strings::DETAILS_LABEL_RATIO),
        t(strings::DETAILS_LABEL_PIECES),
        t(strings::DETAILS_LABEL_SEEDS_PEERS),
        t(strings::DETAILS_LABEL_ERROR),
    ]
    .iter()
    .map(|label| measure_text_width(ui, label))
    .fold(0.0_f32, f32::max)
        + CELL_TEXT_PADDING;
    let content_width = (ui.available_width() - LIST_SCROLLBAR_RESERVE).max(200.0);
    let value_width = (content_width - label_width - LIST_COLUMN_GAP).max(120.0);

    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        general_text_row(ui, palette, label_width, value_width, &t(strings::DETAILS_LABEL_NAME), &name);
        general_copy_row(
            ui,
            palette,
            label_width,
            value_width,
            &t(strings::DETAILS_LABEL_INFO_HASH),
            &info_hash,
            &t(strings::DETAILS_COPY_HASH_HINT),
            CopySlot::InfoHash,
            &mut feedback,
            feedback_id,
            now,
        );
        general_text_row(ui, palette, label_width, value_width, &t(strings::DETAILS_LABEL_STATE), &state);
        general_copy_row(
            ui,
            palette,
            label_width,
            value_width,
            &t(strings::DETAILS_LABEL_SAVE_PATH),
            &save_path,
            &t(strings::DETAILS_COPY_PATH_HINT),
            CopySlot::SavePath,
            &mut feedback,
            feedback_id,
            now,
        );
        general_text_row(
            ui,
            palette,
            label_width,
            value_width,
            &t(strings::DETAILS_LABEL_TOTAL_SIZE),
            &total_size,
        );
        general_text_row(
            ui,
            palette,
            label_width,
            value_width,
            &t(strings::DETAILS_LABEL_DOWNLOADED),
            &downloaded,
        );
        general_text_row(
            ui,
            palette,
            label_width,
            value_width,
            &t(strings::DETAILS_LABEL_UPLOADED),
            &uploaded,
        );
        general_text_row(
            ui,
            palette,
            label_width,
            value_width,
            &t(strings::DETAILS_LABEL_SELECTED_SIZE),
            &selected_size,
        );
        general_text_row(
            ui,
            palette,
            label_width,
            value_width,
            &t(strings::DETAILS_LABEL_SELECTED_DOWNLOADED),
            &selected_downloaded,
        );
        general_text_row(
            ui,
            palette,
            label_width,
            value_width,
            &t(strings::DETAILS_LABEL_DOWNLOAD_RATE),
            &download_rate,
        );
        general_text_row(
            ui,
            palette,
            label_width,
            value_width,
            &t(strings::DETAILS_LABEL_UPLOAD_RATE),
            &upload_rate,
        );
        general_text_row(ui, palette, label_width, value_width, &t(strings::DETAILS_LABEL_RATIO), &ratio);
        general_text_row(ui, palette, label_width, value_width, &t(strings::DETAILS_LABEL_PIECES), &pieces);
        general_text_row(
            ui,
            palette,
            label_width,
            value_width,
            &t(strings::DETAILS_LABEL_SEEDS_PEERS),
            &seeds_peers,
        );
        if let Some(error) = error {
            general_error_row(ui, palette, label_width, value_width, error);
        }
    });
}

fn header_cell(ui: &mut egui::Ui, width: f32, text: &str, palette: &QbtPalette) {
    ui.allocate_ui_with_layout(
        egui::vec2(width, LIST_HEADER_HEIGHT),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.set_width(width);
            ui.add(
                egui::Label::new(egui::RichText::new(text).strong().color(palette.text))
                    .truncate(),
            );
        },
    );
}

/// 绘制表头行：底色 palette.header_bg，底部 1px palette.border 分隔线。
fn header_row(ui: &mut egui::Ui, palette: &QbtPalette, widths: &[f32], headers: &[&str]) {
    let row_width = ui.available_width();
    let row_rect =
        egui::Rect::from_min_size(ui.cursor().min, egui::vec2(row_width, LIST_HEADER_HEIGHT));
    ui.painter().rect_filled(row_rect, 0.0, palette.header_bg);
    let border_rect = egui::Rect::from_min_max(
        egui::pos2(row_rect.left(), row_rect.bottom() - 1.0),
        egui::pos2(row_rect.right(), row_rect.bottom()),
    );
    ui.painter().rect_filled(border_rect, 0.0, palette.border);
    ui.allocate_ui_with_layout(
        egui::vec2(row_width, LIST_HEADER_HEIGHT),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = LIST_COLUMN_GAP;
            for (width, header) in widths.iter().zip(headers.iter()) {
                header_cell(ui, *width, header, palette);
            }
        },
    );
}

/// 绘制斑马纹数据行背景（奇偶交替 base_bg / alt_row_bg），并在其上提供横向单元格布局。
fn striped_row(
    ui: &mut egui::Ui,
    palette: &QbtPalette,
    row_index: usize,
    add_contents: impl FnOnce(&mut egui::Ui),
) {
    let row_width = ui.available_width();
    let row_rect =
        egui::Rect::from_min_size(ui.cursor().min, egui::vec2(row_width, LIST_ROW_HEIGHT));
    let fill = if row_index % 2 == 0 {
        palette.base_bg
    } else {
        palette.alt_row_bg
    };
    ui.painter().rect_filled(row_rect, 0.0, fill);
    ui.allocate_ui_with_layout(
        egui::vec2(row_width, LIST_ROW_HEIGHT),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = LIST_COLUMN_GAP;
            add_contents(ui);
        },
    );
}

fn text_cell(ui: &mut egui::Ui, width: f32, text: &str, color: egui::Color32) -> egui::Response {
    ui.allocate_ui_with_layout(
        egui::vec2(width, LIST_ROW_HEIGHT),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.set_width(width);
            ui.add(egui::Label::new(egui::RichText::new(text).color(color)).truncate());
        },
    )
    .response
}

/// 列表可用内容宽度（预留右侧滚动条，保证列总宽不越界）。
fn list_content_width(ui: &egui::Ui) -> f32 {
    (ui.available_width() - LIST_SCROLLBAR_RESERVE).max(200.0)
}

/// 节点“连接”列文案：种子 / 用户。
fn peer_connection_label(is_seed: bool) -> &'static str {
    if is_seed {
        t_static(strings::PEERS_CONNECTION_SEED)
    } else {
        t_static(strings::PEERS_CONNECTION_PEER)
    }
}

/// 节点“标志”列简写（uTP、加密、来源、阻塞），并给出完整说明用于悬停提示。
fn peer_flags(peer: &crate::session::PeerDetails) -> (String, String) {
    let mut short = String::new();
    let mut full: Vec<&str> = Vec::new();
    if matches!(peer.transport, crate::session::Transport::Utp) {
        short.push('u');
        full.push("uTP");
    }
    if peer.encrypted {
        short.push('E');
        full.push("加密");
    }
    match peer.source {
        crate::session::PeerSource::Dht => {
            short.push('D');
            full.push("DHT");
        }
        crate::session::PeerSource::Pex => {
            short.push('X');
            full.push("PEX");
        }
        crate::session::PeerSource::Lsd => {
            short.push('L');
            full.push("LSD");
        }
        crate::session::PeerSource::Inbound => {
            short.push('I');
            full.push("入站");
        }
        crate::session::PeerSource::WebSeed => {
            short.push('W');
            full.push("Web 种子");
        }
        crate::session::PeerSource::Tracker => {}
    }
    if peer.is_choked {
        short.push('K');
        full.push("对方阻塞我");
    }
    if peer.am_choking {
        short.push('C');
        full.push("我阻塞对方");
    }
    if short.is_empty() {
        short.push_str(&t(strings::EMPTY_VALUE));
    }
    (short, full.join(" · "))
}

fn show_peers_tab(ui: &mut egui::Ui, details: Option<&TorrentDetails>, palette: &QbtPalette) {
    let Some(peers) = details
        .map(|details| details.peers.as_slice())
        .filter(|peers| !peers.is_empty())
    else {
        centered_empty(ui, &t(strings::NO_PEERS), palette);
        return;
    };
    let content_width = list_content_width(ui);
    // 列顺序对齐 qBittorrent：国家/地区、IP/地址、端口、连接、标志、客户端、（弹性空列）、
    // 进度、下载速度、上传速度。固定列按内容自适应，地址列与空列分摊剩余宽度。
    let country_width = adaptive_column_width(
        ui,
        peers.iter().map(|_| t(strings::EMPTY_VALUE).to_owned()),
        &t(strings::PEERS_COL_COUNTRY),
        76.0,
        120.0,
    );
    let port_width = adaptive_column_width(
        ui,
        peers.iter().map(|peer| peer.addr.port().to_string()),
        &t(strings::PEERS_COL_PORT),
        44.0,
        72.0,
    );
    let connection_width = adaptive_column_width(
        ui,
        peers
            .iter()
            .map(|peer| peer_connection_label(peer.is_seed).to_owned()),
        &t(strings::PEERS_COL_CONNECTION),
        44.0,
        80.0,
    );
    let flags_width = adaptive_column_width(
        ui,
        peers.iter().map(|peer| peer_flags(peer).0),
        &t(strings::PEERS_COL_FLAGS),
        48.0,
        100.0,
    );
    let client_width = adaptive_column_width(
        ui,
        peers.iter().map(|_| t(strings::EMPTY_VALUE).to_owned()),
        &t(strings::PEERS_COL_CLIENT),
        72.0,
        140.0,
    );
    let progress_width = adaptive_column_width(
        ui,
        peers
            .iter()
            .map(|peer| strings::peer_progress(peer.pieces_have, peer.total_pieces)),
        &t(strings::PEERS_COL_PROGRESS),
        76.0,
        180.0,
    );
    let down_width = adaptive_column_width(
        ui,
        peers.iter().map(|_| t(strings::EMPTY_VALUE).to_owned()),
        &t(strings::PEERS_COL_DOWN_SPEED),
        60.0,
        110.0,
    );
    let up_width = adaptive_column_width(
        ui,
        peers.iter().map(|_| t(strings::EMPTY_VALUE).to_owned()),
        &t(strings::PEERS_COL_UP_SPEED),
        60.0,
        110.0,
    );
    let fixed_sum = country_width
        + port_width
        + connection_width
        + flags_width
        + client_width
        + progress_width
        + down_width
        + up_width
        + LIST_COLUMN_GAP * 9.0;
    let flex_width = (content_width - fixed_sum).clamp(COLUMN_MIN_WIDTH, COLUMN_MAX_WIDTH * 2.0);
    let addr_width = (flex_width * 0.6).max(COLUMN_MIN_WIDTH);
    let blank_width = (flex_width - addr_width).max(0.0);
    let widths = [
        country_width,
        addr_width,
        port_width,
        connection_width,
        flags_width,
        client_width,
        blank_width,
        progress_width,
        down_width,
        up_width,
    ];
    ui.spacing_mut().item_spacing.y = 0.0;
    header_row(
        ui,
        palette,
        &widths,
        &[
            &t(strings::PEERS_COL_COUNTRY),
            &t(strings::PEERS_COL_ADDR),
            &t(strings::PEERS_COL_PORT),
            &t(strings::PEERS_COL_CONNECTION),
            &t(strings::PEERS_COL_FLAGS),
            &t(strings::PEERS_COL_CLIENT),
            "",
            &t(strings::PEERS_COL_PROGRESS),
            &t(strings::PEERS_COL_DOWN_SPEED),
            &t(strings::PEERS_COL_UP_SPEED),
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
                let ip = peer.addr.ip().to_string();
                let port = peer.addr.port().to_string();
                let progress = strings::peer_progress(peer.pieces_have, peer.total_pieces);
                let (flags_short, flags_full) = peer_flags(peer);
                striped_row(ui, palette, position, |ui| {
                    text_cell(ui, widths[0], &t(strings::EMPTY_VALUE), palette.weak_text);
                    // 地址截断后 hover 显示完整地址。
                    text_cell(ui, widths[1], &ip, palette.text)
                        .on_hover_text(peer.addr.to_string());
                    text_cell(ui, widths[2], &port, palette.text);
                    text_cell(
                        ui,
                        widths[3],
                        peer_connection_label(peer.is_seed),
                        if peer.is_seed {
                            palette.success
                        } else {
                            palette.text
                        },
                    );
                    let flags_response = text_cell(ui, widths[4], &flags_short, palette.text);
                    if !flags_full.is_empty() {
                        flags_response.on_hover_text(flags_full);
                    }
                    text_cell(ui, widths[5], &t(strings::EMPTY_VALUE), palette.weak_text);
                    text_cell(ui, widths[6], "", palette.text);
                    text_cell(ui, widths[7], &progress, palette.text);
                    text_cell(ui, widths[8], &t(strings::EMPTY_VALUE), palette.weak_text);
                    text_cell(ui, widths[9], &t(strings::EMPTY_VALUE), palette.weak_text);
                });
            }
        });
}

fn show_trackers_tab(ui: &mut egui::Ui, details: Option<&TorrentDetails>, palette: &QbtPalette) {
    let Some(trackers) = details
        .map(|details| details.trackers.as_slice())
        .filter(|trackers| !trackers.is_empty())
    else {
        centered_empty(ui, &t(strings::NO_TRACKERS), palette);
        return;
    };
    let content_width = list_content_width(ui);
    // 状态列按内容测量并限制在可用宽度的一定比例内；地址列为弹性列，占据剩余宽度，
    // 面板变宽时自动伸展，超长时截断并在 hover 显示全文。
    let message_natural = adaptive_column_width(
        ui,
        trackers.iter().map(|tracker| {
            if tracker.message.is_empty() {
                t(strings::EMPTY_VALUE).to_owned()
            } else {
                tracker.message.clone()
            }
        }),
        &t(strings::TRACKER_COL_MESSAGE),
        96.0,
        260.0,
    );
    let message_width = message_natural.min((content_width * TRACKER_MESSAGE_MAX_RATIO).max(96.0));
    let url_width = (content_width - message_width - LIST_COLUMN_GAP).max(120.0);
    let widths = [url_width, message_width];
    ui.spacing_mut().item_spacing.y = 0.0;
    header_row(
        ui,
        palette,
        &widths,
        &[&t(strings::TRACKER_COL_URL), &t(strings::TRACKER_COL_MESSAGE)],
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
                    t_static(strings::EMPTY_VALUE)
                } else {
                    tracker.message.as_str()
                };
                striped_row(ui, palette, position, |ui| {
                    // 地址与状态消息截断后 hover 显示全文。
                    text_cell(ui, widths[0], tracker.url.as_str(), palette.text)
                        .on_hover_text(tracker.url.clone());
                    let message_response =
                        text_cell(ui, widths[1], message, value_color(palette, message));
                    if !tracker.message.is_empty() {
                        message_response.on_hover_text(tracker.message.clone());
                    }
                });
            }
        });
}

fn show_files_tab(
    ui: &mut egui::Ui,
    details: Option<&TorrentDetails>,
    palette: &QbtPalette,
) -> Option<DetailsAction> {
    let Some(details) = details else {
        centered_empty(ui, &t(strings::NO_FILES), palette);
        return None;
    };
    if details.files.is_empty() {
        centered_empty(ui, &t(strings::NO_FILES), palette);
        return None;
    }

    // 批量快捷操作：复用既有 SetFilePriorities 通道构造全量等长优先级向量，
    // 不新增 DetailsAction 变体；按钮为真实 widget，天然可键盘聚焦。
    let mut batch_action: Option<DetailsAction> = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = LIST_COLUMN_GAP;
        ui.label(egui::RichText::new(t(strings::FILES_BATCH_TITLE)).color(palette.weak_text));
        for priority in PRIORITY_OPTIONS {
            let priority_label = format::file_priority_label(priority);
            let batch_label = match priority {
                FilePriority::Skip => t(strings::FILES_BATCH_SKIP),
                FilePriority::Low => t(strings::FILES_BATCH_LOW),
                FilePriority::Normal => t(strings::FILES_BATCH_NORMAL),
                FilePriority::High => t(strings::FILES_BATCH_HIGH),
            };
            let button = ui
                .add(
                    egui::Button::new(egui::RichText::new(batch_label).color(palette.text))
                        .small(),
                )
                .on_hover_text(strings::files_batch_hint(priority_label));
            if button.clicked() {
                batch_action = Some(build_batch_priority_action(details, priority));
            }
        }
    });
    ui.add_space(2.0);

    let content_width = list_content_width(ui);
    let size_width = 88.0_f32;
    let downloaded_width = 152.0_f32;
    let priority_width = 104.0_f32;
    let path_width =
        (content_width - size_width - downloaded_width - priority_width - LIST_COLUMN_GAP * 3.0)
            .max(80.0);
    let widths = [path_width, size_width, downloaded_width, priority_width];
    ui.spacing_mut().item_spacing.y = 0.0;
    header_row(
        ui,
        palette,
        &widths,
        &[
            &t(strings::FILES_COL_PATH),
            &t(strings::FILES_COL_SIZE),
            &t(strings::FILES_COL_DOWNLOADED),
            &t(strings::FILES_COL_PRIORITY),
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
                striped_row(ui, palette, position, |ui| {
                    // 路径截断后 hover 显示完整路径。
                    text_cell(ui, widths[0], file.path.as_str(), palette.text)
                        .on_hover_text(file.path.clone());
                    text_cell(ui, widths[1], &size, palette.text);
                    // 已下载列 hover 显示精确字节数与百分比。
                    text_cell(ui, widths[2], &progress, palette.text).on_hover_text(
                        strings::file_downloaded_tooltip(file.downloaded, file.length),
                    );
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
    // 同一帧内批量按钮与下拉变更同时发生时，优先返回批量动作（全量覆盖）。
    if let Some(action) = batch_action {
        return Some(action);
    }
    let (position, priority) = changed?;
    Some(build_priority_action(details, position, priority))
}

fn piece_cell_color(palette: &QbtPalette, ratio: f32) -> egui::Color32 {
    let t = ratio.clamp(0.0, 1.0);
    let mix = |from: u8, to: u8| -> u8 {
        let value = f32::from(from) + (f32::from(to) - f32::from(from)) * t;
        value.round().clamp(0.0, 255.0) as u8
    };
    let empty = palette.border;
    let full = palette.accent;
    egui::Color32::from_rgb(
        mix(empty.r(), full.r()),
        mix(empty.g(), full.g()),
        mix(empty.b(), full.b()),
    )
}

/// 分片图例中的一个色块 + 文案。
fn legend_swatch(
    ui: &mut egui::Ui,
    color: egui::Color32,
    label: &str,
    palette: &QbtPalette,
) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
    ui.painter().rect_filled(rect, 1.0, color);
    ui.label(egui::RichText::new(label).color(palette.text));
}

fn show_pieces_tab(
    ui: &mut egui::Ui,
    details: Option<&TorrentDetails>,
    status: Option<&TorrentStatus>,
    palette: &QbtPalette,
) {
    let pieces = details
        .map(|details| details.pieces_owned.as_slice())
        .unwrap_or(&[]);
    if pieces.is_empty() {
        // 空态文案居中，文案与既有常量保持一致。
        ui.with_layout(egui::Layout::top_down(egui::Align::Center), |ui| {
            if let Some(status) = status {
                ui.label(
                    egui::RichText::new(strings::pieces_summary(
                        status.completed_pieces as usize,
                        status.total_pieces as usize,
                    ))
                    .color(palette.text),
                );
            }
            ui.label(egui::RichText::new(t(strings::NO_PIECE_MAP)).color(palette.weak_text));
        });
        return;
    }
    let completed = pieces.iter().filter(|&&is_owned| is_owned).count();
    ui.label(egui::RichText::new(strings::pieces_summary(completed, pieces.len())).color(palette.text));
    ui.add_space(4.0);

    // 颜色图例：未完成 / 部分完成 / 已完成，与色块配色一致。
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.label(egui::RichText::new(t(strings::PIECE_LEGEND_TITLE)).color(palette.weak_text));
        legend_swatch(
            ui,
            palette.border,
            &t(strings::PIECE_LEGEND_EMPTY),
            palette,
        );
        legend_swatch(
            ui,
            piece_cell_color(palette, 0.5),
            &t(strings::PIECE_LEGEND_PARTIAL),
            palette,
        );
        legend_swatch(ui, palette.accent, &t(strings::PIECE_LEGEND_FULL), palette);
    });
    ui.add_space(4.0);

    let groups = piece_cell_groups(pieces, PIECE_MAP_MAX_CELLS);
    let stride = PIECE_CELL_SIZE + PIECE_CELL_GAP;
    // 预留垂直滚动条宽度，避免最右列色块被滚动条遮挡。
    let available = (ui.available_width() - 12.0).max(PIECE_CELL_SIZE);
    let columns =
        (((available + PIECE_CELL_GAP) / stride).floor().max(1.0) as usize).min(PIECE_MAX_COLUMNS);
    egui::ScrollArea::vertical()
        .id_salt("details_pieces_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let rows = groups.len().div_ceil(columns);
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
            // 分片网格容器底色。
            painter.rect_filled(rect, 0.0, palette.base_bg);
            for (index, group) in groups.iter().enumerate() {
                let column = index % columns;
                let row = index / columns;
                let min = egui::pos2(
                    rect.left() + column as f32 * stride,
                    rect.top() + row as f32 * stride,
                );
                let cell_rect =
                    egui::Rect::from_min_size(min, egui::vec2(PIECE_CELL_SIZE, PIECE_CELL_SIZE));
                painter.rect_filled(cell_rect, 1.0, piece_cell_color(palette, group.ratio));
                // 每个色块注册独立 hover 区域，提示对应分片序号/区间与完成情况。
                let cell_response = ui.interact(
                    cell_rect,
                    egui::Id::unique(("details_piece_cell", index)),
                    egui::Sense::hover(),
                );
                cell_response.on_hover_text(piece_cell_tooltip(group));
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
            category: None,
            tags: Vec::new(),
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
    ) -> (Option<DetailsAction>, Vec<String>, Vec<egui::Color32>, QbtPalette) {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(900.0, 600.0),
            )),
            ..Default::default()
        };
        let mut action = None;
        let mut palette = theme::palette(true);
        let output = ctx.run_ui(input, |ui| {
            palette = theme::current(ui);
            let mut speed_open = false;
            action = show_details_panel(ui, details, status, tab, &mut speed_open);
        });
        let mut texts = Vec::new();
        let mut fills = Vec::new();
        for clipped in &output.shapes {
            collect_shape_text(&clipped.shape, &mut texts);
            collect_rect_fills(&clipped.shape, &mut fills);
        }
        output.drop_without_applying_deltas();
        (action, texts, fills, palette)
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

    /// 收集文本形状及其在屏幕上的矩形，用于按坐标模拟点击。
    fn collect_text_rects(shape: &egui::Shape, out: &mut Vec<(String, egui::Rect)>) {
        match shape {
            egui::Shape::Text(text) => {
                let rect = egui::Rect::from_min_size(text.pos, text.galley.size());
                out.push((text.galley.text().to_owned(), rect));
            }
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    collect_text_rects(shape, out);
                }
            }
            _ => {}
        }
    }

    /// 单帧渲染结果：动作、文本、文本矩形、填充色、调色板与平台命令（如剪贴板）。
    struct FrameResult {
        action: Option<DetailsAction>,
        texts: Vec<String>,
        text_rects: Vec<(String, egui::Rect)>,
        fills: Vec<egui::Color32>,
        palette: QbtPalette,
        commands: Vec<egui::OutputCommand>,
    }

    /// 以指定输入事件渲染一帧详情面板。
    fn run_frame(
        ctx: &egui::Context,
        details: Option<&TorrentDetails>,
        status: Option<&TorrentStatus>,
        tab: &mut DetailTab,
        events: Vec<egui::Event>,
    ) -> FrameResult {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(900.0, 600.0),
            )),
            events,
            ..Default::default()
        };
        let mut action = None;
        let mut palette = theme::palette(true);
        let output = ctx.run_ui(input, |ui| {
            palette = theme::current(ui);
            let mut speed_open = false;
            action = show_details_panel(ui, details, status, tab, &mut speed_open);
        });
        let mut texts = Vec::new();
        let mut text_rects = Vec::new();
        let mut fills = Vec::new();
        for clipped in &output.shapes {
            collect_shape_text(&clipped.shape, &mut texts);
            collect_text_rects(&clipped.shape, &mut text_rects);
            collect_rect_fills(&clipped.shape, &mut fills);
        }
        let commands = output.platform_output.commands.clone();
        output.drop_without_applying_deltas();
        FrameResult {
            action,
            texts,
            text_rects,
            fills,
            palette,
            commands,
        }
    }

    /// 按精确文本查找其形状矩形（取第一个匹配）。
    fn find_text_rect(rects: &[(String, egui::Rect)], needle: &str) -> Option<egui::Rect> {
        rects
            .iter()
            .find(|(text, _)| text == needle)
            .map(|(_, rect)| *rect)
    }

    /// 模拟一次完整鼠标点击（移动→按下→释放），返回释放帧结果。
    fn click_at(
        ctx: &egui::Context,
        details: Option<&TorrentDetails>,
        status: Option<&TorrentStatus>,
        tab: &mut DetailTab,
        pos: egui::Pos2,
    ) -> FrameResult {
        let _ = run_frame(
            ctx,
            details,
            status,
            tab,
            vec![egui::Event::PointerMoved(pos)],
        );
        let _ = run_frame(
            ctx,
            details,
            status,
            tab,
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        run_frame(
            ctx,
            details,
            status,
            tab,
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        )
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
            build_priority_action(&details, 0, FilePriority::Skip)
        else {
            panic!("expected SetFilePriorities action");
        };
        assert_eq!(priorities, vec![FilePriority::Skip, FilePriority::Low]);

        // 越界位置不 panic 且保持当前优先级。
        let DetailsAction::SetFilePriorities { priorities, .. } =
            build_priority_action(&details, 99, FilePriority::High)
        else {
            panic!("expected SetFilePriorities action");
        };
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
            let (action, texts, _, _) =
                render_panel_with_text(&ctx, Some(&details), Some(&status), &mut current);
            assert!(action.is_none());
            for label in [
                t(strings::DETAILS_TAB_GENERAL),
                t(strings::DETAILS_TAB_TRACKERS),
                t(strings::DETAILS_TAB_PEERS),
                t(strings::DETAILS_TAB_HTTP_SOURCES),
                t(strings::DETAILS_TAB_FILES),
            ] {
                assert_has(&texts, &label);
            }
            assert_has(&texts, &t(strings::DETAILS_SPEED_BUTTON));
        }

        // 常规页签：标签与真实值。
        let mut tab = DetailTab::General;
        let (_, texts, _, _) =
            render_panel_with_text(&ctx, Some(&details), Some(&status), &mut tab);
        for expected in [
            t_static(strings::DETAILS_LABEL_NAME),
            "sample",
            t_static(strings::DETAILS_LABEL_INFO_HASH),
            "abcdef0123456789",
            t_static(strings::DETAILS_LABEL_STATE),
            format::state_label(status.state),
            t_static(strings::DETAILS_LABEL_SAVE_PATH),
            r"C:\downloads",
            t_static(strings::DETAILS_LABEL_TOTAL_SIZE),
            "3.00 KiB",
            t_static(strings::DETAILS_LABEL_DOWNLOADED),
            "2.50 KiB",
            t_static(strings::DETAILS_LABEL_UPLOADED),
            "1.25 KiB",
            t_static(strings::DETAILS_LABEL_SELECTED_SIZE),
            t_static(strings::DETAILS_LABEL_SELECTED_DOWNLOADED),
            t_static(strings::DETAILS_LABEL_DOWNLOAD_RATE),
            "2.00 KiB/s",
            t_static(strings::DETAILS_LABEL_UPLOAD_RATE),
            "1.00 KiB/s",
            t_static(strings::DETAILS_LABEL_RATIO),
            "0.50",
            t_static(strings::DETAILS_LABEL_PIECES),
            "3/4",
            t_static(strings::DETAILS_LABEL_SEEDS_PEERS),
            "1/2",
            t_static(strings::DETAILS_LABEL_ERROR),
            "simulated error",
        ] {
            assert_has(&texts, expected);
        }

        // Peers 页签：列头、地址、进度与是否值。
        let mut tab = DetailTab::Peers;
        let (_, texts, _, _) =
            render_panel_with_text(&ctx, Some(&details), Some(&status), &mut tab);
        for expected in [
            t_static(strings::PEERS_COL_COUNTRY),
            t_static(strings::PEERS_COL_ADDR),
            t_static(strings::PEERS_COL_PORT),
            t_static(strings::PEERS_COL_CONNECTION),
            t_static(strings::PEERS_COL_FLAGS),
            t_static(strings::PEERS_COL_CLIENT),
            t_static(strings::PEERS_COL_PROGRESS),
            t_static(strings::PEERS_COL_DOWN_SPEED),
            t_static(strings::PEERS_COL_UP_SPEED),
            "127.0.0.1",
            "6881",
            t_static(strings::PEERS_CONNECTION_PEER),
            "2/4 (50.0%)",
        ] {
            assert_has(&texts, expected);
        }

        // HTTP 源页签：暂无 HTTP 源空态提示。
        let mut tab = DetailTab::HttpSources;
        let (_, texts, _, _) =
            render_panel_with_text(&ctx, Some(&details), Some(&status), &mut tab);
        assert_has(&texts, &t(strings::NO_HTTP_SOURCES));

        // Trackers 页签：URL 与 message。
        let mut tab = DetailTab::Trackers;
        let (_, texts, _, _) =
            render_panel_with_text(&ctx, Some(&details), Some(&status), &mut tab);
        for expected in [
            t_static(strings::TRACKER_COL_URL),
            t_static(strings::TRACKER_COL_MESSAGE),
            "udp://tracker.example:80/announce",
            "ok",
        ] {
            assert_has(&texts, expected);
        }

        // 文件页签：路径、大小、已下载/百分比与优先级文案。
        let mut tab = DetailTab::Files;
        let (_, texts, _, _) =
            render_panel_with_text(&ctx, Some(&details), Some(&status), &mut tab);
        for expected in [
            t_static(strings::FILES_COL_PATH),
            t_static(strings::FILES_COL_SIZE),
            t_static(strings::FILES_COL_DOWNLOADED),
            t_static(strings::FILES_COL_PRIORITY),
            "movie/file1.bin",
            "movie/file2.bin",
            "1.00 KiB",
            "2.00 KiB",
            "512 B (50.0%)",
            "2.00 KiB (100.0%)",
            t_static(strings::PRIORITY_NORMAL),
            t_static(strings::PRIORITY_LOW),
        ] {
            assert_has(&texts, expected);
        }

        // 分片页签：摘要文本 + 已拥有/未拥有色块均已按主题配色绘制。
        let mut tab = DetailTab::Pieces;
        let (_, texts, fills, palette) =
            render_panel_with_text(&ctx, Some(&details), Some(&status), &mut tab);
        assert_has(&texts, &strings::pieces_summary(3, 4));
        let full_cells = fills
            .iter()
            .filter(|&&fill| fill == palette.accent)
            .count();
        let empty_cells = fills
            .iter()
            .filter(|&&fill| fill == palette.border)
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
            let (_, texts, _, _) = render_panel_with_text(&ctx, None, None, &mut current);
            match tab {
                DetailTab::General => {
                    assert_has(&texts, &t(strings::DETAILS_LABEL_NAME));
                    assert_has(&texts, &t(strings::DETAILS_LABEL_TOTAL_SIZE));
                    assert_has(&texts, &t(strings::EMPTY_VALUE));
                }
                DetailTab::Peers => assert_has(&texts, &t(strings::NO_PEERS)),
                DetailTab::Trackers => assert_has(&texts, &t(strings::NO_TRACKERS)),
                DetailTab::HttpSources => assert_has(&texts, &t(strings::NO_HTTP_SOURCES)),
                DetailTab::Files => assert_has(&texts, &t(strings::NO_FILES)),
                DetailTab::Pieces => assert_has(&texts, &t(strings::NO_PIECE_MAP)),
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
            (DetailTab::Peers, t(strings::NO_PEERS)),
            (DetailTab::Trackers, t(strings::NO_TRACKERS)),
            (DetailTab::HttpSources, t(strings::NO_HTTP_SOURCES)),
            (DetailTab::Files, t(strings::NO_FILES)),
            (DetailTab::Pieces, t(strings::NO_PIECE_MAP)),
        ] {
            let mut current = tab;
            let (_, texts, _, _) =
                render_panel_with_text(&ctx, Some(&magnet), Some(&magnet_status), &mut current);
            assert_has(&texts, &expected);
        }
        let mut pieces_tab = DetailTab::Pieces;
        let (_, texts, _, _) =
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
        let (action, texts, _, _) =
            render_panel_with_text(&ctx, Some(&large), Some(&status), &mut tab);
        assert!(action.is_none());
        assert_has(&texts, &t(strings::FILES_COL_PRIORITY));
        assert_has(&texts, "big/file-0000.bin");
        // 虚拟化：仅可见行被实例化，末尾行不在本帧输出中。
        assert_lacks(&texts, "big/file-1999.bin");

        tab = DetailTab::Peers;
        let (_, texts, _, _) = render_panel_with_text(&ctx, Some(&large), Some(&status), &mut tab);
        assert_has(&texts, &t(strings::PEERS_COL_ADDR));
        assert_has(&texts, "10.0.0.0");
        assert_lacks(&texts, "10.0.1.243");

        tab = DetailTab::Trackers;
        let (_, texts, _, _) = render_panel_with_text(&ctx, Some(&large), Some(&status), &mut tab);
        assert_has(&texts, &t(strings::TRACKER_COL_URL));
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
                t(strings::DETAILS_TAB_GENERAL),
                t(strings::DETAILS_TAB_TRACKERS),
                t(strings::DETAILS_TAB_PEERS),
                t(strings::DETAILS_TAB_HTTP_SOURCES),
                t(strings::DETAILS_TAB_FILES),
            ]
        );
    }

    #[test]
    fn general_tab_shows_seeding_label_for_completed_state() {
        let ctx = egui::Context::default();
        let details = sample_details(TorrentId(41));
        let mut status = sample_status(TorrentId(41));
        status.state = crate::session::TorrentState::Completed;
        let mut tab = DetailTab::General;
        let (_, texts, _, _) =
            render_panel_with_text(&ctx, Some(&details), Some(&status), &mut tab);
        assert_has(&texts, &t(strings::STATE_SEEDING));
        assert_lacks(&texts, &t(strings::STATE_COMPLETED));
    }

    #[test]
    fn tab_click_switches_selected_tab() {
        let ctx = egui::Context::default();
        let details = sample_details(TorrentId(42));
        let status = sample_status(TorrentId(42));
        let mut tab = DetailTab::General;

        // 预热两帧，获取页签文本矩形；点击 Tracker 页签文本中心。
        let _ = run_frame(&ctx, Some(&details), Some(&status), &mut tab, vec![]);
        let warm = run_frame(&ctx, Some(&details), Some(&status), &mut tab, vec![]);
        let trackers_rect = find_text_rect(&warm.text_rects, &t(strings::DETAILS_TAB_TRACKERS))
            .expect("trackers tab label should be laid out");
        let frame = click_at(
            &ctx,
            Some(&details),
            Some(&status),
            &mut tab,
            trackers_rect.center(),
        );
        assert_eq!(tab, DetailTab::Trackers);
        assert!(frame.action.is_none());
        assert_has(&frame.texts, &t(strings::TRACKER_COL_URL));

        // 再点击节点页签，确认可继续切换。
        let warm = run_frame(&ctx, Some(&details), Some(&status), &mut tab, vec![]);
        let peers_rect = find_text_rect(&warm.text_rects, &t(strings::DETAILS_TAB_PEERS))
            .expect("peers tab label should be laid out");
        let _ = click_at(
            &ctx,
            Some(&details),
            Some(&status),
            &mut tab,
            peers_rect.center(),
        );
        assert_eq!(tab, DetailTab::Peers);
    }

    #[test]
    fn tab_bar_paints_selected_background_and_accent_underline_in_both_themes() {
        for (preference, dark_mode) in [
            (egui::ThemePreference::Dark, true),
            (egui::ThemePreference::Light, false),
        ] {
            let ctx = egui::Context::default();
            ctx.set_theme(preference);
            let palette = theme::palette(dark_mode);
            let details = sample_details(TorrentId(43));
            let status = sample_status(TorrentId(43));
            let mut tab = DetailTab::General;
            let _ = run_frame(&ctx, Some(&details), Some(&status), &mut tab, vec![]);
            let frame = run_frame(&ctx, Some(&details), Some(&status), &mut tab, vec![]);
            assert_eq!(frame.palette, palette, "theme {preference:?}");
            // 页签栏整行底色、选中页签高亮底色与 2px accent 下划线均已绘制。
            assert!(
                frame.fills.iter().any(|&fill| fill == palette.details_tab_bg),
                "missing tab bar background for {preference:?}"
            );
            assert!(
                frame
                    .fills
                    .iter()
                    .any(|&fill| fill == palette.details_tab_selected_bg),
                "missing selected tab background for {preference:?}"
            );
            assert!(
                frame.fills.iter().any(|&fill| fill == palette.accent),
                "missing accent underline for {preference:?}"
            );
            // 双主题下其余页签渲染均不 panic。
            for candidate in DetailTab::ALL {
                let mut current = candidate;
                let (action, texts, _, _) =
                    render_panel_with_text(&ctx, Some(&details), Some(&status), &mut current);
                assert!(action.is_none());
                assert_has(&texts, &t(strings::DETAILS_TAB_GENERAL));
            }
        }
    }

    #[test]
    fn list_tabs_paint_header_and_zebra_row_backgrounds() {
        let ctx = egui::Context::default();
        let mut details = sample_details(TorrentId(44));
        details.peers.push(PeerDetails {
            addr: "127.0.0.1:6882".parse().expect("valid socket addr"),
            pieces_have: 4,
            total_pieces: 4,
            is_seed: true,
            is_choked: true,
            am_choking: false,
            ..Default::default()
        });
        details.trackers.push(TrackerDetails {
            url: "udp://tracker2.example:80/announce".to_owned(),
            message: String::new(),
        });
        let status = sample_status(TorrentId(44));
        for tab in [DetailTab::Peers, DetailTab::Trackers, DetailTab::Files] {
            let mut current = tab;
            let frame = run_frame(&ctx, Some(&details), Some(&status), &mut current, vec![]);
            let palette = frame.palette;
            assert!(
                frame.fills.iter().any(|&fill| fill == palette.header_bg),
                "missing header background on {tab:?}"
            );
            assert!(
                frame.fills.iter().any(|&fill| fill == palette.border),
                "missing header border on {tab:?}"
            );
            assert!(
                frame.fills.iter().any(|&fill| fill == palette.base_bg),
                "missing base row background on {tab:?}"
            );
            assert!(
                frame.fills.iter().any(|&fill| fill == palette.alt_row_bg),
                "missing alternating row background on {tab:?}"
            );
        }
    }

    #[test]
    fn batch_priority_action_sets_every_file_to_same_priority() {
        let details = sample_details(TorrentId(11));
        for priority in PRIORITY_OPTIONS {
            let DetailsAction::SetFilePriorities { id, priorities } =
                build_batch_priority_action(&details, priority)
            else {
                panic!("expected SetFilePriorities action");
            };
            assert_eq!(id, TorrentId(11));
            assert_eq!(priorities.len(), details.files.len());
            assert!(
                priorities.iter().all(|value| *value == priority),
                "all files must be set to {priority:?}"
            );
        }
    }

    #[test]
    fn piece_cell_groups_keep_ranges_counts_and_tooltip_text() {
        // 不超过上限：逐片成组，区间为单分片。
        let owned = [true, false, true];
        let groups = piece_cell_groups(&owned, 2048);
        assert_eq!(groups.len(), 3);
        assert_eq!((groups[0].start, groups[0].end, groups[0].owned, groups[0].total), (0, 1, 1, 1));
        assert!((groups[0].ratio - 1.0).abs() < 1e-6);
        assert_eq!((groups[1].start, groups[1].end, groups[1].owned, groups[1].total), (1, 2, 0, 1));
        assert_eq!(groups[1].ratio, 0.0);
        assert_eq!(
            piece_cell_tooltip(&groups[0]),
            strings::piece_tooltip_single(1, true)
        );
        assert_eq!(
            piece_cell_tooltip(&groups[1]),
            strings::piece_tooltip_single(2, false)
        );

        // 聚合：10 片分 4 组（2/3/2/3），校验区间、计数与提示文案。
        let owned: Vec<bool> = vec![
            true, true, // 组 0：[0,2) 2/2
            true, true, false, // 组 1：[2,5) 2/3
            false, true, // 组 2：[5,7) 1/2
            false, false, false, // 组 3：[7,10) 0/3
        ];
        let groups = piece_cell_groups(&owned, 4);
        assert_eq!(groups.len(), 4);
        assert_eq!((groups[0].start, groups[0].end, groups[0].owned, groups[0].total), (0, 2, 2, 2));
        assert_eq!((groups[1].start, groups[1].end, groups[1].owned, groups[1].total), (2, 5, 2, 3));
        assert_eq!((groups[2].start, groups[2].end, groups[2].owned, groups[2].total), (5, 7, 1, 2));
        assert_eq!((groups[3].start, groups[3].end, groups[3].owned, groups[3].total), (7, 10, 0, 3));
        let tooltip = piece_cell_tooltip(&groups[1]);
        assert!(tooltip.contains("分片 #3–#5"), "tooltip={tooltip}");
        assert!(tooltip.contains("已完成 2/3"), "tooltip={tooltip}");
        assert!(tooltip.contains("66.7%"), "tooltip={tooltip}");
    }

    #[test]
    fn copy_feedback_visible_only_within_window() {
        let base = Instant::now();
        assert!(!copy_feedback_visible(None, base));
        assert!(copy_feedback_visible(Some(base), base + Duration::from_secs(1)));
        assert!(copy_feedback_visible(
            Some(base),
            base + COPY_FEEDBACK_WINDOW
        ));
        assert!(!copy_feedback_visible(
            Some(base),
            base + COPY_FEEDBACK_WINDOW + Duration::from_millis(1)
        ));
    }

    #[test]
    fn polish_controls_render_on_general_files_and_pieces_tabs() {
        let ctx = egui::Context::default();
        let details = sample_details(TorrentId(1));
        let status = sample_status(TorrentId(1));

        // 常规页签：信息哈希与保存路径各有一个复制按钮（共 2 个）。
        let mut tab = DetailTab::General;
        let frame = run_frame(&ctx, Some(&details), Some(&status), &mut tab, vec![]);
        assert_eq!(
            frame
                .texts
                .iter()
                .filter(|text| *text == t_static(strings::DETAILS_COPY_BUTTON))
                .count(),
            2
        );

        // 文件页签：批量设置标题与四个“全部…”按钮。
        let mut tab = DetailTab::Files;
        let frame = run_frame(&ctx, Some(&details), Some(&status), &mut tab, vec![]);
        for expected in [
            t(strings::FILES_BATCH_TITLE),
            t(strings::FILES_BATCH_SKIP),
            t(strings::FILES_BATCH_LOW),
            t(strings::FILES_BATCH_NORMAL),
            t(strings::FILES_BATCH_HIGH),
        ] {
            assert_has(&frame.texts, &expected);
        }

        // 分片页签：颜色图例标题与三档说明。
        let mut tab = DetailTab::Pieces;
        let frame = run_frame(&ctx, Some(&details), Some(&status), &mut tab, vec![]);
        for expected in [
            t(strings::PIECE_LEGEND_TITLE),
            t(strings::PIECE_LEGEND_EMPTY),
            t(strings::PIECE_LEGEND_PARTIAL),
            t(strings::PIECE_LEGEND_FULL),
        ] {
            assert_has(&frame.texts, &expected);
        }
    }

    #[test]
    fn batch_normal_button_click_emits_full_priority_action() {
        let ctx = egui::Context::default();
        let details = sample_details(TorrentId(11));
        let status = sample_status(TorrentId(11));
        let mut tab = DetailTab::Files;

        // 预热两帧完成布局，再从文本形状取按钮中心坐标。
        let _ = run_frame(&ctx, Some(&details), Some(&status), &mut tab, vec![]);
        let warm = run_frame(&ctx, Some(&details), Some(&status), &mut tab, vec![]);
        let rect = find_text_rect(&warm.text_rects, &t(strings::FILES_BATCH_NORMAL))
            .expect("batch normal button should be laid out");
        let frame = click_at(
            &ctx,
            Some(&details),
            Some(&status),
            &mut tab,
            rect.center(),
        );
        let Some(DetailsAction::SetFilePriorities { id, priorities }) = frame.action else {
            panic!("expected batch SetFilePriorities action, got {:?}", frame.action);
        };
        assert_eq!(id, TorrentId(11));
        assert_eq!(priorities, vec![FilePriority::Normal, FilePriority::Normal]);
    }

    #[test]
    fn copy_hash_button_click_emits_clipboard_command_and_feedback() {
        let ctx = egui::Context::default();
        let details = sample_details(TorrentId(12));
        let status = sample_status(TorrentId(12));
        let mut tab = DetailTab::General;

        let _ = run_frame(&ctx, Some(&details), Some(&status), &mut tab, vec![]);
        let warm = run_frame(&ctx, Some(&details), Some(&status), &mut tab, vec![]);
        // 常规页签按行序渲染：第一个“复制”按钮属于信息哈希行。
        let copy_rects: Vec<egui::Rect> = warm
            .text_rects
            .iter()
            .filter(|(text, _)| text.as_str() == t_static(strings::DETAILS_COPY_BUTTON))
            .map(|(_, rect)| *rect)
            .collect();
        assert_eq!(copy_rects.len(), 2, "expected hash + path copy buttons");
        let frame = click_at(
            &ctx,
            Some(&details),
            Some(&status),
            &mut tab,
            copy_rects[0].center(),
        );
        assert!(
            frame.commands.contains(&egui::OutputCommand::CopyText(
                "abcdef0123456789".to_owned()
            )),
            "expected CopyText command, got {:?}",
            frame.commands
        );

        // 下一帧页内出现“已复制”反馈（不依赖 app.rs toast）。
        let after = run_frame(&ctx, Some(&details), Some(&status), &mut tab, vec![]);
        assert_has(&after.texts, &t(strings::DETAILS_COPIED));
    }

    #[test]
    fn tooltip_strings_carry_exact_bytes_and_piece_range() {
        let tip = strings::file_downloaded_tooltip(512, 1024);
        assert!(tip.contains("512 / 1024 字节"), "tip={tip}");
        assert!(tip.contains("50.0%"), "tip={tip}");

        assert_eq!(
            strings::piece_tooltip_single(3, true),
            "分片 #3：已完成"
        );
        let range = strings::piece_tooltip_range(1, 8, 7, 8);
        assert!(range.contains("分片 #1–#8"), "range={range}");
        assert!(range.contains("已完成 7/8"), "range={range}");
        assert!(range.contains("87.5%"), "range={range}");
    }

    #[test]
    fn speed_button_toggles_speed_strip_and_renders_rates() {
        let ctx = egui::Context::default();
        let details = sample_details(TorrentId(51));
        let status = sample_status(TorrentId(51));
        let mut tab = DetailTab::General;
        let mut speed_open = false;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(900.0, 600.0),
            )),
            ..Default::default()
        };

        // 初始关闭：速度面板不渲染。
        let mut texts = Vec::new();
        let mut text_rects = Vec::new();
        for _ in 0..2 {
            let output = ctx.run_ui(input.clone(), |ui| {
                show_details_panel(ui, Some(&details), Some(&status), &mut tab, &mut speed_open);
            });
            texts.clear();
            text_rects.clear();
            for clipped in &output.shapes {
                collect_shape_text(&clipped.shape, &mut texts);
                collect_text_rects(&clipped.shape, &mut text_rects);
            }
            output.drop_without_applying_deltas();
        }
        assert!(!speed_open);
        assert_has(&texts, &t(strings::DETAILS_SPEED_BUTTON));
        assert_lacks(&texts, &t(strings::DETAILS_SPEED_TITLE));
        assert_lacks(&texts, &t(strings::DETAILS_SPEED_EMPTY));

        // 点击“速度”按钮：展开速度面板并显示上下行速率。
        let speed_rect =
            find_text_rect(&text_rects, &t(strings::DETAILS_SPEED_BUTTON)).expect("speed button rect");
        let pos = speed_rect.center();
        let events = [
            vec![egui::Event::PointerMoved(pos)],
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        ];
        for event in events {
            let output = ctx.run_ui(
                egui::RawInput {
                    events: event,
                    ..input.clone()
                },
                |ui| {
                    show_details_panel(
                        ui,
                        Some(&details),
                        Some(&status),
                        &mut tab,
                        &mut speed_open,
                    );
                },
            );
            output.drop_without_applying_deltas();
        }
        assert!(speed_open, "clicking 速度 should open the speed strip");
        let output = ctx.run_ui(input.clone(), |ui| {
            show_details_panel(ui, Some(&details), Some(&status), &mut tab, &mut speed_open);
        });
        let mut open_texts = Vec::new();
        for clipped in &output.shapes {
            collect_shape_text(&clipped.shape, &mut open_texts);
        }
        output.drop_without_applying_deltas();
        assert_has(&open_texts, &t(strings::DETAILS_SPEED_TITLE));
        let line = format!(
            "{}: {}    {}: {}",
            t(strings::DETAILS_SPEED_DOWNLOAD),
            format::format_rate(status.download_rate),
            t(strings::DETAILS_SPEED_UPLOAD),
            format::format_rate(status.upload_rate),
        );
        assert_has(&open_texts, &line);

        // 再次点击关闭速度面板。
        for event in [
            vec![egui::Event::PointerMoved(pos)],
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        ] {
            let output = ctx.run_ui(
                egui::RawInput {
                    events: event,
                    ..input.clone()
                },
                |ui| {
                    show_details_panel(
                        ui,
                        Some(&details),
                        Some(&status),
                        &mut tab,
                        &mut speed_open,
                    );
                },
            );
            output.drop_without_applying_deltas();
        }
        assert!(!speed_open, "second click should close the speed strip");

        // 无速度数据时展开显示空态文案。
        let mut idle = status.clone();
        idle.download_rate = 0;
        idle.upload_rate = 0;
        idle.downloaded = 0;
        idle.uploaded = 0;
        let mut open = true;
        let output = ctx.run_ui(input, |ui| {
            show_details_panel(ui, Some(&details), Some(&idle), &mut tab, &mut open);
        });
        let mut idle_texts = Vec::new();
        for clipped in &output.shapes {
            collect_shape_text(&clipped.shape, &mut idle_texts);
        }
        output.drop_without_applying_deltas();
        assert_has(&idle_texts, &t(strings::DETAILS_SPEED_TITLE));
        assert_has(&idle_texts, &t(strings::DETAILS_SPEED_EMPTY));
    }

    #[test]
    fn peer_flags_and_connection_labels_cover_seed_and_transport_variants() {
        assert_eq!(peer_connection_label(true), t(strings::PEERS_CONNECTION_SEED));
        assert_eq!(peer_connection_label(false), t(strings::PEERS_CONNECTION_PEER));

        let peer = PeerDetails {
            addr: "10.0.0.1:51413".parse().expect("valid socket addr"),
            transport: crate::session::Transport::Utp,
            encrypted: true,
            source: crate::session::PeerSource::Dht,
            is_choked: true,
            am_choking: true,
            ..Default::default()
        };
        let (short, full) = peer_flags(&peer);
        assert!(short.contains('u'), "short={short}");
        assert!(short.contains('E'), "short={short}");
        assert!(short.contains('D'), "short={short}");
        assert!(short.contains('K'), "short={short}");
        assert!(short.contains('C'), "short={short}");
        assert!(full.contains("uTP"), "full={full}");

        let bare = PeerDetails {
            addr: "10.0.0.2:51413".parse().expect("valid socket addr"),
            source: crate::session::PeerSource::Tracker,
            ..Default::default()
        };
        let (short, full) = peer_flags(&bare);
        assert_eq!(short, t(strings::EMPTY_VALUE));
        assert!(full.is_empty());
    }
}
