//! 虚拟化任务列表：固定表头、点击表头排序、多选与右键菜单。

use eframe::egui;
use egui_extras::{Column, TableBuilder};

use crate::session::{TorrentId, TorrentState, TorrentStatus};

use super::format;
use super::state::{
    NavDirection, SelectModifiers, SelectionState, SortColumn, SortDirection, SortSpec,
    keyboard_target_index, next_sort,
};
use super::strings;
use super::theme::{self, QbtPalette};
use super::i18n::{t, t_static};

/// 数据行内部高度（不含 cell margin）。
const ROW_HEIGHT: f32 = 24.0;
/// 表头内部高度（表头单行显示时）。
const HEADER_HEIGHT: f32 = 22.0;
/// 表头内部高度（表头需要换行显示时）：两行 13px 文字加少量行距。
///
/// 宽度不足时表头文字换行而不是被截断，此高度保证换行后的两行都完整可见。
const HEADER_HEIGHT_WRAPPED: f32 = 34.0;
/// 表头排序箭头与标题之间的固定间距（箭头作为独立小部件，不占用标题文本宽度）。
const HEADER_ARROW_GAP: f32 = 2.0;
/// 表头文字左右各预留的余量（像素）。
///
/// 表头宽度按当前字体实测文字宽度后叠加该余量，保证文字完整显示且不贴单元格边缘。
const HEADER_TEXT_PADDING: f32 = 4.0;

// 列宽（内部宽度，不含 cell margin）。按 qBittorrent 默认 10 列顺序：
// 名称、大小、进度、状态、种子、连接、下载速度、上传速度、剩余时间、分享率。
// 最小宽度按中文表头在 13px 字号下的完整显示宽度设定（拖拽分隔线时也不会截断表头）；
// 默认宽度在最小宽度之上留出拖拽余量。最小宽度合计 562 + 10 列水平内边距 40 = 602 px，
// 可在最小窗口（800 px，中央列表约 624 px 可用宽度）完整容纳。
const COL_NAME_MIN_WIDTH: f32 = 84.0;
const COL_SIZE_WIDTH: f32 = 70.0;
const COL_PROGRESS_WIDTH: f32 = 64.0;
const COL_STATE_WIDTH: f32 = 64.0;
const COL_SEEDS_WIDTH: f32 = 56.0;
const COL_PEERS_WIDTH: f32 = 48.0;
const COL_DOWN_SPEED_WIDTH: f32 = 72.0;
const COL_UP_SPEED_WIDTH: f32 = 72.0;
const COL_ETA_WIDTH: f32 = 70.0;
const COL_RATIO_WIDTH: f32 = 54.0;
/// 类别列默认宽度（内部宽度）。
const COL_CATEGORY_WIDTH: f32 = 56.0;
/// 标签列默认宽度（内部宽度）。
const COL_TAGS_WIDTH: f32 = 64.0;
/// 列数（与 [`columns`] 一致）；索引 0 为名称列，末尾为标签列。
const COLUMN_COUNT: usize = 12;
/// 列分隔线拖拽手柄的水平命中半径（像素）。
const RESIZE_HANDLE_HALF_WIDTH: f32 = 4.0;
/// 各列硬性下限宽度（内部宽度，不含 cell margin）。
///
/// 这是列宽的绝对下限：低于该值时表头文字换行显示（仍完整可见），不会被截断。
/// 表头“单行完整显示”所需的宽度由 natural_column_widths 按当前字体实测得到。
const COLUMN_MIN_WIDTHS: [f32; COLUMN_COUNT] = [
    56.0, // 名称
    52.0, // 选定大小
    46.0, // 进度
    48.0, // 状态
    42.0, // 做种数
    40.0, // 用户
    52.0, // 下载速度
    52.0, // 上传速度
    52.0, // 剩余时间
    44.0, // 分享率
    32.0, // 类别
    32.0, // 标签
];
/// 各列默认宽度（内部宽度）；名称列实际宽度由剩余可用空间动态填充。
const DEFAULT_COLUMN_WIDTHS: [f32; COLUMN_COUNT] = [
    COL_NAME_MIN_WIDTH,
    COL_SIZE_WIDTH,
    COL_PROGRESS_WIDTH,
    COL_STATE_WIDTH,
    COL_SEEDS_WIDTH,
    COL_PEERS_WIDTH,
    COL_DOWN_SPEED_WIDTH,
    COL_UP_SPEED_WIDTH,
    COL_ETA_WIDTH,
    COL_RATIO_WIDTH,
    COL_CATEGORY_WIDTH,
    COL_TAGS_WIDTH,
];
/// 单元格内边距：水平 2 / 垂直 2（紧凑布局，为 10 列腾出空间）。
const CELL_MARGIN: egui::Margin = egui::Margin::symmetric(2, 2);

/// 表格交互产生的动作；由 `TorrentApp` 转换为会话命令。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TableAction {
    Pause(TorrentId),
    Resume(TorrentId),
    Recheck(TorrentId),
    Remove(Vec<TorrentId>),
    /// 设置类别（作用于当前选择集，由 UI 打开对话框收集类别名）。
    SetCategory(Vec<TorrentId>),
    /// 添加标签（作用于当前选择集，由 UI 打开对话框收集标签列表）。
    AddTags(Vec<TorrentId>),
    /// 移除标签（作用于当前选择集，由 UI 打开对话框选择要移除的标签）。
    RemoveTags(Vec<TorrentId>),
}

/// 各列表头文案与对应排序列（顺序与 `columns` 一致）。
///
/// 表头文案随界面语言变化，因此按当前语言在每帧解析（不能用 `const` 固化）。
fn columns() -> [(&'static str, SortColumn); 12] {
    [
        (t_static(strings::COL_NAME), SortColumn::Name),
        (t_static(strings::COL_SIZE), SortColumn::Size),
        (t_static(strings::COL_PROGRESS), SortColumn::Progress),
        (t_static(strings::COL_STATE), SortColumn::State),
        (t_static(strings::COL_SEEDS), SortColumn::Seeds),
        (t_static(strings::COL_PEERS), SortColumn::Peers),
        (t_static(strings::COL_DOWN_SPEED), SortColumn::DownSpeed),
        (t_static(strings::COL_UP_SPEED), SortColumn::UpSpeed),
        (t_static(strings::COL_ETA), SortColumn::Eta),
        (t_static(strings::COL_RATIO), SortColumn::Ratio),
        (t_static(strings::COL_CATEGORY), SortColumn::Category),
        (t_static(strings::COL_TAGS), SortColumn::Tags),
    ]
}

/// 表头标题在当前字体下的实测宽度（像素）。
///
/// 表头文案随界面语言变化（中文与英文长度不同），字体也可能由系统回退提供，
/// 因此不能只依赖硬编码的宽度估计：这里按当前语言、当前字体实测，
/// 作为“表头文字完整显示”契约的依据。
fn header_title_width(ui: &egui::Ui, title: &str) -> f32 {
    let font_id = egui::TextStyle::Body.resolve(ui.style());
    ui.painter()
        .layout_no_wrap(title.to_owned(), font_id, egui::Color32::PLACEHOLDER)
        .size()
        .x
}

/// 各列的自然宽度：实测表头文字宽度 + 余量，且不小于硬性下限。
///
/// 排序列还要为排序箭头预留空间，否则箭头会把标题挤出单元格。
fn natural_column_widths(
    ui: &egui::Ui,
    sorted: Option<(SortColumn, SortDirection)>,
) -> [f32; COLUMN_COUNT] {
    let mut natural = COLUMN_MIN_WIDTHS;
    for (index, (title, column)) in columns().iter().enumerate() {
        let mut needed = header_title_width(ui, title) + HEADER_TEXT_PADDING;
        if let Some((active, direction)) = sorted
            && *column == active
        {
            needed += header_title_width(ui, sort_arrow_glyph(direction)) + HEADER_ARROW_GAP;
        }
        natural[index] = natural[index].max(needed);
    }
    natural
}

/// 右键菜单条目顺序（qBittorrent 风格：开始/暂停/重新校验 → 删除 → 复制名称 → 全选）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ContextMenuEntry {
    Resume,
    Pause,
    Recheck,
    Separator,
    SetCategory,
    AddTags,
    RemoveTags,
    Remove,
    CopyName,
    SelectAll,
}

const CONTEXT_MENU_LAYOUT: [ContextMenuEntry; 13] = [
    ContextMenuEntry::Resume,
    ContextMenuEntry::Pause,
    ContextMenuEntry::Recheck,
    ContextMenuEntry::Separator,
    ContextMenuEntry::SetCategory,
    ContextMenuEntry::AddTags,
    ContextMenuEntry::RemoveTags,
    ContextMenuEntry::Separator,
    ContextMenuEntry::Remove,
    ContextMenuEntry::Separator,
    ContextMenuEntry::CopyName,
    ContextMenuEntry::Separator,
    ContextMenuEntry::SelectAll,
];

/// 列宽状态在 egui 临时内存中的键（进程内跨帧保留用户拖拽结果）。
fn column_widths_id() -> egui::Id {
    egui::Id::unique("rust_torrent.task_table.column_widths")
}

/// 当前表格可用于列内容的内部总宽：与 egui_extras 的内部口径一致，
/// 扣除外框描边、纵向滚动条预留宽度与全部列的 cell margin。
fn table_columns_available_width(ui: &egui::Ui) -> f32 {
    let inset = ui.visuals().table.outer_stroke.width;
    let scrollbar = ui.spacing().scroll.allocated_width();
    let spacing = CELL_MARGIN.sum().x * COLUMN_COUNT as f32;
    (ui.available_width() - 2.0 * inset - scrollbar - spacing).max(0.0)
}

/// 把列宽调整为恰好填满可用宽度：名称列吸收剩余宽度；空间不足时从最右列起
/// 依次收缩（先收到自然宽度，仍不足再收到硬性下限），使最小窗口下表头文字依旧完整显示。
///
/// - natural 为各列的自然宽度（实测表头文字宽度）：列宽不会被压到该宽度以下，
///   因此表头文字始终有足够空间完整显示；
/// - 极端情况下（自然宽度之和超过可用宽度）允许继续收缩到 COLUMN_MIN_WIDTHS，
///   此时表头文字换行显示而不是被截断。
fn fit_column_widths(
    widths: &mut [f32; COLUMN_COUNT],
    available: f32,
    natural: &[f32; COLUMN_COUNT],
) {
    let others: f32 = widths[1..].iter().sum();
    widths[0] = (available - others).max(COLUMN_MIN_WIDTHS[0]);
    let mut excess = widths.iter().sum::<f32>() - available;
    if excess > 0.0 {
        // 第一轮：收缩到自然宽度（表头仍为单行完整显示）。
        for index in (1..COLUMN_COUNT).rev() {
            let target = natural[index].max(COLUMN_MIN_WIDTHS[index]);
            let shrinkable = (widths[index] - target).max(0.0);
            let shrink = shrinkable.min(excess);
            widths[index] -= shrink;
            excess -= shrink;
            if excess <= 0.0 {
                break;
            }
        }
    }
    if excess > 0.0 {
        // 第二轮：仍不足时收缩到硬性下限（表头换行显示，不会被截断）。
        for index in (1..COLUMN_COUNT).rev() {
            let shrinkable = (widths[index] - COLUMN_MIN_WIDTHS[index]).max(0.0);
            let shrink = shrinkable.min(excess);
            widths[index] -= shrink;
            excess -= shrink;
            if excess <= 0.0 {
                break;
            }
        }
    }
}

/// 读取并校正列宽：过滤非有限值/低于下限宽度的脏数据，再按本帧可用宽度重新填充。
fn load_column_widths(
    ui: &egui::Ui,
    available: f32,
    natural: &[f32; COLUMN_COUNT],
) -> [f32; COLUMN_COUNT] {
    let mut widths = ui
        .ctx()
        .data(|data| data.get_temp::<[f32; COLUMN_COUNT]>(column_widths_id()))
        .unwrap_or(DEFAULT_COLUMN_WIDTHS);
    for (index, width) in widths.iter_mut().enumerate() {
        if !width.is_finite() {
            *width = DEFAULT_COLUMN_WIDTHS[index];
        }
        *width = width.max(COLUMN_MIN_WIDTHS[index]);
    }
    fit_column_widths(&mut widths, available, natural);
    widths
}

/// 将本帧列宽写回 egui 临时内存，供下一帧（以及后续拖拽）使用。
fn store_column_widths(ui: &egui::Ui, widths: [f32; COLUMN_COUNT]) {
    ui.ctx()
        .data_mut(|data| data.insert_temp(column_widths_id(), widths));
}

