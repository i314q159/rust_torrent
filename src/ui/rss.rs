//! RSS 面板：订阅列表、条目列表（虚拟化）、规则编辑、手动刷新/下载与错误提示。
//!
//! 面板状态与渲染分离：每帧由 `TorrentApp` 调用；会话命令一律经 `SessionClient`
//! 下发并通过 oneshot 回执轮询完成，绘制路径不阻塞等待。
//!
//! 列表渲染只读取状态快照并收集动作，动作在渲染结束后统一下发命令，
//! 避免渲染期同时借用状态的可变与不可变部分。

use std::path::PathBuf;
use std::time::Duration;

use eframe::egui;
use tokio::sync::oneshot;
use tokio::sync::oneshot::error::TryRecvError;

use crate::session::{
    RssFeedConfig, RssItemState, RssItemStatus, RssRule, SessionClient, SessionError, TorrentId,
};

use super::dialogs::UiNotice;
use super::strings;
use super::theme;
use super::i18n::{t, t_static};

/// 条目列表行高（像素）。
const ITEM_ROW_HEIGHT: f32 = 22.0;
/// 订阅 / 规则列表的最大高度（像素）。
const LIST_MAX_HEIGHT: f32 = 170.0;
/// 刷新间隔下限（分钟）：会话层要求刷新间隔不小于 5 分钟。
const MIN_REFRESH_MINUTES: u64 = 5;
/// 刷新间隔上限（分钟）：会话层要求刷新间隔不大于 24 小时。
const MAX_REFRESH_MINUTES: u64 = 24 * 60;
/// 左侧列表列的最大宽度（像素）。
const SIDE_MAX_WIDTH: f32 = 300.0;

/// 订阅列表产生的动作。
#[derive(Debug, Clone, PartialEq, Eq)]
enum FeedAction {
    Add,
    Edit(u64),
    Remove(u64),
    Select(u64),
    Toggle(u64),
    Refresh(u64),
    RefreshAll,
}

/// 规则列表产生的动作。
#[derive(Debug, Clone, PartialEq, Eq)]
enum RuleAction {
    Add,
    Edit(u64),
    Remove(u64),
    /// 选中规则（供“编辑 / 删除”操作使用）。
    Select(u64),
    /// 切换规则启用状态。
    Toggle(u64),
}

/// 条目列表产生的动作。
#[derive(Debug, Clone, PartialEq, Eq)]
enum ItemAction {
    Select(u64, String),
    Download(u64, String),
}

/// RSS 面板状态：订阅、规则、条目快照与在途命令回执。
pub struct RssPanelState {
    /// 订阅列表（按 id 升序）。
    pub feeds: Vec<RssFeedConfig>,
    /// 自动下载规则列表（按 id 升序）。
    pub rules: Vec<RssRule>,
    /// 条目列表（按订阅 + 发布时间排序）。
    pub items: Vec<RssItemStatus>,
    /// 最近的抓取 / 下载错误。
    pub errors: Vec<String>,
    /// 当前查看的订阅 id（`None` 表示全部订阅）。
    pub selected_feed: Option<u64>,
    /// 当前选中的规则 id（供“编辑 / 删除”操作使用）。
    pub selected_rule: Option<u64>,
    /// 当前选中的条目（订阅 id + guid）。
    pub selected_item: Option<(u64, String)>,
    /// 订阅编辑框（`Some` 时打开）。
    pub feed_editor: Option<RssFeedEditor>,
    /// 规则编辑框（`Some` 时打开）。
    pub rule_editor: Option<RssRuleEditor>,
    /// 是否已拉取过一次订阅 / 规则 / 条目。
    loaded: bool,
    /// 是否有命令在途（用于禁用按钮并显示忙碌提示）。
    pub busy: bool,
    pending_feeds: Option<oneshot::Receiver<Result<(), SessionError>>>,
    pending_rules: Option<oneshot::Receiver<Result<(), SessionError>>>,
    pending_feed_list: Option<oneshot::Receiver<Vec<RssFeedConfig>>>,
    pending_rule_list: Option<oneshot::Receiver<Vec<RssRule>>>,
    pending_items: Option<oneshot::Receiver<Vec<RssItemStatus>>>,
    pending_errors: Option<oneshot::Receiver<Vec<String>>>,
    pending_refresh: Option<oneshot::Receiver<Result<usize, SessionError>>>,
    pending_download: Option<oneshot::Receiver<Result<TorrentId, SessionError>>>,
}

impl Default for RssPanelState {
    fn default() -> Self {
        Self {
            feeds: Vec::new(),
            rules: Vec::new(),
            items: Vec::new(),
            errors: Vec::new(),
            selected_feed: None,
            selected_rule: None,
            selected_item: None,
            feed_editor: None,
            rule_editor: None,
            loaded: false,
            busy: false,
            pending_feeds: None,
            pending_rules: None,
            pending_feed_list: None,
            pending_rule_list: None,
            pending_items: None,
            pending_errors: None,
            pending_refresh: None,
            pending_download: None,
        }
    }
}

