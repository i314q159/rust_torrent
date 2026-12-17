//! qBittorrent 风格图标工具栏：添加链接 / 添加文件 / 删除 / 开始 / 暂停 / 设置，
//! 右侧为搜索过滤框、过滤依据下拉与锁定筛选按钮。
//!
//! 图标由 [`super::icons`] 以矢量方式彩色绘制（不依赖外部图片资源）；本模块只负责布局、
//! 启用态与提示文案，并以 [`ToolbarAction`] 返回点击结果。

use eframe::egui::{self, Color32, Ui};

use super::icons::{self, Icon};
use super::state::SearchField;
use super::strings;
use super::theme::{self, QbtPalette};
use super::i18n::t;

/// 单个工具栏图标按钮的边长（正方形）。
const BUTTON_SIZE: f32 = 28.0;
/// 搜索输入框宽度。
const SEARCH_BOX_WIDTH: f32 = 170.0;
/// 过滤依据下拉宽度。
const SEARCH_FIELD_WIDTH: f32 = 86.0;
/// 锁定按钮边长。
const LOCK_BUTTON_SIZE: f32 = 24.0;

/// 工具栏按钮点击产生的动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolbarAction {
    AddLink,
    AddFile,
    Delete,
    Resume,
    Pause,
    /// 切换替代限速（切换即时生效）。
    ToggleAltLimits,
    Settings,
}

/// 工具栏按钮启用态与提示所需的当前状态（由 `TorrentApp` 汇总）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ToolbarState {
    pub has_selection: bool,
    pub selection_count: usize,
    pub can_resume: bool,
    pub can_pause: bool,
    /// 替代限速当前是否生效（用于按钮高亮）。
    pub alt_limits_active: bool,
}

/// 工具栏右侧搜索过滤区的状态借用。
pub struct ToolbarSearch<'a> {
    /// 是否显示搜索区（对应“视图 → 搜索筛选”开关）。
    pub visible: bool,
    /// 搜索文本。
    pub query: &'a mut String,
    /// 过滤依据（名称 / 哈希）。
    pub field: &'a mut SearchField,
    /// 是否锁定当前筛选（切换筛选条件时保留搜索文本）。
    pub locked: &'a mut bool,
}

/// 工具栏一帧的输出：按钮动作与搜索区是否变化。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToolbarOutput {
    pub actions: Vec<ToolbarAction>,
    pub search_changed: bool,
}

/// 按当前状态判断某个工具栏动作是否可用。
fn action_enabled(action: ToolbarAction, state: ToolbarState) -> bool {
    match action {
        ToolbarAction::AddLink
        | ToolbarAction::AddFile
        | ToolbarAction::Settings
        | ToolbarAction::ToggleAltLimits => true,
        ToolbarAction::Delete => state.has_selection,
        ToolbarAction::Resume => state.can_resume,
        ToolbarAction::Pause => state.can_pause,
    }
}

/// 组合多行悬停提示：标题、说明、可选选中数量行、可选快捷键行。
fn tooltip_lines(
    head: &str,
    hint: &str,
    count_line: Option<&str>,
    shortcut: Option<&str>,
) -> String {
    let mut lines = Vec::with_capacity(4);
    lines.push(head);
    lines.push(hint);
    if let Some(count) = count_line {
        lines.push(count);
    }
    if let Some(shortcut) = shortcut {
        lines.push(shortcut);
    }
    lines.join("\n")
}

/// 绘制工具栏按钮：自绘悬停/按下背景与彩色矢量图标，并挂载工具提示。
///
/// 返回 `Some(action)` 表示本帧点击了启用的按钮。
fn toolbar_button(
    ui: &mut Ui,
    palette: &QbtPalette,
    action: ToolbarAction,
    icon: Icon,
    enabled: bool,
    active: bool,
    tooltip: String,
) -> Option<ToolbarAction> {
    let response = ui
        .add_enabled_ui(enabled, |ui| {
            let (rect, response) =
                ui.allocate_exact_size(egui::vec2(BUTTON_SIZE, BUTTON_SIZE), egui::Sense::click());
            // 启用态显示 on_hover_text；禁用态响应 enabled=false，由 on_disabled_hover_text 显示。
            let response = response
                .on_hover_text(tooltip.clone())
                .on_disabled_hover_text(tooltip);

            let pressed = enabled && response.is_pointer_button_down_on();
            let hovered = enabled && response.hovered();
            if pressed {
                ui.painter().rect_filled(
                    rect,
                    egui::CornerRadius::same(2),
                    palette.pressed_bg,
                );
            } else if active {
                // 开关型按钮（如替代限速）生效时保持高亮。
                ui.painter().rect_filled(
                    rect,
                    egui::CornerRadius::same(2),
                    palette.pressed_bg,
                );
            } else if hovered {
                ui.painter()
                    .rect_filled(rect, egui::CornerRadius::same(2), palette.hover_bg);
            }

            icons::paint_colored_icon(ui.painter(), rect, icon, enabled);
            response
        })
        .inner;

    #[cfg(test)]
    if probe::is_active() {
        probe::push(action, response.rect);
    }

    (enabled && response.clicked()).then_some(action)
}

