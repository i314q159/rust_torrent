//! qBittorrent 风格左侧筛选侧边栏：状态 / 类别 / 标签 / TRACKER 分组、彩色图标与计数。

use eframe::egui;

use crate::session::SessionSnapshot;

use super::icons::{self, Icon};
use super::state::{CategoryFilter, StatusFilter, TagFilter, TorrentFilter};
use super::strings;
use super::theme::{self, QbtPalette};
use super::i18n::{t, t_static};

/// 侧栏默认宽度。
const SIDEBAR_DEFAULT_WIDTH: f32 = 160.0;
/// 侧栏最小宽度。
const SIDEBAR_MIN_WIDTH: f32 = 130.0;
/// 面板内边距（紧凑，贴近 qBittorrent 侧栏）。
const PANEL_MARGIN: i8 = 4;
/// 分组子项缩进（约 10–12px）。
const SECTION_INDENT: f32 = 10.0;
/// 紧凑过滤行高度。
const FILTER_ROW_HEIGHT: f32 = 20.0;
/// 过滤行文本左侧内边距（图标之前）。
const ROW_TEXT_PADDING_X: f32 = 4.0;
/// 行内图标边长与图标-文本间距。
const ROW_ICON_SIZE: f32 = 14.0;
const ROW_ICON_GAP: f32 = 5.0;

/// 状态过滤项对应的彩色图标。
fn status_icon(status: StatusFilter) -> Icon {
    match status {
        StatusFilter::All => Icon::StatusAll,
        StatusFilter::Downloading => Icon::StatusDownloading,
        StatusFilter::Seeding => Icon::StatusSeeding,
        StatusFilter::Completed => Icon::StatusCompleted,
        StatusFilter::Resumed => Icon::StatusRunning,
        StatusFilter::Stopped => Icon::StatusStopped,
        StatusFilter::Active => Icon::StatusActive,
        StatusFilter::Inactive => Icon::StatusInactive,
        StatusFilter::Paused => Icon::StatusPaused,
        StatusFilter::UploadPaused => Icon::StatusUploadPaused,
        StatusFilter::DownloadPaused => Icon::StatusDownloadPaused,
        StatusFilter::Checking => Icon::StatusChecking,
        StatusFilter::Moving => Icon::StatusMoving,
        StatusFilter::Errored => Icon::StatusErrored,
    }
}