impl RssPanelState {
    /// 是否存在在途命令。
    fn has_pending(&self) -> bool {
        self.pending_feeds.is_some()
            || self.pending_rules.is_some()
            || self.pending_feed_list.is_some()
            || self.pending_rule_list.is_some()
            || self.pending_items.is_some()
            || self.pending_errors.is_some()
            || self.pending_refresh.is_some()
            || self.pending_download.is_some()
    }

    /// 下一个可用的订阅 id（已有最大 id 加一；空列表为 1）。
    fn next_feed_id(&self) -> u64 {
        self.feeds
            .iter()
            .map(|feed| feed.id)
            .max()
            .unwrap_or(0)
            .saturating_add(1)
            .max(1)
    }

    /// 下一个可用的规则 id（已有最大 id 加一；空列表为 1）。
    fn next_rule_id(&self) -> u64 {
        self.rules
            .iter()
            .map(|rule| rule.id)
            .max()
            .unwrap_or(0)
            .saturating_add(1)
            .max(1)
    }
}

/// 订阅编辑框：新建或修改一条订阅配置。
#[derive(Debug, Clone)]
pub struct RssFeedEditor {
    /// 订阅 id（0 表示新建）。
    pub id: u64,
    pub name: String,
    pub url: String,
    pub enabled: bool,
    /// 刷新间隔（分钟，文本）。
    pub interval_minutes: String,
    pub error: Option<String>,
}

impl RssFeedEditor {
    /// 新建订阅的编辑框（默认启用、刷新间隔 30 分钟）。
    pub fn new(id: u64) -> Self {
        Self {
            id,
            name: String::new(),
            url: String::new(),
            enabled: true,
            interval_minutes: "30".to_owned(),
            error: None,
        }
    }

    /// 由既有订阅构造编辑框。
    pub fn from_feed(feed: &RssFeedConfig) -> Self {
        Self {
            id: feed.id,
            name: feed.name.clone(),
            url: feed.url.clone(),
            enabled: feed.enabled,
            interval_minutes: feed.refresh_interval.as_secs().div_ceil(60).to_string(),
            error: None,
        }
    }
}

/// 规则编辑框：新建或修改一条自动下载规则。
#[derive(Debug, Clone)]
pub struct RssRuleEditor {
    /// 规则 id（0 表示新建）。
    pub id: u64,
    pub name: String,
    pub enabled: bool,
    /// 适用订阅 id（逗号分隔；留空表示全部订阅）。
    pub feeds: String,
    /// 标题必须包含的关键字（逗号分隔）。
    pub must_contain: String,
    /// 标题不得包含的关键字（逗号分隔）。
    pub must_not_contain: String,
    /// 目标类别（留空表示不设置）。
    pub category: String,
    /// 目标保存路径（留空表示使用全局下载目录）。
    pub save_path: String,
    /// 添加的标签（逗号分隔）。
    pub tags: String,
    pub start_paused: bool,
    pub error: Option<String>,
}

impl RssRuleEditor {
    /// 新建规则的编辑框（默认启用）。
    pub fn new(id: u64) -> Self {
        Self {
            id,
            name: String::new(),
            enabled: true,
            feeds: String::new(),
            must_contain: String::new(),
            must_not_contain: String::new(),
            category: String::new(),
            save_path: String::new(),
            tags: String::new(),
            start_paused: false,
            error: None,
        }
    }

    /// 由既有规则构造编辑框。
    pub fn from_rule(rule: &RssRule) -> Self {
        Self {
            id: rule.id,
            name: rule.name.clone(),
            enabled: rule.enabled,
            feeds: rule
                .feed_ids
                .iter()
                .map(|id| id.to_string())
                .collect::<Vec<String>>()
                .join(", "),
            must_contain: rule.must_contain.join(", "),
            must_not_contain: rule.must_not_contain.join(", "),
            category: rule.category.clone().unwrap_or_default(),
            save_path: rule
                .save_path
                .as_ref()
                .map(|path| path.display().to_string())
                .unwrap_or_default(),
            tags: rule.add_tags.join(", "),
            start_paused: rule.start_paused,
            error: None,
        }
    }
}

/// 拆分逗号 / 分号 / 换行分隔的关键字列表（去空白、去空项）。
fn split_keywords(text: &str) -> Vec<String> {
    text.split([',', '，', ';', '；', '\n'])
        .map(|part| part.trim().to_owned())
        .filter(|part| !part.is_empty())
        .collect()
}

/// 解析逗号分隔的订阅 id 列表；非法数字返回错误文本。
fn parse_feed_ids(text: &str) -> Result<Vec<u64>, String> {
    let mut ids = Vec::new();
    for part in split_keywords(text) {
        let id: u64 = part.parse().map_err(|_| part.clone())?;
        ids.push(id);
    }
    Ok(ids)
}

