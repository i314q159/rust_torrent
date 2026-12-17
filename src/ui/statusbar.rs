//! qBittorrent 风格底部状态栏：右侧对齐的 DHT 节点数、火焰/连接图标与上下行速率（含累计量）。

use eframe::egui;

use super::icons::{self, Icon};
use super::theme::{self, QbtPalette};
use super::{format, strings};
use super::i18n::t;

/// 状态栏展示所需的聚合统计（由 `TorrentApp` 每帧从快照计算）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StatusBarStats {
    pub download_rate: u64,
    pub upload_rate: u64,
    /// 累计已下载字节数（速率括号内展示）。
    pub total_downloaded: u64,
    /// 累计已上传字节数（速率括号内展示）。
    pub total_uploaded: u64,
    pub connected_peers: usize,
    pub connected_seeds: usize,
    pub torrent_count: usize,
    pub dht_nodes: usize,
    pub dht_status: Option<String>,
    /// 替代限速当前是否生效（生效时状态栏显示醒目标记）。
    pub alt_limits_active: bool,
}

/// 状态栏正文小字号（800px 最小窗口宽度下仍可单行容纳全部条目）。
const STATUS_FONT_SIZE: f32 = 11.0;
/// 状态栏图标边长。
const STATUS_ICON_SIZE: f32 = 14.0;

/// 速率 + 累计量文本，如 `0 B/s (0 B)`。
fn rate_with_total(rate: u64, total: u64) -> String {
    format!("{} ({})", format::format_rate(rate), format::format_size(total))
}

/// 渲染底部状态栏（自建 bottom panel），内容靠右排列。
pub fn show_status_bar(ui: &mut egui::Ui, stats: &StatusBarStats) {
    let palette = theme::current(ui);
    let frame = egui::Frame::new()
        .fill(palette.status_bar_bg)
        .inner_margin(egui::Margin::symmetric(6, 3));

    let panel = egui::Panel::bottom("status_bar")
        .resizable(false)
        .show_separator_line(false)
        .frame(frame)
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = egui::vec2(4.0, 2.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                // 替代限速生效标记：醒目橙色加粗文本，置于状态栏最左侧。
                if stats.alt_limits_active {
                    ui.label(
                        egui::RichText::new(t(strings::STATUS_ALT_LIMITS))
                            .size(STATUS_FONT_SIZE)
                            .strong()
                            .color(palette.warning),
                    );
                    separator(ui, &palette);
                }

                // 上传：蓝色双上箭头 + “速率 (累计)”。
                status_icon(ui, Icon::UpChevrons);
                ui.label(status_text(&rate_with_total(stats.upload_rate, stats.total_uploaded), &palette));

                separator(ui, &palette);

                // 下载：绿色双下箭头 + “速率 (累计)”。
                status_icon(ui, Icon::DownChevrons);
                ui.label(status_text(&rate_with_total(stats.download_rate, stats.total_downloaded), &palette));

                separator(ui, &palette);

                // 连接/网络状态图标（悬停显示 DHT 状态详情）。
                let connected = stats.dht_status.is_none();
                let globe_response = status_icon(ui, Icon::Globe);
                if !connected {
                    let detail = stats
                        .dht_status
                        .clone()
                        .unwrap_or_else(|| t(strings::STATUS_DISCONNECTED).to_owned());
                    let _ = globe_response.on_hover_text(detail);
                }

                separator(ui, &palette);

                // 火焰（热门/活跃任务提示，悬停显示任务与连接数）。
                let flame_response = status_icon(ui, Icon::Flame);
                let summary = format!(
                    "{}: {}  {}: {}  {}: {}",
                    t(strings::STATUS_TASKS),
                    stats.torrent_count,
                    t(strings::STATUS_PEERS),
                    stats.connected_peers,
                    t(strings::STATUS_SEEDS),
                    stats.connected_seeds
                );
                let _ = flame_response.on_hover_text(summary);

                separator(ui, &palette);

                // DHT 节点数。
                let dht_response = ui.label(status_text(
                    &strings::dht_nodes_label(stats.dht_nodes),
                    &palette,
                ));
                if let Some(detail) = stats.dht_status.as_deref() {
                    let _ = dht_response.on_hover_text(detail);
                }
            });
        });

    // 顶部 1px 分隔线，将状态栏与上方内容区区分开。
    let rect = panel.response.rect;
    ui.painter().hline(
        rect.x_range(),
        rect.top() + 0.5,
        egui::Stroke::new(1.0, palette.border),
    );
}

