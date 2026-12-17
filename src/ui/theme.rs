//! qBittorrent 风格主题：浅/深两套配色与紧凑控件度量。
//!
//! 配色取自 qBittorrent 桌面端（Qt Fusion）的视觉印象：浅灰窗口底色、白色列表底色、
//! `#308CC6` 选中高亮、细边框、紧凑行高与 9pt 左右的正文字号；深色主题使用
//! `#2B2B2B` 窗口底色与深色列表底色。仅参考视觉布局，不复制 qBittorrent 源码。

use eframe::egui::{self, Color32, CornerRadius, Stroke};

/// qBittorrent 风格调色板（按浅/深主题派生）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QbtPalette {
    /// 主窗口/面板底色。
    pub panel_bg: Color32,
    /// 窗口（对话框）底色。
    pub window_bg: Color32,
    /// 列表/输入框等内容底色。
    pub base_bg: Color32,
    /// 奇偶行交替底色（偶数行使用 `base_bg`）。
    pub alt_row_bg: Color32,
    /// 表头底色。
    pub header_bg: Color32,
    /// 边框/分隔线。
    pub border: Color32,
    /// 正文文本色。
    pub text: Color32,
    /// 次要文本色（占位符、弱提示）。
    pub weak_text: Color32,
    /// 选中/高亮色（qBittorrent 蓝 `#308CC6`）。
    pub accent: Color32,
    /// 选中高亮上的文本色。
    pub accent_text: Color32,
    /// 悬停背景。
    pub hover_bg: Color32,
    /// 按下/激活背景。
    pub pressed_bg: Color32,
    /// 普通按钮背景。
    pub button_bg: Color32,
    /// 悬停按钮背景。
    pub button_hover_bg: Color32,
    /// 错误色。
    pub error: Color32,
    /// 警告色。
    pub warning: Color32,
    /// 成功/连接色。
    pub success: Color32,
    /// 顶部工具栏/菜单栏底色。
    pub toolbar_bg: Color32,
    /// 底部状态栏底色。
    pub status_bar_bg: Color32,
    /// 未选中页签底色。
    pub tab_bg: Color32,
    /// 选中页签底色。
    pub tab_selected_bg: Color32,
    /// 左侧筛选侧栏底色（qBittorrent 浅色下为白色）。
    pub sidebar_bg: Color32,
    /// 侧栏选中行底色（浅灰高亮）。
    pub sidebar_selected_bg: Color32,
    /// 侧栏悬停行底色。
    pub sidebar_hover_bg: Color32,
    /// 主窗口页签栏底色。
    pub tab_bar_bg: Color32,
    /// 未选中主窗口页签底色。
    pub tab_inactive_bg: Color32,
    /// 详情页签栏底色。
    pub details_tab_bg: Color32,
    /// 详情页签选中底色。
    pub details_tab_selected_bg: Color32,
}