/// 竖直分隔线：约 1px × 18px，居中于一个窄槽位内。
fn separator(ui: &mut Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(9.0, 18.0), egui::Sense::hover());
    let x = rect.center().x;
    let half_height = 9.0;
    ui.painter().line_segment(
        [
            egui::pos2(x, rect.center().y - half_height),
            egui::pos2(x, rect.center().y + half_height),
        ],
        egui::Stroke::new(1.0, color),
    );
}

/// 工具栏右侧搜索过滤区：搜索框（放大镜 + 提示文本）、过滤依据下拉与锁定按钮。
fn show_search_area(
    ui: &mut Ui,
    palette: &QbtPalette,
    query: &mut String,
    field: &mut SearchField,
    locked: &mut bool,
) -> bool {
    let mut changed = false;
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        ui.spacing_mut().item_spacing = egui::vec2(4.0, 0.0);

        // 锁定筛选按钮（橙色挂锁，按下态高亮）。
        let (lock_rect, lock_response) = ui.allocate_exact_size(
            egui::vec2(LOCK_BUTTON_SIZE, LOCK_BUTTON_SIZE),
            egui::Sense::click(),
        );
        let lock_response = lock_response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(t(strings::SEARCH_LOCK_HINT));
        if lock_response.clicked() {
            *locked = !*locked;
            changed = true;
        }
        if *locked {
            ui.painter().rect_filled(
                lock_rect,
                egui::CornerRadius::same(2),
                palette.pressed_bg,
            );
        } else if lock_response.hovered() {
            ui.painter().rect_filled(
                lock_rect,
                egui::CornerRadius::same(2),
                palette.hover_bg,
            );
        }
        icons::paint_colored_icon(ui.painter(), lock_rect, Icon::Lock, true);

        // 过滤依据下拉。
        let combo = egui::ComboBox::from_id_salt("toolbar_search_field")
            .selected_text(egui::RichText::new(field.label()).color(palette.text))
            .width(SEARCH_FIELD_WIDTH)
            .show_ui(ui, |ui| {
                for candidate in SearchField::ALL {
                    if ui
                        .selectable_value(field, candidate, candidate.label())
                        .changed()
                    {
                        changed = true;
                    }
                }
            });
        let _ = combo;

        ui.label(
            egui::RichText::new(t(strings::SEARCH_FIELD_LABEL)).color(palette.text),
        );

        // 搜索框：白底细边框 + 左侧放大镜 + 无边框输入。
        let box_width = SEARCH_BOX_WIDTH.min((ui.available_width() - 8.0).max(90.0));
        egui::Frame::new()
            .fill(palette.base_bg)
            .stroke(egui::Stroke::new(1.0, palette.border))
            .corner_radius(egui::CornerRadius::same(2))
            .inner_margin(egui::Margin::symmetric(5, 2))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    let (icon_rect, _) = ui.allocate_exact_size(
                        egui::vec2(14.0, 14.0),
                        egui::Sense::hover(),
                    );
                    icons::paint_colored_icon(ui.painter(), icon_rect, Icon::Search, true);
                    let edit = egui::TextEdit::singleline(query)
                        .frame(egui::Frame::NONE)
                        .hint_text(
                            egui::RichText::new(t(strings::SEARCH_FILTER_HINT))
                                .color(palette.weak_text),
                        )
                        .desired_width((box_width - 34.0).max(60.0))
                        .text_color(palette.text);
                    if ui.add(edit).changed() {
                        changed = true;
                    }
                });
            });
    });
    changed
}

