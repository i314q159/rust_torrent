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

    {
        let current_sort = *sort;
        let builder = TableBuilder::new(ui)
            .id_salt("task_table")
            .striped(true)
            .sense(egui::Sense::click())
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
            .column(Column::remainder().at_least(110.0).clip(true))
            .column(Column::exact(72.0))
            .column(Column::exact(100.0))
            .column(Column::exact(58.0))
            .column(Column::exact(72.0))
            .column(Column::exact(80.0))
            .column(Column::exact(80.0))
            .column(Column::exact(66.0))
            .column(Column::exact(52.0));

        let table = builder.header(HEADER_HEIGHT, |mut header| {
            for (title, column) in COLUMNS {
                let label = header_label(title, current_sort, column);
                let (_, response) = header.col(|ui| {
                    ui.strong(label);
                });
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
}