/// 条目下载状态文案。
fn item_state_text(state: RssItemState) -> &'static str {
    match state {
        RssItemState::Pending => t_static(strings::RSS_STATE_PENDING),
        RssItemState::Downloaded => t_static(strings::RSS_STATE_DOWNLOADED),
        RssItemState::Failed => t_static(strings::RSS_STATE_FAILED),
    }
}

/// 订阅显示名：名称为空时回退到地址。
fn feed_display_name(feed: &RssFeedConfig) -> String {
    let name = feed.name.trim();
    if name.is_empty() {
        feed.url.clone()
    } else {
        name.to_owned()
    }
}

/// 渲染 RSS 面板（订阅 + 规则 + 条目），并处理在途回执。
pub fn show_rss_panel(
    ui: &mut egui::Ui,
    state: &mut RssPanelState,
    client: &SessionClient,
    notices: &mut Vec<UiNotice>,
) {
    poll_pending(state, client, notices);
    if !state.loaded {
        state.loaded = true;
        request_snapshot(state, client);
    }
    let ctx = ui.ctx().clone();
    let busy = state.busy;
    let selected_feed = state.selected_feed;
    let selected_rule = state.selected_rule;
    let selected_item = state.selected_item.clone();
    let mut feed_actions: Vec<FeedAction> = Vec::new();
    let mut rule_actions: Vec<RuleAction> = Vec::new();
    let mut item_actions: Vec<ItemAction> = Vec::new();
    // 左右两列：左侧为订阅与规则（限制最大宽度），右侧为条目（占满剩余宽度）。
    // 必须显式限制左列宽度：纵向布局默认会占满整行，导致右列可用宽度为 0。
    let side_width = ui.available_width().min(SIDE_MAX_WIDTH);
    ui.horizontal_top(|ui| {
        ui.vertical(|ui| {
            ui.set_max_width(side_width);
            show_feeds(
                ui,
                &state.feeds,
                selected_feed,
                busy,
                &mut feed_actions,
            );
            ui.separator();
            show_rules(ui, &state.rules, selected_rule, busy, &mut rule_actions);
        });
        ui.vertical(|ui| {
            show_items(ui, &state.items, selected_item.as_ref(), busy, &mut item_actions);
            show_errors(ui, &state.errors);
        });
    });
    apply_feed_actions(state, client, feed_actions);
    apply_rule_actions(state, client, rule_actions);
    apply_item_actions(state, client, item_actions);
    show_feed_editor(&ctx, state, client);
    show_rule_editor(&ctx, state, client);
}

/// 渲染订阅列表与订阅操作。
fn show_feeds(
    ui: &mut egui::Ui,
    feeds: &[RssFeedConfig],
    selected_feed: Option<u64>,
    busy: bool,
    actions: &mut Vec<FeedAction>,
) {
    ui.horizontal(|ui| {
        ui.strong(t(strings::RSS_FEEDS));
        if ui
            .add_enabled(!busy, egui::Button::new(t(strings::RSS_ADD)))
            .clicked()
        {
            actions.push(FeedAction::Add);
        }
        if ui
            .add_enabled(
                selected_feed.is_some() && !busy,
                egui::Button::new(t(strings::RSS_EDIT)),
            )
            .clicked()
            && let Some(id) = selected_feed
        {
            actions.push(FeedAction::Edit(id));
        }
        if ui
            .add_enabled(
                selected_feed.is_some() && !busy,
                egui::Button::new(t(strings::RSS_REMOVE)),
            )
            .clicked()
            && let Some(id) = selected_feed
        {
            actions.push(FeedAction::Remove(id));
        }
        if ui
            .add_enabled(!busy, egui::Button::new(t(strings::RSS_REFRESH_ALL)))
            .clicked()
        {
            actions.push(FeedAction::RefreshAll);
        }
    });
    if feeds.is_empty() {
        ui.label(t(strings::RSS_NO_FEEDS));
        return;
    }
    egui::ScrollArea::vertical()
        .max_height(LIST_MAX_HEIGHT)
        .show(ui, |ui| {
            for feed in feeds {
                ui.horizontal(|ui| {
                    let mut enabled = feed.enabled;
                    if ui.checkbox(&mut enabled, "").changed() {
                        actions.push(FeedAction::Toggle(feed.id));
                    }
                    let selected = selected_feed == Some(feed.id);
                    let label = feed_display_name(feed);
                    if ui.selectable_label(selected, label).clicked() {
                        actions.push(FeedAction::Select(feed.id));
                    }
                    if ui.small_button(t(strings::RSS_REFRESH)).clicked() {
                        actions.push(FeedAction::Refresh(feed.id));
                    }
                });
            }
        });
}