/// 渲染顶部工具栏（自建 top panel），返回本帧点击的动作与搜索区变化标记。
pub fn show_toolbar(
    ui: &mut Ui,
    state: ToolbarState,
    search: &mut ToolbarSearch<'_>,
) -> ToolbarOutput {
    let palette = theme::current(ui);
    let count_line = state
        .has_selection
        .then(|| strings::selected_count_hint(state.selection_count));
    let count_line = count_line.as_deref();

    let frame = egui::Frame::NONE
        .fill(palette.toolbar_bg)
        .inner_margin(egui::Margin::symmetric(6, 4));

    let mut output = ToolbarOutput::default();

    let panel = egui::Panel::top("toolbar")
        .frame(frame)
        .show_separator_line(false)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(2.0, 0.0);

                let add_link_tip = tooltip_lines(
                    &t(strings::TOOLBAR_ADD_LINK),
                    &t(strings::TOOLBAR_ADD_LINK_HINT),
                    None,
                    Some(&t(strings::SHORTCUT_HINT_ADD)),
                );
                if let Some(action) = toolbar_button(
                    ui,
                    &palette,
                    ToolbarAction::AddLink,
                    Icon::AddLink,
                    action_enabled(ToolbarAction::AddLink, state),
                    false,
                    add_link_tip,
                ) {
                    output.actions.push(action);
                }

                let add_file_tip = tooltip_lines(
                    &t(strings::TOOLBAR_ADD_FILE),
                    &t(strings::TOOLBAR_ADD_FILE_HINT),
                    None,
                    None,
                );
                if let Some(action) = toolbar_button(
                    ui,
                    &palette,
                    ToolbarAction::AddFile,
                    Icon::AddFile,
                    action_enabled(ToolbarAction::AddFile, state),
                    false,
                    add_file_tip,
                ) {
                    output.actions.push(action);
                }

                let delete_tip = tooltip_lines(
                    &t(strings::TOOLBAR_DELETE),
                    &t(strings::TOOLBAR_DELETE_HINT),
                    count_line,
                    Some(&t(strings::SHORTCUT_HINT_DELETE)),
                );
                if let Some(action) = toolbar_button(
                    ui,
                    &palette,
                    ToolbarAction::Delete,
                    Icon::Delete,
                    action_enabled(ToolbarAction::Delete, state),
                    false,
                    delete_tip,
                ) {
                    output.actions.push(action);
                }

                separator(ui, palette.border);

                let resume_tip = tooltip_lines(
                    &t(strings::TOOLBAR_START),
                    &t(strings::TOOLBAR_START_HINT),
                    count_line,
                    Some(&t(strings::SHORTCUT_HINT_SPACE)),
                );
                if let Some(action) = toolbar_button(
                    ui,
                    &palette,
                    ToolbarAction::Resume,
                    Icon::Resume,
                    action_enabled(ToolbarAction::Resume, state),
                    false,
                    resume_tip,
                ) {
                    output.actions.push(action);
                }

                let pause_tip = tooltip_lines(
                    &t(strings::TOOLBAR_PAUSE),
                    &t(strings::TOOLBAR_PAUSE_HINT),
                    count_line,
                    Some(&t(strings::SHORTCUT_HINT_SPACE)),
                );
                if let Some(action) = toolbar_button(
                    ui,
                    &palette,
                    ToolbarAction::Pause,
                    Icon::Pause,
                    action_enabled(ToolbarAction::Pause, state),
                    false,
                    pause_tip,
                ) {
                    output.actions.push(action);
                }

                separator(ui, palette.border);

                // 替代限速开关：生效时按钮保持高亮，切换后立即由会话应用。
                let alt_tip = tooltip_lines(
                    &t(strings::TOOLBAR_ALT_LIMITS),
                    &t(strings::TOOLBAR_ALT_LIMITS_HINT),
                    None,
                    None,
                );
                if let Some(action) = toolbar_button(
                    ui,
                    &palette,
                    ToolbarAction::ToggleAltLimits,
                    Icon::AltLimits,
                    action_enabled(ToolbarAction::ToggleAltLimits, state),
                    state.alt_limits_active,
                    alt_tip,
                ) {
                    output.actions.push(action);
                }

                separator(ui, palette.border);

                let settings_tip = tooltip_lines(
                    &t(strings::TOOLBAR_SETTINGS),
                    &t(strings::TOOLBAR_SETTINGS_HINT),
                    None,
                    Some(&t(strings::SHORTCUT_HINT_SETTINGS)),
                );
                if let Some(action) = toolbar_button(
                    ui,
                    &palette,
                    ToolbarAction::Settings,
                    Icon::Settings,
                    action_enabled(ToolbarAction::Settings, state),
                    false,
                    settings_tip,
                ) {
                    output.actions.push(action);
                }

                if search.visible {
                    output.search_changed = show_search_area(
                        ui,
                        &palette,
                        search.query,
                        search.field,
                        search.locked,
                    );
                }
            });
        });

    // 工具栏与下方区域之间的 1px 底部分隔线（使用主题边框色）。
    let rect = panel.response.rect;
    let y = rect.bottom() - 0.5;
    ui.painter().line_segment(
        [egui::pos2(rect.left(), y), egui::pos2(rect.right(), y)],
        egui::Stroke::new(1.0, palette.border),
    );

    output
}

