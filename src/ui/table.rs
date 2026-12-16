//! 虚拟化任务列表：固定表头、点击表头排序、多选与右键菜单。

use eframe::egui;
use egui_extras::{Column, TableBuilder};

use crate::session::{TorrentId, TorrentStatus};

use super::format;
use super::state::{
    SelectModifiers, SelectionState, SortColumn, SortDirection, SortSpec, next_sort,
};
use super::strings;

/// 数据行内部高度（不含 cell margin）。
const ROW_HEIGHT: f32 = 24.0;
/// 表头内部高度。
const HEADER_HEIGHT: f32 = 22.0;

// 列宽（内部宽度，不含 cell margin）。配合 `cell_margin(2, 2)`：
// 固定列合计 502 + 名称列最小 92 + 9 列水平内边距 36 = 630 px，
// 可完整放入 800 px 最小窗口（侧栏 150 + 中央面板边距 16 后剩 634 px）；
// 默认 1120 px 窗口下名称列约 416 px。
const COL_NAME_MIN_WIDTH: f32 = 92.0;
const COL_SIZE_WIDTH: f32 = 68.0;
const COL_PROGRESS_WIDTH: f32 = 62.0;
const COL_STATE_WIDTH: f32 = 48.0;
const COL_PEERS_WIDTH: f32 = 66.0;
const COL_DOWN_SPEED_WIDTH: f32 = 70.0;
const COL_UP_SPEED_WIDTH: f32 = 70.0;
const COL_ETA_WIDTH: f32 = 70.0;
const COL_RATIO_WIDTH: f32 = 48.0;
/// 单元格内边距：水平 4 / 垂直 4（比默认 symmetric(4, 2) 更紧凑，为 9 列腾出空间）。
const CELL_MARGIN: egui::Margin = egui::Margin::symmetric(2, 2);

/// 表格交互产生的动作；由 `TorrentApp` 转换为会话命令。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TableAction {
    Pause(TorrentId),
    Resume(TorrentId),
    Remove(Vec<TorrentId>),
}

/// 各列表头文案与对应排序列（顺序与 `columns` 一致）。
const COLUMNS: [(&str, SortColumn); 9] = [
    (strings::COL_NAME, SortColumn::Name),
    (strings::COL_SIZE, SortColumn::Size),
    (strings::COL_PROGRESS, SortColumn::Progress),
    (strings::COL_STATE, SortColumn::State),
    (strings::COL_PEERS, SortColumn::Peers),
    (strings::COL_DOWN_SPEED, SortColumn::DownSpeed),
    (strings::COL_UP_SPEED, SortColumn::UpSpeed),
    (strings::COL_ETA, SortColumn::Eta),
    (strings::COL_RATIO, SortColumn::Ratio),
];