/// 渲染规则列表与规则操作。
fn show_rules(
    ui: &mut egui::Ui,
    rules: &[RssRule],
    selected_rule: Option<u64>,
    busy: bool,
    actions: &mut Vec<RuleAction>,
) {
    ui.horizontal(|ui| {
        ui.strong(t(strings::RSS_RULES));
        if ui
            .add_enabled(!busy, egui::Button::new(t(strings::RSS_ADD)))
            .clicked()
        {
            actions.push(RuleAction::Add);
        }
        if ui
            .add_enabled(
                selected_rule.is_some() && !busy,
                egui::Button::new(t(strings::RSS_EDIT)),
            )
            .clicked()
            && let Some(id) = selected_rule
        {
            actions.push(RuleAction::Edit(id));
        }
        if ui
            .add_enabled(
                selected_rule.is_some() && !busy,
                egui::Button::new(t(strings::RSS_REMOVE)),
            )
            .clicked()
            && let Some(id) = selected_rule
        {
            actions.push(RuleAction::Remove(id));
        }
    });
    if rules.is_empty() {
        ui.label(t(strings::RSS_NO_RULES));
        return;
    }
    egui::ScrollArea::vertical()
        .max_height(LIST_MAX_HEIGHT)
        .show(ui, |ui| {
            for rule in rules {
                ui.horizontal(|ui| {
                    let mut enabled = rule.enabled;
                    if ui.checkbox(&mut enabled, "").changed() {
                        actions.push(RuleAction::Toggle(rule.id));
                    }
                    let selected = selected_rule == Some(rule.id);
                    if ui.selectable_label(selected, rule.name.as_str()).clicked() {
                        actions.push(RuleAction::Select(rule.id));
                    }
                });
            }
        });
}

/// 渲染条目列表（虚拟化：只渲染可见行）。
fn show_items(
    ui: &mut egui::Ui,
    items: &[RssItemStatus],
    selected_item: Option<&(u64, String)>,
    busy: bool,
    actions: &mut Vec<ItemAction>,
) {
    ui.horizontal(|ui| {
        ui.strong(t(strings::RSS_ITEMS));
        if busy {
            ui.label(t(strings::RSS_BUSY));
        }
        if ui
            .add_enabled(!busy, egui::Button::new(t(strings::RSS_REFRESH_ALL)))
            .clicked()
        {
            actions.push(ItemAction::Select(u64::MAX, String::new()));
        }
        let can_download = selected_item.is_some();
        if ui
            .add_enabled(
                can_download && !busy,
                egui::Button::new(t(strings::RSS_DOWNLOAD)),
            )
            .clicked()
            && let Some((feed_id, guid)) = selected_item
        {
            actions.push(ItemAction::Download(*feed_id, guid.clone()));
        }
    });
    if items.is_empty() {
        ui.label(t(strings::RSS_NO_ITEMS));
        return;
    }
    // 与订阅/规则列表一致地限定最大高度：嵌套在横向布局中时，
    // 不限定高度会让 ScrollArea 拿到 0 可用高度，导致条目区完全不渲染。
    egui::ScrollArea::vertical()
        .max_height(LIST_MAX_HEIGHT)
        .auto_shrink([false, false])
        .show_rows(ui, ITEM_ROW_HEIGHT, items.len(), |ui, range| {
            for index in range {
                let Some(status) = items.get(index) else {
                    continue;
                };
                ui.horizontal(|ui| {
                    let selected = selected_item
                        == Some(&(status.item.feed_id, status.item.guid.clone()));
                    if ui
                        .selectable_label(selected, status.item.title.as_str())
                        .clicked()
                    {
                        actions.push(ItemAction::Select(
                            status.item.feed_id,
                            status.item.guid.clone(),
                        ));
                    }
                    ui.label(item_state_text(status.state));
                    if status.state == RssItemState::Failed
                        && let Some(error) = status.error.as_deref()
                    {
                        ui.label(egui::RichText::new(error).color(theme::current(ui).error));
                    }
                    if status.state != RssItemState::Downloaded
                        && ui
                            .add_enabled(
                                !busy,
                                egui::Button::new(t(strings::RSS_DOWNLOAD)),
                            )
                            .clicked()
                    {
                        actions.push(ItemAction::Download(
                            status.item.feed_id,
                            status.item.guid.clone(),
                        ));
                    }
                });
            }
        });
}

/// 渲染错误提示列表。
fn show_errors(ui: &mut egui::Ui, errors: &[String]) {
    if errors.is_empty() {
        return;
    }
    ui.separator();
    ui.strong(t(strings::RSS_ERRORS));
    for error in errors.iter().rev().take(5) {
        ui.label(egui::RichText::new(error.as_str()).color(theme::current(ui).error));
    }
}

