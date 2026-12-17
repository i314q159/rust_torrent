//! qBittorrent 风格菜单栏（文件 / 编辑 / 视图 / 工具 / 帮助）与“关于”对话框。
//!
//! 本模块只负责渲染与动作收集，不直接依赖 `TorrentApp`：菜单触发的动作以
//! [`MenuAction`] 返回，由调用方在主窗口渲染后统一处理。

use eframe::egui;

use super::{strings, theme};
use super::i18n::t;

/// 菜单栏触发的动作；由 `TorrentApp` 在主窗口渲染后统一处理。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuAction {
    /// 文件 → 添加 Torrent 文件…
    AddFile,
    /// 文件 → 添加 Torrent 链接…
    AddLink,
    /// 文件 → 退出
    Exit,
    /// 编辑 → 开始
    Resume,
    /// 编辑 → 暂停
    Pause,
    /// 编辑 → 重新校验
    Recheck,
    /// 编辑 → 删除
    Delete,
    /// 编辑 → 全选
    SelectAll,
    /// 编辑 → 全不选
    SelectNone,
    /// 视图 → 顶部工具栏（切换）
    ToggleToolbar,
    /// 视图 → 状态栏（切换）
    ToggleStatusBar,
    /// 视图 → 筛选侧边栏（切换）
    ToggleFilters,
    /// 视图 → 搜索筛选（切换）
    ToggleSearch,
    /// 视图 → 任务详情（切换）
    ToggleDetails,
    /// 工具 → 选项…
    Options,
    /// 工具 → 搜索…
    Search,
    /// 工具 → 制作种子…
    CreateTorrent,
    /// 工具 → 统计…
    Stats,
    /// 帮助 → 关于…
    About,
}

/// “视图”菜单中各项可见性开关（qBittorrent 视图菜单的勾选项）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViewToggles {
    pub toolbar: bool,
    pub status_bar: bool,
    pub filters: bool,
    pub search_filter: bool,
    pub details: bool,
}

impl Default for ViewToggles {
    fn default() -> Self {
        Self {
            toolbar: true,
            status_bar: true,
            filters: true,
            search_filter: true,
            details: true,
        }
    }
}

/// 菜单中的普通动作项：返回是否被点击。
fn menu_action_item(ui: &mut egui::Ui, label: &str, enabled: bool) -> bool {
    ui.add_enabled(enabled, egui::Button::new(label)).clicked()
}

/// 菜单中的勾选项：切换后关闭菜单。
fn menu_toggle_item(ui: &mut egui::Ui, checked: &mut bool, label: &str) {
    if ui.checkbox(checked, label).changed() {
        ui.close();
    }
}