fn status_text(text: &str, palette: &QbtPalette) -> egui::RichText {
    egui::RichText::new(text)
        .size(STATUS_FONT_SIZE)
        .color(palette.text)
}

/// 绘制状态栏图标并返回其响应。
fn status_icon(ui: &mut egui::Ui, icon: Icon) -> egui::Response {
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(STATUS_ICON_SIZE, STATUS_ICON_SIZE), egui::Sense::hover());
    icons::paint_colored_icon(ui.painter(), rect, icon, true);
    response
}

/// 状态栏各分组之间的细竖线分隔符。
fn separator(ui: &mut egui::Ui, palette: &QbtPalette) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(7.0, 12.0), egui::Sense::hover());
    let x = rect.center().x;
    ui.painter().line_segment(
        [
            egui::pos2(x, rect.center().y - 6.0),
            egui::pos2(x, rect.center().y + 6.0),
        ],
        egui::Stroke::new(1.0, palette.border),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::i18n::t_static;

    const SCREEN_WIDTH: f32 = 800.0;
    const SCREEN_HEIGHT: f32 = 600.0;

    fn collect_texts(shape: &egui::Shape, out: &mut Vec<String>) {
        match shape {
            egui::Shape::Text(text) => out.push(text.galley.text().to_owned()),
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    collect_texts(shape, out);
                }
            }
            _ => {}
        }
    }

    fn collect_text_rects(shape: &egui::Shape, out: &mut Vec<(String, egui::Rect)>) {
        match shape {
            egui::Shape::Text(text) => {
                // 右对齐布局中文本的绘制锚点在右端，使用实际字形包围盒。
                out.push((text.galley.text().to_owned(), text.visual_bounding_rect()));
            }
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    collect_text_rects(shape, out);
                }
            }
            _ => {}
        }
    }

    fn render_status_bar(
        ctx: &egui::Context,
        stats: &StatusBarStats,
    ) -> (Vec<String>, Vec<(String, egui::Rect)>) {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(SCREEN_WIDTH, SCREEN_HEIGHT),
            )),
            ..Default::default()
        };
        let output = ctx.run_ui(input, |ui| {
            show_status_bar(ui, stats);
        });
        let mut texts = Vec::new();
        let mut rects = Vec::new();
        for clipped in &output.shapes {
            collect_texts(&clipped.shape, &mut texts);
            collect_text_rects(&clipped.shape, &mut rects);
        }
        output.drop_without_applying_deltas();
        (texts, rects)
    }

    fn assert_has(texts: &[String], needle: &str) {
        assert!(
            texts.iter().any(|text| text == needle),
            "missing text {needle:?}; rendered texts: {texts:?}"
        );
    }

    #[test]
    fn status_bar_shows_dht_nodes_and_rates_with_totals() {
        let ctx = egui::Context::default();
        let stats = StatusBarStats {
            download_rate: 1536,
            upload_rate: 64 * 1024,
            total_downloaded: 2048,
            total_uploaded: 4096,
            connected_peers: 5,
            connected_seeds: 3,
            torrent_count: 7,
            dht_nodes: 42,
            dht_status: None,
            alt_limits_active: false,
        };
        let (texts, rects) = render_status_bar(&ctx, &stats);

        assert_has(&texts, &strings::dht_nodes_label(42));
        assert_has(
            &texts,
            &format!(
                "{} ({})",
                format::format_rate(stats.download_rate),
                format::format_size(stats.total_downloaded)
            ),
        );
        assert_has(
            &texts,
            &format!(
                "{} ({})",
                format::format_rate(stats.upload_rate),
                format::format_size(stats.total_uploaded)
            ),
        );
        // 旧版的“已连接”文本与计数文本不再出现在状态栏。
        assert!(!texts.iter().any(|text| text == t_static(strings::STATUS_CONNECTED)));
        assert!(!texts.iter().any(|text| text.contains(t_static(strings::STATUS_TASKS))));

        // 内容靠右排列：DHT 文本位于下行速率左侧，下行位于上行左侧，且全部位于窗口内。
        let center_of = |needle: &str| {
            rects
                .iter()
                .find(|(text, _)| text == needle)
                .map(|(_, rect)| rect.center().x)
                .unwrap_or_else(|| panic!("missing {needle:?}"))
        };
        let dht = center_of(&strings::dht_nodes_label(42));
        let down = center_of(&format!(
            "{} ({})",
            format::format_rate(stats.download_rate),
            format::format_size(stats.total_downloaded)
        ));
        let up = center_of(&format!(
            "{} ({})",
            format::format_rate(stats.upload_rate),
            format::format_size(stats.total_uploaded)
        ));
        assert!(dht < down && down < up, "dht={dht} down={down} up={up}");
        for (text, rect) in &rects {
            assert!(
                rect.right() <= SCREEN_WIDTH + 0.5,
                "status bar text {text:?} overflows 800px width: {rect:?}"
            );
            assert!(
                rect.bottom() <= SCREEN_HEIGHT + 0.5,
                "status bar should stay inside the viewport"
            );
        }
        assert!(
            rects.iter().all(|(_, rect)| rect.left() > SCREEN_WIDTH * 0.3),
            "status bar items should be right-aligned"
        );
    }

    #[test]
    fn alt_limits_marker_is_shown_only_when_active() {
        let ctx = egui::Context::default();
        let mut stats = StatusBarStats::default();
        let (texts, _rects) = render_status_bar(&ctx, &stats);
        assert!(
            !texts
                .iter()
                .any(|text| text == t_static(strings::STATUS_ALT_LIMITS)),
            "idle status bar should not show the alternative limits marker"
        );

        stats.alt_limits_active = true;
        let (texts, _rects) = render_status_bar(&ctx, &stats);
        assert_has(&texts, &t_static(strings::STATUS_ALT_LIMITS));
    }

    #[test]
    fn empty_stats_render_safely() {
        let ctx = egui::Context::default();
        let stats = StatusBarStats::default();
        let (texts, _rects) = render_status_bar(&ctx, &stats);
        assert_has(&texts, &strings::dht_nodes_label(0));
        assert_has(&texts, "0 B/s (0 B)");
    }

    #[test]
    fn large_values_fit_within_800px() {
        let ctx = egui::Context::default();
        let stats = StatusBarStats {
            download_rate: 999 * 1024 * 1024,
            upload_rate: 128 * 1024 * 1024,
            total_downloaded: 987_654_321_000,
            total_uploaded: 123_456_789_000,
            connected_peers: 12345,
            connected_seeds: 6789,
            torrent_count: 4096,
            dht_nodes: 65432,
            dht_status: None,
            alt_limits_active: false,
        };
        let (texts, rects) = render_status_bar(&ctx, &stats);
        assert_has(&texts, &strings::dht_nodes_label(65432));
        for (text, rect) in &rects {
            assert!(
                rect.left() >= -0.5,
                "status bar text {text:?} starts outside viewport: {rect:?}"
            );
            assert!(
                rect.right() <= SCREEN_WIDTH + 0.5,
                "status bar text {text:?} overflows 800px width: {rect:?}"
            );
        }
    }
}