/// 按浅/深主题返回 qBittorrent 风格调色板。
pub fn palette(dark_mode: bool) -> QbtPalette {
    if dark_mode {
        QbtPalette {
            panel_bg: Color32::from_rgb(43, 43, 43),
            window_bg: Color32::from_rgb(43, 43, 43),
            base_bg: Color32::from_rgb(30, 30, 30),
            alt_row_bg: Color32::from_rgb(38, 38, 38),
            header_bg: Color32::from_rgb(53, 53, 53),
            border: Color32::from_rgb(70, 70, 70),
            text: Color32::from_rgb(224, 224, 224),
            weak_text: Color32::from_rgb(160, 160, 160),
            accent: Color32::from_rgb(48, 140, 198),
            accent_text: Color32::from_rgb(255, 255, 255),
            hover_bg: Color32::from_rgb(62, 62, 62),
            pressed_bg: Color32::from_rgb(78, 78, 78),
            button_bg: Color32::from_rgb(53, 53, 53),
            button_hover_bg: Color32::from_rgb(68, 68, 68),
            error: Color32::from_rgb(230, 100, 100),
            warning: Color32::from_rgb(230, 170, 60),
            success: Color32::from_rgb(90, 190, 110),
            toolbar_bg: Color32::from_rgb(43, 43, 43),
            status_bar_bg: Color32::from_rgb(43, 43, 43),
            tab_bg: Color32::from_rgb(38, 38, 38),
            tab_selected_bg: Color32::from_rgb(53, 53, 53),
            sidebar_bg: Color32::from_rgb(30, 30, 30),
            sidebar_selected_bg: Color32::from_rgb(62, 62, 62),
            sidebar_hover_bg: Color32::from_rgb(48, 48, 48),
            tab_bar_bg: Color32::from_rgb(43, 43, 43),
            tab_inactive_bg: Color32::from_rgb(50, 50, 50),
            details_tab_bg: Color32::from_rgb(43, 43, 43),
            details_tab_selected_bg: Color32::from_rgb(60, 60, 60),
        }
    } else {
        QbtPalette {
            panel_bg: Color32::from_rgb(240, 240, 240),
            window_bg: Color32::from_rgb(240, 240, 240),
            base_bg: Color32::from_rgb(255, 255, 255),
            alt_row_bg: Color32::from_rgb(246, 247, 249),
            header_bg: Color32::from_rgb(241, 241, 241),
            border: Color32::from_rgb(190, 190, 190),
            text: Color32::from_rgb(32, 32, 32),
            weak_text: Color32::from_rgb(110, 110, 110),
            accent: Color32::from_rgb(48, 140, 198),
            accent_text: Color32::from_rgb(255, 255, 255),
            hover_bg: Color32::from_rgb(229, 241, 251),
            pressed_bg: Color32::from_rgb(204, 232, 255),
            button_bg: Color32::from_rgb(240, 240, 240),
            button_hover_bg: Color32::from_rgb(224, 238, 249),
            error: Color32::from_rgb(200, 40, 40),
            warning: Color32::from_rgb(180, 120, 0),
            success: Color32::from_rgb(30, 140, 60),
            toolbar_bg: Color32::from_rgb(245, 245, 245),
            status_bar_bg: Color32::from_rgb(240, 240, 240),
            tab_bg: Color32::from_rgb(240, 240, 240),
            tab_selected_bg: Color32::from_rgb(253, 253, 253),
            sidebar_bg: Color32::from_rgb(255, 255, 255),
            sidebar_selected_bg: Color32::from_rgb(240, 240, 240),
            sidebar_hover_bg: Color32::from_rgb(246, 246, 246),
            tab_bar_bg: Color32::from_rgb(240, 240, 240),
            tab_inactive_bg: Color32::from_rgb(224, 224, 224),
            details_tab_bg: Color32::from_rgb(240, 240, 240),
            details_tab_selected_bg: Color32::from_rgb(252, 252, 252),
        }
    }
}

/// 按当前 `ui` 主题返回 qBittorrent 风格调色板。
pub fn current(ui: &egui::Ui) -> QbtPalette {
    palette(ui.visuals().dark_mode)
}

/// 把 qBittorrent 风格度量与配色应用到 egui 全局样式（同时作用于浅色与深色两套样式）。
///
/// 幂等：可每帧调用；`all_styles_mut` 同时覆盖浅色与深色主题，系统主题切换时依然生效。
pub fn apply(ctx: &egui::Context) {
    ctx.all_styles_mut(apply_style);
}