/// 应用订阅列表动作。
fn apply_feed_actions(
    state: &mut RssPanelState,
    client: &SessionClient,
    actions: Vec<FeedAction>,
) {
    for action in actions {
        match action {
            FeedAction::Add => {
                state.feed_editor = Some(RssFeedEditor::new(state.next_feed_id()));
            }
            FeedAction::Edit(id) => {
                if let Some(feed) = state.feeds.iter().find(|feed| feed.id == id) {
                    state.feed_editor = Some(RssFeedEditor::from_feed(feed));
                }
            }
            FeedAction::Remove(id) => remove_feed(state, client, id),
            FeedAction::Select(id) => {
                state.selected_feed = Some(id);
                request_items(state, client, Some(id));
            }
            FeedAction::Toggle(id) => {
                if let Some(feed) = state.feeds.iter().find(|feed| feed.id == id).cloned() {
                    let mut toggled = feed;
                    toggled.enabled = !toggled.enabled;
                    apply_feed(state, client, toggled);
                }
            }
            FeedAction::Refresh(id) => request_refresh(state, client, Some(id)),
            FeedAction::RefreshAll => request_refresh(state, client, None),
        }
    }
}

/// 应用规则列表动作。
fn apply_rule_actions(
    state: &mut RssPanelState,
    client: &SessionClient,
    actions: Vec<RuleAction>,
) {
    for action in actions {
        match action {
            RuleAction::Add => {
                state.rule_editor = Some(RssRuleEditor::new(state.next_rule_id()));
            }
            RuleAction::Edit(id) => {
                if let Some(rule) = state.rules.iter().find(|rule| rule.id == id) {
                    state.rule_editor = Some(RssRuleEditor::from_rule(rule));
                }
            }
            RuleAction::Remove(id) => remove_rule(state, client, id),
            RuleAction::Select(id) => {
                state.selected_rule = Some(id);
            }
            RuleAction::Toggle(id) => {
                if let Some(rule) = state.rules.iter().find(|rule| rule.id == id).cloned() {
                    let mut toggled = rule;
                    toggled.enabled = !toggled.enabled;
                    apply_rule(state, client, toggled);
                }
            }
        }
    }
}

/// 应用条目列表动作。
fn apply_item_actions(
    state: &mut RssPanelState,
    client: &SessionClient,
    actions: Vec<ItemAction>,
) {
    for action in actions {
        match action {
            ItemAction::Select(feed_id, guid) => {
                if feed_id == u64::MAX {
                    // 哨兵值表示“刷新全部”：由刷新按钮复用该通道。
                    request_refresh(state, client, None);
                } else {
                    state.selected_item = Some((feed_id, guid));
                }
            }
            ItemAction::Download(feed_id, guid) => {
                state.selected_item = Some((feed_id, guid.clone()));
                request_download(state, client, feed_id, &guid);
            }
        }
    }
}

/// 渲染订阅编辑对话框。
fn show_feed_editor(ctx: &egui::Context, state: &mut RssPanelState, client: &SessionClient) {
    let Some(mut editor) = state.feed_editor.take() else {
        return;
    };
    let mut submit = false;
    let mut cancel = false;
    egui::Window::new(t(strings::RSS_FEED_DIALOG_TITLE))
        .id(egui::Id::unique("rust_torrent_rss_feed_dialog"))
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            ui.set_min_width(320.0);
            ui.horizontal(|ui| {
                ui.label(t(strings::RSS_FEED_NAME));
                ui.text_edit_singleline(&mut editor.name);
            });
            ui.horizontal(|ui| {
                ui.label(t(strings::RSS_FEED_URL));
                ui.text_edit_singleline(&mut editor.url);
            });
            ui.horizontal(|ui| {
                ui.checkbox(&mut editor.enabled, t(strings::RSS_FEED_ENABLED));
                ui.label(t(strings::RSS_FEED_INTERVAL));
                ui.text_edit_singleline(&mut editor.interval_minutes);
            });
            if let Some(error) = editor.error.as_deref() {
                ui.label(egui::RichText::new(error).color(theme::current(ui).error));
            }
            ui.horizontal(|ui| {
                if ui.button(t(strings::RSS_SAVE)).clicked() {
                    submit = true;
                }
                if ui.button(t(strings::DIALOG_CANCEL)).clicked() {
                    cancel = true;
                }
            });
        });
    if cancel {
        state.feed_editor = None;
        return;
    }
    if !submit {
        state.feed_editor = Some(editor);
        return;
    }
    match build_feed_config(&editor) {
        Ok(config) => {
            state.feed_editor = None;
            apply_feed(state, client, config);
        }
        Err(error) => {
            editor.error = Some(error);
            state.feed_editor = Some(editor);
        }
    }
}