/// 渲染筛选侧边栏（自建 left panel）。
///
/// 返回 `true` 表示筛选条件在本帧发生变化，调用方需裁剪选择集到可见任务。
pub fn show_filter_sidebar(
    ui: &mut egui::Ui,
    snapshot: &SessionSnapshot,
    filter: &mut TorrentFilter,
) -> bool {
    let palette = theme::current(ui);
    #[cfg(test)]
    let capture_rects = probe::is_active();
    let mut changed = false;

    let panel_response = egui::Panel::left("filters")
        .resizable(true)
        .default_size(SIDEBAR_DEFAULT_WIDTH)
        .min_size(SIDEBAR_MIN_WIDTH)
        .show_separator_line(false)
        .frame(
            egui::Frame::new()
                .fill(palette.sidebar_bg)
                .inner_margin(egui::Margin::same(PANEL_MARGIN)),
        )
        .show(ui, |ui| {
            // 侧栏内统一使用紧凑度量：短行距、约 10px 缩进、20px 行高。
            ui.spacing_mut().indent = SECTION_INDENT;
            ui.spacing_mut().item_spacing = egui::vec2(4.0, 1.0);
            ui.spacing_mut().interact_size.y = FILTER_ROW_HEIGHT;
            ui.spacing_mut().button_padding = egui::vec2(4.0, 1.0);

            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.add_space(1.0);

                    collapsing_section(
                        ui,
                        "sidebar_status_section",
                        t_static(strings::FILTER_SECTION_STATUS),
                        |ui| {
                            for status_filter in StatusFilter::ALL {
                                let count = snapshot
                                    .torrents
                                    .iter()
                                    .filter(|status| status_filter.matches(status))
                                    .count();
                                let label = strings::filter_count_label(
                                    status_filter.label(),
                                    count,
                                );
                                let selected = filter.status == status_filter;
                                let response = filter_row(
                                    ui,
                                    &label,
                                    status_icon(status_filter),
                                    selected,
                                    &palette,
                                );
                                #[cfg(test)]
                                if capture_rects {
                                    probe::push(status_filter, response.rect);
                                }
                                if response.clicked() && !selected {
                                    filter.status = status_filter;
                                    changed = true;
                                }
                            }
                        },
                    );

                    collapsing_section(
                        ui,
                        "sidebar_categories_section",
                        t_static(strings::FILTER_SECTION_CATEGORIES),
                        |ui| {
                            // 类别分组：全部 / 未分类 + 全局类别列表（点击即筛选，可与状态筛选取交集）。
                            for (category_filter, count) in category_filters(snapshot) {
                                let label =
                                    strings::filter_count_label(&category_filter.label(), count);
                                let selected = filter.category == category_filter;
                                let response = filter_row(
                                    ui,
                                    &label,
                                    Icon::Category,
                                    selected,
                                    &palette,
                                );
                                if response.clicked() && !selected {
                                    filter.category = category_filter;
                                    changed = true;
                                }
                            }
                        },
                    );

                    collapsing_section(
                        ui,
                        "sidebar_tags_section",
                        t_static(strings::FILTER_SECTION_TAGS),
                        |ui| {
                            // 标签分组：全部 / 无标签 + 全部任务的标签并集。
                            for (tag_filter, count) in tag_filters(snapshot) {
                                let label =
                                    strings::filter_count_label(&tag_filter.label(), count);
                                let selected = filter.tag == tag_filter;
                                let response =
                                    filter_row(ui, &label, Icon::Tag, selected, &palette);
                                if response.clicked() && !selected {
                                    filter.tag = tag_filter;
                                    changed = true;
                                }
                            }
                        },
                    );

                    collapsing_section(
                        ui,
                        "sidebar_trackers_section",
                        t_static(strings::FILTER_SECTION_TRACKERS),
                        |ui| {
                            // 暂无 Tracker 数据：仅展示各项计数，点击不改变任何状态。
                            let total = snapshot.torrents.len();
                            let entries = [
                                (t(strings::FILTER_TRACKERS_ALL), Icon::TrackerAll, total),
                                (t(strings::FILTER_TRACKERS_MISSING), Icon::TrackerMissing, 0),
                                (t(strings::FILTER_TRACKERS_ERROR), Icon::TrackerError, 0),
                                (
                                    t(strings::FILTER_TRACKERS_OTHER_ERROR),
                                    Icon::TrackerOtherError,
                                    0,
                                ),
                                (t(strings::FILTER_TRACKERS_WARNING), Icon::TrackerWarning, 0),
                            ];
                            for (index, (label, icon, count)) in entries.into_iter().enumerate() {
                                let text = strings::filter_count_label(&label, count);
                                let _ = filter_row(ui, &text, icon, index == 0, &palette);
                            }
                        },
                    );
                });
        });

    // 右侧 1px 分隔线（面板已关闭内置分隔线，确保使用调色板边框色）。
    let panel_rect = panel_response.response.rect;
    ui.painter().vline(
        panel_rect.right() - 0.5,
        panel_rect.y_range(),
        egui::Stroke::new(1.0, palette.border),
    );

    changed
}