/// 拖拽第 `boundary` 条列分隔线（位于第 `boundary` 列右侧）：按 Excel 习惯让分隔线
/// 跟随指针——向左拖时左侧列收窄（不窄于该列下限），空出的宽度补给右侧相邻列；
/// 向右拖时左侧列变宽，从右侧相邻列起依次让出宽度（相邻列到下限后由更右侧的列继续
/// 让出，直到指针位置或右侧全部到达下限）。拖拽过程中其余无关列宽保持不变。
///
/// 名称列（索引 0）是自适应剩余宽度的列：其宽度由 `fit_column_widths` 在下一帧重算，
/// 因此向右拖时压缩右侧列即可让名称列变宽，向左拖时扩充右侧相邻列即可让名称列变窄。
/// 返回实际生效的宽度变化（受各列下限限制）。
///
/// `floor` 为各列的宽度下限：使用实测的自然宽度（表头文字完整显示所需的宽度），
/// 保证用户拖拽也不会把表头压到文字宽度以下。
fn resize_column_widths(
    widths: &mut [f32; COLUMN_COUNT],
    boundary: usize,
    delta: f32,
    floor: &[f32; COLUMN_COUNT],
) -> f32 {
    if boundary + 1 >= COLUMN_COUNT || !delta.is_finite() || delta == 0.0 {
        return 0.0;
    }
    if delta > 0.0 {
        let mut remaining = delta;
        let mut absorbed = 0.0;
        for index in boundary + 1..COLUMN_COUNT {
            let shrinkable = (widths[index] - floor[index]).max(0.0);
            let shrink = shrinkable.min(remaining);
            widths[index] -= shrink;
            remaining -= shrink;
            absorbed += shrink;
            if remaining <= 0.0 {
                break;
            }
        }
        if boundary > 0 {
            widths[boundary] += absorbed;
        }
        absorbed
    } else {
        let shrinkable = (widths[boundary] - floor[boundary]).max(0.0);
        let shrink = (-delta).min(shrinkable);
        if boundary == 0 {
            // 名称列宽度在下一帧由剩余空间重算，这里扩大相邻列使其相应收窄。
            widths[1] += shrink;
        } else {
            widths[boundary] -= shrink;
            widths[boundary + 1] += shrink;
        }
        -shrink
    }
}

/// 渲染任务表格（空结果时显示默认空提示）。
///
/// 签名与行为保持不变，委托给 [`show_task_table_with_empty_hint`]，空列表使用
/// [`t(strings::EMPTY_TORRENT_LIST)`]。
pub fn show_task_table(
    ui: &mut egui::Ui,
    rows: &[TorrentStatus],
    selection: &mut SelectionState,
    sort: &mut Option<SortSpec>,
) -> Vec<TableAction> {
    show_task_table_with_empty_hint(
        ui,
        rows,
        selection,
        sort,
        &t(strings::EMPTY_TORRENT_LIST),
    )
}

/// 渲染任务表格，空结果时仍渲染可点击排序的表头并显示调用方提供的 `empty_hint`。
///
/// 与 [`show_task_table`] 的区别仅在于空列表提示文案（例如库为空与筛选无结果使用不同文案）；
/// 空列表时返回空动作，但表头依旧可点击切换排序。
///
/// - 使用 `egui_extras::TableBuilder` 的 `body.rows` 虚拟化，仅渲染可见行；
/// - 表头固定且可点击排序（同列切换升降序，异列设为升序并写回 `sort`）；
/// - 行单击按 `SelectModifiers` 更新 `selection`，双击仅选中该行；
/// - 右键先更新选择再弹出菜单，返回 `Pause/Resume/Remove` 动作；
///   `Remove` 携带当前全部选中 id；多选时开始/暂停同样作用于整个选择集。
pub fn show_task_table_with_empty_hint(
    ui: &mut egui::Ui,
    rows: &[TorrentStatus],
    selection: &mut SelectionState,
    sort: &mut Option<SortSpec>,
    empty_hint: &str,
) -> Vec<TableAction> {
    let mut actions = Vec::new();

    let visible_order: Vec<TorrentId> = rows.iter().map(|status| status.id).collect();
    let modifiers = ui.ctx().input(|input| input.modifiers);
    let select_modifiers = SelectModifiers {
        ctrl: modifiers.ctrl || modifiers.command,
        shift: modifiers.shift,
    };
    let mut header_clicks: Vec<SortColumn> = Vec::new();
    // 记录本帧表头/行的实际矩形，供“点击表格空白区域清空选择”判定（生产与测试共用）。
    let mut header_rects: Vec<egui::Rect> = Vec::new();
    let mut row_rects: Vec<egui::Rect> = Vec::new();
    // 列宽状态：在表格渲染前按可用宽度与已保存的用户拖拽结果计算本帧各列宽度，
    // 渲染后再应用分隔线拖拽（下一帧生效）。
    let mut column_widths = DEFAULT_COLUMN_WIDTHS;
    // 各列自然宽度（实测表头文字宽度）：表头高度决策与列宽拖拽下限都依赖它。
    let mut natural_widths = COLUMN_MIN_WIDTHS;
    #[cfg(test)]
    let capture_rects = probe::is_active();

    // 表格整体包在独立 scope 中：取得表格矩形用于“点击表格外取消键盘焦点”判定，
    // 同时让表格样式覆盖只作用于本表格，不污染中央面板其余控件。
    let scope_response = ui.scope(|ui| {
        let palette = theme::current(ui);
        let current_sort = *sort;

        // 表头底色、斑马纹、悬停/选中填充、边框均显式取自当前主题调色板，
        // 保证浅/深主题下可读且不污染 scope 之外的面板控件。
        let mut table_style = ui.visuals().table;
        table_style.striped = true;
        table_style.stripe_fill = Some(palette.alt_row_bg);
        table_style.header_fill = palette.header_bg;
        table_style.hovered_row_fill = Some(palette.hover_bg);
        table_style.selected_row_fill = Some(palette.accent);
        table_style.outer_stroke = egui::Stroke::new(1.0, palette.border);
        table_style.header_stroke = egui::Stroke::new(1.0, palette.border);
        table_style.row_stroke = egui::Stroke::new(1.0, palette.alt_row_bg);
        table_style.column_stroke = egui::Stroke::NONE;
        ui.style_mut().visuals.table = table_style;

        // 表格内正文色 / 选中行文本色（egui_extras 对选中行使用 `selection.stroke.color`
        // 作为 override_text_color，因此这里同步设置即可让 Label 与 ProgressBar 文本统一）。
        // 同时禁用 Label 文本选择交互，避免单元格文字吞掉表头/整行点击。
        {
            let visuals = ui.visuals_mut();
            visuals.override_text_color = Some(palette.text);
            visuals.extreme_bg_color = palette.base_bg;
            visuals.selection.bg_fill = palette.accent;
            visuals.selection.stroke = egui::Stroke::new(1.0, palette.accent_text);
            visuals.error_fg_color = palette.error;
        }
        ui.style_mut().interaction.selectable_labels = false;

        // 列表底色铺满当前可用面板区域，避免任务较少时下方露出面板灰底。
        let list_bg_rect = ui.available_rect_before_wrap();
        ui.painter().rect_filled(list_bg_rect, 0.0, palette.base_bg);

        // 表格主体再包一层无内边距 base_bg Frame，确保偶数行（无斑马纹）也显示列表底色。
        egui::Frame::new().fill(palette.base_bg).show(ui, |ui| {
            let available_columns_width = table_columns_available_width(ui);
            // 表头宽度按当前字体实测（切换语言后文案长度会变），据此决定列宽与表头高度。
            natural_widths = natural_column_widths(ui, current_sort.map(|spec| (spec.column, spec.direction)));
            column_widths = load_column_widths(ui, available_columns_width, &natural_widths);
            // 有列宽小于其自然宽度时表头会换行显示：此时用更高的表头容纳两行文字。
            let header_height = if column_widths
                .iter()
                .enumerate()
                .any(|(index, width)| *width + 0.5 < natural_widths[index])
            {
                HEADER_HEIGHT_WRAPPED
            } else {
                HEADER_HEIGHT
            };
            let mut builder = TableBuilder::new(ui)
                .id_salt("task_table")
                .striped(true)
                .sense(egui::Sense::click())
                .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
                .cell_margin(CELL_MARGIN);
            for width in column_widths {
                builder = builder.column(Column::exact(width));
            }

            let table = builder.header(header_height, |mut header| {
                for (title, column) in columns() {
                    let (_, response) = header.col(|ui| {
                        paint_header_hover(ui);
                        // 右对齐布局：排序箭头作为固定宽度小部件贴单元格右侧绘制，
                        // 标题占剩余宽度并截断，避免种子/连接/分享率等窄列把箭头裁切。
                        ui.with_layout(
                            egui::Layout::right_to_left(egui::Align::Center),
                            |ui| {
                                if let Some(direction) =
                                    sort_direction_for(current_sort, column)
                                {
                                    let arrow_response = ui.add(egui::Label::new(
                                        egui::RichText::new(sort_arrow_glyph(direction))
                                            .strong()
                                            .color(palette.text),
                                    ));
                                    #[cfg(test)]
                                    if capture_rects {
                                        probe::push_header_arrow(column, arrow_response.rect);
                                    }
                                    // 非测试构建下箭头响应无需读取，显式忽略以避免未使用告警。
                                    #[cfg(not(test))]
                                    let _ = &arrow_response;
                                    ui.add_space(HEADER_ARROW_GAP);
                                }
                                // 表头文字换行而不是被截断：任何窗口宽度下表头都完整可见。
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(title)
                                            .strong()
                                            .color(palette.text),
                                    )
                                    .wrap(),
                                );
                            },
                        );
                    });
                    header_rects.push(response.rect);
                    #[cfg(test)]
                    if capture_rects {
                        probe::push_header(column, response.rect);
                    }
                    if response.clicked() {
                        header_clicks.push(column);
                    }
                    response.on_hover_text(t(strings::TABLE_HEADER_SORT_HINT));
                }
            });

            table.body(|body| {
                body.rows(ROW_HEIGHT, rows.len(), |mut row| {
                    let index = row.index();
                    let Some(status) = rows.get(index) else {
                        return;
                    };
                    let selected = selection.contains(status.id);
                    row.set_selected(selected);

                    row.col(|ui| {
                        let name_response = ui.add(
                            egui::Label::new(status.name.as_str())
                                .truncate()
                                .show_tooltip_when_elided(false),
                        );
                        if name_is_truncated(&name_response) {
                            name_response.on_hover_text(status.name.clone());
                        }
                    });
                    row.col(|ui| {
                        ui.label(format::format_size(status.selected_length));
                    });
                    let progress = format::progress_fraction(status);
                    let (_, progress_response) = row.col(|ui| {
                        // 进度条轨道用列表底色；选中行文字为 accent_text，
                        // 轨道/填充改用同色系深浅蓝，保证白字在进度条上仍清晰可读。
                        ui.visuals_mut().extreme_bg_color = if selected {
                            palette.accent.gamma_multiply(0.55)
                        } else {
                            palette.base_bg
                        };
                        let fill = if selected {
                            palette.accent.gamma_multiply(0.85)
                        } else {
                            palette.accent
                        };
                        ui.add(
                            egui::ProgressBar::new(progress)
                                .show_percentage()
                                .fill(fill)
                                .desired_height(14.0),
                        );
                    });
                    let progress_percent = progress * 100.0;
                    progress_response.on_hover_text(strings::table_progress_tooltip(
                        progress_percent,
                        &format::format_size(status.downloaded),
                        &format::format_size(status.total_length),
                    ));
                    let (_, state_response) = row.col(|ui| {
                        // 失败任务用主题错误色 + 前缀符号，避免仅靠颜色编码；错误详情仍走悬停提示。
                        // 选中行由选中文本色统一覆盖，保持 accent 底上的可读性。
                        let mut state_label = egui::RichText::new(state_cell_text(status.state));
                        if !selected
                            && let Some(color) = state_text_color(status.state, &palette)
                        {
                            state_label = state_label.color(color);
                        }
                        ui.label(state_label);
                    });
                    if status.state == TorrentState::Failed
                        && let Some(error) =
                            status.error.as_deref().filter(|error| !error.is_empty())
                    {
                        state_response.on_hover_text(error.to_owned());
                    }
                    row.col(|ui| {
                        ui.label(connected_count_text(status.connected_seeds));
                    });
                    row.col(|ui| {
                        ui.label(connected_count_text(status.connected_peers));
                    });
                    row.col(|ui| {
                        ui.label(rate_text(status.download_rate));
                    });
                    row.col(|ui| {
                        ui.label(rate_text(status.upload_rate));
                    });
                    row.col(|ui| {
                        let remaining = status
                            .selected_length
                            .saturating_sub(status.selected_downloaded);
                        ui.label(format::format_eta(remaining, status.download_rate));
                    });
                    row.col(|ui| {
                        ui.label(format::format_ratio(status.uploaded, status.downloaded));
                    });
                    row.col(|ui| {
                        // 类别列：未分类显示占位符（与“—”空值语义一致）。
                        let text = status
                            .category
                            .as_deref()
                            .filter(|category| !category.is_empty())
                            .unwrap_or_else(|| t_static(strings::EMPTY_VALUE));
                        ui.label(text);
                    });
                    row.col(|ui| {
                        // 标签列：多个标签以逗号分隔；无标签显示占位符。
                        let text = if status.tags.is_empty() {
                            t_static(strings::EMPTY_VALUE).to_owned()
                        } else {
                            status.tags.join(", ")
                        };
                        ui.label(text);
                    });

                    let response = row.response();
                    row_rects.push(response.rect);
                    #[cfg(test)]
                    if capture_rects {
                        probe::push_row(status.id, response.rect);
                    }
                    if response.double_clicked() {
                        selection.click(status.id, &visible_order, SelectModifiers::default());
                    } else if response.clicked() {
                        selection.click(status.id, &visible_order, select_modifiers);
                    }
                    if response.secondary_clicked() {
                        // 先更新选择集，使本帧弹出的菜单与移除目标反映右键行。
                        selection.right_click(status.id, &visible_order);
                    }
                    response.context_menu(|ui| {
                        for entry in CONTEXT_MENU_LAYOUT {
                            match entry {
                                ContextMenuEntry::Resume => {
                                    if ui.button(t(strings::CTX_RESUME)).clicked() {
                                        ui.close();
                                        // 多选时对整个选择集逐个下发 Resume（不新增 TableAction 变体）。
                                        actions.extend(context_menu_actions(
                                            selection,
                                            TableAction::Resume,
                                        ));
                                    }
                                }
                                ContextMenuEntry::Pause => {
                                    if ui.button(t(strings::CTX_PAUSE)).clicked() {
                                        ui.close();
                                        // 多选时对整个选择集逐个下发 Pause（不新增 TableAction 变体）。
                                        actions.extend(context_menu_actions(
                                            selection,
                                            TableAction::Pause,
                                        ));
                                    }
                                }
                                ContextMenuEntry::Recheck => {
                                    if ui.button(t(strings::CTX_RECHECK)).clicked() {
                                        ui.close();
                                        // 多选时对整个选择集逐个下发 Recheck。
                                        actions.extend(context_menu_actions(
                                            selection,
                                            TableAction::Recheck,
                                        ));
                                    }
                                }
                                ContextMenuEntry::SetCategory => {
                                    if ui.button(t(strings::CTX_SET_CATEGORY)).clicked() {
                                        ui.close();
                                        // 作用于整个选择集（多选时批量设置）。
                                        actions.push(TableAction::SetCategory(
                                            context_menu_targets(selection),
                                        ));
                                    }
                                }
                                ContextMenuEntry::AddTags => {
                                    if ui.button(t(strings::CTX_ADD_TAGS)).clicked() {
                                        ui.close();
                                        actions.push(TableAction::AddTags(
                                            context_menu_targets(selection),
                                        ));
                                    }
                                }
                                ContextMenuEntry::RemoveTags => {
                                    if ui.button(t(strings::CTX_REMOVE_TAGS)).clicked() {
                                        ui.close();
                                        actions.push(TableAction::RemoveTags(
                                            context_menu_targets(selection),
                                        ));
                                    }
                                }
                                ContextMenuEntry::Separator => {
                                    ui.separator();
                                }
                                ContextMenuEntry::Remove => {
                                    let remove_label = remove_menu_label(selection.len());
                                    if ui.button(remove_label).clicked() {
                                        ui.close();
                                        actions.push(context_menu_remove_action(selection));
                                    }
                                }
                                ContextMenuEntry::CopyName => {
                                    if ui.button(t(strings::TABLE_MENU_COPY_NAME)).clicked() {
                                        ui.ctx().copy_text(status.name.clone());
                                        ui.close();
                                    }
                                }
                                ContextMenuEntry::SelectAll => {
                                    if ui.button(t(strings::TABLE_MENU_SELECT_ALL)).clicked() {
                                        selection.select_all(&visible_order);
                                        ui.close();
                                    }
                                }
                            }
                        }
                    });
                });
            });

            // 空结果：表头仍在上方可排序，下方居中显示调用方提供的提示文案。
            if rows.is_empty() {
                ui.vertical_centered(|ui| {
                    ui.add_space(16.0);
                    ui.label(empty_hint);
                });
                #[cfg(test)]
                if capture_rects {
                    probe::push_empty_hint(empty_hint.to_owned());
                }
            }
        });
    });

    // 表头列分隔线拖拽手柄：在表格之后注册以位于表头单元格之上，拖动时调整左侧列宽，
    // 并压缩/扩充右侧列以保持表格总宽始终填满可用区域。
    let mut resize_rects: Vec<egui::Rect> = Vec::new();
    // 首帧 `Ui::response` 的矩形为 NOTHING（NaN），需跳过手柄注册，等待布局稳定。
    if header_rects.len() == COLUMN_COUNT
        && header_rects
            .iter()
            .all(|rect| rect.is_finite() && rect.is_positive())
    {
        let header_top = header_rects[0].top() - CELL_MARGIN.top as f32;
        let header_bottom = header_rects[0].bottom() + CELL_MARGIN.bottom as f32;
        for boundary in 0..COLUMN_COUNT - 1 {
            let left = header_rects[boundary];
            let right = header_rects[boundary + 1];
            let x = f32::midpoint(left.right(), right.left());
            let rect = egui::Rect::from_min_max(
                egui::pos2(x - RESIZE_HANDLE_HALF_WIDTH, header_top),
                egui::pos2(x + RESIZE_HANDLE_HALF_WIDTH, header_bottom),
            );
            let id = egui::Id::unique(("rust_torrent.task_table.column_resize", boundary));
            let response = ui
                .interact(rect, id, egui::Sense::click_and_drag())
                .on_hover_cursor(egui::CursorIcon::ResizeColumn);
            if response.dragged() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeColumn);
                resize_column_widths(
                    &mut column_widths,
                    boundary,
                    response.drag_delta().x,
                    &natural_widths,
                );
            }
            if response.hovered() || response.dragged() {
                ui.painter().vline(
                    x,
                    header_top..=header_bottom,
                    egui::Stroke::new(1.0, ui.visuals().selection.bg_fill),
                );
            }
            resize_rects.push(rect);
        }
    }
    store_column_widths(ui, column_widths);

    // 依据本帧指针按下位置维护表格键盘焦点，并处理“点击表格空白区域清空选择”。
    let table_rect = scope_response.response.rect;
    let hit_rect = table_rect.intersect(ui.clip_rect());
    #[cfg(test)]
    if capture_rects {
        probe::push_table_rect(hit_rect);
    }
    let ctx = ui.ctx();
    let (any_pressed, primary_pressed, latest_pos) = ctx.input(|input| {
        (
            input.pointer.any_pressed(),
            input.pointer.primary_pressed(),
            input.pointer.latest_pos(),
        )
    });
    if any_pressed {
        if let Some(pos) = latest_pos {
            let inside_table = hit_rect.contains(pos);
            selection.set_keyboard_active(inside_table);
            // 主键点在表格矩形内、但不在任何行/表头/列宽手柄上：视为点击表格空白区域，清空选择。
            // 行点击/表头点击/右键均已由上方响应分支优先处理，这里只兜底空白区。
            if primary_pressed
                && is_empty_table_click(pos, hit_rect, &header_rects, &row_rects)
                && !resize_rects.iter().any(|rect| rect.contains(pos))
            {
                selection.clear();
            }
        }
    }

    handle_table_keyboard(ctx, &visible_order, selection);

    for column in header_clicks {
        *sort = Some(next_sort(*sort, column));
    }
    actions
}