/// 由编辑框构造订阅配置并完成校验。
fn build_feed_config(editor: &RssFeedEditor) -> Result<RssFeedConfig, String> {
    let url = editor.url.trim().to_owned();
    if url.is_empty() {
        return Err(t(strings::RSS_FEED_URL));
    }
    let name = editor.name.trim().to_owned();
    let minutes: u64 = editor
        .interval_minutes
        .trim()
        .parse()
        .map_err(|_| t(strings::RSS_FEED_INTERVAL))?;
    if !(MIN_REFRESH_MINUTES..=MAX_REFRESH_MINUTES).contains(&minutes) {
        return Err(t(strings::RSS_FEED_INTERVAL));
    }
    let mut config = RssFeedConfig::new(editor.id, url, name).map_err(|err| err.to_string())?;
    config.enabled = editor.enabled;
    config.refresh_interval = Duration::from_secs(minutes.saturating_mul(60));
    config.validate().map_err(|err| err.to_string())?;
    Ok(config)
}

/// 渲染规则编辑对话框。
fn show_rule_editor(ctx: &egui::Context, state: &mut RssPanelState, client: &SessionClient) {
    let Some(mut editor) = state.rule_editor.take() else {
        return;
    };
    let mut submit = false;
    let mut cancel = false;
    egui::Window::new(t(strings::RSS_RULE_DIALOG_TITLE))
        .id(egui::Id::unique("rust_torrent_rss_rule_dialog"))
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            ui.set_min_width(360.0);
            ui.horizontal(|ui| {
                ui.label(t(strings::RSS_RULE_NAME));
                ui.text_edit_singleline(&mut editor.name);
            });
            ui.checkbox(&mut editor.enabled, t(strings::RSS_RULE_ENABLED));
            ui.horizontal(|ui| {
                ui.label(t(strings::RSS_RULE_FEEDS));
                ui.text_edit_singleline(&mut editor.feeds);
            });
            ui.horizontal(|ui| {
                ui.label(t(strings::RSS_RULE_MUST_CONTAIN));
                ui.text_edit_singleline(&mut editor.must_contain);
            });
            ui.horizontal(|ui| {
                ui.label(t(strings::RSS_RULE_MUST_NOT_CONTAIN));
                ui.text_edit_singleline(&mut editor.must_not_contain);
            });
            ui.horizontal(|ui| {
                ui.label(t(strings::RSS_RULE_CATEGORY));
                ui.text_edit_singleline(&mut editor.category);
            });
            ui.horizontal(|ui| {
                ui.label(t(strings::RSS_RULE_SAVE_PATH));
                ui.text_edit_singleline(&mut editor.save_path);
            });
            ui.horizontal(|ui| {
                ui.label(t(strings::RSS_RULE_TAGS));
                ui.text_edit_singleline(&mut editor.tags);
            });
            ui.checkbox(&mut editor.start_paused, t(strings::RSS_RULE_START_PAUSED));
            if let Some(error) = editor.error.as_deref() {
                ui.label(egui::RichText::new(error).color(theme::current(ui).error));
            }
            ui.horizontal(|ui| {
                if ui.button(t(strings::RSS_SAVE)).clicked() {
                    submit = true;
                }
                if ui.button(t(strings::DIALOG_CANCEL)).clicked() {
                    cancel = true;
                }
            });
        });
    if cancel {
        state.rule_editor = None;
        return;
    }
    if !submit {
        state.rule_editor = Some(editor);
        return;
    }
    match build_rule(&editor) {
        Ok(rule) => {
            state.rule_editor = None;
            apply_rule(state, client, rule);
        }
        Err(error) => {
            editor.error = Some(error);
            state.rule_editor = Some(editor);
        }
    }
}

/// 由编辑框构造规则并完成校验。
fn build_rule(editor: &RssRuleEditor) -> Result<RssRule, String> {
    let name = editor.name.trim().to_owned();
    if name.is_empty() {
        return Err(t(strings::RSS_RULE_NAME));
    }
    let feed_ids = parse_feed_ids(&editor.feeds)?;
    let save_path = editor.save_path.trim();
    let category = editor.category.trim();
    Ok(RssRule {
        id: editor.id,
        name,
        enabled: editor.enabled,
        feed_ids,
        must_contain: split_keywords(&editor.must_contain),
        must_not_contain: split_keywords(&editor.must_not_contain),
        category: if category.is_empty() {
            None
        } else {
            Some(category.to_owned())
        },
        save_path: if save_path.is_empty() {
            None
        } else {
            Some(PathBuf::from(save_path))
        },
        add_tags: split_keywords(&editor.tags),
        start_paused: editor.start_paused,
    })
}

/// 下发订阅列表更新命令。
fn apply_feed(state: &mut RssPanelState, client: &SessionClient, config: RssFeedConfig) {
    let mut feeds: Vec<RssFeedConfig> = state
        .feeds
        .iter()
        .filter(|feed| feed.id != config.id)
        .cloned()
        .collect();
    feeds.push(config);
    match client.set_rss_feeds(feeds) {
        Ok(receiver) => {
            state.pending_feeds = Some(receiver);
            state.busy = true;
        }
        Err(err) => {
            state.busy = false;
            state.errors.push(err.to_string());
        }
    }
}