/// 渲染顶部菜单栏（自建 top panel），返回本帧用户选择的菜单动作（若有）。
///
/// `has_selection` 为 false 时“开始/暂停/重新校验/删除”等编辑菜单项禁用。
pub fn show_menu_bar(
    ui: &mut egui::Ui,
    toggles: &mut ViewToggles,
    has_selection: bool,
) -> Option<MenuAction> {
    let palette = theme::current(ui);
    let mut action: Option<MenuAction> = None;

    let frame = egui::Frame::new()
        .fill(palette.toolbar_bg)
        .inner_margin(egui::Margin::symmetric(6, 2));
    let panel = egui::Panel::top("menu_bar")
        .resizable(false)
        .show_separator_line(false)
        .frame(frame)
        .show(ui, |ui| {
            egui::MenuBar::new().ui(ui, |ui| {
                ui.spacing_mut().item_spacing.x = 2.0;

                ui.menu_button(t(strings::MENU_FILE), |ui| {
                    if menu_action_item(ui, &t(strings::MENU_FILE_ADD_FILE), true) {
                        action = Some(MenuAction::AddFile);
                        ui.close();
                    }
                    if menu_action_item(ui, &t(strings::MENU_FILE_ADD_LINK), true) {
                        action = Some(MenuAction::AddLink);
                        ui.close();
                    }
                    ui.separator();
                    if menu_action_item(ui, &t(strings::MENU_FILE_EXIT), true) {
                        action = Some(MenuAction::Exit);
                        ui.close();
                    }
                });

                ui.menu_button(t(strings::MENU_EDIT), |ui| {
                    if menu_action_item(ui, &t(strings::MENU_EDIT_RESUME), has_selection) {
                        action = Some(MenuAction::Resume);
                        ui.close();
                    }
                    if menu_action_item(ui, &t(strings::MENU_EDIT_PAUSE), has_selection) {
                        action = Some(MenuAction::Pause);
                        ui.close();
                    }
                    if menu_action_item(ui, &t(strings::MENU_EDIT_RECHECK), has_selection) {
                        action = Some(MenuAction::Recheck);
                        ui.close();
                    }
                    if menu_action_item(ui, &t(strings::MENU_EDIT_DELETE), has_selection) {
                        action = Some(MenuAction::Delete);
                        ui.close();
                    }
                    ui.separator();
                    if menu_action_item(ui, &t(strings::MENU_EDIT_SELECT_ALL), true) {
                        action = Some(MenuAction::SelectAll);
                        ui.close();
                    }
                    if menu_action_item(ui, &t(strings::MENU_EDIT_SELECT_NONE), true) {
                        action = Some(MenuAction::SelectNone);
                        ui.close();
                    }
                });

                ui.menu_button(t(strings::MENU_VIEW), |ui| {
                    menu_toggle_item(ui, &mut toggles.toolbar, &t(strings::MENU_VIEW_TOOLBAR));
                    menu_toggle_item(ui, &mut toggles.status_bar, &t(strings::MENU_VIEW_STATUSBAR));
                    menu_toggle_item(ui, &mut toggles.filters, &t(strings::MENU_VIEW_FILTERS));
                    menu_toggle_item(ui, &mut toggles.search_filter, &t(strings::MENU_VIEW_SEARCH));
                    menu_toggle_item(ui, &mut toggles.details, &t(strings::MENU_VIEW_DETAILS));
                });

                ui.menu_button(t(strings::MENU_TOOLS), |ui| {
                    if menu_action_item(ui, &t(strings::MENU_TOOLS_OPTIONS), true) {
                        action = Some(MenuAction::Options);
                        ui.close();
                    }
                    ui.separator();
                    if menu_action_item(ui, &t(strings::MENU_TOOLS_SEARCH), true) {
                        action = Some(MenuAction::Search);
                        ui.close();
                    }
                    if menu_action_item(ui, &t(strings::MENU_TOOLS_CREATE), true) {
                        action = Some(MenuAction::CreateTorrent);
                        ui.close();
                    }
                    if menu_action_item(ui, &t(strings::MENU_TOOLS_STATS), true) {
                        action = Some(MenuAction::Stats);
                        ui.close();
                    }
                });

                ui.menu_button(t(strings::MENU_HELP), |ui| {
                    if menu_action_item(ui, &t(strings::MENU_HELP_ABOUT), true) {
                        action = Some(MenuAction::About);
                        ui.close();
                    }
                });
            });
        });

    // 底部分隔线：与下方工具栏/内容区形成 qBittorrent 式分界。
    let rect = panel.response.rect;
    ui.painter().hline(
        rect.x_range(),
        rect.bottom() - 0.5,
        egui::Stroke::new(1.0, palette.border),
    );

    action
}

/// 渲染“关于”对话框；`open` 为 false 时直接返回，点击关闭或窗口 X 时置 false。
/// 关于窗口的稳定 Id（供居中定位与测试读取窗口矩形）。
pub fn about_dialog_id() -> egui::Id {
    egui::Id::unique("rust_torrent_about_dialog")
}