/// 当前排序列对应的排序方向；非排序列返回 `None`。
fn sort_direction_for(sort: Option<SortSpec>, column: SortColumn) -> Option<SortDirection> {
    sort.and_then(|spec| (spec.column == column).then_some(spec.direction))
}

/// 排序方向对应的箭头字形（复用既有表头后缀常量并去掉前导空格）。
fn sort_arrow_glyph(direction: SortDirection) -> &'static str {
    match direction {
        SortDirection::Ascending => t_static(strings::SORT_ASC_SUFFIX).trim(),
        SortDirection::Descending => t_static(strings::SORT_DESC_SUFFIX).trim(),
    }
}

/// 状态列展示文本：失败任务加前缀符号，避免仅靠颜色区分。
fn state_cell_text(state: TorrentState) -> String {
    let label = format::state_label(state);
    if state == TorrentState::Failed {
        format!("{} {label}", t(strings::TABLE_STATE_FAILED_PREFIX))
    } else {
        label.to_owned()
    }
}

/// 失败状态使用主题错误色，其余状态返回 `None`（沿用默认文本色）。
fn state_text_color(state: TorrentState, palette: &QbtPalette) -> Option<egui::Color32> {
    (state == TorrentState::Failed).then_some(palette.error)
}

/// 种子 / 连接列的数量文本：仅显示当前已连接数量，不编造未知的总数。
fn connected_count_text(count: usize) -> String {
    count.to_string()
}

/// 右键菜单“开始/暂停/删除”作用的目标 id：
/// 右键未选中行时 `right_click` 已先把选择收敛为该行；多选时返回整个选择集。
fn context_menu_targets(selection: &SelectionState) -> Vec<TorrentId> {
    selection.iter().copied().collect()
}

/// 把同一类菜单动作套用到当前右键选区中的全部任务（多选时逐个下发）。
fn context_menu_actions(
    selection: &SelectionState,
    action: fn(TorrentId) -> TableAction,
) -> Vec<TableAction> {
    context_menu_targets(selection)
        .into_iter()
        .map(action)
        .collect()
}

/// 右键菜单“删除”：携带当前整个选区，由确认流程统一处理。
fn context_menu_remove_action(selection: &SelectionState) -> TableAction {
    TableAction::Remove(context_menu_targets(selection))
}

/// 判断一次主键点击是否落在表格空白区域（表格矩形内、且不在任何行/表头响应上）。
fn is_empty_table_click(
    pos: egui::Pos2,
    table_rect: egui::Rect,
    header_rects: &[egui::Rect],
    row_rects: &[egui::Rect],
) -> bool {
    table_rect.contains(pos)
        && !header_rects.iter().any(|rect| rect.contains(pos))
        && !row_rects.iter().any(|rect| rect.contains(pos))
}

/// 表头单元格悬停高亮：在文本绘制前填充派生自当前主题的悬停色，避免遮盖文字。
fn paint_header_hover(ui: &mut egui::Ui) {
    // 单元格内边距对称，向外扩展到整格（含 margin），命中区与绘制区保持一致。
    let fill_rect = ui.max_rect().expand2(egui::Vec2::new(
        CELL_MARGIN.left as f32,
        CELL_MARGIN.top as f32,
    ));
    let hovered = ui
        .input(|input| input.pointer.hover_pos())
        .is_some_and(|pos| fill_rect.contains(pos));
    if hovered {
        ui.painter()
            .rect_filled(fill_rect, 0.0, ui.visuals().table_hovered_row_fill());
    }
}

/// 名称标签是否因列宽不足而被截断（完整文本固有宽度大于实际分配宽度）。
fn name_is_truncated(response: &egui::Response) -> bool {
    response
        .intrinsic_size()
        .is_some_and(|intrinsic| intrinsic.x > response.rect.width() + 1.0)
}

/// 速率为 0 时显示统一占位符，否则格式化为可读速率。
fn rate_text(rate: u64) -> String {
    if rate == 0 {
        t(strings::EMPTY_VALUE).to_owned()
    } else {
        format::format_rate(rate)
    }
}

/// 删除任务菜单项文案：多选时附加选中数量，单选时保持原文案。
fn remove_menu_label(selected_count: usize) -> String {
    if selected_count > 1 {
        format!("{} ({})", t(strings::CTX_REMOVE), selected_count)
    } else {
        t(strings::CTX_REMOVE).to_owned()
    }
}