/// 类别筛选项与其命中任务数：全部 / 未分类 + 全局类别列表。
fn category_filters(snapshot: &SessionSnapshot) -> Vec<(CategoryFilter, usize)> {
    let mut entries: Vec<(CategoryFilter, usize)> = CategoryFilter::ALL
        .into_iter()
        .map(|filter| {
            let count = match &filter {
                CategoryFilter::All => snapshot.torrents.len(),
                CategoryFilter::Uncategorized => snapshot
                    .torrents
                    .iter()
                    .filter(|status| status.category.is_none())
                    .count(),
                CategoryFilter::Named(_) => 0,
            };
            (filter, count)
        })
        .collect();
    for category in &snapshot.categories {
        let count = snapshot
            .torrents
            .iter()
            .filter(|status| status.category.as_deref() == Some(category.as_str()))
            .count();
        entries.push((CategoryFilter::Named(category.clone()), count));
    }
    entries
}

/// 标签筛选项与其命中任务数：全部 / 无标签 + 全部任务的标签并集。
fn tag_filters(snapshot: &SessionSnapshot) -> Vec<(TagFilter, usize)> {
    let mut entries: Vec<(TagFilter, usize)> = TagFilter::ALL
        .into_iter()
        .map(|filter| {
            let count = match &filter {
                TagFilter::All => snapshot.torrents.len(),
                TagFilter::Untagged => {
                    snapshot.torrents.iter().filter(|status| status.tags.is_empty()).count()
                }
                TagFilter::Named(_) => 0,
            };
            (filter, count)
        })
        .collect();
    for tag in &snapshot.tags {
        let count = snapshot
            .torrents
            .iter()
            .filter(|status| status.tags.iter().any(|item| item == tag))
            .count();
        entries.push((TagFilter::Named(tag.clone()), count));
    }
    entries
}

/// 可折叠分组（默认展开，子项按 [`SECTION_INDENT`] 缩进）。
fn collapsing_section(
    ui: &mut egui::Ui,
    id_salt: &'static str,
    title: &'static str,
    add_body: impl FnOnce(&mut egui::Ui),
) {
    let _ = egui::CollapsingHeader::new(title)
        .id_salt(id_salt)
        .default_open(true)
        .show(ui, add_body);
}

/// 单行过滤项：整行宽度可点击，左侧彩色图标，选中使用浅灰高亮，悬停使用淡灰底色。
fn filter_row(
    ui: &mut egui::Ui,
    label: &str,
    icon: Icon,
    selected: bool,
    palette: &QbtPalette,
) -> egui::Response {
    let width = ui.available_width().max(0.0);
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(width, FILTER_ROW_HEIGHT), egui::Sense::click());
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);

    if ui.is_rect_visible(rect) {
        let background = if selected {
            Some(palette.sidebar_selected_bg)
        } else if response.is_pointer_button_down_on() {
            Some(palette.pressed_bg)
        } else if response.hovered() {
            Some(palette.sidebar_hover_bg)
        } else {
            None
        };
        if let Some(fill) = background {
            ui.painter().rect_filled(rect, 0.0, fill);
        }
        let icon_rect = egui::Rect::from_min_size(
            egui::pos2(
                rect.left() + ROW_TEXT_PADDING_X,
                rect.center().y - ROW_ICON_SIZE / 2.0,
            ),
            egui::vec2(ROW_ICON_SIZE, ROW_ICON_SIZE),
        );
        icons::paint_colored_icon(ui.painter(), icon_rect, icon, true);
        let text_x = icon_rect.right() + ROW_ICON_GAP;
        let font_id = egui::TextStyle::Button.resolve(ui.style());
        ui.painter().text(
            egui::pos2(text_x, rect.center().y),
            egui::Align2::LEFT_CENTER,
            label,
            font_id,
            palette.text,
        );
    }

    response
}

/// 测试专用几何探针：记录状态过滤项响应矩形，供无头指针点击测试定位。
#[cfg(test)]
pub(crate) mod probe {
    use std::cell::RefCell;

    use eframe::egui::Rect;

    use crate::ui::state::StatusFilter;

    thread_local! {
        static CAPTURE: RefCell<Option<Vec<(StatusFilter, Rect)>>> = const { RefCell::new(None) };
    }