/// 删除订阅并下发更新命令。
fn remove_feed(state: &mut RssPanelState, client: &SessionClient, id: u64) {
    let feeds: Vec<RssFeedConfig> = state
        .feeds
        .iter()
        .filter(|feed| feed.id != id)
        .cloned()
        .collect();
    if state.selected_feed == Some(id) {
        state.selected_feed = None;
    }
    if state.selected_rule == Some(id) {
        state.selected_rule = None;
    }
    match client.set_rss_feeds(feeds) {
        Ok(receiver) => {
            state.pending_feeds = Some(receiver);
            state.busy = true;
        }
        Err(err) => {
            state.busy = false;
            state.errors.push(err.to_string());
        }
    }
}

/// 下发规则列表更新命令。
fn apply_rule(state: &mut RssPanelState, client: &SessionClient, rule: RssRule) {
    let mut rules: Vec<RssRule> = state
        .rules
        .iter()
        .filter(|existing| existing.id != rule.id)
        .cloned()
        .collect();
    rules.push(rule);
    match client.set_rss_rules(rules) {
        Ok(receiver) => {
            state.pending_rules = Some(receiver);
            state.busy = true;
        }
        Err(err) => {
            state.busy = false;
            state.errors.push(err.to_string());
        }
    }
}

/// 删除规则并下发更新命令。
fn remove_rule(state: &mut RssPanelState, client: &SessionClient, id: u64) {
    let rules: Vec<RssRule> = state
        .rules
        .iter()
        .filter(|rule| rule.id != id)
        .cloned()
        .collect();
    if state.selected_rule == Some(id) {
        state.selected_rule = None;
    }
    match client.set_rss_rules(rules) {
        Ok(receiver) => {
            state.pending_rules = Some(receiver);
            state.busy = true;
        }
        Err(err) => {
            state.busy = false;
            state.errors.push(err.to_string());
        }
    }
}

/// 下发手动刷新命令（`None` 表示刷新全部启用订阅）。
fn request_refresh(state: &mut RssPanelState, client: &SessionClient, feed_id: Option<u64>) {
    match client.refresh_rss(feed_id) {
        Ok(receiver) => {
            state.pending_refresh = Some(receiver);
            state.busy = true;
        }
        Err(err) => {
            state.busy = false;
            state.errors.push(err.to_string());
        }
    }
}

/// 下发手动下载命令。
fn request_download(
    state: &mut RssPanelState,
    client: &SessionClient,
    feed_id: u64,
    guid: &str,
) {
    match client.rss_download(feed_id, guid) {
        Ok(receiver) => {
            state.pending_download = Some(receiver);
            state.busy = true;
        }
        Err(err) => {
            state.busy = false;
            state.errors.push(err.to_string());
        }
    }
}

/// 下发订阅 / 规则 / 条目 / 错误的查询命令。
fn request_snapshot(state: &mut RssPanelState, client: &SessionClient) {
    if let Ok(receiver) = client.rss_feeds() {
        state.pending_feed_list = Some(receiver);
    }
    if let Ok(receiver) = client.rss_rules() {
        state.pending_rule_list = Some(receiver);
    }
    request_items(state, client, state.selected_feed);
    if let Ok(receiver) = client.rss_errors() {
        state.pending_errors = Some(receiver);
    }
    state.busy = true;
}

/// 下发条目查询命令。
fn request_items(state: &mut RssPanelState, client: &SessionClient, feed_id: Option<u64>) {
    if let Ok(receiver) = client.rss_items(feed_id) {
        state.pending_items = Some(receiver);
        state.busy = true;
    }
}