/// 表格区域内的键盘导航：方向键移动/扩展选择，Home/End 跳首尾，Ctrl+A 全选。
///
/// 仅在表格已激活（最近一次指针按下位于表格内）且没有控件持有 egui 键盘焦点
/// （如文本输入框）时处理，避免抢走输入或其他控件的按键。egui 0.38 中
/// `ctx.wants_keyboard_input()` 的对应 API 为 [`egui::Context::egui_wants_keyboard_input`]。
fn handle_table_keyboard(
    ctx: &egui::Context,
    visible_order: &[TorrentId],
    selection: &mut SelectionState,
) {
    if !selection.keyboard_active() || ctx.egui_wants_keyboard_input() {
        return;
    }
    let events = ctx.input(|input| input.events.clone());
    for event in events {
        let egui::Event::Key {
            key,
            pressed: true,
            modifiers,
            ..
        } = event
        else {
            continue;
        };
        match key {
            egui::Key::A if modifiers.ctrl || modifiers.command => {
                selection.select_all(visible_order);
            }
            egui::Key::ArrowUp
            | egui::Key::ArrowDown
            | egui::Key::Home
            | egui::Key::End => {
                // 仅响应无修饰或 Shift 组合（Shift 用于区间扩展）；
                // Ctrl/Cmd/Alt 组合留给系统或其他控件，避免劫持快捷键。
                if modifiers.ctrl || modifiers.command || modifiers.alt {
                    continue;
                }
                let direction = match key {
                    egui::Key::ArrowUp => NavDirection::Up,
                    egui::Key::ArrowDown => NavDirection::Down,
                    egui::Key::Home => NavDirection::Home,
                    egui::Key::End => NavDirection::End,
                    _ => unreachable!("matched key is a navigation key"),
                };
                let Some(index) =
                    keyboard_target_index(visible_order, selection.focus(), direction)
                else {
                    continue;
                };
                let target = visible_order[index];
                selection.click(
                    target,
                    visible_order,
                    SelectModifiers {
                        ctrl: false,
                        shift: modifiers.shift,
                    },
                );
            }
            _ => {}
        }
    }
}

/// 测试专用几何探针：记录表头各列与可见行的响应矩形，供无头布局/指针交互测试定位。
#[cfg(test)]
pub(crate) mod probe {
    use std::cell::RefCell;

    use eframe::egui::Rect;

    use crate::session::TorrentId;
    use crate::ui::state::SortColumn;

    #[derive(Debug, Default)]
    pub(crate) struct CapturedRects {
        pub(crate) headers: Vec<(SortColumn, Rect)>,
        pub(crate) rows: Vec<(TorrentId, Rect)>,
        /// 表格 scope 与裁剪区求交后的可点击区域（每帧覆盖为最新值）。
        pub(crate) table_rect: Option<Rect>,
        /// 各表头排序箭头的响应矩形（仅当前排序列记录），用于断言窄列箭头不被裁切。
        pub(crate) header_arrows: Vec<(SortColumn, Rect)>,
        /// 空结果提示文案（每帧覆盖为最新值）。
        pub(crate) empty_hint: Option<String>,
    }

    thread_local! {
        static CAPTURE: RefCell<Option<CapturedRects>> = const { RefCell::new(None) };
    }

    /// 开始捕获（每帧追加记录；读取时取每个键最后一次记录）。
    pub(crate) fn start() {
        CAPTURE.with(|capture| *capture.borrow_mut() = Some(CapturedRects::default()));
    }

    /// 取出并停止捕获。
    pub(crate) fn take() -> Option<CapturedRects> {
        CAPTURE.with(|capture| capture.borrow_mut().take())
    }

    pub(crate) fn is_active() -> bool {
        CAPTURE.with(|capture| capture.borrow().is_some())
    }

    pub(crate) fn push_header(column: SortColumn, rect: Rect) {
        CAPTURE.with(|capture| {
            if let Some(rects) = capture.borrow_mut().as_mut() {
                rects.headers.push((column, rect));
            }
        });
    }

    pub(crate) fn push_header_arrow(column: SortColumn, rect: Rect) {
        CAPTURE.with(|capture| {
            if let Some(rects) = capture.borrow_mut().as_mut() {
                rects.header_arrows.push((column, rect));
            }
        });
    }

    pub(crate) fn push_empty_hint(hint: String) {
        CAPTURE.with(|capture| {
            if let Some(rects) = capture.borrow_mut().as_mut() {
                rects.empty_hint = Some(hint);
            }
        });
    }

    pub(crate) fn push_row(id: TorrentId, rect: Rect) {
        CAPTURE.with(|capture| {
            if let Some(rects) = capture.borrow_mut().as_mut() {
                rects.rows.push((id, rect));
            }
        });
    }