    /// 开始捕获（每帧追加记录；读取时取每个键最后一次记录）。
    pub(crate) fn start() {
        CAPTURE.with(|capture| *capture.borrow_mut() = Some(Vec::new()));
    }

    /// 取出并停止捕获。
    pub(crate) fn take() -> Option<Vec<(StatusFilter, Rect)>> {
        CAPTURE.with(|capture| capture.borrow_mut().take())
    }

    pub(crate) fn is_active() -> bool {
        CAPTURE.with(|capture| capture.borrow().is_some())
    }

    pub(crate) fn push(filter: StatusFilter, rect: Rect) {
        CAPTURE.with(|capture| {
            if let Some(entries) = capture.borrow_mut().as_mut() {
                entries.push((filter, rect));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use eframe::egui;

    use crate::session::{SessionSnapshot, TorrentId, TorrentState, TorrentStatus};

    use super::*;

    fn torrent(
        id: u64,
        state: TorrentState,
        downloaded: u64,
        total_length: u64,
    ) -> TorrentStatus {
        TorrentStatus {
            id: TorrentId(id),
            state,
            name: format!("torrent-{id}"),
            total_length,
            downloaded,
            selected_length: total_length,
            selected_downloaded: downloaded,
            save_path: PathBuf::new(),
            ..Default::default()
        }
    }

    fn sample_snapshot() -> SessionSnapshot {
        let mut downloading = torrent(1, TorrentState::Downloading, 100, 1000);
        downloading.download_rate = 100;
        downloading.connected_peers = 1;
        let completed = torrent(2, TorrentState::Completed, 1000, 1000);
        let paused = torrent(3, TorrentState::Paused, 0, 1000);
        let failed = torrent(4, TorrentState::Failed, 0, 1000);
        SessionSnapshot {
            torrents: vec![downloading, completed, paused, failed],
            ..Default::default()
        }
    }

    fn screen_rect() -> egui::Rect {
        egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(600.0, 600.0))
    }

    struct FrameResult {
        changed: bool,
        texts: Vec<String>,
        text_rects: Vec<(String, egui::Rect)>,
        fills: Vec<egui::Color32>,
    }

    fn collect_shape(
        shape: &egui::Shape,
        texts: &mut Vec<String>,
        text_rects: &mut Vec<(String, egui::Rect)>,
        fills: &mut Vec<egui::Color32>,
    ) {
        match shape {
            egui::Shape::Text(text) => {
                let label = text.galley.text().to_owned();
                let rect = egui::Rect::from_min_size(text.pos, text.galley.size());
                texts.push(label.clone());
                text_rects.push((label, rect));
            }
            egui::Shape::Rect(rect) => fills.push(rect.fill),
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    collect_shape(shape, texts, text_rects, fills);
                }
            }
            _ => {}
        }
    }

    fn run_frame(
        ctx: &egui::Context,
        snapshot: &SessionSnapshot,
        filter: &mut TorrentFilter,
        events: Vec<egui::Event>,
    ) -> FrameResult {
        let input = egui::RawInput {
            screen_rect: Some(screen_rect()),
            events,
            ..Default::default()
        };
        let mut changed = false;
        let output = ctx.run_ui(input, |ui| {
            changed = show_filter_sidebar(ui, snapshot, filter);
        });
        let mut texts = Vec::new();
        let mut text_rects = Vec::new();
        let mut fills = Vec::new();
        for clipped in &output.shapes {
            collect_shape(&clipped.shape, &mut texts, &mut text_rects, &mut fills);
        }
        output.drop_without_applying_deltas();
        FrameResult {
            changed,
            texts,
            text_rects,
            fills,
        }
    }

    fn has_text(texts: &[String], needle: &str) -> bool {
        texts.iter().any(|text| text == needle)
    }

    fn text_center(frame: &FrameResult, needle: &str) -> egui::Pos2 {
        frame
            .text_rects
            .iter()
            .rev()
            .find(|(text, _)| text == needle)
            .map(|(_, rect)| rect.center())
            .unwrap_or_else(|| panic!("missing text {needle:?}; texts={:?}", frame.texts))
    }

    /// 按渲染顺序取第 `nth` 个匹配文本的中心（用于区分多个分组中同名“全部”行）。
    fn nth_text_center(frame: &FrameResult, needle: &str, nth: usize) -> egui::Pos2 {
        frame
            .text_rects
            .iter()
            .filter(|(text, _)| text == needle)
            .nth(nth)
            .map(|(_, rect)| rect.center())
            .unwrap_or_else(|| panic!("missing text #{nth} {needle:?}; texts={:?}", frame.texts))
    }

    fn click_at(
        ctx: &egui::Context,
        snapshot: &SessionSnapshot,
        filter: &mut TorrentFilter,
        pos: egui::Pos2,
    ) -> Vec<FrameResult> {
        let moved = run_frame(
            ctx,
            snapshot,
            filter,
            vec![egui::Event::PointerMoved(pos)],
        );
        let pressed = run_frame(
            ctx,
            snapshot,
            filter,
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        let released = run_frame(
            ctx,
            snapshot,
            filter,
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        vec![moved, pressed, released]
    }

    fn changed_flags(frames: &[FrameResult]) -> Vec<bool> {
        frames.iter().map(|frame| frame.changed).collect()
    }

    #[test]
    fn renders_all_groups_with_expected_counts() {
        let snapshot = sample_snapshot();
        let mut filter = TorrentFilter::default();
        let ctx = egui::Context::default();

        probe::start();
        let frame = run_frame(&ctx, &snapshot, &mut filter, Vec::new());
        let captured = probe::take().expect("status probe rects should be captured");

        assert!(!frame.changed);
        assert_eq!(captured.len(), StatusFilter::ALL.len());
        for (recorded, expected) in captured.iter().zip(StatusFilter::ALL) {
            assert_eq!(recorded.0, expected);
            assert!(recorded.1.width() > 0.0);
            assert!(recorded.1.height() > 0.0);
        }

        // 侧栏不再显示旧的“筛选”标题，只保留四个分组标题。
        assert!(!has_text(&frame.texts, &t(strings::FILTERS_TITLE)));
        for title in [
            t(strings::FILTER_SECTION_STATUS),
            t(strings::FILTER_SECTION_CATEGORIES),
            t(strings::FILTER_SECTION_TAGS),
            t(strings::FILTER_SECTION_TRACKERS),
        ] {
            assert!(has_text(&frame.texts, &title), "missing section {title:?}");
        }

        let expected_counts = [4usize, 1, 1, 1, 2, 1, 1, 3, 1, 0, 1, 0, 0, 1];
        for (status_filter, count) in StatusFilter::ALL.iter().zip(expected_counts) {
            let label = strings::filter_count_label(status_filter.label(), count);
            assert!(
                has_text(&frame.texts, &label),
                "missing status label {label:?}; texts={:?}",
                frame.texts
            );
        }

        for category in CategoryFilter::ALL {
            let label = strings::filter_count_label(&category.label(), 4);
            assert!(has_text(&frame.texts, &label), "missing {label:?}");
        }
        for tag in TagFilter::ALL {
            let label = strings::filter_count_label(&tag.label(), 4);
            assert!(has_text(&frame.texts, &label), "missing {label:?}");
        }
        for (label, count) in [
            (t(strings::FILTER_TRACKERS_ALL), 4),
            (t(strings::FILTER_TRACKERS_MISSING), 0),
            (t(strings::FILTER_TRACKERS_ERROR), 0),
            (t(strings::FILTER_TRACKERS_OTHER_ERROR), 0),
            (t(strings::FILTER_TRACKERS_WARNING), 0),
        ] {
            let text = strings::filter_count_label(&label, count);
            assert!(has_text(&frame.texts, &text), "missing {text:?}");
        }

        // 选中项使用侧栏浅灰高亮填充。
        // 默认 egui 上下文为深色主题；测试断言使用与渲染时一致的调色板。
        let selected_bg = theme::palette(true).sidebar_selected_bg;
        assert!(
            frame.fills.iter().any(|fill| *fill == selected_bg),
            "selected row background should be painted"
        );
    }

    #[test]
    fn status_item_click_updates_filter_and_repeat_click_is_noop() {
        let snapshot = sample_snapshot();
        let mut filter = TorrentFilter::default();
        let ctx = egui::Context::default();

        probe::start();
        let _ = run_frame(&ctx, &snapshot, &mut filter, Vec::new());
        let captured = probe::take().expect("status probe rects should be captured");
        let paused_center = captured
            .iter()
            .rev()
            .find(|(status_filter, _)| *status_filter == StatusFilter::Paused)
            .map(|(_, rect)| rect.center())
            .expect("paused filter rect");

        let frames = click_at(&ctx, &snapshot, &mut filter, paused_center);
        assert_eq!(filter.status, StatusFilter::Paused);
        assert_eq!(changed_flags(&frames), vec![false, false, true]);

        // 重复点击已选中项不改变状态，也不报告变化。
        let frames = click_at(&ctx, &snapshot, &mut filter, paused_center);
        assert_eq!(filter.status, StatusFilter::Paused);
        assert_eq!(changed_flags(&frames), vec![false, false, false]);

        // 点击另一项（全部）会更新并报告变化。
        let all_center = captured
            .iter()
            .rev()
            .find(|(status_filter, _)| *status_filter == StatusFilter::All)
            .map(|(_, rect)| rect.center())
            .expect("all filter rect");
        let frames = click_at(&ctx, &snapshot, &mut filter, all_center);
        assert_eq!(filter.status, StatusFilter::All);
        assert_eq!(changed_flags(&frames), vec![false, false, true]);
    }

    #[test]
    fn category_tag_and_tracker_row_clicks_update_or_ignore_state() {
        let snapshot = sample_snapshot();
        let mut filter = TorrentFilter::default();
        let ctx = egui::Context::default();

        let frame = run_frame(&ctx, &snapshot, &mut filter, Vec::new());

        // 类别：点击“未分类”更新 category，再次点击不报告变化，再点回“全部类别”。
        let uncategorized_label = strings::filter_count_label(
            &CategoryFilter::Uncategorized.label(),
            snapshot.torrents.len(),
        );
        let uncategorized_center = text_center(&frame, &uncategorized_label);
        let frames = click_at(&ctx, &snapshot, &mut filter, uncategorized_center);
        assert_eq!(filter.category, CategoryFilter::Uncategorized);
        assert!(frames.last().expect("release frame").changed);
        let frames = click_at(&ctx, &snapshot, &mut filter, uncategorized_center);
        assert_eq!(filter.category, CategoryFilter::Uncategorized);
        assert!(changed_flags(&frames).iter().all(|changed| !changed));

        let categories_all_label = strings::filter_count_label(
            &CategoryFilter::All.label(),
            snapshot.torrents.len(),
        );
        // “全部 (N)”同时出现在状态、类别与 TRACKER 分组：取类别分组中的第二个。
        let categories_all_center = nth_text_center(&frame, &categories_all_label, 1);
        let frames = click_at(&ctx, &snapshot, &mut filter, categories_all_center);
        assert_eq!(filter.category, CategoryFilter::All);
        assert!(frames.last().expect("release frame").changed);

        // 标签：点击“无标签”更新 tag，再次点击不报告变化。
        let untagged_label = strings::filter_count_label(
            &TagFilter::Untagged.label(),
            snapshot.torrents.len(),
        );
        let untagged_center = text_center(&frame, &untagged_label);
        let frames = click_at(&ctx, &snapshot, &mut filter, untagged_center);
        assert_eq!(filter.tag, TagFilter::Untagged);
        assert!(frames.last().expect("release frame").changed);
        let frames = click_at(&ctx, &snapshot, &mut filter, untagged_center);
        assert_eq!(filter.tag, TagFilter::Untagged);
        assert!(changed_flags(&frames).iter().all(|changed| !changed));

        // Tracker：点击不改变任何筛选字段，始终不返回变化。
        let tracker_label = strings::filter_count_label(
            &t(strings::FILTER_TRACKERS_ERROR),
            0,
        );
        let tracker_center = text_center(&frame, &tracker_label);
        let frames = click_at(&ctx, &snapshot, &mut filter, tracker_center);
        assert!(changed_flags(&frames).iter().all(|changed| !changed));
        assert_eq!(filter.status, StatusFilter::All);
        assert_eq!(filter.category, CategoryFilter::All);
        assert_eq!(filter.tag, TagFilter::Untagged);
    }

    #[test]
    fn empty_snapshot_renders_all_items_with_zero_counts() {
        let snapshot = SessionSnapshot::default();
        let mut filter = TorrentFilter::default();
        let ctx = egui::Context::default();

        probe::start();
        let frame = run_frame(&ctx, &snapshot, &mut filter, Vec::new());
        let captured = probe::take().expect("status probe rects should be captured");

        assert!(!frame.changed);
        assert_eq!(captured.len(), StatusFilter::ALL.len());
        for (status_filter, _) in &captured {
            let label = strings::filter_count_label(status_filter.label(), 0);
            assert!(
                has_text(&frame.texts, &label),
                "missing empty status label {label:?}"
            );
        }
        for category in CategoryFilter::ALL {
            let label = strings::filter_count_label(&category.label(), 0);
            assert!(has_text(&frame.texts, &label), "missing {label:?}");
        }
        for tag in TagFilter::ALL {
            let label = strings::filter_count_label(&tag.label(), 0);
            assert!(has_text(&frame.texts, &label), "missing {label:?}");
        }
        for label in [
            t(strings::FILTER_TRACKERS_ALL),
            t(strings::FILTER_TRACKERS_MISSING),
            t(strings::FILTER_TRACKERS_ERROR),
            t(strings::FILTER_TRACKERS_OTHER_ERROR),
            t(strings::FILTER_TRACKERS_WARNING),
        ] {
            let text = strings::filter_count_label(&label, 0);
            assert!(has_text(&frame.texts, &text), "missing {text:?}");
        }
    }

    #[test]
    fn collapsing_status_group_hides_and_restores_items() {
        let snapshot = sample_snapshot();
        let mut filter = TorrentFilter::default();
        let ctx = egui::Context::default();
        // 关闭过渡动画，折叠/展开在点击帧内立即生效。
        ctx.all_styles_mut(|style| style.animation_time = 0.0);

        let paused_label = strings::filter_count_label(StatusFilter::Paused.label(), 1);
        let frame = run_frame(&ctx, &snapshot, &mut filter, Vec::new());
        assert!(has_text(&frame.texts, &paused_label));

        let header_center = text_center(&frame, &t(strings::FILTER_SECTION_STATUS));
        let frames = click_at(&ctx, &snapshot, &mut filter, header_center);
        let collapsed = frames.last().expect("release frame");
        assert!(!has_text(&collapsed.texts, &paused_label));
        assert!(has_text(&collapsed.texts, &t(strings::FILTER_SECTION_STATUS)));

        let header_center = text_center(collapsed, &t(strings::FILTER_SECTION_STATUS));
        let frames = click_at(&ctx, &snapshot, &mut filter, header_center);
        let expanded = frames.last().expect("release frame");
        assert!(has_text(&expanded.texts, &paused_label));
    }
}
