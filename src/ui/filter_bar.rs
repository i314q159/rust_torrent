//! 传输列表上方的 qBittorrent 风格筛选行：名称/哈希搜索框与清空按钮。

use eframe::egui;

use super::strings;
use super::i18n::t;

/// 渲染筛选行（不创建面板，由调用方放在中央区域顶部）。
///
/// 返回 `true` 表示查询文本在本帧发生变化，调用方应重新计算可见行并裁剪选择集。
pub fn show_filter_bar(ui: &mut egui::Ui, query: &mut String) -> bool {
    let mut changed = false;
    let visuals = ui.visuals().clone();
    let border = visuals.widgets.noninteractive.bg_stroke.color;
    egui::Frame::new()
        .fill(visuals.panel_fill)
        .inner_margin(egui::Margin::symmetric(6, 4))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let clear_width = 22.0;
                let edit_width = (ui.available_width() - clear_width - 8.0).max(120.0);
                let response = ui.add(
                    egui::TextEdit::singleline(query)
                        .hint_text(t(strings::SEARCH_FILTER_HINT))
                        .desired_width(edit_width),
                );
                changed |= response.changed();
                let clear_enabled = !query.is_empty();
                let clear = ui
                    .add_enabled(clear_enabled, egui::Button::new("×").small())
                    .on_hover_text(t(strings::SEARCH_FILTER_CLEAR));
                if clear.clicked() {
                    query.clear();
                    changed = true;
                }
            });
            // 底部分隔线，使筛选行与传输列表表头形成 qBittorrent 式的分区。
            let rect = ui.max_rect();
            ui.painter().hline(
                rect.x_range(),
                rect.bottom(),
                egui::Stroke::new(1.0, border),
            );
        });
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_query_renders_without_changes() {
        let ctx = egui::Context::default();
        let mut query = String::new();
        let output = ctx.run_ui(egui::RawInput::default(), |ui| {
            assert!(!show_filter_bar(ui, &mut query));
        });
        output.drop_without_applying_deltas();
        assert!(query.is_empty());
    }

    #[test]
    fn non_empty_query_renders_without_panic() {
        let ctx = egui::Context::default();
        let mut query = "ubuntu".to_owned();
        let output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let _ = show_filter_bar(ui, &mut query);
        });
        output.drop_without_applying_deltas();
        assert_eq!(query, "ubuntu");
    }
}