    pub(crate) fn push_table_rect(rect: Rect) {
        CAPTURE.with(|capture| {
            if let Some(rects) = capture.borrow_mut().as_mut() {
                rects.table_rect = Some(rect);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::TorrentState;
    use std::path::PathBuf;

    fn row(id: u64, name: &str) -> TorrentStatus {
        TorrentStatus {
            id: TorrentId(id),
            state: TorrentState::Downloading,
            name: name.to_owned(),
            total_length: 1024 * 1024,
            downloaded: 512 * 1024,
            uploaded: 256 * 1024,
            total_pieces: 16,
            completed_pieces: 8,
            connected_peers: 3,
            error: None,
            download_rate: 64 * 1024,
            upload_rate: 8 * 1024,
            connected_seeds: 1,
            selected_length: 1024 * 1024,
            selected_downloaded: 512 * 1024,
            save_path: PathBuf::from(r"C:\downloads"),
            ..Default::default()
        }
    }

    fn frame_input() -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1120.0, 720.0),
            )),
            ..Default::default()
        }
    }

    #[test]
    fn empty_rows_returns_no_actions() {
        let ctx = egui::Context::default();
        let mut selection = SelectionState::new();
        let mut sort = None;
        let mut actions = Vec::new();
        let output = ctx.run_ui(frame_input(), |ui| {
            actions = show_task_table(ui, &[], &mut selection, &mut sort);
        });
        output.drop_without_applying_deltas();
        assert!(actions.is_empty());
        assert!(sort.is_none());
    }

    #[test]
    fn populated_rows_render_without_actions() {
        let rows = vec![row(1, "alpha"), row(2, "beta"), row(3, "gamma")];
        let ctx = egui::Context::default();
        let mut selection = SelectionState::new();
        let visible: Vec<TorrentId> = rows.iter().map(|status| status.id).collect();
        selection.click(TorrentId(1), &visible, SelectModifiers::default());
        let mut sort = Some(SortSpec {
            column: SortColumn::DownSpeed,
            direction: SortDirection::Descending,
        });
        let mut actions = Vec::new();
        let output = ctx.run_ui(frame_input(), |ui| {
            actions = show_task_table(ui, &rows, &mut selection, &mut sort);
        });
        output.drop_without_applying_deltas();
        assert!(actions.is_empty());
        assert_eq!(
            sort,
            Some(SortSpec {
                column: SortColumn::DownSpeed,
                direction: SortDirection::Descending
            })
        );
    }

    #[test]
    fn sort_direction_and_arrow_glyph_follow_active_column() {
        let asc = Some(SortSpec {
            column: SortColumn::Name,
            direction: SortDirection::Ascending,
        });
        assert_eq!(
            sort_direction_for(asc, SortColumn::Name),
            Some(SortDirection::Ascending)
        );
        assert_eq!(sort_direction_for(asc, SortColumn::Size), None);
        assert_eq!(sort_arrow_glyph(SortDirection::Ascending), "▲");
        assert_eq!(sort_arrow_glyph(SortDirection::Descending), "▼");

        let desc = Some(SortSpec {
            column: SortColumn::Ratio,
            direction: SortDirection::Descending,
        });
        assert_eq!(
            sort_direction_for(desc, SortColumn::Ratio),
            Some(SortDirection::Descending)
        );
        assert_eq!(sort_direction_for(desc, SortColumn::Name), None);
    }

    #[test]
    fn failed_state_text_has_prefix_and_error_color() {
        let palette = theme::palette(false);
        let failed_text = state_cell_text(TorrentState::Failed);
        assert!(
            failed_text.starts_with(t_static(strings::TABLE_STATE_FAILED_PREFIX)),
            "failed label should start with prefix: {failed_text}"
        );
        assert!(failed_text.contains(t_static(strings::STATE_FAILED)));
        assert_eq!(
            state_text_color(TorrentState::Failed, &palette),
            Some(palette.error)
        );

        let downloading_text = state_cell_text(TorrentState::Downloading);
        assert_eq!(downloading_text, t(strings::STATE_DOWNLOADING));
        assert_eq!(
            state_text_color(TorrentState::Downloading, &palette),
            None
        );

        let checking_text = state_cell_text(TorrentState::Checking);
        assert_eq!(checking_text, t(strings::STATE_CHECKING));
        assert_eq!(
            state_text_color(TorrentState::Checking, &palette),
            None
        );

        // Completed 在 qBittorrent 风格下显示为“做种中”。
        assert_eq!(state_cell_text(TorrentState::Completed), t(strings::STATE_SEEDING));
    }

    #[test]
    fn connected_count_text_renders_plain_numbers() {
        assert_eq!(connected_count_text(0), "0");
        assert_eq!(connected_count_text(7), "7");
        assert_eq!(connected_count_text(13), "13");
    }

    #[test]
    fn context_menu_layout_matches_qbittorrent_order() {
        use ContextMenuEntry::{
            AddTags, CopyName, Pause, Recheck, Remove, RemoveTags, Resume, SelectAll, Separator,
            SetCategory,
        };
        assert_eq!(
            CONTEXT_MENU_LAYOUT,
            [
                Resume,
                Pause,
                Recheck,
                Separator,
                SetCategory,
                AddTags,
                RemoveTags,
                Separator,
                Remove,
                Separator,
                CopyName,
                Separator,
                SelectAll,
            ]
        );
    }

    #[test]
    fn context_menu_actions_apply_to_whole_multi_selection() {
        let mut selection = SelectionState::new();
        let visible = vec![TorrentId(1), TorrentId(2), TorrentId(3)];
        selection.click(TorrentId(1), &visible, SelectModifiers::default());
        selection.click(
            TorrentId(3),
            &visible,
            SelectModifiers {
                ctrl: true,
                ..Default::default()
            },
        );
        assert_eq!(
            context_menu_actions(&selection, TableAction::Resume),
            vec![
                TableAction::Resume(TorrentId(1)),
                TableAction::Resume(TorrentId(3)),
            ]
        );
        assert_eq!(
            context_menu_actions(&selection, TableAction::Pause),
            vec![
                TableAction::Pause(TorrentId(1)),
                TableAction::Pause(TorrentId(3)),
            ]
        );
        assert_eq!(
            context_menu_actions(&selection, TableAction::Recheck),
            vec![
                TableAction::Recheck(TorrentId(1)),
                TableAction::Recheck(TorrentId(3)),
            ]
        );
        assert_eq!(
            context_menu_targets(&selection),
            vec![TorrentId(1), TorrentId(3)]
        );
        assert_eq!(
            context_menu_remove_action(&selection),
            TableAction::Remove(vec![TorrentId(1), TorrentId(3)])
        );
    }

    #[test]
    fn context_menu_targets_follow_selection_set() {
        let mut selection = SelectionState::new();
        assert!(context_menu_targets(&selection).is_empty());

        let visible = vec![TorrentId(1), TorrentId(2), TorrentId(3)];
        selection.click(TorrentId(2), &visible, SelectModifiers::default());
        assert_eq!(context_menu_targets(&selection), vec![TorrentId(2)]);

        selection.click(
            TorrentId(1),
            &visible,
            SelectModifiers {
                ctrl: true,
                ..Default::default()
            },
        );
        selection.click(
            TorrentId(3),
            &visible,
            SelectModifiers {
                ctrl: true,
                ..Default::default()
            },
        );
        let mut targets = context_menu_targets(&selection);
        targets.sort();
        assert_eq!(targets, vec![TorrentId(1), TorrentId(2), TorrentId(3)]);
    }

    #[test]
    fn empty_table_click_predicate_requires_inside_and_outside_responses() {
        let table = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(300.0, 200.0));
        let header =
            egui::Rect::from_min_size(egui::Pos2::new(0.0, 0.0), egui::vec2(300.0, 22.0));
        let row = egui::Rect::from_min_size(egui::Pos2::new(0.0, 22.0), egui::vec2(300.0, 24.0));
        let headers = vec![header];
        let rows = vec![row];

        // 表格内、行/表头之外（下方空白）→ 判定为空白点击。
        assert!(is_empty_table_click(
            egui::Pos2::new(150.0, 150.0),
            table,
            &headers,
            &rows
        ));
        // 点在行上 → 不是空白。
        assert!(!is_empty_table_click(
            egui::Pos2::new(150.0, 34.0),
            table,
            &headers,
            &rows
        ));
        // 点在表头上 → 不是空白。
        assert!(!is_empty_table_click(
            egui::Pos2::new(150.0, 11.0),
            table,
            &headers,
            &rows
        ));
        // 表格外 → 不是空白。
        assert!(!is_empty_table_click(
            egui::Pos2::new(150.0, 250.0),
            table,
            &headers,
            &rows
        ));
    }

    fn screen_rect() -> egui::Rect {
        egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 320.0))
    }

    fn frame_on_screen(
        ctx: &egui::Context,
        rows: &[TorrentStatus],
        selection: &mut SelectionState,
        sort: &mut Option<SortSpec>,
        events: Vec<egui::Event>,
        screen: egui::Rect,
    ) -> Vec<TableAction> {
        let input = egui::RawInput {
            screen_rect: Some(screen),
            events,
            ..Default::default()
        };
        let mut actions = Vec::new();
        let output = ctx.run_ui(input, |ui| {
            actions = show_task_table(ui, rows, selection, sort);
        });
        output.drop_without_applying_deltas();
        actions
    }

    fn frame(
        ctx: &egui::Context,
        rows: &[TorrentStatus],
        selection: &mut SelectionState,
        sort: &mut Option<SortSpec>,
        events: Vec<egui::Event>,
    ) -> Vec<TableAction> {
        frame_on_screen(
            ctx,
            rows,
            selection,
            sort,
            events,
            screen_rect(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn click_on_screen(
        ctx: &egui::Context,
        rows: &[TorrentStatus],
        selection: &mut SelectionState,
        sort: &mut Option<SortSpec>,
        pos: egui::Pos2,
        button: egui::PointerButton,
        modifiers: egui::Modifiers,
        screen: egui::Rect,
    ) {
        // 修饰键需通过 ModifiersChanged 事件广播（与真实 winit 集成一致）。
        let _ = frame_on_screen(
            ctx,
            rows,
            selection,
            sort,
            vec![
                egui::Event::ModifiersChanged(modifiers),
                egui::Event::PointerMoved(pos),
            ],
            screen,
        );
        let _ = frame_on_screen(
            ctx,
            rows,
            selection,
            sort,
            vec![egui::Event::PointerButton {
                pos,
                button,
                pressed: true,
                modifiers,
            }],
            screen,
        );
        let _ = frame_on_screen(
            ctx,
            rows,
            selection,
            sort,
            vec![egui::Event::PointerButton {
                pos,
                button,
                pressed: false,
                modifiers,
            }],
            screen,
        );
        // 释放修饰键，避免影响后续点击。
        if modifiers != egui::Modifiers::NONE {
            let _ = frame_on_screen(
                ctx,
                rows,
                selection,
                sort,
                vec![egui::Event::ModifiersChanged(egui::Modifiers::NONE)],
                screen,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn click(
        ctx: &egui::Context,
        rows: &[TorrentStatus],
        selection: &mut SelectionState,
        sort: &mut Option<SortSpec>,
        pos: egui::Pos2,
        button: egui::PointerButton,
        modifiers: egui::Modifiers,
    ) {
        click_on_screen(
            ctx,
            rows,
            selection,
            sort,
            pos,
            button,
            modifiers,
            screen_rect(),
        );
    }

    #[test]
    fn pointer_clicks_select_rows_with_modifiers_and_headers_toggle_sort() {
        let rows = vec![row(1, "alpha"), row(2, "beta"), row(3, "gamma")];
        let ctx = egui::Context::default();
        let mut selection = SelectionState::new();
        let mut sort = None;

        // 用探针帧取得各表头与可见行的真实矩形（首帧 Ui::response 矩形为 NOTHING，
        // 第二帧才能读到上一帧的真实矩形），再以指针事件点击其中心。
        probe::start();
        let _ = frame(&ctx, &rows, &mut selection, &mut sort, Vec::new());
        let _ = frame(&ctx, &rows, &mut selection, &mut sort, Vec::new());
        let rects = probe::take().expect("table rects should be captured");
        let row_rect = |id: u64| {
            rects
                .rows
                .iter()
                .rev()
                .find(|(row_id, _)| *row_id == TorrentId(id))
                .map(|(_, rect)| *rect)
                .expect("row rect")
        };
        let header_rect = |column: SortColumn| {
            rects
                .headers
                .iter()
                .rev()
                .find(|(col, _)| *col == column)
                .map(|(_, rect)| *rect)
                .expect("header rect")
        };
        // 两帧探针帧均记录了 3 行（每行 2 条），读取时取最后一次记录。
        assert_eq!(rects.rows.len(), 6);
        assert!(row_rect(1).width() > 0.0 && row_rect(1).height() > 0.0);

        // 普通点击第 2 行：仅选中该行。
        click(
            &ctx,
            &rows,
            &mut selection,
            &mut sort,
            row_rect(2).center(),
            egui::PointerButton::Primary,
            egui::Modifiers::NONE,
        );
        assert_eq!(
            selection.iter().copied().collect::<Vec<_>>(),
            vec![TorrentId(2)]
        );
        assert_eq!(selection.focus(), Some(TorrentId(2)));

        // ctrl+点击第 3 行：追加选择。
        click(
            &ctx,
            &rows,
            &mut selection,
            &mut sort,
            row_rect(3).center(),
            egui::PointerButton::Primary,
            egui::Modifiers {
                ctrl: true,
                ..Default::default()
            },
        );
        assert_eq!(
            selection.iter().copied().collect::<Vec<_>>(),
            vec![TorrentId(2), TorrentId(3)]
        );

        // shift+点击第 1 行：从锚点 3 到 1 的区间全选。
        click(
            &ctx,
            &rows,
            &mut selection,
            &mut sort,
            row_rect(1).center(),
            egui::PointerButton::Primary,
            egui::Modifiers {
                shift: true,
                ..Default::default()
            },
        );
        assert_eq!(
            selection.iter().copied().collect::<Vec<_>>(),
            vec![TorrentId(1), TorrentId(2), TorrentId(3)]
        );
        assert_eq!(selection.anchor(), Some(TorrentId(3)));

        // 点击“大小”表头：升序；再点一次切换为降序。
        click(
            &ctx,
            &rows,
            &mut selection,
            &mut sort,
            header_rect(SortColumn::Size).center(),
            egui::PointerButton::Primary,
            egui::Modifiers::NONE,
        );
        assert_eq!(
            sort,
            Some(SortSpec {
                column: SortColumn::Size,
                direction: SortDirection::Ascending
            })
        );
        click(
            &ctx,
            &rows,
            &mut selection,
            &mut sort,
            header_rect(SortColumn::Size).center(),
            egui::PointerButton::Primary,
            egui::Modifiers::NONE,
        );
        assert_eq!(
            sort,
            Some(SortSpec {
                column: SortColumn::Size,
                direction: SortDirection::Descending
            })
        );

        // 右键已选中的多选行：保留多选并更新焦点（随后弹出右键菜单）。
        click(
            &ctx,
            &rows,
            &mut selection,
            &mut sort,
            row_rect(2).center(),
            egui::PointerButton::Secondary,
            egui::Modifiers::NONE,
        );
        assert_eq!(selection.len(), 3);
        assert_eq!(selection.focus(), Some(TorrentId(2)));
    }

    fn key_event(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    fn send_key_on_screen(
        ctx: &egui::Context,
        rows: &[TorrentStatus],
        selection: &mut SelectionState,
        sort: &mut Option<SortSpec>,
        key: egui::Key,
        modifiers: egui::Modifiers,
        screen: egui::Rect,
    ) {
        let _ = frame_on_screen(
            ctx,
            rows,
            selection,
            sort,
            vec![key_event(key, modifiers)],
            screen,
        );
    }

    fn send_key(
        ctx: &egui::Context,
        rows: &[TorrentStatus],
        selection: &mut SelectionState,
        sort: &mut Option<SortSpec>,
        key: egui::Key,
        modifiers: egui::Modifiers,
    ) {
        send_key_on_screen(
            ctx,
            rows,
            selection,
            sort,
            key,
            modifiers,
            screen_rect(),
        );
    }

    /// 与 [`frame_on_screen`] 相同，但调用可自定义空提示文案的新函数。
    fn frame_hint_on_screen(
        ctx: &egui::Context,
        rows: &[TorrentStatus],
        selection: &mut SelectionState,
        sort: &mut Option<SortSpec>,
        events: Vec<egui::Event>,
        screen: egui::Rect,
        hint: &str,
    ) -> Vec<TableAction> {
        let input = egui::RawInput {
            screen_rect: Some(screen),
            events,
            ..Default::default()
        };
        let mut actions = Vec::new();
        let output = ctx.run_ui(input, |ui| {
            actions = show_task_table_with_empty_hint(ui, rows, selection, sort, hint);
        });
        output.drop_without_applying_deltas();
        actions
    }

    /// 预热两帧以取得稳定的行/表头矩形与表格整体矩形（probe 每帧覆盖表格矩形）。
    fn capture_geometry_full_on_screen(
        ctx: &egui::Context,
        rows: &[TorrentStatus],
        selection: &mut SelectionState,
        sort: &mut Option<SortSpec>,
        screen: egui::Rect,
    ) -> (
        Vec<(TorrentId, egui::Rect)>,
        Vec<(SortColumn, egui::Rect)>,
        egui::Rect,
    ) {
        probe::start();
        let _ = frame_on_screen(ctx, rows, selection, sort, Vec::new(), screen);
        let _ = frame_on_screen(ctx, rows, selection, sort, Vec::new(), screen);
        let rects = probe::take().expect("table rects should be captured");
        let table_rect = rects.table_rect.expect("table rect should be captured");
        (rects.rows, rects.headers, table_rect)
    }

    /// 预热两帧以取得稳定的行矩形与表格整体矩形（probe 每帧覆盖表格矩形）。
    fn capture_geometry_on_screen(
        ctx: &egui::Context,
        rows: &[TorrentStatus],
        selection: &mut SelectionState,
        sort: &mut Option<SortSpec>,
        screen: egui::Rect,
    ) -> (Vec<(TorrentId, egui::Rect)>, egui::Rect) {
        let (rows, _headers, table_rect) =
            capture_geometry_full_on_screen(ctx, rows, selection, sort, screen);
        (rows, table_rect)
    }

    /// 在表格矩形内扫描一个不属于任何表头/行响应的空白点（从底部向上、多 x 位置尝试）。
    fn find_blank_table_point(
        table_rect: egui::Rect,
        header_rects: &[egui::Rect],
        row_rects: &[egui::Rect],
    ) -> Option<egui::Pos2> {
        let mut y = table_rect.bottom() - 1.0;
        while y > table_rect.top() + 1.0 {
            for x in [
                table_rect.center().x,
                table_rect.left() + 8.0,
                table_rect.right() - 8.0,
            ] {
                let pos = egui::Pos2::new(x, y);
                if is_empty_table_click(pos, table_rect, header_rects, row_rects) {
                    return Some(pos);
                }
            }
            y -= 2.0;
        }
        None
    }

    fn row_rect_from(rows: &[(TorrentId, egui::Rect)], id: u64) -> egui::Rect {
        rows.iter()
            .rev()
            .find(|(row_id, _)| *row_id == TorrentId(id))
            .map(|(_, rect)| *rect)
            .expect("row rect")
    }

    fn selected_ids(selection: &SelectionState) -> Vec<TorrentId> {
        selection.iter().copied().collect()
    }

    fn collect_text_shapes(
        shape: &egui::epaint::Shape,
        out: &mut Vec<(String, egui::Rect, egui::Color32)>,
    ) {
        match shape {
            egui::epaint::Shape::Text(text) => {
                out.push((
                    text.galley.text().to_owned(),
                    text.visual_bounding_rect(),
                    text.fallback_color,
                ));
            }
            egui::epaint::Shape::Vec(shapes) => {
                for shape in shapes {
                    collect_text_shapes(shape, out);
                }
            }
            _ => {}
        }
    }

    fn output_text_shapes(
        output: &egui::FullOutput,
    ) -> Vec<(String, egui::Rect, egui::Color32)> {
        let mut out = Vec::new();
        for clipped in &output.shapes {
            collect_text_shapes(&clipped.shape, &mut out);
        }
        out
    }

    /// 渲染一帧并返回该帧绘制出的文字形状（文本、矩形、实际/回退颜色）。
    fn render_frame_texts(
        ctx: &egui::Context,
        rows: &[TorrentStatus],
        selection: &mut SelectionState,
        sort: &mut Option<SortSpec>,
        screen: egui::Rect,
    ) -> Vec<(String, egui::Rect, egui::Color32)> {
        let input = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        let output = ctx.run_ui(input, |ui| {
            let _ = show_task_table(ui, rows, selection, sort);
        });
        let texts = output_text_shapes(&output);
        output.drop_without_applying_deltas();
        texts
    }

    #[test]
    fn keyboard_navigation_moves_extends_jumps_and_selects_all() {
        let rows = vec![row(1, "alpha"), row(2, "beta"), row(3, "gamma")];
        let ctx = egui::Context::default();
        let mut selection = SelectionState::new();
        let mut sort = None;

        let (row_rects, _) =
            capture_geometry_on_screen(&ctx, &rows, &mut selection, &mut sort, screen_rect());

        // 点击第 1 行：单选并激活表格键盘焦点。
        click(
            &ctx,
            &rows,
            &mut selection,
            &mut sort,
            row_rect_from(&row_rects, 1).center(),
            egui::PointerButton::Primary,
            egui::Modifiers::NONE,
        );
        assert_eq!(selected_ids(&selection), vec![TorrentId(1)]);
        assert!(selection.keyboard_active());

        // ↓：单选移动到第 2 行。
        send_key(
            &ctx,
            &rows,
            &mut selection,
            &mut sort,
            egui::Key::ArrowDown,
            egui::Modifiers::NONE,
        );
        assert_eq!(selected_ids(&selection), vec![TorrentId(2)]);
        assert_eq!(selection.focus(), Some(TorrentId(2)));

        // Shift+↓：从锚点 2 扩展区间到第 3 行（锚点保持 2，焦点移到 3）。
        send_key(
            &ctx,
            &rows,
            &mut selection,
            &mut sort,
            egui::Key::ArrowDown,
            egui::Modifiers {
                shift: true,
                ..Default::default()
            },
        );
        assert_eq!(selected_ids(&selection), vec![TorrentId(2), TorrentId(3)]);
        assert_eq!(selection.focus(), Some(TorrentId(3)));
        assert_eq!(selection.anchor(), Some(TorrentId(2)));

        // Home：跳到首行并单选。
        send_key(
            &ctx,
            &rows,
            &mut selection,
            &mut sort,
            egui::Key::Home,
            egui::Modifiers::NONE,
        );
        assert_eq!(selected_ids(&selection), vec![TorrentId(1)]);
        assert_eq!(selection.focus(), Some(TorrentId(1)));

        // End：跳到末行并单选。
        send_key(
            &ctx,
            &rows,
            &mut selection,
            &mut sort,
            egui::Key::End,
            egui::Modifiers::NONE,
        );
        assert_eq!(selected_ids(&selection), vec![TorrentId(3)]);
        assert_eq!(selection.focus(), Some(TorrentId(3)));

        // Ctrl+A：全选当前可见行。
        send_key(
            &ctx,
            &rows,
            &mut selection,
            &mut sort,
            egui::Key::A,
            egui::Modifiers {
                ctrl: true,
                ..Default::default()
            },
        );
        assert_eq!(
            selected_ids(&selection),
            vec![TorrentId(1), TorrentId(2), TorrentId(3)]
        );
        assert_eq!(selection.len(), 3);
    }

    #[test]
    fn keyboard_ignored_when_table_not_active() {
        let rows = vec![row(1, "alpha"), row(2, "beta"), row(3, "gamma")];
        let ctx = egui::Context::default();
        let mut selection = SelectionState::new();
        let mut sort = None;
        assert!(!selection.keyboard_active());

        // 从未点击表格：方向键、End、Ctrl+A 均不得改变选择。
        send_key(
            &ctx,
            &rows,
            &mut selection,
            &mut sort,
            egui::Key::ArrowDown,
            egui::Modifiers::NONE,
        );
        send_key(
            &ctx,
            &rows,
            &mut selection,
            &mut sort,
            egui::Key::End,
            egui::Modifiers::NONE,
        );
        send_key(
            &ctx,
            &rows,
            &mut selection,
            &mut sort,
            egui::Key::A,
            egui::Modifiers {
                ctrl: true,
                ..Default::default()
            },
        );

        assert!(selection.is_empty());
        assert_eq!(selection.focus(), None);
    }

    #[test]
    fn keyboard_ctrl_arrow_combo_is_not_intercepted() {
        let rows = vec![row(1, "alpha"), row(2, "beta"), row(3, "gamma")];
        let ctx = egui::Context::default();
        let mut selection = SelectionState::new();
        let mut sort = None;

        let (row_rects, _) =
            capture_geometry_on_screen(&ctx, &rows, &mut selection, &mut sort, screen_rect());
        click(
            &ctx,
            &rows,
            &mut selection,
            &mut sort,
            row_rect_from(&row_rects, 1).center(),
            egui::PointerButton::Primary,
            egui::Modifiers::NONE,
        );

        // Ctrl+↓ 不属于约定的导航组合（仅方向键/Shift+方向键/Home/End/Ctrl+A），
        // 不应被表格拦截而改变选择。
        send_key(
            &ctx,
            &rows,
            &mut selection,
            &mut sort,
            egui::Key::ArrowDown,
            egui::Modifiers {
                ctrl: true,
                ..Default::default()
            },
        );
        assert_eq!(selected_ids(&selection), vec![TorrentId(1)]);
    }

    #[test]
    fn keyboard_ignored_when_text_input_has_focus() {
        let rows = vec![row(1, "alpha"), row(2, "beta"), row(3, "gamma")];
        let ctx = egui::Context::default();
        let mut selection = SelectionState::new();
        let mut sort = None;

        let (row_rects, _) =
            capture_geometry_on_screen(&ctx, &rows, &mut selection, &mut sort, screen_rect());
        click(
            &ctx,
            &rows,
            &mut selection,
            &mut sort,
            row_rect_from(&row_rects, 1).center(),
            egui::PointerButton::Primary,
            egui::Modifiers::NONE,
        );
        assert!(selection.keyboard_active());

        // 模拟文本输入控件持有 egui 键盘焦点（等价于 ctx.egui_wants_keyboard_input()）。
        // 帧末死开关可能清除未渲染的测试焦点，因此每个按键帧前重新请求。
        ctx.memory_mut(|memory| {
            memory.request_focus(egui::Id::unique("table_test_text_input_focus"));
        });
        send_key(
            &ctx,
            &rows,
            &mut selection,
            &mut sort,
            egui::Key::ArrowDown,
            egui::Modifiers::NONE,
        );
        assert_eq!(selected_ids(&selection), vec![TorrentId(1)]);

        ctx.memory_mut(|memory| {
            memory.request_focus(egui::Id::unique("table_test_text_input_focus"));
        });
        send_key(
            &ctx,
            &rows,
            &mut selection,
            &mut sort,
            egui::Key::A,
            egui::Modifiers {
                ctrl: true,
                ..Default::default()
            },
        );
        assert_eq!(selected_ids(&selection), vec![TorrentId(1)]);
        assert_eq!(selection.focus(), Some(TorrentId(1)));
    }

    #[test]
    fn click_outside_table_deactivates_keyboard() {
        let rows = vec![row(1, "alpha"), row(2, "beta"), row(3, "gamma")];
        // 加高屏幕，保证表格下方存在确定的“表格外”点击区域。
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 700.0));
        let ctx = egui::Context::default();
        let mut selection = SelectionState::new();
        let mut sort = None;

        let (row_rects, table_rect) =
            capture_geometry_on_screen(&ctx, &rows, &mut selection, &mut sort, screen);
        click_on_screen(
            &ctx,
            &rows,
            &mut selection,
            &mut sort,
            row_rect_from(&row_rects, 1).center(),
            egui::PointerButton::Primary,
            egui::Modifiers::NONE,
            screen,
        );
        assert!(selection.keyboard_active());

        // 点击表格矩形下方、屏幕内的空白处，应取消表格键盘激活。
        let outside = egui::Pos2::new(
            table_rect.center().x,
            (table_rect.bottom() + 16.0).min(screen.bottom() - 8.0),
        );
        assert!(screen.contains(outside));
        assert!(
            !table_rect.contains(outside),
            "test point must be below table rect: {table_rect:?}"
        );
        click_on_screen(
            &ctx,
            &rows,
            &mut selection,
            &mut sort,
            outside,
            egui::PointerButton::Primary,
            egui::Modifiers::NONE,
            screen,
        );
        assert!(!selection.keyboard_active());

        // 失活后方向键不再移动选择。
        send_key_on_screen(
            &ctx,
            &rows,
            &mut selection,
            &mut sort,
            egui::Key::ArrowDown,
            egui::Modifiers::NONE,
            screen,
        );
        assert_eq!(selected_ids(&selection), vec![TorrentId(1)]);
    }

    #[test]
    fn rate_text_zero_uses_placeholder_and_nonzero_formats() {
        assert_eq!(rate_text(0), t(strings::EMPTY_VALUE));
        assert_eq!(
            rate_text(64 * 1024),
            format::format_rate(64 * 1024)
        );
    }

    #[test]
    fn remove_menu_label_shows_count_only_when_multiple() {
        assert_eq!(remove_menu_label(0), t(strings::CTX_REMOVE));
        assert_eq!(remove_menu_label(1), t(strings::CTX_REMOVE));
        assert_eq!(
            remove_menu_label(3),
            format!("{} ({})", t(strings::CTX_REMOVE), 3)
        );
    }

    #[test]
    fn progress_tooltip_includes_percent_and_byte_sizes() {
        let text = strings::table_progress_tooltip(50.0, "512 KiB", "1.00 MiB");
        assert!(text.contains("50.0%"));
        assert!(text.contains("512 KiB"));
        assert!(text.contains("1.00 MiB"));
    }

    #[test]
    fn empty_table_renders_sortable_header_and_custom_hint() {
        let rows: Vec<TorrentStatus> = vec![];
        let ctx = egui::Context::default();
        let mut selection = SelectionState::new();
        let mut sort = None;
        let hint = "没有匹配的任务";

        probe::start();
        let _ = frame_hint_on_screen(
            &ctx,
            &rows,
            &mut selection,
            &mut sort,
            Vec::new(),
            screen_rect(),
            hint,
        );
        let _ = frame_hint_on_screen(
            &ctx,
            &rows,
            &mut selection,
            &mut sort,
            Vec::new(),
            screen_rect(),
            hint,
        );
        let rects = probe::take().expect("rects");
        // 空表仍渲染全部 12 个表头（两帧预热，每帧 12 条；取最后一帧校验有效矩形）。
        assert_eq!(rects.headers.len(), 24);
        let last_frame_headers: Vec<_> = rects.headers.iter().rev().take(12).collect();
        assert_eq!(last_frame_headers.len(), 12);
        for column in [
            SortColumn::Name,
            SortColumn::Size,
            SortColumn::Progress,
            SortColumn::State,
            SortColumn::Seeds,
            SortColumn::Peers,
            SortColumn::DownSpeed,
            SortColumn::UpSpeed,
            SortColumn::Eta,
            SortColumn::Ratio,
            SortColumn::Category,
            SortColumn::Tags,
        ] {
            assert!(
                last_frame_headers
                    .iter()
                    .any(|(candidate, rect)| *candidate == column && rect.width() > 0.0),
                "missing valid header for {column:?}"
            );
        }
        assert_eq!(rects.empty_hint.as_deref(), Some(hint));

        // 空结果上仍可点击表头切换排序（点“大小”→升序）。
        let size_header = rects
            .headers
            .iter()
            .rev()
            .find(|(column, _)| *column == SortColumn::Size)
            .map(|(_, rect)| *rect)
            .expect("size header rect");
        click(
            &ctx,
            &rows,
            &mut selection,
            &mut sort,
            size_header.center(),
            egui::PointerButton::Primary,
            egui::Modifiers::NONE,
        );
        assert_eq!(
            sort,
            Some(SortSpec {
                column: SortColumn::Size,
                direction: SortDirection::Ascending
            })
        );
    }

    #[test]
    fn click_blank_inside_table_clears_selection() {
        // 空表没有任何行响应，表头之外的表格体/提示区即“空白区域”，确定性可点。
        let rows: Vec<TorrentStatus> = vec![];
        let screen = screen_rect();
        let ctx = egui::Context::default();
        let mut selection = SelectionState::new();
        let mut sort = None;
        selection.click(TorrentId(1), &[TorrentId(1)], SelectModifiers::default());
        assert_eq!(selected_ids(&selection), vec![TorrentId(1)]);

        let (_row_entries, header_entries, table_rect) =
            capture_geometry_full_on_screen(&ctx, &rows, &mut selection, &mut sort, screen);
        let header_rects: Vec<egui::Rect> =
            header_entries.iter().map(|(_, rect)| *rect).collect();
        let row_rects: Vec<egui::Rect> = Vec::new();
        let blank = find_blank_table_point(table_rect, &header_rects, &row_rects)
            .unwrap_or_else(|| panic!("expected blank point inside {table_rect:?}"));
        assert!(is_empty_table_click(
            blank,
            table_rect,
            &header_rects,
            &row_rects
        ));

        click_on_screen(
            &ctx,
            &rows,
            &mut selection,
            &mut sort,
            blank,
            egui::PointerButton::Primary,
            egui::Modifiers::NONE,
            screen,
        );
        assert!(selection.is_empty(), "blank click should clear selection");
        assert_eq!(selection.focus(), None);

        // 右键空白区不应清空（仅主键空白点击触发清空）。
        selection.click(TorrentId(1), &[TorrentId(1)], SelectModifiers::default());
        click_on_screen(
            &ctx,
            &rows,
            &mut selection,
            &mut sort,
            blank,
            egui::PointerButton::Secondary,
            egui::Modifiers::NONE,
            screen,
        );
        assert_eq!(selected_ids(&selection), vec![TorrentId(1)]);
    }

    #[test]
    fn clicking_row_or_header_does_not_clear_selection() {
        let rows = vec![row(1, "alpha"), row(2, "beta"), row(3, "gamma")];
        let ctx = egui::Context::default();
        let mut selection = SelectionState::new();
        let mut sort = None;

        let (row_entries, header_entries, _table_rect) =
            capture_geometry_full_on_screen(&ctx, &rows, &mut selection, &mut sort, screen_rect());

        // 选中第 1 行。
        click(
            &ctx,
            &rows,
            &mut selection,
            &mut sort,
            row_rect_from(&row_entries, 1).center(),
            egui::PointerButton::Primary,
            egui::Modifiers::NONE,
        );
        assert_eq!(selected_ids(&selection), vec![TorrentId(1)]);

        // 点击“大小”表头：排序切换，但选择不得被空白清空逻辑误清。
        let size_header = header_entries
            .iter()
            .rev()
            .find(|(column, _)| *column == SortColumn::Size)
            .map(|(_, rect)| *rect)
            .expect("size header rect");
        click(
            &ctx,
            &rows,
            &mut selection,
            &mut sort,
            size_header.center(),
            egui::PointerButton::Primary,
            egui::Modifiers::NONE,
        );
        assert_eq!(selected_ids(&selection), vec![TorrentId(1)]);
        assert_eq!(
            sort,
            Some(SortSpec {
                column: SortColumn::Size,
                direction: SortDirection::Ascending
            })
        );

        // 点击第 2 行：正常改为选中第 2 行（而非清空）。
        click(
            &ctx,
            &rows,
            &mut selection,
            &mut sort,
            row_rect_from(&row_entries, 2).center(),
            egui::PointerButton::Primary,
            egui::Modifiers::NONE,
        );
        assert_eq!(selected_ids(&selection), vec![TorrentId(2)]);
    }

    #[test]
    fn sort_arrow_stays_inside_narrow_header_cells() {
        let rows = vec![row(1, "alpha"), row(2, "beta")];
        // 10 列中最窄的种子/连接 38px、分享率 42px、大小/剩余时间 52px 等均需将箭头落在表头内。
        for column in [
            SortColumn::Name,
            SortColumn::Size,
            SortColumn::Progress,
            SortColumn::State,
            SortColumn::Seeds,
            SortColumn::Peers,
            SortColumn::DownSpeed,
            SortColumn::UpSpeed,
            SortColumn::Eta,
            SortColumn::Ratio,
        ] {
            let ctx = egui::Context::default();
            let mut selection = SelectionState::new();
            let mut sort = Some(SortSpec {
                column,
                direction: SortDirection::Ascending,
            });
            probe::start();
            let _ = frame(&ctx, &rows, &mut selection, &mut sort, Vec::new());
            let _ = frame(&ctx, &rows, &mut selection, &mut sort, Vec::new());
            let rects = probe::take().expect("rects");
            let header = rects
                .headers
                .iter()
                .rev()
                .find(|(candidate, _)| *candidate == column)
                .map(|(_, rect)| *rect)
                .expect("header rect");
            let arrow = rects
                .header_arrows
                .iter()
                .rev()
                .find(|(candidate, _)| *candidate == column)
                .map(|(_, rect)| *rect)
                .expect("arrow rect");
            assert!(arrow.width() > 0.0, "arrow should have width for {column:?}");
            assert!(
                arrow.left() >= header.left() - 0.5,
                "arrow left outside header {column:?}: {arrow:?} vs {header:?}"
            );
            assert!(
                arrow.right() <= header.right() + 0.5,
                "arrow right outside header {column:?}: {arrow:?} vs {header:?}"
            );
            assert!(
                arrow.center().y >= header.top() - 0.5
                    && arrow.center().y <= header.bottom() + 0.5,
                "arrow vertically outside header {column:?}: {arrow:?} vs {header:?}"
            );
        }
    }

    #[test]
    fn narrow_624px_renders_all_twelve_headers_in_order_without_overlap() {
        let rows = vec![row(1, "alpha"), row(2, "beta")];
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(624.0, 480.0));
        let ctx = egui::Context::default();
        let mut selection = SelectionState::new();
        let mut sort = None;

        probe::start();
        let _ = frame_on_screen(&ctx, &rows, &mut selection, &mut sort, Vec::new(), screen);
        let _ = frame_on_screen(&ctx, &rows, &mut selection, &mut sort, Vec::new(), screen);
        let rects = probe::take().expect("rects");
        let table_rect = rects.table_rect.expect("table rect");
        assert!(
            table_rect.right() <= screen.right() + 0.5,
            "table rect must stay inside 624px screen: {table_rect:?}"
        );
        assert!(
            table_rect.width() <= 624.0 + 0.5,
            "table width should fit 624px: {table_rect:?}"
        );
        let columns = columns();
        assert!(
            rects.headers.len() >= columns.len() * 2,
            "two warm-up frames should capture all headers"
        );
        let headers: Vec<(SortColumn, egui::Rect)> =
            rects.headers[rects.headers.len() - columns.len()..].to_vec();
        assert_eq!(headers.len(), 12);

        for (index, (title, column)) in columns.iter().enumerate() {
            let (actual_column, rect) = headers[index];
            assert_eq!(
                *column, actual_column,
                "header order mismatch at column {index} ({title})"
            );
            assert!(
                rect.width() >= 32.0,
                "header {title} should be at least 32px wide: {rect:?}"
            );
            assert!(
                rect.left() >= table_rect.left() - 0.5,
                "header {title} starts left of table: {rect:?} vs {table_rect:?}"
            );
            assert!(
                rect.right() <= table_rect.right() + 0.5,
                "header {title} overflows table right edge: {rect:?} vs {table_rect:?}"
            );
            assert!(
                rect.right() <= screen.right() + 0.5,
                "header {title} overflows 624px screen: {rect:?}"
            );
            if let Some((prev_title, _)) = index.checked_sub(1).and_then(|prev| columns.get(prev)) {
                let (_, prev_rect) = headers[index - 1];
                assert!(
                    prev_rect.right() <= rect.left() + 0.5,
                    "header {prev_title} overlaps header {title}: {prev_rect:?} vs {rect:?}"
                );
            }
        }
    }

    #[test]
    fn column_width_helpers_fill_available_and_clamp_to_minimums() {
        let mut widths = DEFAULT_COLUMN_WIDTHS;
        fit_column_widths(&mut widths, 700.0, &COLUMN_MIN_WIDTHS);
        let total: f32 = widths.iter().sum();
        assert!((total - 700.0).abs() < 0.01);
        assert_eq!(widths[0], 700.0 - widths[1..].iter().sum::<f32>());

        let mut narrow = DEFAULT_COLUMN_WIDTHS;
        fit_column_widths(&mut narrow, 580.0, &COLUMN_MIN_WIDTHS);
        assert!((narrow.iter().sum::<f32>() - 580.0).abs() < 0.01);
        assert_eq!(narrow[0], COLUMN_MIN_WIDTHS[0]);
        for (index, width) in narrow.iter().enumerate() {
            assert!(*width >= COLUMN_MIN_WIDTHS[index]);
        }

        // 可用宽度小于全部最小宽度之和时保持最小宽度，不再继续压缩。
        let mut tiny = DEFAULT_COLUMN_WIDTHS;
        fit_column_widths(&mut tiny, 100.0, &COLUMN_MIN_WIDTHS);
        assert_eq!(tiny, COLUMN_MIN_WIDTHS);
    }

    #[test]
    fn resize_column_widths_moves_boundary_with_adjacent_column() {
        let mut widths = DEFAULT_COLUMN_WIDTHS;
        fit_column_widths(&mut widths, 900.0, &COLUMN_MIN_WIDTHS);
        let total: f32 = widths.iter().sum();
        let name_before = widths[0];

        // 名称|大小：向右拖 20 → 大小列先让出到最小宽度，进度列再让出剩余部分；
        // 名称列作为自适应列在 fit 后相应变宽；除名称列外的其他列宽度不受影响。
        let size_shrinkable = COL_SIZE_WIDTH - COLUMN_MIN_WIDTHS[1];
        assert_eq!(resize_column_widths(&mut widths, 0, 20.0, &COLUMN_MIN_WIDTHS), 20.0);
        assert_eq!(widths[1], COLUMN_MIN_WIDTHS[1]);
        assert_eq!(widths[2], COL_PROGRESS_WIDTH - (20.0 - size_shrinkable));
        assert_eq!(widths[3], COL_STATE_WIDTH);
        assert_eq!(widths[0], name_before, "名称列宽度由下一帧 fit 重算");
        fit_column_widths(&mut widths, 900.0, &COLUMN_MIN_WIDTHS);
        assert_eq!(widths[0], name_before + 20.0);
        assert!((widths.iter().sum::<f32>() - total).abs() < 0.01);

        // 向左拖 20 → 空出的宽度补给右侧相邻列（大小列回到 60+20），名称列恢复原宽。
        assert_eq!(resize_column_widths(&mut widths, 0, -20.0, &COLUMN_MIN_WIDTHS), -20.0);
        assert_eq!(widths[1], COLUMN_MIN_WIDTHS[1] + 20.0);
        fit_column_widths(&mut widths, 900.0, &COLUMN_MIN_WIDTHS);
        assert_eq!(widths[0], name_before);
        assert!((widths.iter().sum::<f32>() - total).abs() < 0.01);

        // 大小|进度：向右拖 10 → 大小 +10，进度 -10，其余列不变。
        let mut widths = DEFAULT_COLUMN_WIDTHS;
        fit_column_widths(&mut widths, 900.0, &COLUMN_MIN_WIDTHS);
        let progress_before = widths[2];
        assert_eq!(resize_column_widths(&mut widths, 1, 10.0, &COLUMN_MIN_WIDTHS), 10.0);
        assert_eq!(widths[1], COL_SIZE_WIDTH + 10.0);
        assert_eq!(widths[2], progress_before - 10.0);
        assert_eq!(widths[0], name_before);
        assert!((widths.iter().sum::<f32>() - total).abs() < 0.01);

        // 向左拖 10 → 大小列收窄回默认，进度列恢复原宽。
        assert_eq!(resize_column_widths(&mut widths, 1, -10.0, &COLUMN_MIN_WIDTHS), -10.0);
        assert_eq!(widths[1], COL_SIZE_WIDTH);
        assert_eq!(widths[2], progress_before);

        // 向左拖到左列最小宽度后停止，空出的宽度只补给相邻列。
        widths[1] = COLUMN_MIN_WIDTHS[1] + 5.0;
        assert_eq!(resize_column_widths(&mut widths, 1, -100.0, &COLUMN_MIN_WIDTHS), -5.0);
        assert_eq!(widths[1], COLUMN_MIN_WIDTHS[1]);
        assert_eq!(widths[2], progress_before + 5.0);

        // 向右拖到右侧全部最小宽度后停止。
        let mut widths = DEFAULT_COLUMN_WIDTHS;
        fit_column_widths(&mut widths, 900.0, &COLUMN_MIN_WIDTHS);
        let max_growth: f32 = (1..COLUMN_COUNT)
            .map(|index| (widths[index] - COLUMN_MIN_WIDTHS[index]).max(0.0))
            .sum();
        let applied = resize_column_widths(&mut widths, 0, 100_000.0, &COLUMN_MIN_WIDTHS);
        assert_eq!(applied, max_growth);
        for index in 1..COLUMN_COUNT {
            assert_eq!(widths[index], COLUMN_MIN_WIDTHS[index]);
        }
    }

    fn header_from(headers: &[(SortColumn, egui::Rect)], column: SortColumn) -> egui::Rect {
        headers
            .iter()
            .rev()
            .find(|(candidate, _)| *candidate == column)
            .map(|(_, rect)| *rect)
            .expect("header rect")
    }

    #[allow(clippy::too_many_arguments)]
    fn drag_on_screen(
        ctx: &egui::Context,
        rows: &[TorrentStatus],
        selection: &mut SelectionState,
        sort: &mut Option<SortSpec>,
        from: egui::Pos2,
        to: egui::Pos2,
        screen: egui::Rect,
    ) {
        let _ = frame_on_screen(
            ctx,
            rows,
            selection,
            sort,
            vec![egui::Event::PointerMoved(from)],
            screen,
        );
        let _ = frame_on_screen(
            ctx,
            rows,
            selection,
            sort,
            vec![egui::Event::PointerButton {
                pos: from,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
            screen,
        );
        let _ = frame_on_screen(
            ctx,
            rows,
            selection,
            sort,
            vec![egui::Event::PointerMoved(to)],
            screen,
        );
        let _ = frame_on_screen(
            ctx,
            rows,
            selection,
            sort,
            vec![egui::Event::PointerButton {
                pos: to,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
            screen,
        );
    }

    fn table_headers_total_width(headers: &[(SortColumn, egui::Rect)]) -> f32 {
        let columns = columns();
        columns
            .iter()
            .map(|(_, column)| header_from(headers, *column).width())
            .sum()
    }

    /// 表头宽度契约：表头文字在任何可用宽度下都完整可见。
    ///
    /// 表头宽度按当前字体实测文字宽度得到（natural_column_widths），列宽不会被压到
    /// 该宽度以下，因此文字既不会被截断也不会被迫换行；空间不足时允许收缩到硬性下限，
    /// 此时表头换行显示（HEADER_HEIGHT_WRAPPED）而不是被截断。
    #[test]
    fn header_columns_keep_header_text_fully_visible() {
        let rows = vec![row(1, "alpha")];
        for width in [900.0_f32, 800.0, 700.0, 640.0, 600.0] {
            let ctx = egui::Context::default();
            let mut selection = SelectionState::new();
            let mut sort = None;
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 320.0));
            let input = egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            };
            // 与渲染使用同一字体度量实测表头文字宽度。
            let mut measured: Vec<f32> = Vec::new();
            let output = ctx.run_ui(input, |ui| {
                measured = columns()
                    .iter()
                    .map(|(title, _)| header_title_width(ui, title))
                    .collect();
            });
            output.drop_without_applying_deltas();
            assert_eq!(measured.len(), COLUMN_COUNT);

            probe::start();
            let _ = frame_on_screen(&ctx, &rows, &mut selection, &mut sort, Vec::new(), screen);
            let _ = frame_on_screen(&ctx, &rows, &mut selection, &mut sort, Vec::new(), screen);
            let rects = probe::take().expect("table rects should be captured");
            for (index, (title, column)) in columns().iter().enumerate() {
                let rect = header_from(&rects.headers, *column);
                let text_width = measured[index];
                assert!(
                    rect.width() + 0.5 >= text_width,
                    "header {title} truncated at {width}px: cell={} text={text_width}",
                    rect.width()
                );
                assert!(
                    rect.width() + 0.5 >= COLUMN_MIN_WIDTHS[index],
                    "header {title} narrower than hard floor at {width}px: {}",
                    rect.width()
                );
            }
        }
    }

    fn assert_headers_not_below_minimums(headers: &[(SortColumn, egui::Rect)]) {
        let columns = columns();
        for (index, (title, column)) in columns.iter().enumerate() {
            let width = header_from(headers, *column).width();
            assert!(
                width >= COLUMN_MIN_WIDTHS[index] - 1.0,
                "header {title} narrower than minimum: {width}"
            );
        }
    }

    #[test]
    fn dragging_header_separator_resizes_columns_and_keeps_fill_width() {
        let rows = vec![row(1, "alpha"), row(2, "beta")];
        let ctx = egui::Context::default();
        let mut selection = SelectionState::new();
        let mut sort = None;
        let screen = screen_rect();

        let (_, before, _) =
            capture_geometry_full_on_screen(&ctx, &rows, &mut selection, &mut sort, screen);
        let name_before = header_from(&before, SortColumn::Name);
        let size_before = header_from(&before, SortColumn::Size);
        let total_before = table_headers_total_width(&before);

        // 名称 | 大小 分隔线：向右拖 10px（大小列可让出的余量）→ 名称列 +10、大小列 -10，
        // 其余列不变，总宽保持填满。
        let boundary_x = f32::midpoint(name_before.right(), size_before.left());
        let y = name_before.center().y;
        drag_on_screen(
            &ctx,
            &rows,
            &mut selection,
            &mut sort,
            egui::pos2(boundary_x, y),
            egui::pos2(boundary_x + 10.0, y),
            screen,
        );
        assert_eq!(sort, None, "拖动分隔线不应触发表头排序");
        assert!(selection.is_empty(), "拖动分隔线不应改变选择集");

        let (_, after_name_drag, _) =
            capture_geometry_full_on_screen(&ctx, &rows, &mut selection, &mut sort, screen);
        let name_after = header_from(&after_name_drag, SortColumn::Name);
        let size_after = header_from(&after_name_drag, SortColumn::Size);
        assert!(
            (name_after.width() - (name_before.width() + 10.0)).abs() <= 2.5,
            "name width should grow by drag delta: {} -> {}",
            name_before.width(),
            name_after.width()
        );
        assert!(
            (name_after.right() - (name_before.right() + 10.0)).abs() <= 2.5,
            "dragged boundary should follow pointer: {} -> {}",
            name_before.right(),
            name_after.right()
        );
        assert!(
            (size_after.width() - (size_before.width() - 10.0)).abs() <= 1.0,
            "adjacent size column should give way: {} -> {}",
            size_before.width(),
            size_after.width()
        );
        assert!(
            (table_headers_total_width(&after_name_drag) - total_before).abs() <= 1.0,
            "total width should stay filled"
        );
        assert_headers_not_below_minimums(&after_name_drag);

        // 大小 | 进度 分隔线：向右拖 20px → 大小列 +20（进度与状态列依次让出，其余不变），
        // 名称列不变，总宽不变。
        let size2 = header_from(&after_name_drag, SortColumn::Size);
        let progress2 = header_from(&after_name_drag, SortColumn::Progress);
        let name2 = header_from(&after_name_drag, SortColumn::Name);
        let boundary_x = f32::midpoint(size2.right(), progress2.left());
        let y = size2.center().y;
        drag_on_screen(
            &ctx,
            &rows,
            &mut selection,
            &mut sort,
            egui::pos2(boundary_x, y),
            egui::pos2(boundary_x + 20.0, y),
            screen,
        );
        let (_, after_size_drag, _) =
            capture_geometry_full_on_screen(&ctx, &rows, &mut selection, &mut sort, screen);
        let name3 = header_from(&after_size_drag, SortColumn::Name);
        let size3 = header_from(&after_size_drag, SortColumn::Size);
        assert!(
            (size3.width() - (size2.width() + 20.0)).abs() <= 2.5,
            "size width should grow by drag delta: {} -> {}",
            size2.width(),
            size3.width()
        );
        assert!(
            (size3.right() - (size2.right() + 20.0)).abs() <= 2.5,
            "dragged boundary should follow pointer: {} -> {}",
            size2.right(),
            size3.right()
        );
        assert!((name3.width() - name2.width()).abs() <= 1.0);
        assert!(
            (table_headers_total_width(&after_size_drag) - total_before).abs() <= 1.0,
            "total width should stay filled"
        );
        assert_headers_not_below_minimums(&after_size_drag);
        assert_eq!(sort, None);
    }

    #[test]
    fn seeds_and_peers_columns_render_separate_connected_counts() {
        const SEEDS: usize = 7;
        const PEERS: usize = 13;
        let mut status = row(1, "seeds-peers");
        status.connected_seeds = SEEDS;
        status.connected_peers = PEERS;
        let rows = vec![status];
        let ctx = egui::Context::default();
        let mut selection = SelectionState::new();
        let mut sort = None;
        let screen = screen_rect();

        probe::start();
        let _ = frame_on_screen(&ctx, &rows, &mut selection, &mut sort, Vec::new(), screen);
        let _ = frame_on_screen(&ctx, &rows, &mut selection, &mut sort, Vec::new(), screen);
        let rects = probe::take().expect("rects");
        let header_rect = |column: SortColumn| {
            rects
                .headers
                .iter()
                .rev()
                .find(|(candidate, _)| *candidate == column)
                .map(|(_, rect)| *rect)
                .expect("header rect")
        };
        let seeds_header = header_rect(SortColumn::Seeds);
        let peers_header = header_rect(SortColumn::Peers);

        let texts = render_frame_texts(&ctx, &rows, &mut selection, &mut sort, screen);
        let text_in_column = |value: &str, header: egui::Rect| {
            texts.iter().any(|(text, rect, _)| {
                text == value
                    && rect.center().x >= header.left() - 0.5
                    && rect.center().x <= header.right() + 0.5
            })
        };
        assert!(
            text_in_column(&SEEDS.to_string(), seeds_header),
            "seeds column should render connected_seeds={SEEDS}; headers: {seeds_header:?}, texts: {texts:?}"
        );
        assert!(
            text_in_column(&PEERS.to_string(), peers_header),
            "peers column should render connected_peers={PEERS}; headers: {peers_header:?}, texts: {texts:?}"
        );
        assert!(!text_in_column(&SEEDS.to_string(), peers_header));
        assert!(!text_in_column(&PEERS.to_string(), seeds_header));
    }

    #[test]
    fn selected_row_labels_and_progress_text_use_accent_text() {
        let rows = vec![row(1, "alpha"), row(2, "beta")];
        let visible: Vec<TorrentId> = rows.iter().map(|status| status.id).collect();
        for dark_mode in [false, true] {
            let ctx = egui::Context::default();
            ctx.set_visuals(if dark_mode {
                egui::Visuals::dark()
            } else {
                egui::Visuals::light()
            });
            let mut selection = SelectionState::new();
            selection.click(TorrentId(1), &visible, SelectModifiers::default());
            let mut sort = None;
            let screen = screen_rect();

            probe::start();
            let _ = frame_on_screen(&ctx, &rows, &mut selection, &mut sort, Vec::new(), screen);
            let _ = frame_on_screen(&ctx, &rows, &mut selection, &mut sort, Vec::new(), screen);
            let rects = probe::take().expect("rects");
            let row1 = row_rect_from(&rects.rows, 1);
            let palette = theme::palette(dark_mode);
            let texts = render_frame_texts(&ctx, &rows, &mut selection, &mut sort, screen);
            let text_in_row = |value: &str| {
                texts.iter().find(|(text, rect, _)| {
                    text == value
                        && rect.center().y >= row1.top() - 0.5
                        && rect.center().y <= row1.bottom() + 0.5
                })
            };
            let (_, _, name_color) = text_in_row("alpha").unwrap_or_else(|| {
                panic!("selected row name label missing (dark_mode={dark_mode})")
            });
            assert_eq!(
                *name_color, palette.accent_text,
                "selected row Label should use accent_text (dark_mode={dark_mode})"
            );
            let (_, _, progress_color) = text_in_row("50%").unwrap_or_else(|| {
                panic!("selected row progress text missing (dark_mode={dark_mode})")
            });
            assert_eq!(
                *progress_color, palette.accent_text,
                "selected row ProgressBar text should use accent_text (dark_mode={dark_mode})"
            );
        }
    }

    #[test]
    fn failed_row_renders_with_error_hover_and_no_actions() {
        let mut failed = row(1, "broken");
        failed.state = TorrentState::Failed;
        failed.error = Some("tracker returned 404".to_owned());
        let rows = vec![failed];
        let ctx = egui::Context::default();
        let mut selection = SelectionState::new();
        let mut sort = None;
        // 渲染失败行（走错误色 + 前缀 + 错误 hover 分支）不应产生动作或 panic。
        let actions = frame(&ctx, &rows, &mut selection, &mut sort, Vec::new());
        assert!(actions.is_empty());
    }
}