/// 轮询在途回执：就绪项消费，未就绪项保留继续轮询。
fn poll_pending(state: &mut RssPanelState, client: &SessionClient, notices: &mut Vec<UiNotice>) {
    if let Some(mut receiver) = state.pending_feeds.take() {
        match receiver.try_recv() {
            Err(TryRecvError::Empty) => state.pending_feeds = Some(receiver),
            Ok(Ok(())) => {
                state.loaded = false;
            }
            Ok(Err(err)) => {
                state.errors.push(err.to_string());
                notices.push(UiNotice {
                    text: err.to_string(),
                    is_error: true,
                });
            }
            Err(TryRecvError::Closed) => state.errors.push(t(strings::RSS_ERRORS)),
        }
    }
    if let Some(mut receiver) = state.pending_rules.take() {
        match receiver.try_recv() {
            Err(TryRecvError::Empty) => state.pending_rules = Some(receiver),
            Ok(Ok(())) => {
                state.loaded = false;
            }
            Ok(Err(err)) => {
                state.errors.push(err.to_string());
                notices.push(UiNotice {
                    text: err.to_string(),
                    is_error: true,
                });
            }
            Err(TryRecvError::Closed) => state.errors.push(t(strings::RSS_ERRORS)),
        }
    }
    if let Some(mut receiver) = state.pending_items.take() {
        match receiver.try_recv() {
            Err(TryRecvError::Empty) => state.pending_items = Some(receiver),
            Ok(items) => state.items = items,
            Err(TryRecvError::Closed) => state.errors.push(t(strings::RSS_ERRORS)),
        }
    }
    if let Some(mut receiver) = state.pending_errors.take() {
        match receiver.try_recv() {
            Err(TryRecvError::Empty) => state.pending_errors = Some(receiver),
            Ok(errors) => state.errors = errors,
            Err(TryRecvError::Closed) => {}
        }
    }
    if let Some(mut receiver) = state.pending_refresh.take() {
        match receiver.try_recv() {
            Err(TryRecvError::Empty) => state.pending_refresh = Some(receiver),
            Ok(Ok(count)) => {
                notices.push(UiNotice {
                    text: strings::rss_refresh_done(count),
                    is_error: false,
                });
                request_items(state, client, state.selected_feed);
            }
            Ok(Err(err)) => {
                state.errors.push(err.to_string());
                notices.push(UiNotice {
                    text: err.to_string(),
                    is_error: true,
                });
            }
            Err(TryRecvError::Closed) => state.errors.push(t(strings::RSS_ERRORS)),
        }
    }
    if let Some(mut receiver) = state.pending_download.take() {
        match receiver.try_recv() {
            Err(TryRecvError::Empty) => state.pending_download = Some(receiver),
            Ok(Ok(_id)) => {
                request_items(state, client, state.selected_feed);
            }
            Ok(Err(err)) => {
                state.errors.push(err.to_string());
                notices.push(UiNotice {
                    text: err.to_string(),
                    is_error: true,
                });
            }
            Err(TryRecvError::Closed) => state.errors.push(t(strings::RSS_ERRORS)),
        }
    }
    state.busy = state.has_pending();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{Session, SessionConfig};

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("build tokio runtime")
    }

    #[test]
    fn keyword_lists_are_split_and_trimmed() {
        assert_eq!(
            split_keywords(" a, b；c\nd ,, "),
            vec![
                "a".to_owned(),
                "b".to_owned(),
                "c".to_owned(),
                "d".to_owned()
            ]
        );
        assert!(split_keywords("   ").is_empty());
    }

    #[test]
    fn feed_ids_are_parsed_and_invalid_ids_rejected() {
        assert_eq!(parse_feed_ids("1, 2,3").unwrap(), vec![1, 2, 3]);
        assert!(parse_feed_ids("").unwrap().is_empty());
        assert!(parse_feed_ids("1, x").is_err());
    }

    #[test]
    fn feed_editor_validates_url_and_refresh_interval() {
        let mut editor = RssFeedEditor::new(1);
        assert!(
            build_feed_config(&editor).is_err(),
            "空订阅地址应被拒绝"
        );
        editor.url = "https://example.com/feed.xml".to_owned();
        editor.interval_minutes = "1".to_owned();
        assert!(
            build_feed_config(&editor).is_err(),
            "小于 5 分钟的刷新间隔应被拒绝"
        );
        editor.interval_minutes = "30".to_owned();
        let config = build_feed_config(&editor).expect("合法配置");
        assert_eq!(config.id, 1);
        assert!(config.enabled);
        assert_eq!(config.refresh_interval, Duration::from_secs(1800));
    }

    #[test]
    fn rule_editor_builds_rule_from_keyword_lists() {
        let mut editor = RssRuleEditor::new(7);
        assert!(build_rule(&editor).is_err(), "空规则名称应被拒绝");
        editor.name = " 影视 ".to_owned();
        editor.must_contain = "1080p, x265".to_owned();
        editor.feeds = "1,2".to_owned();
        editor.tags = "hd".to_owned();
        let rule = build_rule(&editor).expect("合法规则");
        assert_eq!(rule.name, "影视");
        assert_eq!(rule.feed_ids, vec![1, 2]);
        assert_eq!(
            rule.must_contain,
            vec!["1080p".to_owned(), "x265".to_owned()]
        );
        assert_eq!(rule.add_tags, vec!["hd".to_owned()]);
        assert!(rule.enabled);
        assert!(rule.save_path.is_none());
    }

    #[test]
    fn rss_panel_renders_without_panic() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let client = SessionClient::spawn(Session::new(SessionConfig::default()));
        let ctx = egui::Context::default();
        let mut state = RssPanelState::default();
        let mut notices: Vec<UiNotice> = Vec::new();
        let output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1120.0, 720.0),
                )),
                ..Default::default()
            },
            |ui| show_rss_panel(ui, &mut state, &client, &mut notices),
        );
        output.drop_without_applying_deltas();
    }
}