/// 测试专用几何探针：记录工具栏各按钮的响应矩形，供无头点击测试定位。
#[cfg(test)]
pub(crate) mod probe {
    use std::cell::RefCell;

    use eframe::egui::Rect;

    use super::ToolbarAction;

    thread_local! {
        static CAPTURE: RefCell<Option<Vec<(ToolbarAction, Rect)>>> = const { RefCell::new(None) };
    }

    /// 开始捕获（清空旧记录）。
    pub(crate) fn start() {
        CAPTURE.with(|capture| *capture.borrow_mut() = Some(Vec::new()));
    }

    /// 取出并停止捕获。
    pub(crate) fn take() -> Option<Vec<(ToolbarAction, Rect)>> {
        CAPTURE.with(|capture| capture.borrow_mut().take())
    }

    /// 当前是否处于捕获状态。
    pub(crate) fn is_active() -> bool {
        CAPTURE.with(|capture| capture.borrow().is_some())
    }

    /// 记录一个按钮的动作与其响应矩形。
    pub(crate) fn push(action: ToolbarAction, rect: Rect) {
        CAPTURE.with(|capture| {
            if let Some(rects) = capture.borrow_mut().as_mut() {
                rects.push((action, rect));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::i18n::t_static;
    use eframe::egui::{self, Event, PointerButton, Pos2, Rect};

    const ALL_ACTIONS: [ToolbarAction; 7] = [
        ToolbarAction::AddLink,
        ToolbarAction::AddFile,
        ToolbarAction::Delete,
        ToolbarAction::Resume,
        ToolbarAction::Pause,
        ToolbarAction::ToggleAltLimits,
        ToolbarAction::Settings,
    ];

    fn screen_rect() -> Rect {
        Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 500.0))
    }

    fn full_state() -> ToolbarState {
        ToolbarState {
            has_selection: true,
            selection_count: 3,
            can_resume: true,
            can_pause: true,
            alt_limits_active: false,
        }
    }

    struct FrameResult {
        output: ToolbarOutput,
        texts: Vec<String>,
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

    fn frame_with_search(
        ctx: &egui::Context,
        state: ToolbarState,
        search: &mut ToolbarSearch<'_>,
        events: Vec<Event>,
    ) -> FrameResult {
        let input = egui::RawInput {
            screen_rect: Some(screen_rect()),
            events,
            ..Default::default()
        };
        let mut output = ToolbarOutput::default();
        let out = ctx.run_ui(input, |ui| {
            output = show_toolbar(ui, state, search);
        });
        let mut texts = Vec::new();
        for clipped in &out.shapes {
            collect_texts(&clipped.shape, &mut texts);
        }
        out.drop_without_applying_deltas();
        FrameResult { output, texts }
    }

    fn frame(
        ctx: &egui::Context,
        state: ToolbarState,
        events: Vec<Event>,
    ) -> ToolbarOutput {
        let mut query = String::new();
        let mut field = SearchField::default();
        let mut locked = false;
        let mut search = ToolbarSearch {
            visible: true,
            query: &mut query,
            field: &mut field,
            locked: &mut locked,
        };
        frame_with_search(ctx, state, &mut search, events).output
    }

    /// 渲染一帧并借助探针取回本帧 6 个按钮的动作与矩形。
    fn frame_rects(
        ctx: &egui::Context,
        state: ToolbarState,
    ) -> Vec<(ToolbarAction, Rect)> {
        probe::start();
        let output = frame(ctx, state, Vec::new());
        assert!(
            output.actions.is_empty(),
            "no events should not produce actions"
        );
        let rects = probe::take().expect("probe rects should be captured");
        rects
    }

    fn rect_for(rects: &[(ToolbarAction, Rect)], action: ToolbarAction) -> Rect {
        rects
            .iter()
            .rev()
            .find(|(candidate, _)| *candidate == action)
            .map(|(_, rect)| *rect)
            .expect("action rect should exist")
    }

    /// 在已预热的 Context 上对 `pos` 执行一次左键点击（move / press / release）。
    fn click_at_screen(ctx: &egui::Context, state: ToolbarState, pos: Pos2) -> Vec<ToolbarAction> {
        let _ = frame(ctx, state, vec![Event::PointerMoved(pos)]);
        let _ = frame(
            ctx,
            state,
            vec![Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        frame(
            ctx,
            state,
            vec![Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        )
        .actions
    }

    /// 使用全新 Context 点击指定按钮并返回该帧动作。
    fn click_action(state: ToolbarState, target: ToolbarAction) -> Vec<ToolbarAction> {
        let ctx = egui::Context::default();
        let rects = frame_rects(&ctx, state);
        let pos = rect_for(&rects, target).center();
        click_at_screen(&ctx, state, pos)
    }

    #[test]
    fn default_toolbar_renders_seven_buttons_in_qbt_order() {
        let state = ToolbarState::default();
        let ctx = egui::Context::default();
        let rects = frame_rects(&ctx, state);
        assert_eq!(rects.len(), 7, "toolbar should expose 7 buttons");

        let order: Vec<ToolbarAction> = rects.iter().map(|(action, _)| *action).collect();
        assert_eq!(order, ALL_ACTIONS, "button order should match qBittorrent");

        let mut previous_right = f32::NEG_INFINITY;
        for (action, rect) in &rects {
            assert!(
                (rect.width() - BUTTON_SIZE).abs() < 0.01,
                "{action:?} width should be {BUTTON_SIZE}, got {}",
                rect.width()
            );
            assert!(
                (rect.height() - BUTTON_SIZE).abs() < 0.01,
                "{action:?} height should be {BUTTON_SIZE}, got {}",
                rect.height()
            );
            assert!(
                rect.left() > previous_right,
                "{action:?} should be laid out left-to-right without overlap"
            );
            previous_right = rect.right();
        }
    }

    #[test]
    fn enabled_toolbar_emits_action_for_each_button() {
        let state = full_state();
        for target in ALL_ACTIONS {
            let actions = click_action(state, target);
            assert_eq!(actions, vec![target], "clicking {target:?}");
        }
    }

    #[test]
    fn default_disabled_toolbar_blocks_selection_actions() {
        let state = ToolbarState::default();
        for target in [
            ToolbarAction::Delete,
            ToolbarAction::Resume,
            ToolbarAction::Pause,
        ] {
            let actions = click_action(state, target);
            assert!(
                actions.is_empty(),
                "{target:?} should be disabled without selection/state"
            );
        }
        for target in [
            ToolbarAction::AddLink,
            ToolbarAction::AddFile,
            ToolbarAction::Settings,
            ToolbarAction::ToggleAltLimits,
        ] {
            let actions = click_action(state, target);
            assert_eq!(
                actions,
                vec![target],
                "{target:?} should always be enabled"
            );
        }
    }

    #[test]
    fn enable_rules_follow_state_flags() {
        let mut state = ToolbarState::default();
        assert!(action_enabled(ToolbarAction::AddLink, state));
        assert!(action_enabled(ToolbarAction::AddFile, state));
        assert!(action_enabled(ToolbarAction::Settings, state));
        assert!(!action_enabled(ToolbarAction::Delete, state));
        assert!(!action_enabled(ToolbarAction::Resume, state));
        assert!(!action_enabled(ToolbarAction::Pause, state));

        state.has_selection = true;
        assert!(action_enabled(ToolbarAction::Delete, state));
        assert!(!action_enabled(ToolbarAction::Resume, state));

        state.can_resume = true;
        assert!(action_enabled(ToolbarAction::Resume, state));
        assert!(!action_enabled(ToolbarAction::Pause, state));

        state.can_pause = true;
        assert!(action_enabled(ToolbarAction::Pause, state));

        let resume_only = ToolbarState {
            can_resume: true,
            ..Default::default()
        };
        assert_eq!(
            click_action(resume_only, ToolbarAction::Resume),
            vec![ToolbarAction::Resume]
        );
        assert!(click_action(resume_only, ToolbarAction::Pause).is_empty());
        assert!(click_action(resume_only, ToolbarAction::Delete).is_empty());
        assert_eq!(
            click_action(resume_only, ToolbarAction::AddLink),
            vec![ToolbarAction::AddLink]
        );

        let pause_only = ToolbarState {
            can_pause: true,
            ..Default::default()
        };
        assert_eq!(
            click_action(pause_only, ToolbarAction::Pause),
            vec![ToolbarAction::Pause]
        );
        assert!(click_action(pause_only, ToolbarAction::Resume).is_empty());

        let selection_only = ToolbarState {
            has_selection: true,
            selection_count: 2,
            ..Default::default()
        };
        assert_eq!(
            click_action(selection_only, ToolbarAction::Delete),
            vec![ToolbarAction::Delete]
        );
        assert!(click_action(selection_only, ToolbarAction::Resume).is_empty());
        assert!(click_action(selection_only, ToolbarAction::Pause).is_empty());
    }

    #[test]
    fn search_area_renders_hint_label_and_selected_field() {
        let ctx = egui::Context::default();
        let mut query = String::new();
        let mut field = SearchField::Name;
        let mut locked = false;
        let mut search = ToolbarSearch {
            visible: true,
            query: &mut query,
            field: &mut field,
            locked: &mut locked,
        };
        let result = frame_with_search(&ctx, ToolbarState::default(), &mut search, Vec::new());
        for expected in [
            t_static(strings::SEARCH_FILTER_HINT),
            t_static(strings::SEARCH_FIELD_LABEL),
            t_static(strings::SEARCH_FIELD_NAME),
        ] {
            assert!(
                result.texts.iter().any(|text| text == expected),
                "missing {expected:?} in toolbar texts: {:?}",
                result.texts
            );
        }

        // 隐藏搜索区时上述文本不再出现。
        let mut hidden = ToolbarSearch {
            visible: false,
            query: &mut query,
            field: &mut field,
            locked: &mut locked,
        };
        let result = frame_with_search(&ctx, ToolbarState::default(), &mut hidden, Vec::new());
        assert!(!result.texts.iter().any(|text| text == t_static(strings::SEARCH_FILTER_HINT)));
        assert!(!result.texts.iter().any(|text| text == t_static(strings::SEARCH_FIELD_LABEL)));

        // 过滤依据切到哈希时下拉显示“哈希”。
        let mut hash_search = ToolbarSearch {
            visible: true,
            query: &mut query,
            field: &mut field,
            locked: &mut locked,
        };
        *hash_search.field = SearchField::Hash;
        let result = frame_with_search(&ctx, ToolbarState::default(), &mut hash_search, Vec::new());
        assert!(result.texts.iter().any(|text| text == t_static(strings::SEARCH_FIELD_HASH)));
    }

    #[test]
    fn tooltip_lines_include_selection_count_and_shortcuts() {
        let count = strings::selected_count_hint(4);
        let delete_tip = tooltip_lines(
            &t(strings::TOOLBAR_DELETE),
            &t(strings::TOOLBAR_DELETE_HINT),
            Some(&count),
            Some(&t(strings::SHORTCUT_HINT_DELETE)),
        );
        let lines: Vec<&str> = delete_tip.lines().collect();
        assert_eq!(
            lines,
            vec![
                t_static(strings::TOOLBAR_DELETE),
                t_static(strings::TOOLBAR_DELETE_HINT),
                count.as_str(),
                t_static(strings::SHORTCUT_HINT_DELETE),
            ]
        );

        let add_file_tip = tooltip_lines(
            &t(strings::TOOLBAR_ADD_FILE),
            &t(strings::TOOLBAR_ADD_FILE_HINT),
            None,
            None,
        );
        assert_eq!(add_file_tip.lines().count(), 2);
        assert!(!add_file_tip.contains(strings::selected_count_hint(1).as_str()));
    }
}