pub fn show_about_dialog(ctx: &egui::Context, open: &mut bool) {
    if !*open {
        return;
    }

    let palette = theme::palette(ctx.global_style().visuals.dark_mode);
    let frame = egui::Frame::new()
        .fill(palette.window_bg)
        .stroke(egui::Stroke::new(1.0, palette.border))
        .inner_margin(egui::Margin::same(12));
    let mut close_clicked = false;

    egui::Window::new(t(strings::ABOUT_DIALOG_TITLE))
        .id(about_dialog_id())
        .open(open)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .frame(frame)
        .show(ctx, |ui| {
            let palette = theme::current(ui);
            ui.set_min_width(300.0);
            ui.vertical(|ui| {
                ui.add(egui::Label::new(
                    egui::RichText::new(strings::app_title())
                        .heading()
                        .color(palette.text),
                ));
                ui.add_space(4.0);
                ui.add(egui::Label::new(
                    egui::RichText::new(t(strings::ABOUT_DESCRIPTION)).color(palette.weak_text),
                ));
                ui.add_space(10.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let button = egui::Button::new(
                        egui::RichText::new(t(strings::DIALOG_CLOSE)).color(palette.text),
                    )
                    .fill(palette.button_bg)
                    .stroke(egui::Stroke::new(1.0, palette.border));
                    if ui.add(button).clicked() {
                        close_clicked = true;
                    }
                });
            });
        });

    if close_clicked {
        *open = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN_WIDTH: f32 = 1120.0;
    const SCREEN_HEIGHT: f32 = 720.0;

    fn raw_input(events: Vec<egui::Event>) -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(SCREEN_WIDTH, SCREEN_HEIGHT),
            )),
            events,
            ..Default::default()
        }
    }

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

    struct FrameResult {
        action: Option<MenuAction>,
        texts: Vec<String>,
        rects: Vec<(String, egui::Rect)>,
    }

    fn run_menu_frame(
        ctx: &egui::Context,
        toggles: &mut ViewToggles,
        has_selection: bool,
        events: Vec<egui::Event>,
    ) -> FrameResult {
        let mut action = None;
        let output = ctx.run_ui(raw_input(events), |ui| {
            action = show_menu_bar(ui, toggles, has_selection);
        });
        let mut texts = Vec::new();
        let mut rects = Vec::new();
        for clipped in &output.shapes {
            collect_texts(&clipped.shape, &mut texts);
            collect_text_rects(&clipped.shape, &mut rects);
        }
        output.drop_without_applying_deltas();
        FrameResult {
            action,
            texts,
            rects,
        }
    }

    fn click_at(
        ctx: &egui::Context,
        toggles: &mut ViewToggles,
        has_selection: bool,
        pos: egui::Pos2,
    ) -> FrameResult {
        let _ = run_menu_frame(ctx, toggles, has_selection, vec![egui::Event::PointerMoved(pos)]);
        let _ = run_menu_frame(
            ctx,
            toggles,
            has_selection,
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        run_menu_frame(
            ctx,
            toggles,
            has_selection,
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        )
    }

    fn find_text_rect(rects: &[(String, egui::Rect)], needle: &str) -> Option<egui::Rect> {
        rects
            .iter()
            .find(|(text, _)| text == needle)
            .map(|(_, rect)| *rect)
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

    /// 点击菜单栏上的顶层菜单并返回展开后的帧结果（必要时补渲染一帧）。
    fn open_menu(
        ctx: &egui::Context,
        toggles: &mut ViewToggles,
        has_selection: bool,
        menu_label: &str,
        expected_item: &str,
    ) -> FrameResult {
        let first = run_menu_frame(ctx, toggles, has_selection, Vec::new());
        let pos = find_text_rect(&first.rects, menu_label)
            .unwrap_or_else(|| panic!("missing top-level menu {menu_label:?}"))
            .center();
        let mut frame = click_at(ctx, toggles, has_selection, pos);
        if !frame.texts.iter().any(|text| text == expected_item) {
            frame = run_menu_frame(ctx, toggles, has_selection, Vec::new());
        }
        frame
    }

    fn run_about_frame(
        ctx: &egui::Context,
        open: &mut bool,
        events: Vec<egui::Event>,
    ) -> FrameResult {
        let output = ctx.run_ui(raw_input(events), |ui| {
            show_about_dialog(ui.ctx(), &mut *open);
        });
        let mut texts = Vec::new();
        let mut rects = Vec::new();
        for clipped in &output.shapes {
            collect_texts(&clipped.shape, &mut texts);
            collect_text_rects(&clipped.shape, &mut rects);
        }
        output.drop_without_applying_deltas();
        FrameResult {
            action: None,
            texts,
            rects,
        }
    }

    #[test]
    fn view_toggles_default_enables_everything() {
        let toggles = ViewToggles::default();
        assert!(toggles.toolbar);
        assert!(toggles.status_bar);
        assert!(toggles.filters);
        assert!(toggles.search_filter);
        assert!(toggles.details);
    }

    #[test]
    fn menu_bar_renders_all_top_level_menus() {
        let ctx = egui::Context::default();
        let mut toggles = ViewToggles::default();
        let frame = run_menu_frame(&ctx, &mut toggles, true, Vec::new());
        assert_eq!(frame.action, None);
        for label in [
            t(strings::MENU_FILE),
            t(strings::MENU_EDIT),
            t(strings::MENU_VIEW),
            t(strings::MENU_TOOLS),
            t(strings::MENU_HELP),
        ] {
            assert_has(&frame.texts, &label);
        }
        assert_eq!(toggles, ViewToggles::default());
    }

    #[test]
    fn file_menu_opens_and_item_click_returns_action() {
        let ctx = egui::Context::default();
        let mut toggles = ViewToggles::default();
        let frame = open_menu(
            &ctx,
            &mut toggles,
            true,
            &t(strings::MENU_FILE),
            &t(strings::MENU_FILE_ADD_FILE),
        );
        assert_has(&frame.texts, &t(strings::MENU_FILE_ADD_FILE));
        assert_has(&frame.texts, &t(strings::MENU_FILE_ADD_LINK));
        assert_has(&frame.texts, &t(strings::MENU_FILE_EXIT));

        let item_pos = find_text_rect(&frame.rects, &t(strings::MENU_FILE_ADD_FILE))
            .expect("add-file menu item rect")
            .center();
        let clicked = click_at(&ctx, &mut toggles, true, item_pos);
        assert_eq!(clicked.action, Some(MenuAction::AddFile));
    }

    #[test]
    fn edit_menu_gates_task_actions_on_selection() {
        let ctx = egui::Context::default();
        let mut toggles = ViewToggles::default();

        // 无选中项：开始/暂停/重新校验/删除禁用，但全选/全不选仍可用。
        let frame = open_menu(
            &ctx,
            &mut toggles,
            false,
            &t(strings::MENU_EDIT),
            &t(strings::MENU_EDIT_RESUME),
        );
        for label in [
            t(strings::MENU_EDIT_RESUME),
            t(strings::MENU_EDIT_PAUSE),
            t(strings::MENU_EDIT_RECHECK),
            t(strings::MENU_EDIT_DELETE),
            t(strings::MENU_EDIT_SELECT_ALL),
            t(strings::MENU_EDIT_SELECT_NONE),
        ] {
            assert_has(&frame.texts, &label);
        }
        let resume_pos = find_text_rect(&frame.rects, &t(strings::MENU_EDIT_RESUME))
            .expect("resume item rect")
            .center();
        let clicked = click_at(&ctx, &mut toggles, false, resume_pos);
        assert_eq!(clicked.action, None);

        // 有选中项：点击“开始”返回 Resume 动作。
        let ctx2 = egui::Context::default();
        let mut toggles2 = ViewToggles::default();
        let frame = open_menu(
            &ctx2,
            &mut toggles2,
            true,
            &t(strings::MENU_EDIT),
            &t(strings::MENU_EDIT_RESUME),
        );
        let resume_pos = find_text_rect(&frame.rects, &t(strings::MENU_EDIT_RESUME))
            .expect("resume item rect")
            .center();
        let clicked = click_at(&ctx2, &mut toggles2, true, resume_pos);
        assert_eq!(clicked.action, Some(MenuAction::Resume));
    }

    #[test]
    fn view_menu_toggles_visibility_without_action() {
        let ctx = egui::Context::default();
        let mut toggles = ViewToggles::default();
        let frame = open_menu(
            &ctx,
            &mut toggles,
            true,
            &t(strings::MENU_VIEW),
            &t(strings::MENU_VIEW_TOOLBAR),
        );
        for label in [
            t(strings::MENU_VIEW_TOOLBAR),
            t(strings::MENU_VIEW_STATUSBAR),
            t(strings::MENU_VIEW_FILTERS),
            t(strings::MENU_VIEW_SEARCH),
            t(strings::MENU_VIEW_DETAILS),
        ] {
            assert_has(&frame.texts, &label);
        }
        let toolbar_pos = find_text_rect(&frame.rects, &t(strings::MENU_VIEW_TOOLBAR))
            .expect("toolbar toggle rect")
            .center();
        let clicked = click_at(&ctx, &mut toggles, true, toolbar_pos);
        assert_eq!(clicked.action, None);
        assert!(!toggles.toolbar);
        assert!(toggles.status_bar);
        assert!(toggles.filters);
        assert!(toggles.search_filter);
        assert!(toggles.details);

        // 菜单切换后已关闭（下一帧不再渲染视图菜单项）。
        let closed = run_menu_frame(&ctx, &mut toggles, true, Vec::new());
        assert_lacks(&closed.texts, &t(strings::MENU_VIEW_TOOLBAR));
        assert_lacks(&closed.texts, &t(strings::MENU_FILE_ADD_FILE));
    }

    #[test]
    fn tools_and_help_menus_return_actions() {
        let ctx = egui::Context::default();
        let mut toggles = ViewToggles::default();
        let frame = open_menu(
            &ctx,
            &mut toggles,
            true,
            &t(strings::MENU_TOOLS),
            &t(strings::MENU_TOOLS_OPTIONS),
        );
        let pos = find_text_rect(&frame.rects, &t(strings::MENU_TOOLS_OPTIONS))
            .expect("options item rect")
            .center();
        let clicked = click_at(&ctx, &mut toggles, true, pos);
        assert_eq!(clicked.action, Some(MenuAction::Options));

        let ctx = egui::Context::default();
        let mut toggles = ViewToggles::default();
        let frame = open_menu(
            &ctx,
            &mut toggles,
            true,
            &t(strings::MENU_HELP),
            &t(strings::MENU_HELP_ABOUT),
        );
        let pos = find_text_rect(&frame.rects, &t(strings::MENU_HELP_ABOUT))
            .expect("about item rect")
            .center();
        let clicked = click_at(&ctx, &mut toggles, true, pos);
        assert_eq!(clicked.action, Some(MenuAction::About));
    }

    #[test]
    fn about_dialog_renders_when_open_and_closes_via_button() {
        let ctx = egui::Context::default();
        let mut open = true;

        // 窗口首次布局先测量尺寸再按锚点居中，需两帧预热后位置才稳定。
        let _ = run_about_frame(&ctx, &mut open, Vec::new());
        let _ = run_about_frame(&ctx, &mut open, Vec::new());
        let frame = run_about_frame(&ctx, &mut open, Vec::new());
        assert!(open);
        assert_has(&frame.texts, &strings::app_title());
        assert_has(&frame.texts, &t(strings::ABOUT_DESCRIPTION));
        assert_has(&frame.texts, &t(strings::DIALOG_CLOSE));

        let close_pos = find_text_rect(&frame.rects, &t(strings::DIALOG_CLOSE))
            .expect("close button rect")
            .center();
        let _ = run_about_frame(&ctx, &mut open, vec![egui::Event::PointerMoved(close_pos)]);
        let _ = run_about_frame(
            &ctx,
            &mut open,
            vec![egui::Event::PointerButton {
                pos: close_pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        let _ = run_about_frame(
            &ctx,
            &mut open,
            vec![egui::Event::PointerButton {
                pos: close_pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(!open, "clicking close button should set open = false");

        let closed = run_about_frame(&ctx, &mut open, Vec::new());
        assert_lacks(&closed.texts, &strings::app_title());
        assert_lacks(&closed.texts, &t(strings::ABOUT_DESCRIPTION));
        assert_lacks(&closed.texts, &t(strings::DIALOG_CLOSE));
    }

    #[test]
    fn about_dialog_is_noop_when_closed() {
        let ctx = egui::Context::default();
        let mut open = false;
        let frame = run_about_frame(&ctx, &mut open, Vec::new());
        assert!(!open);
        assert!(frame.texts.is_empty(), "unexpected texts: {:?}", frame.texts);
    }
}