/// 对单套 egui 样式应用 qBittorrent 风格（供 [`apply`] 与单元测试使用）。
pub fn apply_style(style: &mut egui::Style) {
    let p = palette(style.visuals.dark_mode);
    let v = &mut style.visuals;
    v.panel_fill = p.panel_bg;
    v.window_fill = p.window_bg;
    v.window_stroke = Stroke::new(1.0, p.border);
    v.window_corner_radius = CornerRadius::same(0);
    v.menu_corner_radius = CornerRadius::same(2);
    v.extreme_bg_color = p.base_bg;
    v.text_edit_bg_color = Some(p.base_bg);
    v.faint_bg_color = p.alt_row_bg;
    v.override_text_color = Some(p.text);
    v.weak_text_color = Some(p.weak_text);
    v.error_fg_color = p.error;
    v.warn_fg_color = p.warning;
    v.hyperlink_color = p.accent;
    v.selection.bg_fill = p.accent;
    v.selection.stroke = Stroke::new(1.0, p.accent_text);
    v.widgets.noninteractive.bg_fill = p.panel_bg;
    v.widgets.noninteractive.weak_bg_fill = p.panel_bg;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, p.border);
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, p.text);
    v.widgets.inactive.bg_fill = p.button_bg;
    v.widgets.inactive.weak_bg_fill = p.button_bg;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0, p.border);
    v.widgets.inactive.fg_stroke = Stroke::new(1.0, p.text);
    v.widgets.hovered.bg_fill = p.button_hover_bg;
    v.widgets.hovered.weak_bg_fill = p.button_hover_bg;
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, p.accent);
    v.widgets.hovered.fg_stroke = Stroke::new(1.0, p.text);
    v.widgets.active.bg_fill = p.pressed_bg;
    v.widgets.active.weak_bg_fill = p.pressed_bg;
    v.widgets.active.bg_stroke = Stroke::new(1.0, p.accent);
    v.widgets.active.fg_stroke = Stroke::new(1.0, p.text);
    v.widgets.open.bg_fill = p.pressed_bg;
    v.widgets.open.weak_bg_fill = p.pressed_bg;
    v.widgets.open.bg_stroke = Stroke::new(1.0, p.border);
    v.widgets.open.fg_stroke = Stroke::new(1.0, p.text);
    v.table.header_fill = p.header_bg;
    v.table.selected_row_fill = Some(p.accent);
    v.table.hovered_row_fill = Some(p.hover_bg);
    v.table.stripe_fill = Some(p.alt_row_bg);
    v.table.striped = true;
    v.table.outer_stroke = Stroke::new(1.0, p.border);
    v.table.header_stroke = Stroke::new(1.0, p.border);
    v.table.row_stroke = Stroke::new(1.0, p.alt_row_bg);
    v.table.column_stroke = Stroke::NONE;

    style.spacing.item_spacing = egui::vec2(6.0, 3.0);
    style.spacing.button_padding = egui::vec2(6.0, 2.0);
    style.spacing.interact_size = egui::vec2(24.0, 22.0);
    style.spacing.menu_margin = egui::Margin::same(4);
    style.spacing.window_margin = egui::Margin::same(8);
    style.spacing.indent = 14.0;
    style.spacing.combo_height = 200.0;

    use egui::TextStyle::{Body, Button, Monospace, Small};
    if let Some(font) = style.text_styles.get_mut(&Body) {
        font.size = 13.0;
    }
    if let Some(font) = style.text_styles.get_mut(&Button) {
        font.size = 13.0;
    }
    if let Some(font) = style.text_styles.get_mut(&Small) {
        font.size = 11.0;
    }
    if let Some(font) = style.text_styles.get_mut(&Monospace) {
        font.size = 12.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn style(dark_mode: bool) -> egui::Style {
        let mut style = egui::Style::default();
        style.visuals.dark_mode = dark_mode;
        style
    }

    #[test]
    fn palette_light_and_dark_are_distinct_and_use_accent() {
        let light = palette(false);
        let dark = palette(true);
        assert_ne!(light.panel_bg, dark.panel_bg);
        assert_eq!(light.accent, Color32::from_rgb(48, 140, 198));
        assert_eq!(dark.accent, Color32::from_rgb(48, 140, 198));
        assert_ne!(light.text, dark.text);
    }

    #[test]
    fn apply_style_sets_qbt_colors_for_light_and_dark() {
        for dark_mode in [false, true] {
            let mut style = style(dark_mode);
            apply_style(&mut style);
            let p = palette(dark_mode);
            assert_eq!(style.visuals.panel_fill, p.panel_bg);
            assert_eq!(style.visuals.override_text_color, Some(p.text));
            assert_eq!(style.visuals.selection.bg_fill, p.accent);
            assert_eq!(style.visuals.extreme_bg_color, p.base_bg);
            assert_eq!(style.visuals.table.header_fill, p.header_bg);
            assert_eq!(style.visuals.table.selected_row_fill, Some(p.accent));
            assert_eq!(style.visuals.table.stripe_fill, Some(p.alt_row_bg));
            assert_eq!(style.spacing.button_padding, egui::vec2(6.0, 2.0));
            assert_eq!(style.spacing.item_spacing, egui::vec2(6.0, 3.0));
        }
    }

    #[test]
    fn apply_style_is_idempotent() {
        let mut a = style(false);
        let mut b = style(false);
        apply_style(&mut a);
        apply_style(&mut a);
        apply_style(&mut b);
        // `Style` 的 number_formatter 默认含独立函数指针，不能整体比较；逐项比较受影响字段。
        assert_eq!(a.visuals, b.visuals);
        assert_eq!(a.spacing, b.spacing);
        assert_eq!(a.interaction, b.interaction);
        assert_eq!(a.text_styles, b.text_styles);
    }

    #[test]
    fn current_palette_follows_ui_theme() {
        let ctx = egui::Context::default();
        let mut dark = false;
        let output = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.visuals_mut().dark_mode = true;
            dark = current(ui).panel_bg == palette(true).panel_bg;
        });
        output.drop_without_applying_deltas();
        assert!(dark);
    }
}