/// 渲染任务表格。
///
/// - 使用 `egui_extras::TableBuilder` 的 `body.rows` 虚拟化，仅渲染可见行；
/// - 表头固定且可点击排序（同列切换升降序，异列设为升序并写回 `sort`）；
/// - 行单击按 `SelectModifiers` 更新 `selection`，双击仅选中该行；
/// - 右键先更新选择再弹出菜单，返回 `Pause/Resume/Remove` 动作；
///   `Remove` 携带当前全部选中 id。
pub fn show_task_table(
    ui: &mut egui::Ui,
    rows: &[TorrentStatus],
    selection: &mut SelectionState,
    sort: &mut Option<SortSpec>,
) -> Vec<TableAction> {
    let mut actions = Vec::new();
    if rows.is_empty() {
        ui.vertical_centered(|ui| {
            ui.add_space(24.0);
            ui.label(strings::EMPTY_TORRENT_LIST);
        });
        return actions;
    }

    let visible_order: Vec<TorrentId> = rows.iter().map(|status| status.id).collect();
    let modifiers = ui.ctx().input(|input| input.modifiers);
    let select_modifiers = SelectModifiers {
        ctrl: modifiers.ctrl || modifiers.command,
        shift: modifiers.shift,
    };
    let mut header_clicks: Vec<SortColumn> = Vec::new();
    #[cfg(test)]
    let capture_rects = probe::is_active();

    {
        let current_sort = *sort;
        let builder = TableBuilder::new(ui)
            .id_salt("task_table")
            .striped(true)
            .sense(egui::Sense::click())
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
            .cell_margin(CELL_MARGIN)
            .column(Column::remainder().at_least(COL_NAME_MIN_WIDTH).clip(true))
            .column(Column::exact(COL_SIZE_WIDTH))
            .column(Column::exact(COL_PROGRESS_WIDTH))
            .column(Column::exact(COL_STATE_WIDTH))
            .column(Column::exact(COL_PEERS_WIDTH))
            .column(Column::exact(COL_DOWN_SPEED_WIDTH))
            .column(Column::exact(COL_UP_SPEED_WIDTH))
            .column(Column::exact(COL_ETA_WIDTH))
            .column(Column::exact(COL_RATIO_WIDTH));

        let table = builder.header(HEADER_HEIGHT, |mut header| {
            for (title, column) in COLUMNS {
                let label = header_label(title, current_sort, column);
                let (_, response) = header.col(|ui| {
                    ui.strong(label);
                });
                #[cfg(test)]
                if capture_rects {
                    probe::push_header(column, response.rect);
                }
                if response.clicked() {
                    header_clicks.push(column);
                }
            }
        });

        table.body(|body| {
            body.rows(ROW_HEIGHT, rows.len(), |mut row| {
                let index = row.index();
                let Some(status) = rows.get(index) else {
                    return;
                };
                row.set_selected(selection.contains(status.id));

                row.col(|ui| {
                    ui.add(egui::Label::new(status.name.as_str()).truncate());
                });
                row.col(|ui| {
                    ui.label(format::format_size(status.total_length));
                });
                row.col(|ui| {
                    ui.add(
                        egui::ProgressBar::new(format::progress_fraction(status))
                            .show_percentage(),
                    );
                });
                row.col(|ui| {
                    ui.label(format::state_label(status.state));
                });
                row.col(|ui| {
                    ui.label(format!(
                        "{}/{}",
                        status.connected_seeds, status.connected_peers
                    ));
                });
                row.col(|ui| {
                    ui.label(format::format_rate(status.download_rate));
                });
                row.col(|ui| {
                    ui.label(format::format_rate(status.upload_rate));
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

                let response = row.response();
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
                    if ui.button(strings::CTX_RESUME).clicked() {
                        ui.close();
                        actions.push(TableAction::Resume(status.id));
                    }
                    if ui.button(strings::CTX_PAUSE).clicked() {
                        ui.close();
                        actions.push(TableAction::Pause(status.id));
                    }
                    ui.separator();
                    if ui.button(strings::CTX_REMOVE).clicked() {
                        ui.close();
                        let ids: Vec<TorrentId> = selection.iter().copied().collect();
                        actions.push(TableAction::Remove(ids));
                    }
                });
            });
        });
    }

    for column in header_clicks {
        *sort = Some(next_sort(*sort, column));
    }
    actions
}

/// 表头文案：当前排序列追加升/降序指示符。
fn header_label(title: &str, sort: Option<SortSpec>, column: SortColumn) -> String {
    match sort {
        Some(spec) if spec.column == column => {
            let suffix = match spec.direction {
                SortDirection::Ascending => strings::SORT_ASC_SUFFIX,
                SortDirection::Descending => strings::SORT_DESC_SUFFIX,
            };
            format!("{title}{suffix}")
        }
        _ => title.to_owned(),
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

    pub(crate) fn push_row(id: TorrentId, rect: Rect) {
        CAPTURE.with(|capture| {
            if let Some(rects) = capture.borrow_mut().as_mut() {
                rects.rows.push((id, rect));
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
    fn header_label_appends_direction_indicator() {
        let asc = Some(SortSpec {
            column: SortColumn::Name,
            direction: SortDirection::Ascending,
        });
        assert_eq!(
            header_label(strings::COL_NAME, asc, SortColumn::Name),
            format!("{}{}", strings::COL_NAME, strings::SORT_ASC_SUFFIX)
        );
        let desc = Some(SortSpec {
            column: SortColumn::Name,
            direction: SortDirection::Descending,
        });
        assert_eq!(
            header_label(strings::COL_NAME, desc, SortColumn::Name),
            format!("{}{}", strings::COL_NAME, strings::SORT_DESC_SUFFIX)
        );
        assert_eq!(
            header_label(strings::COL_SIZE, desc, SortColumn::Size),
            strings::COL_SIZE
        );
    }

    fn screen_rect() -> egui::Rect {
        egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 320.0))
    }

    fn frame(
        ctx: &egui::Context,
        rows: &[TorrentStatus],
        selection: &mut SelectionState,
        sort: &mut Option<SortSpec>,
        events: Vec<egui::Event>,
    ) -> Vec<TableAction> {
        let input = egui::RawInput {
            screen_rect: Some(screen_rect()),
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
        // 修饰键需通过 ModifiersChanged 事件广播（与真实 winit 集成一致）。
        let _ = frame(
            ctx,
            rows,
            selection,
            sort,
            vec![
                egui::Event::ModifiersChanged(modifiers),
                egui::Event::PointerMoved(pos),
            ],
        );
        let _ = frame(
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
        );
        let _ = frame(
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
        );
        // 释放修饰键，避免影响后续点击。
        if modifiers != egui::Modifiers::NONE {
            let _ = frame(
                ctx,
                rows,
                selection,
                sort,
                vec![egui::Event::ModifiersChanged(egui::Modifiers::NONE)],
            );
        }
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
}
