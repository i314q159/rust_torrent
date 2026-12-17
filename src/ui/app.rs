//! 主应用：工具栏、错误横幅、过滤侧栏、虚拟化任务表格、状态栏与 toast 浮层。
//!
//! egui/eframe 0.38 适配说明：0.38 起 `eframe::App` 的每帧入口为
//! `ui(&mut self, ui: &mut egui::Ui, frame)`，面板为 `egui::Panel`/`CentralPanel`
//! 且需在根 `Ui` 内 show；因此 `TorrentApp::render` 接收 `&mut egui::Ui`，
//! 无头测试通过 `ctx.run_ui(input, |ui| app.render(ui))` 驱动。

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui;
use tokio::sync::{broadcast, oneshot, watch};

use crate::session::{
    SessionClient, SessionConfig, SessionError, SessionEvent, SessionSnapshot, TorrentDetails,
    TorrentId, TorrentState, TorrentStatus,
};

use super::create::{CreateDialogState, show_create_dialog};
use super::details::{DetailsAction, show_details_panel};
use super::dialogs::{
    AddDialogState, AddPrefill, DeleteConfirmOutcome, DeleteConfirmState, MetaDialogKind,
    MetaDialogState, SettingsDialogState, UiNotice, UrlDialogState, show_add_dialog,
    show_delete_confirm, show_meta_dialog, show_settings_dialog, show_url_dialog,
};
use super::icons::{self, Icon};
use super::format;
use super::logs::{LogPanelState, StatsDialogState, show_log_panel, show_stats_dialog};
use super::instance::{StartupInput, parse_startup_args};
use super::rss::{RssPanelState, show_rss_panel};
use super::menubar::{self, MenuAction, ViewToggles};
use super::sidebar;
use super::search::{SearchDialogState, show_search_dialog};
use super::state::{
    DetailTab, SelectionState, SortSpec, TorrentFilter, filtered_sorted,
};
#[cfg(test)]
use super::state::StatusFilter;
use super::statusbar::{StatusBarStats, show_status_bar};
use super::strings;
use super::table::{TableAction, show_task_table_with_empty_hint};
use super::theme;
use super::toolbar::{ToolbarAction, ToolbarSearch, ToolbarState, show_toolbar};
use super::tray::{self, TrayAction, TrayManager};
use super::window_geometry::{WindowGeometry, WindowStore};
use super::i18n::{t, t_static};

/// 普通 toast 存活时长（秒级自动消失由每帧清理完成）。
const TOAST_TTL: Duration = Duration::from_secs(6);
/// 错误类 toast 存活时长：错误信息通常更长且需要用户读完，延长到 12s。
const TOAST_ERROR_TTL: Duration = Duration::from_secs(12);
/// 同时可见的 toast 上限（显示最近若干条）。
const TOAST_MAX_VISIBLE: usize = 5;
/// 队列中保留的 toast 上限，避免事件风暴无限增长。
const TOAST_MAX_STORED: usize = 32;
/// toast 外框最大宽度（含内边距）；长文本在文本区内换行，不撑破浮层。
const TOAST_MAX_WIDTH: f32 = 420.0;
/// toast 外框内边距（四边相同）；文本区宽度 = [`TOAST_MAX_WIDTH`] - 2 × 该值。
const TOAST_FRAME_MARGIN: f32 = 8.0;
/// 兜底重绘间隔：即使没有快照/事件唤醒也定期刷新计时类展示。
const REPAINT_INTERVAL: Duration = Duration::from_millis(250);
/// 隐藏/最小化时的轮询唤醒下限：`App::logic` 每次都会请求该间隔后的重绘，
/// 保证托盘动作与单实例转发通道即使没有快照发布唤醒也能被及时轮询。
const HIDDEN_POLL_INTERVAL: Duration = Duration::from_millis(250);
/// 详情轮询（`SessionClient::details`）的最小间隔；配合 250ms 兜底重绘约 4Hz。
const DETAILS_POLL_INTERVAL: Duration = Duration::from_millis(200);
/// 发送文件优先级后等待匹配代际详情回包的超时时间（超时即清除 hold）。
const PRIORITIES_REFRESH_HOLD: Duration = Duration::from_secs(1);
/// 详情面板默认高度（双击分隔条恢复此值）。
const DETAILS_PANEL_HEIGHT: f32 = 230.0;
/// 详情面板可拖拽高度下限。
const DETAILS_MIN_HEIGHT: f32 = 120.0;
/// 详情面板可拖拽高度上限。
const DETAILS_MAX_HEIGHT: f32 = 520.0;
/// 详情面板上沿拖拽分隔条的命中高度（egui 点）。
const DETAILS_HANDLE_HEIGHT: f32 = 7.0;

/// 一条临时通知。
#[derive(Debug, Clone)]
pub struct Toast {
    pub text: String,
    pub is_error: bool,
    pub created: Instant,
    /// 鼠标是否正悬停在该 toast 上：悬停期间暂停过期，移开后按原 TTL 继续计时。
    pub hovered: bool,
}

/// 在途详情请求：记录任务 id、请求代际与 oneshot 接收端。
struct DetailsPending {
    id: TorrentId,
    epoch: u64,
    receiver: oneshot::Receiver<Option<TorrentDetails>>,
}

/// 主窗口顶层页签：传输列表 / RSS 订阅 / 日志。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MainTab {
    #[default]
    Transfer,
    Rss,
    Logs,
}

impl MainTab {
    pub const ALL: [MainTab; 3] = [MainTab::Transfer, MainTab::Rss, MainTab::Logs];

    pub fn label(self) -> &'static str {
        match self {
            MainTab::Transfer => t_static(strings::TAB_TRANSFER),
            MainTab::Rss => t_static(strings::TAB_RSS),
            MainTab::Logs => t_static(strings::TAB_LOGS),
        }
    }

    fn icon(self) -> Icon {
        match self {
            MainTab::Transfer => Icon::TabTransfer,
            MainTab::Rss => Icon::TabRss,
            MainTab::Logs => Icon::TabLogs,
        }
    }
}

/// 桌面端主应用状态。
pub struct TorrentApp {
    client: SessionClient,
    snapshot_rx: watch::Receiver<Arc<SessionSnapshot>>,
    events_rx: broadcast::Receiver<SessionEvent>,
    snapshot: Arc<SessionSnapshot>,
    settings: SessionConfig,
    /// 启动错误与数据目录加载错误的合并列表（横幅展示）。
    startup_errors: Vec<String>,
    selection: SelectionState,
    filter: TorrentFilter,
    sort: Option<SortSpec>,
    /// “视图”菜单控制各界面区域显隐（工具栏/状态栏/筛选侧栏/搜索筛选/任务详情）。
    view_toggles: ViewToggles,
    /// “关于”对话框是否打开。
    about_open: bool,
    toasts: VecDeque<Toast>,
    /// 已发出但尚未收到回执的会话命令（pause/resume）。
    pending_ops: Vec<oneshot::Receiver<Result<(), SessionError>>>,
    /// 已发出但尚未收到回执的替代限速切换命令（回执为切换后的开关状态）。
    pending_alt_limits: Vec<oneshot::Receiver<Result<bool, SessionError>>>,
    /// 类别 / 标签批量操作对话框（右键菜单触发）。
    meta_dialog: Option<MetaDialogState>,
    /// 上次同步到托盘菜单的替代限速勾选状态（避免每帧重复写入平台菜单）。
    tray_alt_limits_state: Option<bool>,
    /// 添加任务对话框状态。
    add_dialog: AddDialogState,
    /// “从 URL 下载”对话框状态。
    url_dialog: UrlDialogState,
    /// 主窗口当前页签（传输 / RSS / 日志）。
    active_tab: MainTab,
    /// RSS 面板状态（订阅 / 规则 / 条目）。
    rss_panel: RssPanelState,
    /// 日志面板状态。
    log_panel: LogPanelState,
    /// 搜索对话框状态。
    search_dialog: SearchDialogState,
    /// 种子制作对话框状态。
    create_dialog: CreateDialogState,
    /// 统计对话框状态。
    stats_dialog: StatsDialogState,
    /// 工具栏搜索框是否锁定（切换筛选条件时保留搜索文本）。
    search_locked: bool,
    /// 详情面板“速度”面板是否展开。
    details_speed_open: bool,
    /// 设置对话框状态。
    settings_dialog: SettingsDialogState,
    /// 删除确认模态框状态（`Some` 时每帧渲染）。
    delete_confirm: Option<DeleteConfirmState>,
    /// 已发出但尚未收到回执的删除命令。
    pending_remove: Vec<oneshot::Receiver<Result<(), SessionError>>>,
    /// 自上次汇总提示以来已成功完成的删除数量。
    remove_succeeded: usize,
    /// 详情面板当前页签。
    detail_tab: DetailTab,
    /// 详情面板当前高度（上沿分隔条拖拽调整，双击恢复默认）。
    details_height: f32,
    /// 当前焦点任务的详情快照。
    details: Option<TorrentDetails>,
    /// 已发出但尚未收到回执的详情请求（携带请求代际，用于丢弃过期回包）。
    details_pending: Option<DetailsPending>,
    /// 上一次发出详情请求的时间（节流至每 200 ms 最多一次）。
    details_last_request: Option<Instant>,
    /// 当前详情面板对应的任务 id（来自选择焦点且仍存在于快照）。
    details_id: Option<TorrentId>,
    /// 用户手动关闭详情面板后置 true；选择焦点变化（切换/清空选中）时自动复位。
    /// 与 `details_id` 分离，避免 `update_details` 每帧从 focus 重新推导时把关闭状态冲掉。
    details_hidden: bool,
    /// 详情请求代际：发送文件优先级时递增，旧代际的在途回包一律丢弃。
    details_epoch: u64,
    /// 最近一次发送文件优先级的时间；匹配代际的详情回包到达或 1 秒超时后清除。
    priorities_pending: Option<Instant>,
    /// 当前详情请求的 oneshot 已关闭并提示过，避免重复 toast。
    details_closed_reported: bool,
    dismissed_errors: bool,
    /// 系统托盘管理器（仅真实 GUI 创建成功时为 Some；无头测试为 None）。
    tray: Option<TrayManager>,
    /// 窗口几何持久化（仅真实 GUI 由 `attach_window_store` 挂载；无头测试为 None，绝不触盘）。
    window_store: Option<WindowStore>,
    /// 单实例转发参数接收端（主实例由 `ui::run` 传入）。
    instance_rx: Option<std::sync::mpsc::Receiver<Vec<String>>>,
    /// 是否正在退出（托盘“退出”置位，此后关闭请求不再被拦截）。
    quitting: bool,
    /// 窗口当前是否隐藏到托盘。
    hidden_to_tray: bool,
    /// 已请求恢复窗口、等待视口状态更新（避免最小化逻辑在恢复过程中再次隐藏）。
    restore_pending: bool,
    /// 待打开的启动输入队列（启动参数与单实例转发共用）。
    startup_queue: VecDeque<StartupInput>,
    /// 首帧启动可见性（start_minimized）是否已应用。
    initial_visibility_applied: bool,
    /// 本 pass 的维护逻辑是否已由 `App::logic` 执行，供同 pass 随后的 `App::ui` 跳过重复执行。
    maintenance_done_for_ui: bool,
    /// 测试专用：为 true 时跳过 `refresh_snapshot`，避免后台发布器的 250 ms 空快照
    /// 覆盖 `replace_snapshot_for_test` 注入的内容导致测试抖动。
    #[cfg(test)]
    freeze_snapshot: bool,
}

impl TorrentApp {
    /// 创建主应用。
    ///
    /// - `wake` 为 `Some`（真实 GUI 的 eframe 主线程回调）时：在给定 tokio 运行时上启动
    ///   后台唤醒任务，并创建系统托盘图标；托盘创建失败仅记入启动错误横幅，不崩溃。
    ///   无头测试传 `None`，绝不创建真实托盘。
    /// - `startup_inputs`：命令行启动参数解析结果；非空时立即以第一个输入预填打开添加对话框，
    ///   其余排队在对话框关闭后依次打开。
    /// - `instance_rx`：单实例转发参数接收端，由每帧轮询取走。
    pub fn new(
        client: SessionClient,
        settings: SessionConfig,
        startup_errors: Vec<String>,
        wake: Option<(egui::Context, tokio::runtime::Handle)>,
        startup_inputs: Vec<StartupInput>,
        instance_rx: Option<std::sync::mpsc::Receiver<Vec<String>>>,
    ) -> Self {
        let mut snapshot_rx = client.snapshot_receiver();
        let events_rx = client.subscribe_events();
        let initial = snapshot_rx.borrow_and_update().clone();
        let mut errors = startup_errors;
        errors.extend(client.load_errors());
        let mut tray = None;
        if let Some((egui_ctx, handle)) = wake {
            // 界面主题跟随系统（egui 0.38 默认即 System，这里显式声明意图；
            // eframe/winit 会把系统深浅色注入 RawInput.system_theme）。
            egui_ctx.set_theme(egui::ThemePreference::System);
            // 托盘必须在运行中的事件循环线程创建：eframe 在创建窗口后于主线程调用本构造函数。
            match tray::create_tray(&egui_ctx) {
                Ok(manager) => tray = Some(manager),
                Err(err) => {
                    errors.push(strings::tray_create_failed(&err));
                    // 补充恢复方式说明，避免用户在“关闭到托盘”开启时误以为程序消失。
                    errors.push(t(strings::TRAY_CREATE_FAILED_RECOVERY_HINT).to_owned());
                }
            }
            spawn_wake_tasks(
                client.snapshot_receiver(),
                client.subscribe_events(),
                egui_ctx,
                handle,
            );
        }
        let mut startup_queue: VecDeque<StartupInput> = startup_inputs.into();
        let mut add_dialog = AddDialogState::default();
        if let Some(first) = startup_queue.pop_front() {
            add_dialog.open_with_prefill(&settings, AddPrefill::from_startup_input(&first));
        }
        Self {
            client,
            snapshot_rx,
            events_rx,
            snapshot: initial,
            settings,
            startup_errors: errors,
            selection: SelectionState::new(),
            filter: TorrentFilter::default(),
            sort: None,
            view_toggles: ViewToggles::default(),
            about_open: false,
            toasts: VecDeque::new(),
            pending_ops: Vec::new(),
            pending_alt_limits: Vec::new(),
            meta_dialog: None,
            tray_alt_limits_state: None,
            add_dialog,
            url_dialog: UrlDialogState::default(),
            active_tab: MainTab::Transfer,
            rss_panel: RssPanelState::default(),
            log_panel: LogPanelState::default(),
            search_dialog: SearchDialogState::default(),
            create_dialog: CreateDialogState::default(),
            stats_dialog: StatsDialogState::default(),
            search_locked: false,
            details_speed_open: false,
            settings_dialog: SettingsDialogState::default(),
            delete_confirm: None,
            pending_remove: Vec::new(),
            remove_succeeded: 0,
            detail_tab: DetailTab::General,
            details_height: DETAILS_PANEL_HEIGHT,
            details: None,
            details_pending: None,
            details_last_request: None,
            details_id: None,
            details_hidden: false,
            details_epoch: 0,
            priorities_pending: None,
            details_closed_reported: false,
            dismissed_errors: false,
            tray,
            window_store: None,
            instance_rx,
            quitting: false,
            hidden_to_tray: false,
            restore_pending: false,
            startup_queue,
            initial_visibility_applied: false,
            maintenance_done_for_ui: false,
            #[cfg(test)]
            freeze_snapshot: false,
        }
    }

    /// 测试辅助：直接替换当前快照并冻结 watch 刷新（不影响 watch 订阅本身），
    /// 使注入的快照在测试期间不受后台 250 ms 发布 tick 影响。
    #[cfg(test)]
    pub(crate) fn replace_snapshot_for_test(&mut self, snapshot: SessionSnapshot) {
        self.snapshot = Arc::new(snapshot);
        self.freeze_snapshot = true;
    }

    /// 每帧渲染入口；由 `eframe::App::ui` 调用，也供无头测试直接驱动。
    pub fn render(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        // 应用 qBittorrent 风格配色与紧凑度量（幂等；每帧应用以跟随系统深浅主题切换）。
        theme::apply(&ctx);
        // 真实 GUI 中 eframe 在同一 pass 先调用 `App::logic`（已执行维护），这里跳过避免重复；
        // 无头测试直接调用 `render` 时维护逻辑仍每次执行。
        if self.maintenance_done_for_ui {
            self.maintenance_done_for_ui = false;
        } else {
            self.run_maintenance(&ctx);
        }
        self.drain_events(&ctx);
        // 快捷键在任何控件渲染前消费按键事件，避免焦点按钮同时响应 Space 等。
        self.handle_shortcuts(&ctx);
        self.poll_pending_ops();
        self.poll_pending_alt_limits();
        self.poll_pending_remove();
        self.refresh_snapshot();
        self.sync_tray_alt_limits();
        self.update_details();
        self.expire_toasts();
        ctx.request_repaint_after(REPAINT_INTERVAL);

        // 菜单栏位于最顶部，其后依次为工具栏与错误横幅。
        self.show_menu_bar(ui);
        if self.view_toggles.toolbar {
            self.show_toolbar(ui);
        }
        self.show_main_tabs(ui);
        self.show_error_banner(ui);
        // 先加状态栏再加详情面板：bottom 面板按添加顺序由外向内占据底部，
        // 因此状态栏贴底、详情面板位于其正上方。
        if self.view_toggles.status_bar {
            self.show_status_bar(ui);
        }
        // 详情面板与筛选侧栏只属于“传输”页签；RSS 页签仅显示占位内容。
        if self.active_tab == MainTab::Transfer {
            self.show_details(ui);
            if self.view_toggles.filters {
                self.show_filter_sidebar(ui);
            }
        }
        self.show_central(ui);
        self.show_dialogs(&ctx);
        // 添加对话框关闭后（取消或提交成功）继续打开队列中的下一个启动输入。
        self.open_next_startup_input();
        self.show_toasts(&ctx);
    }

    /// 运行一次维护逻辑（托盘动作、单实例转发、窗口可见性）；
    /// 同一 egui pass 内只应执行一次，由 `logic_tick` / `render` 的守卫保证。
    fn run_maintenance(&mut self, ctx: &egui::Context) {
        self.poll_tray(ctx);
        self.poll_instance(ctx);
        self.handle_window_state(ctx);
        self.handle_window_geometry(ctx);
    }

    /// 窗口几何持久化维护（仅真实 GUI 挂载了 store 时生效；无头测试为 None）。
    fn handle_window_geometry(&mut self, ctx: &egui::Context) {
        if let Some(store) = self.window_store.as_mut() {
            store.update(ctx);
        }
    }

    /// 真实 GUI 启动后由 `ui::run` 挂载窗口几何存储；无头测试不调用。
    pub(crate) fn attach_window_store(
        &mut self,
        data_dir: std::path::PathBuf,
        restored: Option<WindowGeometry>,
    ) {
        self.window_store = Some(WindowStore::new(data_dir, restored));
    }

    /// 立即落盘待保存的窗口几何（退出时调用）。
    fn flush_window_geometry(&mut self) {
        if let Some(store) = self.window_store.as_mut() {
            store.flush();
        }
    }

    /// 逻辑阶段入口：eframe 每个可见 pass 先调用 `App::logic` 再调用 `App::ui`，
    /// 窗口隐藏/最小化时只调用 `App::logic`。在此执行维护逻辑并设置去重标志，
    /// 同时请求 `HIDDEN_POLL_INTERVAL` 后的重绘作为隐藏时的轮询唤醒下限。
    fn logic_tick(&mut self, ctx: &egui::Context) {
        self.run_maintenance(ctx);
        self.maintenance_done_for_ui = true;
        ctx.request_repaint_after(HIDDEN_POLL_INTERVAL);
    }

    /// 轮询托盘动作：Show 恢复窗口；Quit 标记退出并请求关闭窗口。
    fn poll_tray(&mut self, ctx: &egui::Context) {
        let actions = self
            .tray
            .as_ref()
            .map(TrayManager::poll)
            .unwrap_or_default();
        for action in actions {
            self.handle_tray_action(ctx, action);
        }
    }

    /// 处理单个托盘动作。
    fn handle_tray_action(&mut self, ctx: &egui::Context, action: TrayAction) {
        match action {
            TrayAction::Show => self.show_window(ctx),
            TrayAction::Add => {
                // 先恢复并聚焦窗口，再打开添加对话框（与单实例转发行为一致）。
                self.show_window(ctx);
                self.add_dialog.open_new(&self.settings);
            }
            TrayAction::StartAll => {
                // 对当前快照中的全部任务发 resume（仅 Paused/Failed 实际下发），
                // 复用既有 track_command/pending_ops 机制，不改变引擎语义。
                let ids: Vec<TorrentId> =
                    self.snapshot.torrents.iter().map(|status| status.id).collect();
                self.resume_selected(&ids);
            }
            TrayAction::PauseAll => {
                let ids: Vec<TorrentId> =
                    self.snapshot.torrents.iter().map(|status| status.id).collect();
                self.pause_selected(&ids);
            }
            TrayAction::ToggleAltLimits => {
                // 切换替代限速：会话立即应用，快照刷新后状态栏与托盘勾选同步更新。
                self.toggle_alt_limits();
            }
            TrayAction::Quit => {
                self.flush_window_geometry();
                self.quitting = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                ctx.request_repaint();
            }
        }
    }

    /// 轮询单实例转发参数：即使参数为空也恢复并聚焦已有窗口；可解析输入排队并打开添加对话框。
    fn poll_instance(&mut self, ctx: &egui::Context) {
        let mut batches: Vec<Vec<String>> = Vec::new();
        let mut disconnected = false;
        if let Some(receiver) = self.instance_rx.as_ref() {
            loop {
                match receiver.try_recv() {
                    Ok(args) => batches.push(args),
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
        }
        if disconnected {
            self.instance_rx = None;
        }
        for args in batches {
            self.handle_forwarded_args(ctx, &args);
        }
    }

    fn handle_forwarded_args(&mut self, ctx: &egui::Context, args: &[String]) {
        self.show_window(ctx);
        let inputs = parse_startup_args(args);
        if !inputs.is_empty() {
            self.enqueue_startup_inputs(inputs);
        }
    }

    fn enqueue_startup_inputs(&mut self, inputs: impl IntoIterator<Item = StartupInput>) {
        self.startup_queue.extend(inputs);
        self.open_next_startup_input();
    }

    /// 添加对话框未打开且队列非空时，取出下一个启动输入预填并打开添加对话框。
    fn open_next_startup_input(&mut self) {
        if self.add_dialog.open {
            return;
        }
        let Some(input) = self.startup_queue.pop_front() else {
            return;
        };
        self.add_dialog
            .open_with_prefill(&self.settings, AddPrefill::from_startup_input(&input));
    }

    /// 隐藏主窗口到托盘（窗口隐藏后由 App::logic 继续轮询托盘与单实例转发）。
    fn hide_to_tray(&mut self, ctx: &egui::Context) {
        self.hidden_to_tray = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
    }

    /// 恢复并聚焦主窗口。
    fn show_window(&mut self, ctx: &egui::Context) {
        self.hidden_to_tray = false;
        self.restore_pending = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        ctx.request_repaint();
    }

    /// 根据当前视口状态处理关闭到托盘、最小化到托盘与首帧启动最小化。
    fn handle_window_state(&mut self, ctx: &egui::Context) {
        let (close_requested, minimized) = ctx.input(|input| {
            let viewport = input.viewport();
            (viewport.close_requested(), viewport.minimized == Some(true))
        });
        if should_hide_on_close(
            close_requested,
            self.quitting,
            self.settings.close_to_tray,
            self.tray.is_some(),
        ) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.hide_to_tray(ctx);
        } else if close_requested {
            // 未被“关闭到托盘”拦截：窗口将真正关闭（托盘退出或直接点 X），
            // 立即落盘最后一次窗口几何，避免防抖窗口内的最后一次变化丢失。
            self.flush_window_geometry();
        }
        if !minimized {
            self.restore_pending = false;
        }
        if should_hide_on_minimize(
            minimized,
            self.settings.minimize_to_tray,
            self.hidden_to_tray,
            self.restore_pending,
        ) {
            self.hide_to_tray(ctx);
        }
        if !self.initial_visibility_applied {
            self.initial_visibility_applied = true;
            if should_hide_on_start(self.settings.start_minimized, self.add_dialog.open) {
                self.hide_to_tray(ctx);
            }
        }
    }

    fn drain_events(&mut self, ctx: &egui::Context) {
        loop {
            match self.events_rx.try_recv() {
                Ok(event) => {
                    self.handle_event(event);
                    ctx.request_repaint();
                }
                Err(broadcast::error::TryRecvError::Lagged(_)) => {
                    // 事件过多被丢弃：忽略滞后，仅请求重绘以刷新快照。
                    ctx.request_repaint();
                }
                Err(broadcast::error::TryRecvError::Empty)
                | Err(broadcast::error::TryRecvError::Closed) => break,
            }
        }
    }

    fn handle_event(&mut self, event: SessionEvent) {
        match event {
            SessionEvent::Completed { name, .. } => {
                self.push_toast(strings::toast_completed(&name), false);
            }
            SessionEvent::Error {
                name, message, ..
            } => {
                self.push_toast(strings::toast_error(&name, &message), true);
            }
            SessionEvent::MetadataLoaded { name, .. } => {
                self.push_toast(strings::toast_metadata_loaded(&name), false);
            }
            SessionEvent::TorrentAdded { name, .. } => {
                self.push_toast(strings::toast_torrent_added(&name), false);
            }
            SessionEvent::Removed { .. } => {}
        }
    }

    fn poll_pending_ops(&mut self) {
        let pending = std::mem::take(&mut self.pending_ops);
        let mut remaining = Vec::with_capacity(pending.len());
        for mut receiver in pending {
            match receiver.try_recv() {
                Ok(Ok(())) => {}
                Ok(Err(err)) => {
                    self.push_toast(strings::command_failed(&err.to_string()), true);
                }
                Err(oneshot::error::TryRecvError::Empty) => remaining.push(receiver),
                Err(oneshot::error::TryRecvError::Closed) => {
                    self.push_toast(
                        strings::command_failed(&SessionError::ChannelClosed.to_string()),
                        true,
                    );
                }
            }
        }
        self.pending_ops = remaining;
    }

    /// 轮询删除命令回执：失败逐个 toast；全部在途回执结束后汇总成功提示。
    fn poll_pending_remove(&mut self) {
        let pending = std::mem::take(&mut self.pending_remove);
        let mut remaining = Vec::with_capacity(pending.len());
        for mut receiver in pending {
            match receiver.try_recv() {
                Ok(Ok(())) => self.remove_succeeded += 1,
                Ok(Err(err)) => {
                    self.push_toast(strings::command_failed(&err.to_string()), true);
                }
                Err(oneshot::error::TryRecvError::Empty) => remaining.push(receiver),
                Err(oneshot::error::TryRecvError::Closed) => {
                    self.push_toast(
                        strings::command_failed(&SessionError::ChannelClosed.to_string()),
                        true,
                    );
                }
            }
        }
        self.pending_remove = remaining;
        if self.pending_remove.is_empty() && self.remove_succeeded > 0 {
            let count = std::mem::take(&mut self.remove_succeeded);
            self.push_toast(strings::toast_removed(count), false);
        }
    }

    /// 轮询替代限速切换回执：失败时提示错误（成功状态由快照刷新体现）。
    fn poll_pending_alt_limits(&mut self) {
        let pending = std::mem::take(&mut self.pending_alt_limits);
        let mut remaining = Vec::with_capacity(pending.len());
        for mut receiver in pending {
            match receiver.try_recv() {
                Ok(Ok(_)) => {}
                Ok(Err(err)) => {
                    self.push_toast(strings::command_failed(&err.to_string()), true);
                }
                Err(oneshot::error::TryRecvError::Empty) => remaining.push(receiver),
                Err(oneshot::error::TryRecvError::Closed) => {
                    self.push_toast(
                        strings::command_failed(&SessionError::ChannelClosed.to_string()),
                        true,
                    );
                }
            }
        }
        self.pending_alt_limits = remaining;
    }

    /// 切换替代限速：命令下发后由会话立即应用（回执为切换后的开关状态）。
    fn toggle_alt_limits(&mut self) {
        match self.client.toggle_alt_limits() {
            Ok(receiver) => self.pending_alt_limits.push(receiver),
            Err(err) => self.push_toast(strings::command_failed(&err.to_string()), true),
        }
    }

    /// 把快照中的替代限速生效状态同步到托盘菜单勾选项（仅在状态变化时写入）。
    fn sync_tray_alt_limits(&mut self) {
        let active = self.snapshot.alt_limits_active;
        if self.tray_alt_limits_state == Some(active) {
            return;
        }
        self.tray_alt_limits_state = Some(active);
        if let Some(tray) = self.tray.as_ref() {
            tray.set_alt_limits_checked(active);
        }
    }

    /// 对确认删除的每个任务发送删除命令；发送失败立即 toast，成功回执入队等待汇总。
    fn confirm_delete(&mut self, ids: Vec<TorrentId>, delete_files: bool) {
        for id in ids {
            match self.client.remove(id, delete_files) {
                Ok(receiver) => self.pending_remove.push(receiver),
                Err(err) => self.push_toast(strings::command_failed(&err.to_string()), true),
            }
        }
    }

    fn refresh_snapshot(&mut self) {
        #[cfg(test)]
        if self.freeze_snapshot {
            return;
        }
        if self.snapshot_rx.has_changed().unwrap_or(false) {
            let updated = {
                let guard = self.snapshot_rx.borrow_and_update();
                Arc::clone(&guard)
            };
            self.apply_snapshot(updated);
        }
    }

    /// 应用新快照并把选择集裁剪到当前过滤条件下仍然可见的任务（同时修正锚点/焦点），
    /// 防止任务因状态变化离开过滤视图（如 Downloading -> Completed）后仍被工具栏/右键动作操作。
    fn apply_snapshot(&mut self, updated: Arc<SessionSnapshot>) {
        self.snapshot = updated;
        self.prune_selection_to_visible();
    }

    /// 将选择集裁剪到当前快照中同时存在且匹配当前过滤条件的任务 id。
    fn prune_selection_to_visible(&mut self) {
        let filter = self.filter.clone();
        let visible: Vec<TorrentId> = self
            .snapshot
            .torrents
            .iter()
            .filter(|status| filter.matches(status))
            .map(|status| status.id)
            .collect();
        self.selection.prune(&visible);
    }

    /// 同步详情面板对应的焦点任务，轮询回包并在节流间隔后发起点查。
    fn update_details(&mut self) {
        let desired = self
            .selection
            .focus()
            .filter(|id| self.snapshot.torrents.iter().any(|status| status.id == *id));
        if desired != self.details_id {
            self.details_id = desired;
            // 选择焦点变化（切换任务或清空选择）时自动重新展开详情面板。
            self.details_hidden = false;
            self.details = None;
            self.details_pending = None;
            self.details_last_request = None;
            self.priorities_pending = None;
            self.details_closed_reported = false;
        }

        self.poll_details_pending();

        let Some(id) = self.details_id else {
            return;
        };
        // 优先级回包 hold 只作为超时标记：过期即清除，不阻挡新代际点查。
        if self
            .priorities_pending
            .is_some_and(|sent_at| sent_at.elapsed() >= PRIORITIES_REFRESH_HOLD)
        {
            self.priorities_pending = None;
        }
        if self.details_pending.is_some() {
            return;
        }
        if self
            .details_last_request
            .is_some_and(|last| last.elapsed() < DETAILS_POLL_INTERVAL)
        {
            return;
        }
        self.details_last_request = Some(Instant::now());
        let epoch = self.details_epoch;
        match self.client.details(id) {
            Ok(receiver) => {
                self.details_pending = Some(DetailsPending {
                    id,
                    epoch,
                    receiver,
                });
                self.details_closed_reported = false;
            }
            // 队列满/通道关闭属于瞬时失败：不刷 toast，由 200ms 节流后重试。
            Err(SessionError::Busy) | Err(SessionError::ChannelClosed) => {}
            Err(err) => {
                self.push_toast(strings::command_failed(&err.to_string()), true);
            }
        }
    }

    /// 用户点击详情面板“关闭”：仅隐藏面板，保留选择集与 `details_id`，
    /// 待选择焦点变化时由 `update_details` 自动复位展开。
    fn close_details_panel(&mut self) {
        self.details_hidden = true;
    }

    fn poll_details_pending(&mut self) {
        let Some(DetailsPending {
            id: pending_id,
            epoch,
            mut receiver,
        }) = self.details_pending.take()
        else {
            return;
        };
        match receiver.try_recv() {
            Ok(Some(details)) => {
                if epoch == self.details_epoch {
                    self.priorities_pending = None;
                    if pending_id == details.id && self.details_id == Some(details.id) {
                        self.details = Some(details);
                    }
                }
            }
            Ok(None) => {
                if epoch == self.details_epoch {
                    self.priorities_pending = None;
                    if self.details_id == Some(pending_id) {
                        self.details = None;
                    }
                }
            }
            Err(oneshot::error::TryRecvError::Empty) => {
                self.details_pending = Some(DetailsPending {
                    id: pending_id,
                    epoch,
                    receiver,
                });
            }
            Err(oneshot::error::TryRecvError::Closed) => {
                if epoch == self.details_epoch
                    && self.details_id == Some(pending_id)
                    && !self.details_closed_reported
                {
                    self.details_closed_reported = true;
                    self.push_toast(
                        strings::command_failed(&SessionError::ChannelClosed.to_string()),
                        true,
                    );
                }
            }
        }
    }

    fn expire_toasts(&mut self) {
        let now = Instant::now();
        // 悬停中的 toast 暂停过期；其余按类型 TTL 清理（错误类 TTL 更长）。
        self.toasts.retain(|toast| {
            toast.hovered
                || now.saturating_duration_since(toast.created) <= toast_ttl(toast.is_error)
        });
    }

    fn push_toast(&mut self, text: String, is_error: bool) {
        while self.toasts.len() >= TOAST_MAX_STORED {
            self.toasts.pop_front();
        }
        self.toasts.push_back(Toast {
            text,
            is_error,
            created: Instant::now(),
            hovered: false,
        });
    }

    fn track_command(
        &mut self,
        result: Result<oneshot::Receiver<Result<(), SessionError>>, SessionError>,
    ) {
        match result {
            Ok(receiver) => self.pending_ops.push(receiver),
            Err(err) => self.push_toast(strings::command_failed(&err.to_string()), true),
        }
    }

    /// 工具栏“开始”：仅对可恢复任务（Paused 或 Failed）发送 resume，其余状态忽略。
    fn resume_selected(&mut self, ids: &[TorrentId]) {
        for &id in ids {
            let resumable = self.snapshot.torrents.iter().any(|status| {
                status.id == id
                    && matches!(status.state, TorrentState::Paused | TorrentState::Failed)
            });
            if resumable {
                let result = self.client.resume(id);
                self.track_command(result);
            }
        }
    }

    fn pause_selected(&mut self, ids: &[TorrentId]) {
        for &id in ids {
            let result = self.client.pause(id);
            self.track_command(result);
        }
    }

    /// 工具栏/右键“重新校验”：仅对快照中存在且不处于 Checking 的任务下发 recheck。
    fn recheck_selected(&mut self, ids: &[TorrentId]) {
        for &id in ids {
            let recheckable = self.snapshot.torrents.iter().any(|status| {
                status.id == id && status.state != TorrentState::Checking
            });
            if recheckable {
                let result = self.client.recheck(id);
                self.track_command(result);
            }
        }
    }

    /// 全局快捷键：仅在没有任何对话框打开、且焦点不在文本输入控件时生效。
    /// Esc 仅在该门控通过时清空选择；对话框打开时提前返回，Esc 归 dialogs.rs 处理。
    /// 按键事件在控件渲染前消费，避免与焦点按钮重复触发。
    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        if !shortcuts_allowed(self.any_dialog_open(), ctx.egui_wants_keyboard_input()) {
            return;
        }
        // Ctrl+A：全选当前过滤视图下的可见任务。
        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::A)) {
            let visible: Vec<TorrentId> = filtered_sorted(&self.snapshot, &self.filter, self.sort)
                .into_iter()
                .map(|status| status.id)
                .collect();
            self.selection.select_all(&visible);
        }
        // Delete：打开删除确认（复用既有删除确认流程）。
        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Delete)) {
            let selected: Vec<TorrentId> = self.selection.iter().copied().collect();
            if !selected.is_empty() {
                self.record_pending_remove(selected);
            }
        }
        // Space：切换选中任务的暂停/开始。
        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Space)) {
            let selected: Vec<TorrentId> = self.selection.iter().copied().collect();
            if !selected.is_empty() {
                self.toggle_selected(&selected);
            }
        }
        // Ctrl+N：打开添加任务对话框。
        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::N)) {
            self.add_dialog.open_new(&self.settings);
        }
        // Ctrl+,：打开设置对话框。
        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::Comma)) {
            self.settings_dialog.reopen(&self.settings, &self.snapshot.auto_rules);
        }
        // Esc：无对话框且无文本焦点时清空选择（对话框打开时本函数已提前返回，
        // Esc 归 dialogs.rs 处理，这里绝不拦截）。
        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
            && !self.selection.is_empty()
        {
            self.selection.clear();
        }
    }

    /// 是否有任意模态/非模态对话框处于打开状态。
    fn any_dialog_open(&self) -> bool {
        self.add_dialog.open
            || self.url_dialog.open
            || self.settings_dialog.open
            || self.delete_confirm.is_some()
            || self.about_open
            || self.search_dialog.open
            || self.create_dialog.open
            || self.stats_dialog.open
    }

    /// Space 切换：选中任务中存在运行态（排队/下载中）则全部暂停，否则全部开始
    /// （开始仅对 Paused/Failed 实际下发，与工具栏“开始”语义一致）。
    fn toggle_selected(&mut self, ids: &[TorrentId]) {
        let any_active = ids.iter().any(|id| {
            self.snapshot.torrents.iter().any(|status| {
                status.id == *id
                    && matches!(
                        status.state,
                        TorrentState::Queued | TorrentState::Downloading | TorrentState::Checking
                    )
            })
        });
        if any_active {
            self.pause_selected(ids);
        } else {
            self.resume_selected(ids);
        }
    }

    /// 记录待删除任务并打开删除确认：按快照存在过滤、合并去重（保留已有勾选状态）；
    /// 没有有效 id 时不打开确认框。
    fn record_pending_remove(&mut self, ids: Vec<TorrentId>) {
        let mut state = self.delete_confirm.take().unwrap_or(DeleteConfirmState {
            ids: Vec::new(),
            delete_files: false,
        });
        for id in ids {
            let exists = self.snapshot.torrents.iter().any(|status| status.id == id);
            if exists && !state.ids.contains(&id) {
                state.ids.push(id);
            }
        }
        if !state.ids.is_empty() {
            self.delete_confirm = Some(state);
        }
    }

    /// 切换过滤条件，并把选择集裁剪到新过滤条件下仍可见的任务，
    /// 防止被过滤隐藏的任务继续通过工具栏/右键动作被操作。
    #[cfg(test)]
    fn set_filter(&mut self, filter: StatusFilter) {
        if self.filter.status == filter {
            return;
        }
        self.filter.status = filter;
        self.prune_selection_to_visible();
    }

    /// 将表格动作转换为会话命令或待确认删除记录。
    fn handle_table_action(&mut self, action: TableAction) {
        match action {
            TableAction::Pause(id) => {
                let result = self.client.pause(id);
                self.track_command(result);
            }
            TableAction::Resume(id) => {
                let result = self.client.resume(id);
                self.track_command(result);
            }
            TableAction::Recheck(id) => self.recheck_selected(&[id]),
            TableAction::Remove(ids) => self.record_pending_remove(ids),
            TableAction::SetCategory(ids) => {
                self.open_meta_dialog(MetaDialogKind::SetCategory, ids);
            }
            TableAction::AddTags(ids) => {
                self.open_meta_dialog(MetaDialogKind::AddTags, ids);
            }
            TableAction::RemoveTags(ids) => {
                self.open_meta_dialog(MetaDialogKind::RemoveTags, ids);
            }
        }
    }

    /// 打开类别 / 标签批量操作对话框（作用于右键时的整个选择集）。
    fn open_meta_dialog(&mut self, kind: MetaDialogKind, ids: Vec<TorrentId>) {
        if ids.is_empty() {
            return;
        }
        self.meta_dialog = Some(MetaDialogState::open(kind, ids));
    }

    /// 渲染顶部菜单栏并派发本帧菜单动作。
    fn show_menu_bar(&mut self, ui: &mut egui::Ui) {
        let has_selection = !self.selection.is_empty();
        let ctx = ui.ctx().clone();
        if let Some(action) =
            menubar::show_menu_bar(ui, &mut self.view_toggles, has_selection)
        {
            self.handle_menu_action(&ctx, action);
        }
    }

    /// 将菜单动作转换为会话命令、对话框开关或视图显隐切换。
    fn handle_menu_action(&mut self, ctx: &egui::Context, action: MenuAction) {
        match action {
            MenuAction::AddFile => {
                self.add_dialog.open_new(&self.settings);
            }
            MenuAction::AddLink => {
                self.url_dialog.open_new();
            }
            MenuAction::Exit => {
                self.flush_window_geometry();
                self.quitting = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                ctx.request_repaint();
            }
            MenuAction::Resume => {
                let selected: Vec<TorrentId> = self.selection.iter().copied().collect();
                self.resume_selected(&selected);
            }
            MenuAction::Pause => {
                let selected: Vec<TorrentId> = self.selection.iter().copied().collect();
                self.pause_selected(&selected);
            }
            MenuAction::Recheck => {
                let selected: Vec<TorrentId> = self.selection.iter().copied().collect();
                self.recheck_selected(&selected);
            }
            MenuAction::Delete => {
                let selected: Vec<TorrentId> = self.selection.iter().copied().collect();
                self.record_pending_remove(selected);
            }
            MenuAction::SelectAll => {
                let visible: Vec<TorrentId> =
                    filtered_sorted(&self.snapshot, &self.filter, self.sort)
                        .into_iter()
                        .map(|status| status.id)
                        .collect();
                self.selection.select_all(&visible);
            }
            MenuAction::SelectNone => self.selection.clear(),
            MenuAction::ToggleToolbar => self.view_toggles.toolbar = !self.view_toggles.toolbar,
            MenuAction::ToggleStatusBar => {
                self.view_toggles.status_bar = !self.view_toggles.status_bar;
            }
            MenuAction::ToggleFilters => self.view_toggles.filters = !self.view_toggles.filters,
            MenuAction::ToggleSearch => {
                self.view_toggles.search_filter = !self.view_toggles.search_filter;
            }
            MenuAction::ToggleDetails => self.view_toggles.details = !self.view_toggles.details,
            MenuAction::Options => {
                // 保留在途保存回执：保存后立即重开设置窗口也不会丢失生效配置更新。
                self.settings_dialog.reopen(&self.settings, &self.snapshot.auto_rules);
            }
            MenuAction::Search => {
                self.search_dialog.open_new();
            }
            MenuAction::CreateTorrent => {
                self.create_dialog.open_new();
            }
            MenuAction::Stats => {
                self.stats_dialog.open_new();
            }
            MenuAction::About => self.about_open = true,
        }
    }

    fn show_toolbar(&mut self, ui: &mut egui::Ui) {
        let selected: Vec<TorrentId> = self.selection.iter().copied().collect();
        let has_selection = !selected.is_empty();
        // P2-03：启用态按选中任务的实际状态推导，避免“全已完成时开始无反应、
        // 暂停向引擎发无意义命令”。
        let actions = selection_actions(&selected, &self.snapshot);
        let state = ToolbarState {
            has_selection,
            selection_count: selected.len(),
            can_resume: actions.can_resume,
            can_pause: actions.can_pause,
            alt_limits_active: self.snapshot.alt_limits_active,
        };
        let mut search = ToolbarSearch {
            visible: self.view_toggles.search_filter,
            query: &mut self.filter.query,
            field: &mut self.filter.field,
            locked: &mut self.search_locked,
        };
        let output = show_toolbar(ui, state, &mut search);
        if output.search_changed {
            self.prune_selection_to_visible();
        }
        for action in output.actions {
            match action {
                ToolbarAction::AddLink => self.url_dialog.open_new(),
                ToolbarAction::AddFile => self.add_dialog.open_new(&self.settings),
                ToolbarAction::Delete => self.record_pending_remove(selected.clone()),
                ToolbarAction::Resume => self.resume_selected(&selected),
                ToolbarAction::Pause => self.pause_selected(&selected),
                ToolbarAction::ToggleAltLimits => self.toggle_alt_limits(),
                ToolbarAction::Settings => {
                    // 保留在途保存回执：保存后立即重开设置窗口也不会丢失生效配置更新。
                    self.settings_dialog.reopen(&self.settings, &self.snapshot.auto_rules);
                }
            }
        }
    }

    /// 渲染工具栏下方的主窗口页签栏：“传输 (N)”与“RSS (0)”。
    fn show_main_tabs(&mut self, ui: &mut egui::Ui) {
        let palette = theme::current(ui);
        let counts = [
            (MainTab::Transfer, self.snapshot.torrents.len()),
            (MainTab::Rss, self.rss_panel.items.len()),
            (MainTab::Logs, self.log_panel.entries.len()),
        ];
        let frame = egui::Frame::new()
            .fill(palette.tab_bar_bg)
            .inner_margin(egui::Margin::symmetric(6, 3));
        let panel = egui::Panel::top("main_tabs")
            .frame(frame)
            .show_separator_line(false)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(2.0, 0.0);
                    for (tab, count) in counts {
                        let label = strings::tab_count_label(tab.label(), count);
                        let selected = self.active_tab == tab;
                        let font_id = egui::TextStyle::Button.resolve(ui.style());
                        let galley = ui.painter().layout_no_wrap(
                            label,
                            font_id,
                            egui::Color32::PLACEHOLDER,
                        );
                        let width = 8.0 + 14.0 + 4.0 + galley.size().x + 10.0;
                        let height = 24.0;
                        let (rect, response) = ui.allocate_exact_size(
                            egui::vec2(width, height),
                            egui::Sense::click(),
                        );
                        let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
                        let fill = if selected {
                            palette.tab_selected_bg
                        } else if response.hovered() {
                            palette.hover_bg
                        } else {
                            palette.tab_inactive_bg
                        };
                        ui.painter().rect_filled(
                            rect,
                            egui::CornerRadius {
                                nw: 3,
                                ne: 3,
                                sw: 0,
                                se: 0,
                            },
                            fill,
                        );
                        ui.painter().rect_stroke(
                            rect,
                            egui::CornerRadius {
                                nw: 3,
                                ne: 3,
                                sw: 0,
                                se: 0,
                            },
                            egui::Stroke::new(1.0, palette.border),
                            egui::StrokeKind::Inside,
                        );
                        let icon_rect = egui::Rect::from_min_size(
                            egui::pos2(rect.left() + 8.0, rect.center().y - 7.0),
                            egui::vec2(14.0, 14.0),
                        );
                        icons::paint_colored_icon(ui.painter(), icon_rect, tab.icon(), true);
                        ui.painter().galley(
                            egui::pos2(
                                icon_rect.right() + 4.0,
                                rect.center().y - galley.size().y / 2.0,
                            ),
                            galley,
                            palette.text,
                        );
                        if response.clicked() {
                            self.active_tab = tab;
                        }
                    }
                });
            });
        let rect = panel.response.rect;
        ui.painter().hline(
            rect.x_range(),
            rect.bottom() - 0.5,
            egui::Stroke::new(1.0, palette.border),
        );
    }

    fn show_error_banner(&mut self, ui: &mut egui::Ui) {
        if self.dismissed_errors || self.startup_errors.is_empty() {
            return;
        }
        let (banner_bg, banner_text) = banner_colors(ui.visuals());
        egui::Panel::top("error_banner")
            .frame(
                egui::Frame::new()
                    .fill(banner_bg)
                    .inner_margin(8),
            )
            .show(ui, |ui| {
                ui.visuals_mut().override_text_color = Some(banner_text);
                ui.horizontal(|ui| {
                    ui.strong(t(strings::ERROR_BANNER_TITLE));
                    if ui.button(t(strings::DISMISS)).clicked() {
                        self.dismissed_errors = true;
                    }
                });
                for error in &self.startup_errors {
                    ui.label(error.as_str());
                }
            });
    }

    fn show_status_bar(&mut self, ui: &mut egui::Ui) {
        let download_total = self
            .snapshot
            .torrents
            .iter()
            .fold(0u64, |total, status| total.saturating_add(status.download_rate));
        let upload_total = self
            .snapshot
            .torrents
            .iter()
            .fold(0u64, |total, status| total.saturating_add(status.upload_rate));
        let peer_total: usize = self
            .snapshot
            .torrents
            .iter()
            .map(|status| status.connected_peers)
            .sum();
        let seed_total: usize = self
            .snapshot
            .torrents
            .iter()
            .map(|status| status.connected_seeds)
            .sum();
        let total_downloaded = self
            .snapshot
            .torrents
            .iter()
            .fold(0u64, |total, status| total.saturating_add(status.downloaded));
        let total_uploaded = self
            .snapshot
            .torrents
            .iter()
            .fold(0u64, |total, status| total.saturating_add(status.uploaded));
        let stats = StatusBarStats {
            download_rate: download_total,
            upload_rate: upload_total,
            total_downloaded,
            total_uploaded,
            connected_peers: peer_total,
            connected_seeds: seed_total,
            torrent_count: self.snapshot.torrents.len(),
            dht_nodes: self.snapshot.dht_nodes,
            dht_status: self.snapshot.dht_status.clone(),
            alt_limits_active: self.snapshot.alt_limits_active,
        };
        show_status_bar(ui, &stats);
    }

    fn show_details(&mut self, ui: &mut egui::Ui) {
        // 用户手动关闭或“视图”菜单隐藏后整面板不渲染（选择集保留）；焦点变化时由 update_details 复位。
        if self.details_hidden || !self.view_toggles.details {
            return;
        }
        let Some(id) = self.details_id else {
            return;
        };
        // 先在独立作用域内借用各字段完成渲染；闭包只捕获分离后的局部借用，
        // 返回的动作在本帧渲染结束后再处理，避免与 self 的可变借用冲突。
        let mut details_height = self.details_height;
        let action = {
            let status = self
                .snapshot
                .torrents
                .iter()
                .find(|status| status.id == id);
            let details = self.details.as_ref();
            let tab = &mut self.detail_tab;
            let speed_open = &mut self.details_speed_open;
            let mut action = None;
            egui::Panel::bottom("details_panel")
                .resizable(false)
                .exact_size(details_height)
                .show(ui, |ui| {
                    // 上沿拖拽分隔条：拖动调整高度（向上拖增大），双击恢复默认高度。
                    let (handle_rect, handle_response) = ui.allocate_exact_size(
                        egui::vec2(ui.available_width(), DETAILS_HANDLE_HEIGHT),
                        egui::Sense::drag(),
                    );
                    let visuals = ui.visuals();
                    let line_color = if handle_response.dragged() || handle_response.hovered() {
                        visuals.selection.bg_fill
                    } else {
                        visuals.noninteractive().bg_stroke.color
                    };
                    ui.painter().hline(
                        handle_rect.x_range(),
                        handle_rect.center().y,
                        egui::Stroke::new(1.0, line_color),
                    );
                    if handle_response.dragged() {
                        details_height =
                            resize_details_height(details_height, handle_response.drag_delta().y);
                    }
                    if handle_response.double_clicked() {
                        details_height = DETAILS_PANEL_HEIGHT;
                    }
                    handle_response.on_hover_cursor(egui::CursorIcon::ResizeVertical);
                    action = show_details_panel(ui, details, status, tab, speed_open);
                });
            action
        };
        self.details_height = details_height;
        if let Some(action) = action {
            self.handle_details_action(action);
        }
    }

    fn handle_details_action(&mut self, action: DetailsAction) {
        match action {
            DetailsAction::SetFilePriorities { id, priorities } => {
                // 乐观更新本地详情，随后再以会话回执与下一次 details 轮询校正。
                if let Some(details) = self.details.as_mut()
                    && details.id == id
                {
                    for (file, priority) in details.files.iter_mut().zip(priorities.iter().copied())
                    {
                        file.priority = priority;
                    }
                }
                // 新代际：使此前在途的详情回包（可能含旧优先级）全部作废；
                // 取消旧 pending 并重置节流，下一帧立即发出新代际 details 请求。
                // 命令通道 FIFO，actor 会先处理 SetFilePriorities 再处理新 Details。
                self.details_epoch = self.details_epoch.wrapping_add(1);
                self.details_pending = None;
                self.details_last_request = None;
                self.priorities_pending = Some(Instant::now());
                let result = self.client.set_file_priorities(id, priorities);
                self.track_command(result);
            }
            DetailsAction::ClosePanel => self.close_details_panel(),
        }
    }

    fn show_filter_sidebar(&mut self, ui: &mut egui::Ui) {
        if sidebar::show_filter_sidebar(ui, &self.snapshot, &mut self.filter) {
            self.prune_selection_to_visible();
        }
    }

    fn show_central(&mut self, ui: &mut egui::Ui) {
        if self.active_tab == MainTab::Rss {
            let mut notices: Vec<UiNotice> = Vec::new();
            egui::CentralPanel::default().show(ui, |ui| {
                show_rss_panel(ui, &mut self.rss_panel, &self.client, &mut notices);
            });
            for notice in notices {
                self.push_toast(notice.text, notice.is_error);
            }
            return;
        }
        if self.active_tab == MainTab::Logs {
            let mut notices: Vec<UiNotice> = Vec::new();
            let tasks: Vec<(TorrentId, String)> = self
                .snapshot
                .torrents
                .iter()
                .map(|status| (status.id, status.name.clone()))
                .collect();
            egui::CentralPanel::default().show(ui, |ui| {
                show_log_panel(ui, &mut self.log_panel, &self.client, &tasks, &mut notices);
            });
            for notice in notices {
                self.push_toast(notice.text, notice.is_error);
            }
            return;
        }
        let mut actions = Vec::new();
        egui::CentralPanel::default().show(ui, |ui| {
            let rows_owned: Vec<TorrentStatus> =
                filtered_sorted(&self.snapshot, &self.filter, self.sort)
                    .into_iter()
                    .cloned()
                    .collect();
            // P2-02：区分“任务库为空”与“库里有任务但当前筛选无匹配”两种空态。
            let empty_hint = if self.snapshot.torrents.is_empty() {
                t(strings::EMPTY_TORRENT_LIST)
            } else {
                t(strings::EMPTY_FILTERED_TORRENT_LIST)
            };
            actions = show_task_table_with_empty_hint(
                ui,
                &rows_owned,
                &mut self.selection,
                &mut self.sort,
                &empty_hint,
            );
        });
        for action in actions {
            self.handle_table_action(action);
        }
    }

    /// 渲染添加、设置与删除确认对话框，并把对话框产生的通知转为 toast；
    /// 设置保存生效后更新本地 `settings`（托盘与默认下载目录随后立即使用新值）。
    fn show_dialogs(&mut self, ctx: &egui::Context) {
        menubar::show_about_dialog(ctx, &mut self.about_open);
        let mut notices: Vec<UiNotice> = Vec::new();
        let download_dir = format::effective_download_dir(&self.settings);
        show_add_dialog(ctx, &mut self.add_dialog, &self.client, &mut notices);
        show_url_dialog(
            ctx,
            &mut self.url_dialog,
            &self.client,
            &self.settings,
            &mut notices,
        );
        if let Some(effective) = show_settings_dialog(
            ctx,
            &mut self.settings_dialog,
            &self.client,
            &self.settings,
            &mut notices,
        ) {
            self.settings = effective;
        }
        // 类别 / 标签批量操作对话框（右键菜单触发）。
        if let Some(state) = self.meta_dialog.as_mut() {
            let snapshot = Arc::clone(&self.snapshot);
            show_meta_dialog(ctx, state, &snapshot, &self.client, &mut notices);
            if !state.open {
                self.meta_dialog = None;
            }
        }
        // 注册表写入结果由设置对话框写入 notice，这里取走转为 toast。
        // 搜索、种子制作与统计对话框（M6 Task 4/6/7）。
        show_search_dialog(
            ctx,
            &mut self.search_dialog,
            &self.client,
            &download_dir,
            &mut notices,
        );
        show_create_dialog(
            ctx,
            &mut self.create_dialog,
            &self.client,
            &download_dir,
            &mut notices,
        );
        show_stats_dialog(ctx, &mut self.stats_dialog, &self.client, &mut notices);
        if let Some((text, is_error)) = self.settings_dialog.notice.take() {
            self.push_toast(text, is_error);
        }
        if let Some(state) = self.delete_confirm.as_mut() {
            match show_delete_confirm(ctx, state) {
                Some(DeleteConfirmOutcome::Confirm { ids, delete_files }) => {
                    self.delete_confirm = None;
                    self.confirm_delete(ids, delete_files);
                }
                Some(DeleteConfirmOutcome::Cancel) => {
                    self.delete_confirm = None;
                }
                None => {}
            }
        }
        for notice in notices {
            self.push_toast(notice.text, notice.is_error);
        }
    }

    fn show_toasts(&mut self, ctx: &egui::Context) {
        if self.toasts.is_empty() {
            return;
        }
        // 每帧先重置悬停标记，渲染时按指针位置重新计算，避免上一帧状态残留。
        for toast in &mut self.toasts {
            toast.hovered = false;
        }
        let skip = self.toasts.len().saturating_sub(TOAST_MAX_VISIBLE);
        let mut dismiss = Vec::new();
        let mut hovered_indices = Vec::new();
        egui::Area::new(egui::Id::unique("rust_torrent_toast_overlay"))
            .anchor(egui::Align2::RIGHT_BOTTOM, egui::vec2(-12.0, -40.0))
            .order(egui::Order::Foreground)
            .interactable(true)
            .show(ctx, |ui| {
                let colors = toast_colors(ui.visuals());
                egui::Frame::new()
                    .fill(colors.bg)
                    .stroke(egui::Stroke::new(1.0, colors.border))
                    .corner_radius(6)
                    .inner_margin(TOAST_FRAME_MARGIN)
                    .show(ui, |ui| {
                        // 外框限宽 TOAST_MAX_WIDTH：内宽需扣除两侧内边距，长文本在框内换行。
                        ui.set_max_width(TOAST_MAX_WIDTH - 2.0 * TOAST_FRAME_MARGIN);
                        for (index, toast) in self.toasts.iter().enumerate().skip(skip) {
                            let color = if toast.is_error {
                                colors.error
                            } else {
                                colors.success
                            };
                            // 右到左布局：关闭按钮先占右侧，文本在剩余宽度内换行；
                            // 行容器的实际矩形用于悬停暂停过期判定。
                            let row_response = ui
                                .with_layout(
                                    egui::Layout::right_to_left(egui::Align::TOP),
                                    |ui| {
                                        if ui.small_button(t(strings::TOAST_DISMISS)).clicked() {
                                            dismiss.push(index);
                                        }
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(toast.text.as_str())
                                                    .color(color),
                                            )
                                            .wrap(),
                                        );
                                    },
                                )
                                .response;
                            if row_response.container_contains_pointer() {
                                hovered_indices.push(index);
                            }
                            row_response.on_hover_text(t(strings::TOAST_HOVER_PAUSE_HINT));
                        }
                    });
            });
        for index in hovered_indices {
            if let Some(toast) = self.toasts.get_mut(index) {
                toast.hovered = true;
            }
        }
        for index in dismiss.into_iter().rev() {
            if index < self.toasts.len() {
                self.toasts.remove(index);
            }
        }
    }
}

impl eframe::App for TorrentApp {
    /// 窗口隐藏或最小化时 eframe 不运行 `ui`，仅调用 `logic`：
    /// 在此继续轮询托盘/单实例转发并处理窗口可见性，保证可从托盘或次实例恢复窗口。
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.logic_tick(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.render(ui);
    }
}

/// 启动后台唤醒任务：快照变化或事件到达时请求重绘；通道关闭后自动退出。
fn spawn_wake_tasks(
    mut snapshot_rx: watch::Receiver<Arc<SessionSnapshot>>,
    mut events_rx: broadcast::Receiver<SessionEvent>,
    egui_ctx: egui::Context,
    handle: tokio::runtime::Handle,
) {
    let snapshot_ctx = egui_ctx.clone();
    handle.spawn(async move {
        loop {
            if snapshot_rx.changed().await.is_err() {
                break;
            }
            snapshot_ctx.request_repaint();
        }
    });
    handle.spawn(async move {
        loop {
            match events_rx.recv().await {
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {
                    egui_ctx.request_repaint();
                }
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    });
}

/// 关闭请求是否应被拦截并隐藏到托盘（退出流程中不拦截；托盘不可用时也不拦截，
/// 避免窗口隐藏后没有任何恢复入口而“被困”）。
fn should_hide_on_close(
    close_requested: bool,
    quitting: bool,
    close_to_tray: bool,
    tray_available: bool,
) -> bool {
    close_requested && !quitting && close_to_tray && tray_available
}

/// 最小化状态是否应触发隐藏到托盘（已隐藏或正在恢复窗口时不重复隐藏）。
fn should_hide_on_minimize(
    minimized: bool,
    minimize_to_tray: bool,
    hidden_to_tray: bool,
    restore_pending: bool,
) -> bool {
    minimized && minimize_to_tray && !hidden_to_tray && !restore_pending
}

/// 首帧启动时是否直接隐藏到托盘（有启动输入需要展示添加对话框时不隐藏）。
fn should_hide_on_start(start_minimized: bool, dialog_open: bool) -> bool {
    start_minimized && !dialog_open
}

/// 全局快捷键是否允许生效：无对话框打开且焦点不在文本输入控件。
fn shortcuts_allowed(dialog_open: bool, keyboard_focused: bool) -> bool {
    !dialog_open && !keyboard_focused
}

/// 详情面板拖拽分隔条的纯计算：底部面板向上拖（delta_y 为负）时高度增大，
/// 结果裁剪到 [`DETAILS_MIN_HEIGHT`]..[`DETAILS_MAX_HEIGHT`]。
fn resize_details_height(current: f32, delta_y: f32) -> f32 {
    (current - delta_y).clamp(DETAILS_MIN_HEIGHT, DETAILS_MAX_HEIGHT)
}

/// 选中任务对工具栏“开始/暂停”按钮的可执行性判定（P2-03）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct SelectionActions {
    /// 存在 Paused/Failed 任务时可“开始/恢复”。
    can_resume: bool,
    /// 存在 Queued/Downloading/Checking 任务时可“暂停”。
    can_pause: bool,
    /// 存在非 Checking 任务时可“重新校验”。
    can_recheck: bool,
}

/// 依据选中 id 与当前快照推导开始/暂停/重新校验按钮的启用态：
/// - 存在 Paused/Failed → `can_resume`；
/// - 存在 Queued/Downloading/Checking → `can_pause`；
/// - 存在非 Checking 任务 → `can_recheck`；
/// - 快照中不存在的 id 不贡献任何动作。
///
/// 纯函数，便于无头单测；不改变 `resume_selected`/`pause_selected`/`recheck_selected`
/// 下发的引擎命令。
fn selection_actions(ids: &[TorrentId], snapshot: &SessionSnapshot) -> SelectionActions {
    let mut actions = SelectionActions::default();
    for id in ids {
        let Some(status) = snapshot.torrents.iter().find(|status| status.id == *id) else {
            continue;
        };
        if status.state != TorrentState::Checking {
            actions.can_recheck = true;
        }
        match status.state {
            TorrentState::Paused | TorrentState::Failed => actions.can_resume = true,
            TorrentState::Queued | TorrentState::Downloading | TorrentState::Checking => {
                actions.can_pause = true
            }
            TorrentState::Completed => {}
        }
    }
    actions
}

/// toast 存活时长：错误类信息更长（12s），普通通知 6s。
fn toast_ttl(is_error: bool) -> Duration {
    if is_error {
        TOAST_ERROR_TTL
    } else {
        TOAST_TTL
    }
}

/// 错误横幅配色：底色由当前主题的警告语义色低透明度派生，文字按深浅主题选择
/// 高对比色，保证浅色/深色模式下都清晰可读。
fn banner_colors(visuals: &egui::Visuals) -> (egui::Color32, egui::Color32) {
    let warn = visuals.warn_fg_color;
    if visuals.dark_mode {
        // 深色：警告色低透明度叠在深色面板上形成深琥珀底，文字直接用提亮的警告色。
        let bg = egui::Color32::from_rgba_unmultiplied(warn.r(), warn.g(), warn.b(), 42);
        (bg, warn)
    } else {
        // 浅色：浅琥珀底 + 压暗的警告色文字，避免橙字在浅底上对比不足。
        let bg = egui::Color32::from_rgba_unmultiplied(warn.r(), warn.g(), warn.b(), 30);
        let text = warn.linear_multiply(0.3);
        (bg, text)
    }
}

/// toast 浮层配色：表面/边框/正文由当前主题的窗口表面色派生，成功/错误文字按
/// 深浅主题选择高对比绿/红。
fn toast_colors(visuals: &egui::Visuals) -> ToastColors {
    if visuals.dark_mode {
        ToastColors {
            bg: visuals.window_fill,
            border: visuals.window_stroke.color,
            success: egui::Color32::from_rgb(130, 225, 150),
            error: egui::Color32::from_rgb(255, 130, 130),
        }
    } else {
        ToastColors {
            bg: visuals.window_fill,
            border: visuals.window_stroke.color,
            success: egui::Color32::from_rgb(18, 110, 52),
            error: egui::Color32::from_rgb(190, 30, 30),
        }
    }
}

/// toast 浮层的一组主题自适应颜色。
struct ToastColors {
    bg: egui::Color32,
    border: egui::Color32,
    success: egui::Color32,
    error: egui::Color32,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{
        FileDetails, FilePriority, PeerDetails, Session, TorrentDetails, TrackerDetails,
    };
    use crate::ui::state::{SelectModifiers, SortColumn, SortDirection, StatusFilter};
    use crate::ui::table::TableAction;
    use crate::ui::window_geometry::{self, WindowStore};

    fn sample_details(id: TorrentId) -> TorrentDetails {
        TorrentDetails {
            id,
            name: "sample".to_owned(),
            info_hash: Some("abcdef0123456789".to_owned()),
            save_path: std::path::PathBuf::from(r"C:\downloads"),
            files: vec![
                FileDetails {
                    index: 0,
                    path: "movie/file1.bin".to_owned(),
                    length: 1024,
                    downloaded: 512,
                    priority: FilePriority::Normal,
                },
                FileDetails {
                    index: 1,
                    path: "movie/file2.bin".to_owned(),
                    length: 2048,
                    downloaded: 2048,
                    priority: FilePriority::Low,
                },
            ],
            trackers: vec![TrackerDetails {
                url: "udp://tracker.example:80/announce".to_owned(),
                message: "ok".to_owned(),
            }],
            peers: vec![PeerDetails {
                addr: "127.0.0.1:6881".parse().expect("valid socket addr"),
                pieces_have: 2,
                total_pieces: 4,
                is_seed: false,
                is_choked: false,
                am_choking: true,
                ..Default::default()
            }],
            pieces_owned: vec![true, false, true, true],
            category: None,
            tags: Vec::new(),
        }
    }

    fn render_frames(ctx: &egui::Context, app: &mut TorrentApp, frames: usize) {
        for _ in 0..frames {
            run_app_frame(ctx, app, Vec::new(), 1120.0, 720.0);
        }
    }

    /// 以指定窗口尺寸与输入事件渲染一帧应用。
    fn run_app_frame(
        ctx: &egui::Context,
        app: &mut TorrentApp,
        events: Vec<egui::Event>,
        width: f32,
        height: f32,
    ) {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(width, height),
            )),
            events,
            ..Default::default()
        };
        let output = ctx.run_ui(input, |ui| app.render(ui));
        output.drop_without_applying_deltas();
    }

    /// 以指针事件点击指定坐标（移动 → 按下 → 释放）。
    fn click_app_at(
        ctx: &egui::Context,
        app: &mut TorrentApp,
        pos: egui::Pos2,
        button: egui::PointerButton,
        modifiers: egui::Modifiers,
        width: f32,
        height: f32,
    ) {
        // 修饰键需通过 ModifiersChanged 事件广播（与真实 winit 集成一致）。
        run_app_frame(
            ctx,
            app,
            vec![
                egui::Event::ModifiersChanged(modifiers),
                egui::Event::PointerMoved(pos),
            ],
            width,
            height,
        );
        run_app_frame(
            ctx,
            app,
            vec![egui::Event::PointerButton {
                pos,
                button,
                pressed: true,
                modifiers,
            }],
            width,
            height,
        );
        run_app_frame(
            ctx,
            app,
            vec![egui::Event::PointerButton {
                pos,
                button,
                pressed: false,
                modifiers,
            }],
            width,
            height,
        );
        if modifiers != egui::Modifiers::NONE {
            run_app_frame(
                ctx,
                app,
                vec![egui::Event::ModifiersChanged(egui::Modifiers::NONE)],
                width,
                height,
            );
        }
    }

    fn status(id: u64, state: TorrentState, name: &str) -> TorrentStatus {
        TorrentStatus {
            id: TorrentId(id),
            state,
            name: name.to_owned(),
            total_length: 1024,
            downloaded: 0,
            uploaded: 0,
            total_pieces: 4,
            completed_pieces: 0,
            connected_peers: 0,
            error: None,
            download_rate: 0,
            upload_rate: 0,
            connected_seeds: 0,
            selected_length: 1024,
            selected_downloaded: 0,
            save_path: std::path::PathBuf::new(),
            ..Default::default()
        }
    }

    fn app_with_snapshot(torrents: Vec<TorrentStatus>) -> TorrentApp {
        let session = Session::new(SessionConfig::default());
        let client = SessionClient::spawn(session);
        let mut app = TorrentApp::new(client, SessionConfig::default(), Vec::new(), None, Vec::new(), None);
        app.replace_snapshot_for_test(SessionSnapshot {
            torrents,
            ..Default::default()
        });
        app
    }

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("build tokio runtime")
    }

    fn make_torrent(index: u64) -> TorrentStatus {
        const STATES: [TorrentState; 6] = [
            TorrentState::Queued,
            TorrentState::Downloading,
            TorrentState::Checking,
            TorrentState::Completed,
            TorrentState::Paused,
            TorrentState::Failed,
        ];
        let state = STATES[(index % STATES.len() as u64) as usize];
        let total_length = 1024 * 1024 * (index % 50 + 1);
        let selected_length = total_length;
        let selected_downloaded = match state {
            TorrentState::Completed => total_length,
            TorrentState::Queued => 0,
            _ => total_length / 3,
        };
        TorrentStatus {
            id: TorrentId(index + 1),
            state,
            name: format!("torrent-{:04}", (index * 7919) % 2000),
            total_length,
            downloaded: selected_downloaded / 2,
            uploaded: selected_downloaded / 4,
            total_pieces: 128,
            completed_pieces: (index % 129) as u32,
            connected_peers: (index % 12) as usize,
            error: (state == TorrentState::Failed).then(|| "simulated failure".to_owned()),
            download_rate: (index % 7) * 1024 * 100,
            upload_rate: (index % 5) * 1024 * 50,
            connected_seeds: (index % 4) as usize,
            selected_length,
            selected_downloaded: selected_downloaded.min(selected_length),
            save_path: std::path::PathBuf::from(r"C:\downloads"),
            ..Default::default()
        }
    }

    #[test]
    fn headless_render_empty_session_does_not_panic() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let session = Session::new(SessionConfig::default());
        let client = SessionClient::spawn(session);
        let mut app = TorrentApp::new(client, SessionConfig::default(), Vec::new(), None, Vec::new(), None);
        let ctx = egui::Context::default();
        render_frames(&ctx, &mut app, 2);
        assert!(app.snapshot.torrents.is_empty());
        assert!(app.selection.is_empty());
    }

    #[test]
    fn headless_render_with_wake_tasks_does_not_panic() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let session = Session::new(SessionConfig::default());
        let client = SessionClient::spawn(session);
        let ctx = egui::Context::default();
        // TorrentApp::new 的 wake=Some 分支在真实 GUI 中会创建托盘；无头测试直接验证后台唤醒任务，
        // 不创建真实托盘图标。
        spawn_wake_tasks(
            client.snapshot_receiver(),
            client.subscribe_events(),
            ctx.clone(),
            runtime.handle().clone(),
        );
        let mut app = TorrentApp::new(
            client,
            SessionConfig::default(),
            Vec::new(),
            None,
            Vec::new(),
            None,
        );
        render_frames(&ctx, &mut app, 2);
        drop(app);
    }

    #[test]
    fn headless_render_many_torrents() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let session = Session::new(SessionConfig::default());
        let client = SessionClient::spawn(session);
        let mut app = TorrentApp::new(client, SessionConfig::default(), Vec::new(), None, Vec::new(), None);
        // replace_snapshot_for_test 会置测试专用 freeze 标志，后台发布器后续 tick 不会覆盖注入的快照。
        let torrents: Vec<TorrentStatus> = (0..2000).map(make_torrent).collect();
        let ids: Vec<TorrentId> = torrents.iter().map(|status| status.id).collect();
        app.replace_snapshot_for_test(SessionSnapshot {
            torrents,
            ..Default::default()
        });
        assert_eq!(app.snapshot.torrents.len(), 2000);

        let ctx = egui::Context::default();
        let scenarios: [(StatusFilter, Option<SortSpec>); 3] = [
            (StatusFilter::All, None),
            (
                StatusFilter::Downloading,
                Some(SortSpec {
                    column: SortColumn::DownSpeed,
                    direction: SortDirection::Descending,
                }),
            ),
            (
                StatusFilter::All,
                Some(SortSpec {
                    column: SortColumn::Name,
                    direction: SortDirection::Ascending,
                }),
            ),
        ];
        for (filter, sort) in scenarios {
            app.filter.status = filter;
            app.sort = sort;
            app.selection.clear();
            app.selection
                .click(TorrentId(1), &ids, SelectModifiers::default());
            app.selection.click(
                TorrentId(1999),
                &ids,
                SelectModifiers {
                    ctrl: true,
                    shift: false,
                },
            );
            render_frames(&ctx, &mut app, 3);
            // 渲染不改变选择集（过滤只影响展示）。
            assert_eq!(app.selection.len(), 2);
            assert!(app.selection.contains(TorrentId(1)));
            assert!(app.selection.contains(TorrentId(1999)));
        }
        // 多选 + shift 区间 + 全选场景。
        app.set_filter(StatusFilter::All);
        app.sort = None;
        app.selection.select_all(&ids);
        assert_eq!(app.selection.len(), 2000);
        render_frames(&ctx, &mut app, 3);
        // 注入快照在冻结期间持续生效（不因后台 250 ms 发布 tick 被清空）。
        assert_eq!(app.snapshot.torrents.len(), 2000);
    }

    #[test]
    fn headless_render_error_banner_and_toasts() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let session = Session::new(SessionConfig::default());
        let client = SessionClient::spawn(session);
        let mut app = TorrentApp::new(
            client,
            SessionConfig::default(),
            vec![strings::startup_open_error("disk unavailable")],
            None,
            Vec::new(),
            None,
        );
        assert_eq!(app.startup_errors.len(), 1);
        app.push_toast("ok toast".to_owned(), false);
        app.push_toast("error toast".to_owned(), true);
        let ctx = egui::Context::default();
        render_frames(&ctx, &mut app, 2);
        assert_eq!(app.toasts.len(), 2);
        app.dismissed_errors = true;
        render_frames(&ctx, &mut app, 1);
    }

    #[test]
    fn events_map_to_toasts() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let session = Session::new(SessionConfig::default());
        let client = SessionClient::spawn(session);
        let mut app = TorrentApp::new(client, SessionConfig::default(), Vec::new(), None, Vec::new(), None);
        app.handle_event(SessionEvent::Completed {
            id: TorrentId(1),
            name: "movie".to_owned(),
        });
        app.handle_event(SessionEvent::Error {
            id: TorrentId(2),
            name: "broken".to_owned(),
            message: "boom".to_owned(),
        });
        app.handle_event(SessionEvent::MetadataLoaded {
            id: TorrentId(3),
            name: "magic".to_owned(),
        });
        app.handle_event(SessionEvent::TorrentAdded {
            id: TorrentId(4),
            name: "new".to_owned(),
        });
        app.handle_event(SessionEvent::Removed {
            id: TorrentId(5),
            name: "gone".to_owned(),
        });
        assert_eq!(app.toasts.len(), 4);
        let flags: Vec<bool> = app.toasts.iter().map(|toast| toast.is_error).collect();
        assert_eq!(flags, vec![false, true, false, false]);
        assert!(app.toasts[0].text.contains("movie"));
        assert!(app.toasts[1].text.contains("boom"));
    }

    #[test]
    fn pending_ops_report_failures_as_error_toasts() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let session = Session::new(SessionConfig::default());
        let client = SessionClient::spawn(session);
        let mut app = TorrentApp::new(client, SessionConfig::default(), Vec::new(), None, Vec::new(), None);

        let (ok_tx, ok_rx) = oneshot::channel();
        let (err_tx, err_rx) = oneshot::channel();
        let (closed_tx, closed_rx) = oneshot::channel::<Result<(), SessionError>>();
        drop(closed_tx);
        app.pending_ops.push(ok_rx);
        app.pending_ops.push(err_rx);
        app.pending_ops.push(closed_rx);
        let _ = ok_tx.send(Ok(()));
        let _ = err_tx.send(Err(SessionError::Busy));

        app.poll_pending_ops();
        assert!(app.pending_ops.is_empty());
        assert_eq!(app.toasts.len(), 2);
        assert!(app.toasts.iter().all(|toast| toast.is_error));
    }

    #[test]
    fn expire_toasts_drops_old_entries_only() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let session = Session::new(SessionConfig::default());
        let client = SessionClient::spawn(session);
        let mut app = TorrentApp::new(client, SessionConfig::default(), Vec::new(), None, Vec::new(), None);
        app.push_toast("old".to_owned(), false);
        app.push_toast("fresh".to_owned(), false);
        if let Some(old) = app.toasts.front_mut() {
            old.created = Instant::now() - TOAST_TTL - Duration::from_secs(1);
        }
        app.expire_toasts();
        assert_eq!(app.toasts.len(), 1);
        assert_eq!(app.toasts.front().map(|toast| toast.text.as_str()), Some("fresh"));
    }

    #[test]
    fn toast_ttl_error_is_longer_than_normal() {
        assert_eq!(toast_ttl(false), TOAST_TTL);
        assert_eq!(toast_ttl(true), TOAST_ERROR_TTL);
        assert!(TOAST_ERROR_TTL > TOAST_TTL);
    }

    #[test]
    fn expire_toasts_keeps_hovered_toast_until_unhovered() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let session = Session::new(SessionConfig::default());
        let client = SessionClient::spawn(session);
        let mut app = TorrentApp::new(client, SessionConfig::default(), Vec::new(), None, Vec::new(), None);
        app.push_toast("hovered".to_owned(), false);
        if let Some(toast) = app.toasts.front_mut() {
            // 远超普通 TTL，但鼠标正悬停：必须保留。
            toast.created = Instant::now() - TOAST_TTL - Duration::from_secs(10);
            toast.hovered = true;
        }
        app.expire_toasts();
        assert_eq!(app.toasts.len(), 1, "悬停中的 toast 不应过期");

        // 移开鼠标（hovered 复位）后，下一帧清理立即移除超龄 toast。
        if let Some(toast) = app.toasts.front_mut() {
            toast.hovered = false;
        }
        app.expire_toasts();
        assert!(app.toasts.is_empty());
    }

    #[test]
    fn expire_toasts_error_uses_longer_ttl() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let session = Session::new(SessionConfig::default());
        let client = SessionClient::spawn(session);
        let mut app = TorrentApp::new(client, SessionConfig::default(), Vec::new(), None, Vec::new(), None);
        app.push_toast("normal".to_owned(), false);
        app.push_toast("error".to_owned(), true);
        // 8s：超过普通 6s，但未到错误 12s。
        let age = Duration::from_secs(8);
        for toast in &mut app.toasts {
            toast.created = Instant::now() - age;
        }
        app.expire_toasts();
        assert_eq!(app.toasts.len(), 1);
        assert_eq!(app.toasts.front().map(|toast| toast.text.as_str()), Some("error"));

        // 超过错误 TTL 后也被清理。
        if let Some(toast) = app.toasts.front_mut() {
            toast.created = Instant::now() - TOAST_ERROR_TTL - Duration::from_secs(1);
        }
        app.expire_toasts();
        assert!(app.toasts.is_empty());
    }

    #[test]
    fn show_toasts_renders_long_error_without_panic() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let mut app = app_with_snapshot(Vec::new());
        // 超长错误文本：驱动换行 Label、右到左关闭按钮与悬停检测路径。
        app.push_toast(
            format!("错误：{}", "非常长的错误描述与 URL https://example.com/a/b/c?x=1&y=2。".repeat(30)),
            true,
        );
        let ctx = egui::Context::default();
        run_app_frame(&ctx, &mut app, Vec::new(), 1120.0, 720.0);
        run_app_frame(&ctx, &mut app, Vec::new(), 1120.0, 720.0);
        assert_eq!(app.toasts.len(), 1);
    }

    #[test]
    fn record_pending_remove_deduplicates_and_filters_missing_ids() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let mut app = app_with_snapshot(vec![
            status(1, TorrentState::Downloading, "one"),
            status(2, TorrentState::Paused, "two"),
            status(3, TorrentState::Completed, "three"),
        ]);
        app.record_pending_remove(vec![TorrentId(1), TorrentId(2), TorrentId(99)]);
        app.record_pending_remove(vec![TorrentId(2), TorrentId(3)]);
        let state = app.delete_confirm.as_ref().expect("delete confirm opened");
        assert_eq!(state.ids, vec![TorrentId(1), TorrentId(2), TorrentId(3)]);
        assert!(!state.delete_files);

        // 不存在的 id 不会打开确认框。
        let mut empty_app = app_with_snapshot(Vec::new());
        empty_app.record_pending_remove(vec![TorrentId(42)]);
        assert!(empty_app.delete_confirm.is_none());
    }

    #[test]
    fn layout_fits_all_columns_at_minimum_window_size() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let torrents: Vec<TorrentStatus> = (0..12).map(make_torrent).collect();
        let mut app = app_with_snapshot(torrents);
        let ctx = egui::Context::default();

        // 在 800×500 最小窗口下渲染两帧（首帧 Ui::response 的矩形为 NOTHING，第二帧才是真实
        // 上一帧矩形），读取真实表头/行矩形，确认 10 列全部落在中央面板内。
        super::super::table::probe::start();
        run_app_frame(&ctx, &mut app, Vec::new(), 800.0, 500.0);
        run_app_frame(&ctx, &mut app, Vec::new(), 800.0, 500.0);
        let rects = super::super::table::probe::take().expect("table rects should be captured");
        let expected_columns = [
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
        ];
        let sidebar_outer = 160.0;
        let central_right_margin = 8.0;
        let mut previous_right = sidebar_outer;
        for column in expected_columns {
            let rect = rects
                .headers
                .iter()
                .rev()
                .find(|(captured, _)| *captured == column)
                .map(|(_, rect)| *rect)
                .unwrap_or_else(|| panic!("missing header rect for {column:?}"));
            assert!(
                rect.left() >= previous_right - 1.0,
                "column {column:?} overlaps previous column or sidebar: {rect:?}"
            );
            assert!(
                rect.right() <= 800.0 - central_right_margin + 0.5,
                "column {column:?} clipped at 800px window: {rect:?}"
            );
            // 类别 / 标签列内容较短，最小宽度可低于其余列。
            let min_width = match column {
                SortColumn::Category | SortColumn::Tags => 30.0,
                _ => 40.0,
            };
            assert!(
                rect.width() >= min_width,
                "column {column:?} collapsed: {rect:?}"
            );
            previous_right = rect.right();
        }
        assert!(!rects.rows.is_empty(), "visible rows should be captured");
        for (id, rect) in &rects.rows {
            assert!(
                rect.left() >= sidebar_outer && rect.right() <= 800.0 - central_right_margin + 0.5,
                "row {id:?} clipped at 800px window: {rect:?}"
            );
        }
        // 默认 1120×720 也能完整渲染。
        render_frames(&ctx, &mut app, 1);
    }

    #[test]
    fn pointer_click_on_filter_label_switches_filter_and_prunes_hidden_selection() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let mut app = app_with_snapshot(vec![
            status(1, TorrentState::Completed, "done"),
            status(2, TorrentState::Downloading, "busy"),
            status(3, TorrentState::Paused, "sleeping"),
        ]);
        let ids = [TorrentId(1), TorrentId(2), TorrentId(3)];
        app.selection.select_all(&ids);
        assert_eq!(app.selection.len(), 3);

        let ctx = egui::Context::default();
        super::super::sidebar::probe::start();
        run_app_frame(&ctx, &mut app, Vec::new(), 1120.0, 720.0);
        let labels =
            super::super::sidebar::probe::take().expect("filter rects should be captured");
        let completed_pos = labels
            .iter()
            .rev()
            .find(|(filter, _)| *filter == StatusFilter::Completed)
            .map(|(_, rect)| rect.center())
            .expect("completed filter label rect");

        click_app_at(
            &ctx,
            &mut app,
            completed_pos,
            egui::PointerButton::Primary,
            egui::Modifiers::NONE,
            1120.0,
            720.0,
        );

        assert_eq!(app.filter.status, StatusFilter::Completed);
        let selected: Vec<TorrentId> = app.selection.iter().copied().collect();
        assert_eq!(selected, vec![TorrentId(1)]);
        // 被新过滤条件隐藏的任务已从选择集移除，工具栏/动作无法再作用于它们。
        assert!(!app.selection.contains(TorrentId(2)));
        assert!(!app.selection.contains(TorrentId(3)));
        app.pause_selected(&selected);
        assert_eq!(app.pending_ops.len(), 1);
    }

    #[test]
    fn set_filter_prunes_selection_to_visible_ids() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let mut app = app_with_snapshot(vec![
            status(1, TorrentState::Completed, "done"),
            status(2, TorrentState::Downloading, "busy"),
            status(3, TorrentState::Paused, "sleeping"),
            status(4, TorrentState::Failed, "broken"),
        ]);
        let ids = [
            TorrentId(1),
            TorrentId(2),
            TorrentId(3),
            TorrentId(4),
        ];
        app.selection.select_all(&ids);
        assert_eq!(app.selection.len(), 4);

        // 切到“已暂停”：仅保留 id 3 的选择，锚点（原首行 1）与焦点（原末行 4）均被清理。
        app.set_filter(StatusFilter::Paused);
        assert_eq!(
            app.selection.iter().copied().collect::<Vec<_>>(),
            vec![TorrentId(3)]
        );
        assert_eq!(app.selection.anchor(), None);
        assert_eq!(app.selection.focus(), None);

        // 切到“错误”：id 3 也不可见，选择集清空。
        app.set_filter(StatusFilter::Errored);
        assert!(app.selection.is_empty());

        // 再次切回“全部”不会自动恢复之前被裁剪掉的选择。
        app.set_filter(StatusFilter::All);
        assert!(app.selection.is_empty());

        // 相同过滤条件重复设置不改变选择集。
        app.selection.select_all(&ids);
        app.set_filter(StatusFilter::All);
        assert_eq!(app.selection.len(), 4);
    }

    #[test]
    fn snapshot_update_prunes_selection_when_task_leaves_active_filter() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let mut app = app_with_snapshot(vec![
            status(1, TorrentState::Downloading, "moving"),
            status(2, TorrentState::Downloading, "staying"),
        ]);
        app.set_filter(StatusFilter::Downloading);
        let ids = [TorrentId(1), TorrentId(2)];
        app.selection.select_all(&ids);
        assert_eq!(app.selection.len(), 2);
        assert_eq!(app.selection.anchor(), Some(TorrentId(1)));
        assert_eq!(app.selection.focus(), Some(TorrentId(2)));

        // 任务 1 进入 Completed 离开“下载中”过滤视图：快照更新后选择集/锚点同步裁剪，
        // 被隐藏的任务不能再通过工具栏/右键动作被操作；仍可见的焦点任务保留。
        app.apply_snapshot(Arc::new(SessionSnapshot {
            torrents: vec![
                status(1, TorrentState::Completed, "moving"),
                status(2, TorrentState::Downloading, "staying"),
            ],
            ..Default::default()
        }));
        assert_eq!(
            app.selection.iter().copied().collect::<Vec<_>>(),
            vec![TorrentId(2)]
        );
        assert_eq!(app.selection.anchor(), None);
        assert_eq!(app.selection.focus(), Some(TorrentId(2)));
        assert!(!app.selection.contains(TorrentId(1)));

        // 快照中移除任务同样裁剪选择集与焦点。
        app.apply_snapshot(Arc::new(SessionSnapshot {
            torrents: vec![status(1, TorrentState::Completed, "moving")],
            ..Default::default()
        }));
        assert!(app.selection.is_empty());
        assert_eq!(app.selection.anchor(), None);
        assert_eq!(app.selection.focus(), None);

        // “全部”过滤下保留所有仍存在的任务选择。
        app.set_filter(StatusFilter::All);
        app.selection.select_all(&[TorrentId(1)]);
        app.apply_snapshot(Arc::new(SessionSnapshot {
            torrents: vec![
                status(1, TorrentState::Completed, "moving"),
                status(3, TorrentState::Failed, "broken"),
            ],
            ..Default::default()
        }));
        assert_eq!(
            app.selection.iter().copied().collect::<Vec<_>>(),
            vec![TorrentId(1)]
        );
    }

    #[test]
    fn resume_selected_targets_paused_and_failed_and_actions_dispatch() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let mut app = app_with_snapshot(vec![
            status(1, TorrentState::Paused, "p1"),
            status(2, TorrentState::Downloading, "d2"),
            status(3, TorrentState::Completed, "c3"),
            status(4, TorrentState::Paused, "p4"),
            status(5, TorrentState::Failed, "f5"),
        ]);
        let all = [
            TorrentId(1),
            TorrentId(2),
            TorrentId(3),
            TorrentId(4),
            TorrentId(5),
        ];

        // 工具栏“开始”仅对可恢复任务（Paused / Failed）发 resume（id 1、4、5）。
        app.resume_selected(&all);
        assert_eq!(app.pending_ops.len(), 3);

        // 工具栏“暂停”对全部选中任务发 pause（+5）。
        app.pause_selected(&all);
        assert_eq!(app.pending_ops.len(), 8);

        // 右键/表格动作：Pause/Resume（含 Failed 重试）各入队一条命令，Remove 记录待删除 id。
        app.handle_table_action(TableAction::Pause(TorrentId(2)));
        app.handle_table_action(TableAction::Resume(TorrentId(5)));
        assert_eq!(app.pending_ops.len(), 10);
        app.handle_table_action(TableAction::Remove(vec![TorrentId(2), TorrentId(4)]));
        assert_eq!(
            app.delete_confirm.as_ref().map(|state| state.ids.clone()),
            Some(vec![TorrentId(2), TorrentId(4)])
        );
    }

    #[test]
    fn headless_render_selected_details_tabs_with_panel() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let mut app = app_with_snapshot(vec![status(1, TorrentState::Downloading, "sample")]);
        let ids = [TorrentId(1)];
        app.selection.click(TorrentId(1), &ids, SelectModifiers::default());
        let ctx = egui::Context::default();
        // 首帧建立 details_id 并发出点查。
        render_frames(&ctx, &mut app, 1);
        assert_eq!(app.details_id, Some(TorrentId(1)));

        // 注入 2 文件/1 peer/1 tracker/4 分片的详情；用未完成的 oneshot 占住 pending，
        // 使空会话的 None 回包无法覆盖注入内容（不依赖 1 秒定时）。
        let (keep_tx, keep_rx) = oneshot::channel::<Option<TorrentDetails>>();
        app.details_pending = Some(DetailsPending {
            id: TorrentId(1),
            epoch: app.details_epoch,
            receiver: keep_rx,
        });
        app.details = Some(sample_details(TorrentId(1)));
        app.priorities_pending = None;
        for tab in DetailTab::ALL {
            app.detail_tab = tab;
            render_frames(&ctx, &mut app, 2);
            assert_eq!(app.detail_tab, tab);
            assert_eq!(
                app.details.as_ref().map(|details| details.id),
                Some(TorrentId(1))
            );
        }
        // 800x500 最小窗口下分片页签同样可渲染。
        app.detail_tab = DetailTab::Pieces;
        run_app_frame(&ctx, &mut app, Vec::new(), 800.0, 500.0);
        assert_eq!(app.details_id, Some(TorrentId(1)));
        drop(keep_tx);
    }

    #[test]
    fn details_polling_tracks_focus_and_clears_on_id_change() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let mut app = app_with_snapshot(vec![
            status(1, TorrentState::Downloading, "one"),
            status(2, TorrentState::Paused, "two"),
        ]);
        let ids = [TorrentId(1), TorrentId(2)];
        app.selection.click(TorrentId(1), &ids, SelectModifiers::default());
        app.update_details();
        assert_eq!(app.details_id, Some(TorrentId(1)));
        assert_eq!(
            app.details_pending.as_ref().map(|pending| pending.id),
            Some(TorrentId(1))
        );
        assert!(app.details_last_request.is_some());

        // 切换焦点：旧详情与 pending 清空，并立即为新 id 重新点查。
        app.details = Some(sample_details(TorrentId(1)));
        app.selection.click(TorrentId(2), &ids, SelectModifiers::default());
        app.update_details();
        assert_eq!(app.details_id, Some(TorrentId(2)));
        assert!(app.details.is_none());
        assert_eq!(
            app.details_pending.as_ref().map(|pending| pending.id),
            Some(TorrentId(2))
        );

        // 焦点 id 不在快照中：不显示详情也不发请求。
        app.selection.click(
            TorrentId(99),
            &[TorrentId(1), TorrentId(2), TorrentId(99)],
            SelectModifiers::default(),
        );
        app.update_details();
        assert_eq!(app.details_id, None);
        assert!(app.details.is_none());
        assert!(app.details_pending.is_none());

        // 清空选择：详情 id 置空。
        app.selection.click(TorrentId(1), &ids, SelectModifiers::default());
        app.update_details();
        assert_eq!(app.details_id, Some(TorrentId(1)));
        app.selection.clear();
        app.update_details();
        assert_eq!(app.details_id, None);
        assert!(app.details.is_none());
        assert!(app.details_pending.is_none());
    }

    #[test]
    fn poll_details_pending_handles_matching_other_none_empty_and_closed() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let mut app = app_with_snapshot(vec![status(1, TorrentState::Downloading, "one")]);
        app.details_id = Some(TorrentId(1));
        app.priorities_pending = Some(Instant::now());
        let epoch = app.details_epoch;

        // 匹配当前 id 与代际的 Some：存入详情并解除优先级 hold。
        let (tx, rx) = oneshot::channel();
        let mut fresh = sample_details(TorrentId(1));
        fresh.name = "fresh".to_owned();
        app.details_pending = Some(DetailsPending {
            id: TorrentId(1),
            epoch,
            receiver: rx,
        });
        tx.send(Some(fresh)).expect("send details");
        app.poll_details_pending();
        assert_eq!(
            app.details.as_ref().map(|details| details.name.as_str()),
            Some("fresh")
        );
        assert!(app.details_pending.is_none());
        assert!(app.priorities_pending.is_none());

        // 不匹配当前 id 的回包被忽略。
        let (tx, rx) = oneshot::channel();
        tx.send(Some(sample_details(TorrentId(9)))).expect("send details");
        app.details_pending = Some(DetailsPending {
            id: TorrentId(1),
            epoch,
            receiver: rx,
        });
        app.poll_details_pending();
        assert_eq!(
            app.details.as_ref().map(|details| details.id),
            Some(TorrentId(1))
        );

        // Ok(None) 清空详情。
        let (tx, rx) = oneshot::channel::<Option<TorrentDetails>>();
        tx.send(None).expect("send none");
        app.details_pending = Some(DetailsPending {
            id: TorrentId(1),
            epoch,
            receiver: rx,
        });
        app.poll_details_pending();
        assert!(app.details.is_none());

        // 未就绪时保留 pending。
        let (tx, rx) = oneshot::channel::<Option<TorrentDetails>>();
        app.details_pending = Some(DetailsPending {
            id: TorrentId(1),
            epoch,
            receiver: rx,
        });
        app.poll_details_pending();
        assert!(app.details_pending.is_some());

        // 发送端丢弃：清空 pending 并只提示一次通道关闭。
        drop(tx);
        app.poll_details_pending();
        assert!(app.details_pending.is_none());
        assert_eq!(app.toasts.len(), 1);
        assert!(app.toasts.front().is_some_and(|toast| toast.is_error));

        let (tx2, rx2) = oneshot::channel::<Option<TorrentDetails>>();
        drop(tx2);
        app.details_pending = Some(DetailsPending {
            id: TorrentId(1),
            epoch,
            receiver: rx2,
        });
        app.poll_details_pending();
        assert!(app.details_pending.is_none());
        assert_eq!(app.toasts.len(), 1);
    }

    #[test]
    fn details_polling_respects_interval_and_priorities_hold_timeout() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let mut app = app_with_snapshot(vec![status(1, TorrentState::Downloading, "one")]);
        let ids = [TorrentId(1)];
        app.selection.click(TorrentId(1), &ids, SelectModifiers::default());
        app.update_details();
        assert!(app.details_pending.is_some());
        // 刷新节奏：200ms 门限配合 250ms 兜底重绘，约 4Hz。
        assert!(DETAILS_POLL_INTERVAL <= Duration::from_millis(200));
        assert!(REPAINT_INTERVAL <= Duration::from_millis(250));

        // 丢弃 pending 后立即重试仍被节流挡住。
        app.details_pending = None;
        app.update_details();
        assert!(app.details_pending.is_none());

        // 超过 200ms 节流后，即使处于优先级 hold 也立即发出新代际点查。
        app.details_last_request =
            Some(Instant::now() - DETAILS_POLL_INTERVAL - Duration::from_millis(10));
        app.priorities_pending = Some(Instant::now());
        app.update_details();
        let pending = app
            .details_pending
            .as_ref()
            .expect("request issued despite hold");
        assert_eq!(pending.id, TorrentId(1));
        assert_eq!(pending.epoch, app.details_epoch);
        assert!(app.priorities_pending.is_some());

        // hold 超过 1 秒后超时清除，可继续点查。
        app.details_pending = None;
        app.details_last_request =
            Some(Instant::now() - DETAILS_POLL_INTERVAL - Duration::from_millis(10));
        app.priorities_pending =
            Some(Instant::now() - PRIORITIES_REFRESH_HOLD - Duration::from_millis(10));
        app.update_details();
        assert!(app.priorities_pending.is_none());
        assert_eq!(
            app.details_pending.as_ref().map(|pending| pending.id),
            Some(TorrentId(1))
        );
    }

    #[test]
    fn stale_details_response_is_discarded_after_priority_action() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let mut app = app_with_snapshot(vec![status(1, TorrentState::Downloading, "sample")]);
        let ids = [TorrentId(1)];
        app.selection.click(TorrentId(1), &ids, SelectModifiers::default());
        app.details_id = Some(TorrentId(1));
        app.details = Some(sample_details(TorrentId(1)));
        let initial_epoch = app.details_epoch;

        // 动作前已有一个在途详情请求（旧代际）。
        let (old_tx, old_rx) = oneshot::channel::<Option<TorrentDetails>>();
        app.details_pending = Some(DetailsPending {
            id: TorrentId(1),
            epoch: initial_epoch,
            receiver: old_rx,
        });
        app.details_last_request = Some(Instant::now());

        app.handle_details_action(DetailsAction::SetFilePriorities {
            id: TorrentId(1),
            priorities: vec![FilePriority::High, FilePriority::Skip],
        });
        assert_eq!(app.details_epoch, initial_epoch + 1);
        assert!(app.details_pending.is_none());
        assert!(app.details_last_request.is_none());
        assert!(app.priorities_pending.is_some());
        assert_eq!(app.pending_ops.len(), 1);

        // 旧请求即使随后回包也被丢弃（接收端已取消），乐观更新保持不变。
        let mut stale = sample_details(TorrentId(1));
        stale.name = "stale".to_owned();
        stale.files[0].priority = FilePriority::Skip;
        stale.files[1].priority = FilePriority::Normal;
        let _ = old_tx.send(Some(stale.clone()));
        app.poll_details_pending();
        assert_eq!(
            app.details.as_ref().map(|details| details.name.as_str()),
            Some("sample")
        );
        assert_eq!(
            app.details
                .as_ref()
                .and_then(|details| details.files.first())
                .map(|file| file.priority),
            Some(FilePriority::High)
        );
        assert!(app.priorities_pending.is_some());

        // 下一帧立即发出新代际详情请求（节流已重置），hold 标记仍在。
        app.update_details();
        let pending = app.details_pending.as_ref().expect("fresh pending request");
        assert_eq!(pending.id, TorrentId(1));
        assert_eq!(pending.epoch, initial_epoch + 1);
        assert!(app.priorities_pending.is_some());

        // 旧代际回包（即使被轮询到）也不应用、不清除 hold。
        app.details_pending = None;
        let (stale_tx, stale_rx) = oneshot::channel();
        stale_tx.send(Some(stale)).expect("send stale details");
        app.details_pending = Some(DetailsPending {
            id: TorrentId(1),
            epoch: initial_epoch,
            receiver: stale_rx,
        });
        app.poll_details_pending();
        assert_eq!(
            app.details.as_ref().map(|details| details.name.as_str()),
            Some("sample")
        );
        assert!(app.priorities_pending.is_some());
        assert!(app.details_pending.is_none());

        // 新代际回包：应用并清除 hold。
        let (fresh_tx, fresh_rx) = oneshot::channel();
        let mut fresh = sample_details(TorrentId(1));
        fresh.name = "fresh".to_owned();
        fresh.files[0].priority = FilePriority::High;
        fresh.files[1].priority = FilePriority::Skip;
        fresh_tx.send(Some(fresh)).expect("send fresh details");
        app.details_pending = Some(DetailsPending {
            id: TorrentId(1),
            epoch: app.details_epoch,
            receiver: fresh_rx,
        });
        app.poll_details_pending();
        assert_eq!(
            app.details.as_ref().map(|details| details.name.as_str()),
            Some("fresh")
        );
        assert_eq!(
            app.details
                .as_ref()
                .and_then(|details| details.files.first())
                .map(|file| file.priority),
            Some(FilePriority::High)
        );
        assert_eq!(
            app.details
                .as_ref()
                .and_then(|details| details.files.get(1))
                .map(|file| file.priority),
            Some(FilePriority::Skip)
        );
        assert!(app.priorities_pending.is_none());
        assert!(app.details_pending.is_none());
    }

    #[test]
    fn handle_details_action_updates_optimistically_and_dispatches() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let mut app = app_with_snapshot(vec![status(1, TorrentState::Downloading, "sample")]);
        app.details_id = Some(TorrentId(1));
        app.details = Some(sample_details(TorrentId(1)));
        let initial_epoch = app.details_epoch;
        app.handle_details_action(DetailsAction::SetFilePriorities {
            id: TorrentId(1),
            priorities: vec![FilePriority::High, FilePriority::Skip],
        });
        let updated = app.details.as_ref().expect("details retained");
        assert_eq!(updated.files[0].priority, FilePriority::High);
        assert_eq!(updated.files[1].priority, FilePriority::Skip);
        assert_eq!(app.pending_ops.len(), 1);
        assert_eq!(app.details_epoch, initial_epoch + 1);
        assert!(app.priorities_pending.is_some());
    }

    #[test]
    fn headless_render_dialogs_open_does_not_panic() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let mut app = app_with_snapshot(vec![
            status(1, TorrentState::Downloading, "one"),
            status(2, TorrentState::Paused, "two"),
        ]);
        app.add_dialog.open_new(&app.settings);
        app.settings_dialog = SettingsDialogState::from_config(&app.settings);
        app.delete_confirm = Some(DeleteConfirmState {
            ids: vec![TorrentId(1), TorrentId(2)],
            delete_files: true,
        });
        let ctx = egui::Context::default();
        render_frames(&ctx, &mut app, 3);
        assert!(app.add_dialog.open);
        assert!(app.settings_dialog.open);
        assert!(app.delete_confirm.is_some());
        // 设置对话框包含 DHT 说明文案常量。
        assert!(!t(strings::SETTINGS_DHT_NOTE).is_empty());
        assert!(t(strings::SETTINGS_DHT_NOTE).contains("DHT"));
        assert!(t(strings::SETTINGS_DHT_NOTE).contains("状态栏"));
    }

    #[test]
    fn pending_remove_polls_receipts_and_reports_summary_and_failures() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let mut app = app_with_snapshot(vec![status(1, TorrentState::Downloading, "one")]);

        // confirm_delete 为每个 id 发送一条 remove 命令并入队回执。
        app.confirm_delete(vec![TorrentId(1), TorrentId(2)], true);
        assert_eq!(app.pending_remove.len(), 2);

        // 用可控回执替换在途命令，验证“全部成功”汇总与未就绪保留。
        app.pending_remove.clear();
        let (a_tx, a_rx) = oneshot::channel();
        let (b_tx, b_rx) = oneshot::channel();
        app.pending_remove.push(a_rx);
        app.pending_remove.push(b_rx);
        app.poll_pending_remove();
        assert_eq!(app.pending_remove.len(), 2);
        assert!(app.toasts.is_empty());
        let _ = a_tx.send(Ok(()));
        app.poll_pending_remove();
        assert_eq!(app.pending_remove.len(), 1);
        assert!(app.toasts.is_empty());
        assert_eq!(app.remove_succeeded, 1);
        let _ = b_tx.send(Ok(()));
        app.poll_pending_remove();
        assert!(app.pending_remove.is_empty());
        assert_eq!(app.remove_succeeded, 0);
        assert_eq!(app.toasts.len(), 1);
        assert_eq!(
            app.toasts.front().map(|toast| toast.text.as_str()),
            Some("已删除 2 个任务")
        );
        assert!(!app.toasts.front().expect("toast").is_error);

        // 失败与通道关闭回执逐个 toast，不产生成功汇总。
        let (err_tx, err_rx) = oneshot::channel();
        let (closed_tx, closed_rx) = oneshot::channel::<Result<(), SessionError>>();
        drop(closed_tx);
        app.pending_remove.push(err_rx);
        app.pending_remove.push(closed_rx);
        let _ = err_tx.send(Err(SessionError::UnknownTorrent(TorrentId(9))));
        app.poll_pending_remove();
        assert!(app.pending_remove.is_empty());
        assert_eq!(app.toasts.len(), 3);
        assert!(app.toasts.iter().skip(1).all(|toast| toast.is_error));
    }

    #[test]
    fn dialog_success_responses_update_state_without_duplicate_add_toast() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let mut app = app_with_snapshot(vec![status(1, TorrentState::Downloading, "one")]);

        // 添加成功：关闭对话框且不重复推送对话框成功通知；
        // 成功反馈统一由会话 TorrentAdded 事件 toast 提供（见 events_map_to_toasts）。
        app.add_dialog.open_new(&app.settings);
        let (add_tx, add_rx) = oneshot::channel();
        app.add_dialog.pending_add = Some(add_rx);
        let _ = add_tx.send(Ok(TorrentId(7)));

        // 设置保存成功：返回生效配置，更新 app.settings 并关闭窗口。
        app.settings_dialog = SettingsDialogState::from_config(&app.settings);
        let mut effective = app.settings.clone();
        effective.listen_port = 7001;
        effective.max_connections = 77;
        effective.download_dir = std::path::PathBuf::from(r"C:\downloads\new");
        let (save_tx, save_rx) = oneshot::channel();
        app.settings_dialog.pending_save = Some(save_rx);
        let _ = save_tx.send(Ok(effective.clone()));

        let ctx = egui::Context::default();
        render_frames(&ctx, &mut app, 1);

        assert!(!app.add_dialog.open);
        assert!(app.add_dialog.pending_add.is_none());
        assert!(!app.settings_dialog.open);
        assert_eq!(app.settings, effective);
        let texts: Vec<&str> = app.toasts.iter().map(|toast| toast.text.as_str()).collect();
        assert_eq!(texts, vec![t(strings::SETTINGS_SAVED)]);
        assert!(app.toasts.iter().all(|toast| !toast.is_error));
    }

    #[test]
    fn reopen_settings_while_save_in_flight_keeps_receipt_and_updates_settings() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let mut app = app_with_snapshot(vec![status(1, TorrentState::Downloading, "one")]);
        app.settings_dialog = SettingsDialogState::from_config(&app.settings);
        let (save_tx, save_rx) = oneshot::channel();
        app.settings_dialog.pending_save = Some(save_rx);

        // 模拟保存回执未返回时再次点击“设置”重开对话框：草稿重建但保留在途回执。
        app.settings_dialog.draft.listen_port = "1234".to_owned();
        app.settings_dialog.reopen(&app.settings, &[]);
        assert!(app.settings_dialog.open);
        assert!(app.settings_dialog.pending_save.is_some());
        assert_eq!(
            app.settings_dialog.draft.listen_port,
            app.settings.listen_port.to_string()
        );

        let mut effective = app.settings.clone();
        effective.listen_port = 7020;
        let _ = save_tx.send(Ok(effective.clone()));

        let ctx = egui::Context::default();
        render_frames(&ctx, &mut app, 1);
        assert_eq!(app.settings, effective);
        assert!(!app.settings_dialog.open);
        assert!(
            app.toasts
                .iter()
                .any(|toast| toast.text == t(strings::SETTINGS_SAVED) && !toast.is_error)
        );
    }

    #[test]
    fn confirm_delete_dispatches_one_remove_per_id_and_reports_errors() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let mut app = app_with_snapshot(Vec::new());
        app.confirm_delete(vec![TorrentId(1), TorrentId(2)], true);
        assert_eq!(app.pending_remove.len(), 2);

        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            app.poll_pending_remove();
            if app.pending_remove.is_empty() {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for remove receipts"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        // 会话中不存在这两个 id：每个回执都是错误并逐条 toast，不产生成功汇总。
        assert_eq!(app.toasts.len(), 2);
        assert!(app.toasts.iter().all(|toast| toast.is_error));
    }

    fn viewport_input_with_close() -> egui::RawInput {
        let mut viewport = egui::ViewportInfo::default();
        viewport.events.push(egui::ViewportEvent::Close);
        egui::RawInput {
            viewports: std::iter::once((egui::ViewportId::ROOT, viewport)).collect(),
            ..Default::default()
        }
    }

    fn collect_viewport_commands(
        ctx: &egui::Context,
        input: egui::RawInput,
        mut run: impl FnMut(&mut egui::Ui),
    ) -> Vec<egui::ViewportCommand> {
        let output = ctx.run_ui(input, |ui| run(ui));
        let commands = output
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .map(|viewport| viewport.commands.clone())
            .unwrap_or_default();
        output.drop_without_applying_deltas();
        commands
    }

    #[test]
    fn startup_prefill_opens_add_dialog() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let session = Session::new(SessionConfig::default());
        let client = SessionClient::spawn(session);
        let magnet = "magnet:?xt=urn:btih:ABCDEF".to_owned();
        let app = TorrentApp::new(
            client,
            SessionConfig::default(),
            Vec::new(),
            None,
            vec![StartupInput::Magnet(magnet.clone())],
            None,
        );
        assert!(app.add_dialog.open);
        assert_eq!(app.add_dialog.text_source, magnet);
        assert!(app.add_dialog.selected_file.is_none());
        assert!(app.startup_queue.is_empty());
    }

    #[test]
    fn torrent_startup_input_prefills_selected_file() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let session = Session::new(SessionConfig::default());
        let client = SessionClient::spawn(session);
        let file = std::path::PathBuf::from(r"C:\torrents\a.torrent");
        let app = TorrentApp::new(
            client,
            SessionConfig::default(),
            Vec::new(),
            None,
            vec![StartupInput::TorrentFile(file.clone())],
            None,
        );
        assert!(app.add_dialog.open);
        assert_eq!(app.add_dialog.selected_file.as_ref(), Some(&file));
        assert!(app.add_dialog.text_source.is_empty());
    }

    #[test]
    fn queued_startup_inputs_open_next_after_dialog_closes() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let session = Session::new(SessionConfig::default());
        let client = SessionClient::spawn(session);
        let mut app = TorrentApp::new(
            client,
            SessionConfig::default(),
            Vec::new(),
            None,
            vec![
                StartupInput::Magnet("magnet:?xt=urn:btih:1".to_owned()),
                StartupInput::Url("https://example.com/b.torrent".to_owned()),
            ],
            None,
        );
        assert!(app.add_dialog.open);
        assert_eq!(app.startup_queue.len(), 1);

        let ctx = egui::Context::default();
        app.add_dialog.open = false;
        render_frames(&ctx, &mut app, 1);
        assert!(app.add_dialog.open);
        assert_eq!(app.add_dialog.text_source, "https://example.com/b.torrent");
        assert!(app.startup_queue.is_empty());
    }

    #[test]
    fn forwarded_instance_args_restore_window_and_open_add_dialog() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let session = Session::new(SessionConfig::default());
        let client = SessionClient::spawn(session);
        let (sender, receiver) = std::sync::mpsc::channel();
        let mut app = TorrentApp::new(
            client,
            SessionConfig::default(),
            Vec::new(),
            None,
            Vec::new(),
            Some(receiver),
        );
        let ctx = egui::Context::default();
        sender
            .send(vec!["magnet:?xt=urn:btih:FF".to_owned()])
            .expect("send forwarded args");
        let commands =
            collect_viewport_commands(&ctx, egui::RawInput::default(), |ui| app.render(ui));
        assert!(app.add_dialog.open);
        assert_eq!(app.add_dialog.text_source, "magnet:?xt=urn:btih:FF");
        assert!(commands.contains(&egui::ViewportCommand::Visible(true)));
        assert!(commands.contains(&egui::ViewportCommand::Minimized(false)));
        assert!(commands.contains(&egui::ViewportCommand::Focus));
        assert!(!app.hidden_to_tray);
    }

    #[test]
    fn forwarded_empty_args_only_restore_window() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let session = Session::new(SessionConfig::default());
        let client = SessionClient::spawn(session);
        let (sender, receiver) = std::sync::mpsc::channel();
        let mut app = TorrentApp::new(
            client,
            SessionConfig::default(),
            Vec::new(),
            None,
            Vec::new(),
            Some(receiver),
        );
        let ctx = egui::Context::default();
        sender.send(Vec::new()).expect("send empty args");
        let commands =
            collect_viewport_commands(&ctx, egui::RawInput::default(), |ui| app.render(ui));
        assert!(!app.add_dialog.open);
        assert!(commands.contains(&egui::ViewportCommand::Visible(true)));
        assert!(commands.contains(&egui::ViewportCommand::Focus));
    }

    #[test]
    fn window_hide_decision_helpers() {
        // 托盘可用时：关闭请求 + 非退出 + 开启关闭到托盘 → 拦截隐藏。
        assert!(should_hide_on_close(true, false, true, true));
        assert!(!should_hide_on_close(true, true, true, true));
        assert!(!should_hide_on_close(true, false, false, true));
        assert!(!should_hide_on_close(false, false, true, true));
        // P1-08：托盘不可用时即使开启关闭到托盘也不拦截，直接退出，避免窗口被困。
        assert!(!should_hide_on_close(true, false, true, false));
        assert!(!should_hide_on_close(true, true, true, false));
        assert!(!should_hide_on_close(true, false, false, false));

        assert!(should_hide_on_minimize(true, true, false, false));
        assert!(!should_hide_on_minimize(true, true, true, false));
        assert!(!should_hide_on_minimize(true, false, false, false));
        assert!(!should_hide_on_minimize(true, true, false, true));
        assert!(!should_hide_on_minimize(false, true, false, false));

        assert!(should_hide_on_start(true, false));
        assert!(!should_hide_on_start(true, true));
        assert!(!should_hide_on_start(false, false));
    }

    #[test]
    fn close_requested_without_tray_does_not_cancel_close_even_when_close_to_tray() {
        // P1-08：无头测试中 tray 恒为 None（真实托盘需运行中的事件循环）。
        // 即使设置了 close_to_tray，托盘不可用时也不得 CancelClose/隐藏，
        // 否则窗口消失后没有托盘图标可恢复。托盘可用时的拦截决策由纯函数测试覆盖。
        let runtime = runtime();
        let _enter = runtime.enter();
        let session = Session::new(SessionConfig::default());
        let client = SessionClient::spawn(session);
        let mut settings = SessionConfig::default();
        settings.close_to_tray = true;
        let mut app = TorrentApp::new(client, settings, Vec::new(), None, Vec::new(), None);
        assert!(app.tray.is_none());
        let ctx = egui::Context::default();
        let commands =
            collect_viewport_commands(&ctx, viewport_input_with_close(), |ui| app.render(ui));
        assert!(!commands.contains(&egui::ViewportCommand::CancelClose));
        assert!(!commands.contains(&egui::ViewportCommand::Visible(false)));
        assert!(!app.hidden_to_tray);
    }

    #[test]
    fn tray_quit_sets_quitting_and_does_not_cancel_close() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let session = Session::new(SessionConfig::default());
        let client = SessionClient::spawn(session);
        let mut settings = SessionConfig::default();
        settings.close_to_tray = true;
        let mut app = TorrentApp::new(client, settings, Vec::new(), None, Vec::new(), None);
        let ctx = egui::Context::default();
        let quit_commands = collect_viewport_commands(&ctx, egui::RawInput::default(), |ui| {
            app.handle_tray_action(ui.ctx(), TrayAction::Quit);
        });
        assert!(app.quitting);
        assert!(quit_commands.contains(&egui::ViewportCommand::Close));

        let close_commands =
            collect_viewport_commands(&ctx, viewport_input_with_close(), |ui| app.render(ui));
        assert!(!close_commands.contains(&egui::ViewportCommand::CancelClose));
        assert!(!app.hidden_to_tray);
    }

    #[test]
    fn start_minimized_hides_on_first_frame_without_startup_input() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let session = Session::new(SessionConfig::default());
        let client = SessionClient::spawn(session);
        let mut settings = SessionConfig::default();
        settings.start_minimized = true;
        let mut app = TorrentApp::new(client, settings, Vec::new(), None, Vec::new(), None);
        let ctx = egui::Context::default();
        let first = collect_viewport_commands(&ctx, egui::RawInput::default(), |ui| app.render(ui));
        assert!(first.contains(&egui::ViewportCommand::Visible(false)));
        assert!(app.initial_visibility_applied);
        assert!(app.hidden_to_tray);

        let second =
            collect_viewport_commands(&ctx, egui::RawInput::default(), |ui| app.render(ui));
        assert!(!second.contains(&egui::ViewportCommand::Visible(false)));
    }

    #[test]
    fn start_minimized_keeps_window_visible_when_startup_input_opens_dialog() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let session = Session::new(SessionConfig::default());
        let client = SessionClient::spawn(session);
        let mut settings = SessionConfig::default();
        settings.start_minimized = true;
        let mut app = TorrentApp::new(
            client,
            settings,
            Vec::new(),
            None,
            vec![StartupInput::Magnet("magnet:?xt=urn:btih:1".to_owned())],
            None,
        );
        let ctx = egui::Context::default();
        let commands =
            collect_viewport_commands(&ctx, egui::RawInput::default(), |ui| app.render(ui));
        assert!(!commands.contains(&egui::ViewportCommand::Visible(false)));
        assert!(app.add_dialog.open);
        assert!(!app.hidden_to_tray);
    }

    #[test]
    fn minimize_to_tray_hides_once_and_restore_is_not_rehidden() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let session = Session::new(SessionConfig::default());
        let client = SessionClient::spawn(session);
        // 默认配置：minimize_to_tray = true，start_minimized = false。
        let mut app = TorrentApp::new(
            client,
            SessionConfig::default(),
            Vec::new(),
            None,
            Vec::new(),
            None,
        );
        let ctx = egui::Context::default();
        let minimized_input = || {
            let mut viewport = egui::ViewportInfo::default();
            viewport.minimized = Some(true);
            egui::RawInput {
                viewports: std::iter::once((egui::ViewportId::ROOT, viewport)).collect(),
                ..Default::default()
            }
        };
        let commands = collect_viewport_commands(&ctx, minimized_input(), |ui| app.render(ui));
        assert!(commands.contains(&egui::ViewportCommand::Visible(false)));
        assert!(app.hidden_to_tray);

        // 恢复窗口后视口仍报告最小化一帧：restore_pending 防止再次隐藏。
        let restore_commands = collect_viewport_commands(&ctx, egui::RawInput::default(), |ui| {
            app.handle_tray_action(ui.ctx(), TrayAction::Show);
        });
        assert!(restore_commands.contains(&egui::ViewportCommand::Visible(true)));
        assert!(restore_commands.contains(&egui::ViewportCommand::Minimized(false)));
        assert!(restore_commands.contains(&egui::ViewportCommand::Focus));
        let commands = collect_viewport_commands(&ctx, minimized_input(), |ui| app.render(ui));
        assert!(!commands.contains(&egui::ViewportCommand::Visible(false)));
        assert!(!app.hidden_to_tray);
        assert!(app.restore_pending);
        let _ = collect_viewport_commands(&ctx, egui::RawInput::default(), |ui| app.render(ui));
        assert!(!app.restore_pending);
    }

    #[test]
    fn settings_registry_notice_is_forwarded_to_toast() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let mut app = app_with_snapshot(Vec::new());
        app.settings_dialog.notice = Some(("注册完成".to_owned(), false));
        let ctx = egui::Context::default();
        render_frames(&ctx, &mut app, 1);
        assert!(app.settings_dialog.notice.is_none());
        assert!(
            app.toasts
                .iter()
                .any(|toast| toast.text == "注册完成" && !toast.is_error)
        );
    }

    #[test]
    fn maintenance_runs_once_when_logic_and_render_share_a_pass() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let session = Session::new(SessionConfig::default());
        let client = SessionClient::spawn(session);
        let (sender, receiver) = std::sync::mpsc::channel();
        let mut settings = SessionConfig::default();
        settings.close_to_tray = true;
        let mut app = TorrentApp::new(
            client,
            settings,
            Vec::new(),
            None,
            Vec::new(),
            Some(receiver),
        );
        let ctx = egui::Context::default();
        sender
            .send(vec!["magnet:?xt=urn:btih:CD".to_owned()])
            .expect("send forwarded args");

        // 模拟 eframe 的一个可见 pass：先 App::logic 再 App::ui。
        let commands = collect_viewport_commands(&ctx, viewport_input_with_close(), |ui| {
            app.logic_tick(ui.ctx());
            app.render(ui);
        });
        let count = |commands: &[egui::ViewportCommand], command: egui::ViewportCommand| {
            commands
                .iter()
                .filter(|candidate| **candidate == command)
                .count()
        };
        // P1-08：无头环境 tray=None，即使 close_to_tray=true 也不拦截关闭/隐藏。
        assert_eq!(count(&commands, egui::ViewportCommand::CancelClose), 0);
        assert_eq!(count(&commands, egui::ViewportCommand::Visible(false)), 0);
        // 转发参数在 logic 阶段处理一次：唤起窗口 + 打开添加对话框。
        assert_eq!(count(&commands, egui::ViewportCommand::Visible(true)), 1);
        assert_eq!(count(&commands, egui::ViewportCommand::Focus), 1);
        assert!(app.add_dialog.open);
        assert_eq!(app.add_dialog.text_source, "magnet:?xt=urn:btih:CD");
        // render 消费了 logic 置位的去重标志，同 pass 不重复执行维护。
        assert!(!app.maintenance_done_for_ui);

        // 下一个 pass 仍会执行维护（每 pass 一次，而不是永久跳过）：
        // 关闭请求在 tray=None 下依旧不被拦截，且通道已空不重复唤起。
        let commands = collect_viewport_commands(&ctx, viewport_input_with_close(), |ui| {
            app.logic_tick(ui.ctx());
            app.render(ui);
        });
        assert_eq!(count(&commands, egui::ViewportCommand::CancelClose), 0);
        assert_eq!(count(&commands, egui::ViewportCommand::Visible(false)), 0);
        assert_eq!(count(&commands, egui::ViewportCommand::Visible(true)), 0);
        assert_eq!(count(&commands, egui::ViewportCommand::Focus), 0);

        // 无头测试直接 render（无 logic）时每个新 pass 仍执行维护。
        sender.send(Vec::new()).expect("send empty args");
        let commands =
            collect_viewport_commands(&ctx, egui::RawInput::default(), |ui| app.render(ui));
        assert!(commands.contains(&egui::ViewportCommand::Visible(true)));
        assert!(commands.contains(&egui::ViewportCommand::Focus));
    }

    #[test]
    fn logic_only_tick_processes_forwarded_args_and_requests_wake() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let session = Session::new(SessionConfig::default());
        let client = SessionClient::spawn(session);
        let (sender, receiver) = std::sync::mpsc::channel();
        let mut app = TorrentApp::new(
            client,
            SessionConfig::default(),
            Vec::new(),
            None,
            Vec::new(),
            Some(receiver),
        );
        let ctx = egui::Context::default();
        sender
            .send(vec!["magnet:?xt=urn:btih:01".to_owned()])
            .expect("send forwarded args");
        let output = ctx.run_logic(&egui::RawInput::default(), |ctx| app.logic_tick(ctx));
        let commands = output
            .viewport_commands
            .get(&egui::ViewportId::ROOT)
            .cloned()
            .unwrap_or_default();
        assert!(commands.contains(&egui::ViewportCommand::Visible(true)));
        assert!(app.add_dialog.open);
        assert_eq!(app.add_dialog.text_source, "magnet:?xt=urn:btih:01");
        // 显式请求下一次轮询唤醒（隐藏/最小化时即使快照发布停止也会在间隔内重绘）。
        assert!(ctx.has_requested_repaint());

        // 连续 logic-only 调用（没有 ui 消耗去重标志）仍执行维护并处理新转发参数。
        sender
            .send(vec!["https://example.com/next.torrent".to_owned()])
            .expect("send forwarded args");
        let output = ctx.run_logic(&egui::RawInput::default(), |ctx| app.logic_tick(ctx));
        let commands = output
            .viewport_commands
            .get(&egui::ViewportId::ROOT)
            .cloned()
            .unwrap_or_default();
        assert!(commands.contains(&egui::ViewportCommand::Visible(true)));
        assert_eq!(app.startup_queue.len(), 1);
        assert!(ctx.has_requested_repaint());
    }

    // ------------------------------------------------------------------
    // UI-POLISH：托盘菜单扩展 / 全局快捷键 / 详情面板拖拽 / 窗口几何记忆
    // ------------------------------------------------------------------

    fn key_press(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    /// 在一次无头 pass 中直接驱动快捷键处理（不经过 render 的轮询，避免命令回执
    /// 被 poll_pending_ops 提前移除导致断言抖动）。
    fn run_shortcut_frame(
        app: &mut TorrentApp,
        ctx: &egui::Context,
        key: egui::Key,
        modifiers: egui::Modifiers,
    ) {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1120.0, 720.0),
            )),
            events: vec![key_press(key, modifiers)],
            ..Default::default()
        };
        let output = ctx.run_ui(input, |ui| app.handle_shortcuts(ui.ctx()));
        output.drop_without_applying_deltas();
    }

    #[test]
    fn tray_add_action_shows_window_then_opens_add_dialog() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let mut app = app_with_snapshot(Vec::new());
        let ctx = egui::Context::default();
        let commands = collect_viewport_commands(&ctx, egui::RawInput::default(), |ui| {
            app.handle_tray_action(ui.ctx(), TrayAction::Add);
        });
        assert!(app.add_dialog.open, "添加任务动作应打开添加对话框");
        assert!(commands.contains(&egui::ViewportCommand::Visible(true)));
        assert!(commands.contains(&egui::ViewportCommand::Focus));
    }

    #[test]
    fn tray_start_all_and_pause_all_dispatch_commands_to_snapshot() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let mut app = app_with_snapshot(vec![
            status(1, TorrentState::Paused, "paused"),
            status(2, TorrentState::Downloading, "downloading"),
            status(3, TorrentState::Failed, "failed"),
        ]);
        let ctx = egui::Context::default();

        // 全部开始：仅 Paused/Failed（id 1、3）实际下发 resume。
        collect_viewport_commands(&ctx, egui::RawInput::default(), |ui| {
            app.handle_tray_action(ui.ctx(), TrayAction::StartAll);
        });
        assert_eq!(app.pending_ops.len(), 2);

        // 全部暂停：对快照中全部 3 个任务下发 pause。
        collect_viewport_commands(&ctx, egui::RawInput::default(), |ui| {
            app.handle_tray_action(ui.ctx(), TrayAction::PauseAll);
        });
        assert_eq!(app.pending_ops.len(), 5);
    }

    #[test]
    fn ctrl_a_shortcut_selects_all_visible_tasks() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let mut app = app_with_snapshot(vec![
            status(1, TorrentState::Downloading, "a"),
            status(2, TorrentState::Paused, "b"),
            status(3, TorrentState::Completed, "c"),
        ]);
        let ctx = egui::Context::default();

        run_shortcut_frame(
            &mut app,
            &ctx,
            egui::Key::A,
            egui::Modifiers::COMMAND,
        );
        assert_eq!(app.selection.len(), 3);

        // 过滤到“下载中”后，Ctrl+A 只选当前可见任务。
        app.set_filter(StatusFilter::Downloading);
        app.selection.clear();
        run_shortcut_frame(
            &mut app,
            &ctx,
            egui::Key::A,
            egui::Modifiers::COMMAND,
        );
        assert_eq!(
            app.selection.iter().copied().collect::<Vec<_>>(),
            vec![TorrentId(1)]
        );
    }

    #[test]
    fn delete_shortcut_opens_confirm_for_selected_tasks() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let mut app = app_with_snapshot(vec![
            status(1, TorrentState::Paused, "a"),
            status(2, TorrentState::Paused, "b"),
        ]);
        app.selection
            .select_all(&[TorrentId(1), TorrentId(2)]);
        let ctx = egui::Context::default();

        run_shortcut_frame(&mut app, &ctx, egui::Key::Delete, egui::Modifiers::NONE);

        let state = app
            .delete_confirm
            .as_ref()
            .expect("Delete 快捷键应打开删除确认");
        assert_eq!(state.ids, vec![TorrentId(1), TorrentId(2)]);
    }

    #[test]
    fn space_shortcut_toggles_pause_and_resume() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let mut app = app_with_snapshot(vec![
            status(1, TorrentState::Downloading, "busy"),
            status(2, TorrentState::Paused, "sleeping"),
        ]);
        let ctx = egui::Context::default();

        // 选中运行态任务：Space → 暂停。
        app.selection.select_all(&[TorrentId(1)]);
        run_shortcut_frame(&mut app, &ctx, egui::Key::Space, egui::Modifiers::NONE);
        assert_eq!(app.pending_ops.len(), 1);

        // 选中暂停态任务：Space → 开始（resume）。
        app.selection.select_all(&[TorrentId(2)]);
        run_shortcut_frame(&mut app, &ctx, egui::Key::Space, egui::Modifiers::NONE);
        assert_eq!(app.pending_ops.len(), 2);
    }

    #[test]
    fn ctrl_n_and_ctrl_comma_open_dialogs() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let mut app = app_with_snapshot(Vec::new());
        let ctx = egui::Context::default();

        run_shortcut_frame(&mut app, &ctx, egui::Key::N, egui::Modifiers::COMMAND);
        assert!(app.add_dialog.open, "Ctrl+N 应打开添加对话框");

        // 关闭添加对话框后再测设置快捷键。
        app.add_dialog.open = false;
        run_shortcut_frame(
            &mut app,
            &ctx,
            egui::Key::Comma,
            egui::Modifiers::COMMAND,
        );
        assert!(app.settings_dialog.open, "Ctrl+, 应打开设置对话框");
    }

    #[test]
    fn shortcuts_are_ignored_while_dialog_open() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let mut app = app_with_snapshot(vec![
            status(1, TorrentState::Paused, "a"),
            status(2, TorrentState::Paused, "b"),
            status(3, TorrentState::Paused, "c"),
        ]);
        app.add_dialog.open = true;
        let ctx = egui::Context::default();

        run_shortcut_frame(
            &mut app,
            &ctx,
            egui::Key::A,
            egui::Modifiers::COMMAND,
        );
        assert!(app.selection.is_empty(), "对话框打开时 Ctrl+A 不应生效");
    }

    #[test]
    fn shortcuts_allowed_gate_requires_no_dialog_and_no_text_focus() {
        assert!(shortcuts_allowed(false, false));
        assert!(!shortcuts_allowed(true, false));
        assert!(!shortcuts_allowed(false, true));
        assert!(!shortcuts_allowed(true, true));
    }

    #[test]
    fn escape_clears_selection_when_no_dialog_open() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let mut app = app_with_snapshot(vec![
            status(1, TorrentState::Paused, "a"),
            status(2, TorrentState::Downloading, "b"),
        ]);
        app.selection.select_all(&[TorrentId(1), TorrentId(2)]);
        let ctx = egui::Context::default();

        run_shortcut_frame(&mut app, &ctx, egui::Key::Escape, egui::Modifiers::NONE);
        assert!(app.selection.is_empty(), "Esc 应清空当前选择集");
    }

    #[test]
    fn escape_does_not_clear_selection_while_dialog_open() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let mut app = app_with_snapshot(vec![status(1, TorrentState::Paused, "a")]);
        app.selection.select_all(&[TorrentId(1)]);
        // 对话框打开时快捷键门控直接返回，Esc 归 dialogs.rs，选择集不得被清空。
        app.add_dialog.open = true;
        let ctx = egui::Context::default();

        run_shortcut_frame(&mut app, &ctx, egui::Key::Escape, egui::Modifiers::NONE);
        assert_eq!(app.selection.len(), 1);
    }

    #[test]
    fn escape_does_not_clear_selection_when_keyboard_focused() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let mut app = app_with_snapshot(vec![status(1, TorrentState::Paused, "a")]);
        app.selection.select_all(&[TorrentId(1)]);
        let ctx = egui::Context::default();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1120.0, 720.0),
            )),
            events: vec![key_press(egui::Key::Escape, egui::Modifiers::NONE)],
            ..Default::default()
        };
        let output = ctx.run_ui(input, |ui| {
            // 在同一帧闭包内、快捷键处理前请求焦点，模拟文本输入控件持有键盘焦点
            // （代码库约定：等价于 ctx.egui_wants_keyboard_input()）。
            ui.ctx()
                .memory_mut(|memory| memory.request_focus(egui::Id::unique("test_text_input_focus")));
            app.handle_shortcuts(ui.ctx());
        });
        output.drop_without_applying_deltas();
        assert_eq!(app.selection.len(), 1, "文本输入焦点下 Esc 不应清空选择");
    }

    #[test]
    fn details_panel_close_hides_and_reopens_on_focus_change() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let mut app = app_with_snapshot(vec![
            status(1, TorrentState::Downloading, "one"),
            status(2, TorrentState::Paused, "two"),
        ]);
        let ids = [TorrentId(1), TorrentId(2)];
        app.selection.click(TorrentId(1), &ids, SelectModifiers::default());
        app.update_details();
        assert_eq!(app.details_id, Some(TorrentId(1)));
        assert!(!app.details_hidden);

        // 关闭面板：隐藏标志置位，但 details_id 与选择集保留。
        app.close_details_panel();
        assert!(app.details_hidden);
        assert_eq!(app.details_id, Some(TorrentId(1)));
        assert_eq!(app.selection.len(), 1);

        // 焦点未变时再次维护不会自动展开（避免下一帧把用户关闭的面板冲掉）。
        app.update_details();
        assert!(app.details_hidden);
        assert_eq!(app.details_id, Some(TorrentId(1)));

        // 切换到另一个任务：焦点变化自动复位展开。
        app.selection.click(TorrentId(2), &ids, SelectModifiers::default());
        app.update_details();
        assert!(!app.details_hidden);
        assert_eq!(app.details_id, Some(TorrentId(2)));

        // 清空选择：焦点消失，同样复位且 details_id 置空。
        app.selection.clear();
        app.update_details();
        assert!(!app.details_hidden);
        assert_eq!(app.details_id, None);
    }

    #[test]
    fn details_height_resize_clamps_and_defaults() {
        // 底部面板向上拖（delta_y 为负）高度增大。
        assert_eq!(resize_details_height(230.0, -100.0), 330.0);
        // 向下拖高度减小。
        assert_eq!(resize_details_height(230.0, 100.0), 130.0);
        // 上下限裁剪。
        assert_eq!(resize_details_height(120.0, -500.0), DETAILS_MAX_HEIGHT);
        assert_eq!(resize_details_height(520.0, 500.0), DETAILS_MIN_HEIGHT);
        // 双击恢复的默认值保持 230。
        assert_eq!(DETAILS_PANEL_HEIGHT, 230.0);
    }

    #[test]
    fn selection_actions_reflect_selected_states() {
        let snapshot = SessionSnapshot {
            torrents: vec![
                status(1, TorrentState::Completed, "done"),
                status(2, TorrentState::Paused, "paused"),
                status(3, TorrentState::Failed, "failed"),
                status(4, TorrentState::Queued, "queued"),
                status(5, TorrentState::Downloading, "downloading"),
                status(6, TorrentState::Checking, "checking"),
            ],
            ..Default::default()
        };
        let ids = |ns: &[u64]| ns.iter().map(|n| TorrentId(*n)).collect::<Vec<_>>();

        // 空选择：所有动作都不可用。
        assert_eq!(
            selection_actions(&[], &snapshot),
            SelectionActions::default()
        );
        // 全已完成：开始/暂停无意义，但可重新校验。
        assert_eq!(
            selection_actions(&ids(&[1]), &snapshot),
            SelectionActions {
                can_resume: false,
                can_pause: false,
                can_recheck: true
            }
        );
        // Paused/Failed 可开始与重新校验，不可暂停。
        assert_eq!(
            selection_actions(&ids(&[2]), &snapshot),
            SelectionActions {
                can_resume: true,
                can_pause: false,
                can_recheck: true
            }
        );
        assert_eq!(
            selection_actions(&ids(&[3]), &snapshot),
            SelectionActions {
                can_resume: true,
                can_pause: false,
                can_recheck: true
            }
        );
        // Queued/Downloading 可暂停与重新校验。
        assert_eq!(
            selection_actions(&ids(&[4]), &snapshot),
            SelectionActions {
                can_resume: false,
                can_pause: true,
                can_recheck: true
            }
        );
        assert_eq!(
            selection_actions(&ids(&[5]), &snapshot),
            SelectionActions {
                can_resume: false,
                can_pause: true,
                can_recheck: true
            }
        );
        // Checking 可暂停，但重新校验与开始不可用。
        assert_eq!(
            selection_actions(&ids(&[6]), &snapshot),
            SelectionActions {
                can_resume: false,
                can_pause: true,
                can_recheck: false
            }
        );
        // 混合：暂停/下载组合三个动作都可用。
        assert_eq!(
            selection_actions(&ids(&[2, 5]), &snapshot),
            SelectionActions {
                can_resume: true,
                can_pause: true,
                can_recheck: true
            }
        );
        // 已完成 + 暂停：可开始与重新校验。
        assert_eq!(
            selection_actions(&ids(&[1, 2]), &snapshot),
            SelectionActions {
                can_resume: true,
                can_pause: false,
                can_recheck: true
            }
        );
        // Checking + 已完成：可暂停且至少一项可重新校验（已完成项）。
        assert_eq!(
            selection_actions(&ids(&[6, 1]), &snapshot),
            SelectionActions {
                can_resume: false,
                can_pause: true,
                can_recheck: true
            }
        );
        // 快照中不存在的 id 被忽略（不贡献动作）。
        assert_eq!(
            selection_actions(&ids(&[99]), &snapshot),
            SelectionActions::default()
        );
    }

    #[test]
    fn recheck_selection_and_table_action_skip_checking_tasks() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let mut app = app_with_snapshot(vec![
            status(1, TorrentState::Checking, "checking"),
            status(2, TorrentState::Paused, "paused"),
            status(3, TorrentState::Completed, "done"),
        ]);

        // 工具栏重新校验：跳过 Checking，仅对 Paused/Completed 下发（2 条）。
        app.recheck_selected(&[TorrentId(1), TorrentId(2), TorrentId(3)]);
        assert_eq!(app.pending_ops.len(), 2);

        // 右键/表格动作：Recheck 同样跳过 Checking。
        app.handle_table_action(TableAction::Recheck(TorrentId(1)));
        assert_eq!(app.pending_ops.len(), 2);
        app.handle_table_action(TableAction::Recheck(TorrentId(2)));
        assert_eq!(app.pending_ops.len(), 3);

        // resume 仍只对 Paused/Failed 生效（Checking 不可恢复）。
        app.resume_selected(&[TorrentId(1)]);
        assert_eq!(app.pending_ops.len(), 3);

        // Space 切换：Checking 属活动任务，触发暂停。
        app.toggle_selected(&[TorrentId(1)]);
        assert_eq!(app.pending_ops.len(), 4);
    }

    #[test]
    fn headless_app_does_not_attach_window_store() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let app = app_with_snapshot(Vec::new());
        assert!(
            app.window_store.is_none(),
            "wake=None 的无头测试路径不得挂载窗口几何存储（绝不触盘）"
        );
    }

    fn unique_geom_test_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rust_torrent_ui_{tag}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn window_store_persists_on_screen_geometry_and_corrects_off_screen() {
        let dir = unique_geom_test_dir("store");

        // 屏幕内几何：首帧校验通过，flush 后落盘。
        let mut store = WindowStore::new(dir.clone(), None);
        let ctx = egui::Context::default();
        let mut viewport = egui::ViewportInfo::default();
        viewport.monitor_size = Some(egui::vec2(1920.0, 1080.0));
        viewport.outer_rect = Some(egui::Rect::from_min_size(
            egui::pos2(100.0, 100.0),
            egui::vec2(1120.0, 720.0),
        ));
        let input = egui::RawInput {
            viewports: std::iter::once((egui::ViewportId::ROOT, viewport)).collect(),
            ..Default::default()
        };
        let commands = collect_viewport_commands(&ctx, input, |ui| store.update(ui.ctx()));
        // egui 首帧会自发 SetTheme 命令，这里只断言没有窗口纠正命令。
        let correction: Vec<_> = commands
            .iter()
            .filter(|cmd| {
                matches!(
                    cmd,
                    egui::ViewportCommand::Maximized(_)
                        | egui::ViewportCommand::InnerSize(_)
                        | egui::ViewportCommand::OuterPosition(_)
                )
            })
            .collect();
        assert!(correction.is_empty(), "屏幕内几何不应触发纠正命令: {correction:?}");
        store.flush();
        let loaded = window_geometry::load(&dir).expect("几何应已落盘");
        assert_eq!(loaded.width, 1120.0);
        assert_eq!(loaded.height, 720.0);
        assert_eq!(loaded.x, 100);
        assert_eq!(loaded.y, 100);

        // 屏幕外几何：首帧发出取消最大化/恢复默认尺寸/居中命令。
        let mut off_screen = WindowStore::new(dir.clone(), None);
        let ctx2 = egui::Context::default();
        let mut off_viewport = egui::ViewportInfo::default();
        off_viewport.monitor_size = Some(egui::vec2(1920.0, 1080.0));
        off_viewport.outer_rect = Some(egui::Rect::from_min_size(
            egui::pos2(3000.0, 3000.0),
            egui::vec2(1120.0, 720.0),
        ));
        let off_input = egui::RawInput {
            viewports: std::iter::once((egui::ViewportId::ROOT, off_viewport)).collect(),
            ..Default::default()
        };
        let commands = collect_viewport_commands(&ctx2, off_input, |ui| {
            off_screen.update(ui.ctx())
        });
        assert!(commands.contains(&egui::ViewportCommand::Maximized(false)));
        assert!(commands.contains(&egui::ViewportCommand::InnerSize(egui::vec2(
            1120.0, 720.0
        ))));
        assert!(commands.contains(&egui::ViewportCommand::OuterPosition(egui::pos2(
            400.0, 180.0
        ))));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn real_close_request_flushes_pending_window_geometry() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let mut app = app_with_snapshot(Vec::new());
        let dir = unique_geom_test_dir("closeflush");
        app.attach_window_store(dir.clone(), None);
        let ctx = egui::Context::default();

        let viewport_input = |close_requested: bool| {
            let mut viewport = egui::ViewportInfo {
                monitor_size: Some(egui::vec2(1920.0, 1080.0)),
                outer_rect: Some(egui::Rect::from_min_size(
                    egui::pos2(120.0, 90.0),
                    egui::vec2(1280.0, 800.0),
                )),
                ..Default::default()
            };
            if close_requested {
                viewport.events.push(egui::ViewportEvent::Close);
            }
            egui::RawInput {
                viewports: std::iter::once((egui::ViewportId::ROOT, viewport)).collect(),
                ..Default::default()
            }
        };

        // 预热一帧：store 记录待保存几何（防抖窗口内尚未写盘）。
        collect_viewport_commands(&ctx, viewport_input(false), |ui| app.render(ui));
        assert!(window_geometry::load(&dir).is_none(), "防抖期内不应提前落盘");

        // 关闭帧（未启用关闭到托盘）：不取消关闭，且立即 flush 最后一次几何。
        let commands = collect_viewport_commands(&ctx, viewport_input(true), |ui| {
            app.render(ui)
        });
        assert!(
            !commands.contains(&egui::ViewportCommand::CancelClose),
            "直接关闭不应被托盘拦截"
        );
        let loaded = window_geometry::load(&dir).expect("真实关闭时应立即落盘几何");
        assert_eq!(loaded.width, 1280.0);
        assert_eq!(loaded.height, 800.0);
        assert_eq!(loaded.x, 120);
        assert_eq!(loaded.y, 90);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 渲染一帧并收集绘制文本（用于验证 qBittorrent 风格各区域的实际显示内容）。
    fn collect_app_texts(
        ctx: &egui::Context,
        app: &mut TorrentApp,
        width: f32,
        height: f32,
    ) -> Vec<String> {
        fn walk(shape: &egui::Shape, out: &mut Vec<String>) {
            match shape {
                egui::Shape::Text(text) => out.push(text.galley.text().to_owned()),
                egui::Shape::Vec(shapes) => {
                    for shape in shapes {
                        walk(shape, out);
                    }
                }
                _ => {}
            }
        }
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(width, height),
            )),
            ..Default::default()
        };
        let output = ctx.run_ui(input, |ui| app.render(ui));
        let mut texts = Vec::new();
        for clipped in &output.shapes {
            walk(&clipped.shape, &mut texts);
        }
        output.drop_without_applying_deltas();
        texts
    }

    #[test]
    fn qbt_chrome_renders_menu_filterbar_and_status_parts_toggleable() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let mut app = app_with_snapshot(vec![
            status(1, TorrentState::Downloading, "one"),
            status(2, TorrentState::Completed, "two"),
        ]);
        let ctx = egui::Context::default();
        // 预热一帧完成布局，再收集第二帧文本。
        let _ = collect_app_texts(&ctx, &mut app, 1120.0, 720.0);
        let texts = collect_app_texts(&ctx, &mut app, 1120.0, 720.0);
        let dht_label = strings::dht_nodes_label(0);
        for expected in [
            t_static(strings::MENU_FILE),
            t_static(strings::MENU_EDIT),
            t_static(strings::MENU_VIEW),
            t_static(strings::MENU_TOOLS),
            t_static(strings::MENU_HELP),
            t_static(strings::FILTER_SECTION_TRACKERS),
            dht_label.as_str(),
            t_static(strings::SEARCH_FILTER_HINT),
            t_static(strings::SEARCH_FIELD_LABEL),
        ]
        .map(str::to_owned)
        .iter()
        .map(String::as_str)
        {
            assert!(
                texts.iter().any(|text| text == expected),
                "missing {expected:?} in rendered app texts: {texts:?}"
            );
        }
        // 主窗口页签：“传输 (N)”与“RSS (0)”。
        for expected in [
            strings::tab_count_label(&t(strings::TAB_TRANSFER), 2),
            strings::tab_count_label(&t(strings::TAB_RSS), 0),
        ] {
            assert!(
                texts.iter().any(|text| *text == expected),
                "missing tab label {expected:?} in rendered app texts"
            );
        }

        // 视图开关关闭后对应区域不再渲染，菜单栏仍在。
        app.view_toggles.search_filter = false;
        app.view_toggles.status_bar = false;
        app.view_toggles.filters = false;
        let _ = collect_app_texts(&ctx, &mut app, 1120.0, 720.0);
        let texts = collect_app_texts(&ctx, &mut app, 1120.0, 720.0);
        for hidden in [
            t_static(strings::SEARCH_FILTER_HINT),
            dht_label.as_str(),
            t_static(strings::FILTER_SECTION_TRACKERS),
        ] {
            assert!(
                !texts.iter().any(|text| text == hidden),
                "{hidden:?} should be hidden when its view toggle is off"
            );
        }
        assert!(texts.iter().any(|text| text == t_static(strings::MENU_FILE)));
    }

    #[test]
    fn menu_actions_dispatch_to_app_state() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let mut app = app_with_snapshot(vec![
            status(1, TorrentState::Paused, "paused"),
            status(2, TorrentState::Downloading, "busy"),
            status(3, TorrentState::Completed, "done"),
        ]);
        let ctx = egui::Context::default();

        // 全选/全不选作用于当前可见任务。
        app.handle_menu_action(&ctx, MenuAction::SelectAll);
        assert_eq!(app.selection.len(), 3);
        app.handle_menu_action(&ctx, MenuAction::SelectNone);
        assert!(app.selection.is_empty());

        // 开始/暂停/重新校验/删除对选中任务下发命令或打开确认。
        app.handle_menu_action(&ctx, MenuAction::SelectAll);
        let before = app.pending_ops.len();
        app.handle_menu_action(&ctx, MenuAction::Resume);
        assert_eq!(app.pending_ops.len(), before + 1);
        app.handle_menu_action(&ctx, MenuAction::Pause);
        assert_eq!(app.pending_ops.len(), before + 4);
        app.handle_menu_action(&ctx, MenuAction::Recheck);
        assert_eq!(app.pending_ops.len(), before + 7);
        app.handle_menu_action(&ctx, MenuAction::Delete);
        assert_eq!(
            app.delete_confirm.as_ref().map(|state| state.ids.clone()),
            Some(vec![TorrentId(1), TorrentId(2), TorrentId(3)])
        );
        app.delete_confirm = None;

        // 添加文件/链接、选项、关于对话框与视图显隐切换。
        app.add_dialog.open = false;
        app.handle_menu_action(&ctx, MenuAction::AddFile);
        assert!(app.add_dialog.open);
        app.add_dialog.open = false;
        app.url_dialog.open = false;
        app.handle_menu_action(&ctx, MenuAction::AddLink);
        assert!(app.url_dialog.open);
        app.url_dialog.open = false;
        app.settings_dialog.open = false;
        app.handle_menu_action(&ctx, MenuAction::Options);
        assert!(app.settings_dialog.open);
        app.settings_dialog.open = false;
        app.handle_menu_action(&ctx, MenuAction::About);
        assert!(app.about_open);

        let defaults = ViewToggles::default();
        app.handle_menu_action(&ctx, MenuAction::ToggleToolbar);
        assert_eq!(app.view_toggles.toolbar, !defaults.toolbar);
        app.handle_menu_action(&ctx, MenuAction::ToggleStatusBar);
        assert_eq!(app.view_toggles.status_bar, !defaults.status_bar);
        app.handle_menu_action(&ctx, MenuAction::ToggleFilters);
        assert_eq!(app.view_toggles.filters, !defaults.filters);
        app.handle_menu_action(&ctx, MenuAction::ToggleSearch);
        assert_eq!(app.view_toggles.search_filter, !defaults.search_filter);
        app.handle_menu_action(&ctx, MenuAction::ToggleDetails);
        assert_eq!(app.view_toggles.details, !defaults.details);

        // 详情页签栏关闭动作隐藏详情面板。
        assert!(!app.details_hidden);
        app.handle_details_action(DetailsAction::ClosePanel);
        assert!(app.details_hidden);

        // 退出：置退出标志并请求关闭视口。
        app.handle_menu_action(&ctx, MenuAction::Exit);
        assert!(app.quitting);
    }

    /// 渲染一帧并收集绘制文本及其矩形（用于定位可点击文本并模拟指针交互）。
    fn collect_app_text_rects(
        ctx: &egui::Context,
        app: &mut TorrentApp,
        width: f32,
        height: f32,
    ) -> Vec<(String, egui::Rect)> {
        fn walk(shape: &egui::Shape, out: &mut Vec<(String, egui::Rect)>) {
            match shape {
                egui::Shape::Text(text) => {
                    out.push((text.galley.text().to_owned(), text.visual_bounding_rect()));
                }
                egui::Shape::Vec(shapes) => {
                    for shape in shapes {
                        walk(shape, out);
                    }
                }
                _ => {}
            }
        }
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(width, height),
            )),
            ..Default::default()
        };
        let output = ctx.run_ui(input, |ui| app.render(ui));
        let mut rects = Vec::new();
        for clipped in &output.shapes {
            walk(&clipped.shape, &mut rects);
        }
        output.drop_without_applying_deltas();
        rects
    }

    #[test]
    fn main_tabs_switch_between_transfer_list_rss_panel_and_log_panel() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let mut app = app_with_snapshot(vec![status(1, TorrentState::Downloading, "one")]);
        let ctx = egui::Context::default();
        assert_eq!(app.active_tab, MainTab::Transfer);
        // 预热两帧建立页签栏布局。
        let _ = collect_app_text_rects(&ctx, &mut app, 1120.0, 720.0);
        let rects = collect_app_text_rects(&ctx, &mut app, 1120.0, 720.0);
        let texts: Vec<String> = rects.iter().map(|(text, _)| text.clone()).collect();
        assert!(
            texts
                .iter()
                .any(|text| text == &strings::tab_count_label(&t(strings::TAB_TRANSFER), 1)),
            "missing transfer tab label: {texts:?}"
        );
        assert!(
            texts
                .iter()
                .any(|text| text == &strings::tab_count_label(&t(strings::TAB_RSS), 0)),
            "missing RSS tab label: {texts:?}"
        );
        assert!(
            texts
                .iter()
                .any(|text| text == &strings::tab_count_label(&t(strings::TAB_LOGS), 0)),
            "missing log tab label: {texts:?}"
        );
        // 初始为传输页签：渲染任务表，不渲染 RSS 面板。
        assert!(texts.iter().any(|text| text == t_static(strings::COL_SIZE)));
        assert!(!texts.iter().any(|text| text == t_static(strings::RSS_ITEMS)));

        // 点击 RSS 页签：切换到 RSS 面板（订阅 / 规则 / 条目），隐藏任务表。
        let rss_label = strings::tab_count_label(&t(strings::TAB_RSS), 0);
        let rss_pos = rects
            .iter()
            .rev()
            .find(|(text, _)| *text == rss_label)
            .map(|(_, rect)| rect.center())
            .expect("RSS tab rect");
        click_app_at(
            &ctx,
            &mut app,
            rss_pos,
            egui::PointerButton::Primary,
            egui::Modifiers::NONE,
            1120.0,
            720.0,
        );
        assert_eq!(app.active_tab, MainTab::Rss);
        let _ = collect_app_text_rects(&ctx, &mut app, 1120.0, 720.0);
        let rects = collect_app_text_rects(&ctx, &mut app, 1120.0, 720.0);
        let texts: Vec<String> = rects.iter().map(|(text, _)| text.clone()).collect();
        assert!(
            texts.iter().any(|text| text == t_static(strings::RSS_ITEMS)),
            "missing RSS items label: {texts:?}"
        );
        assert!(texts.iter().any(|text| text == t_static(strings::RSS_FEEDS)));
        // 任务表头与任务行均不渲染（工具栏搜索字段“名称”与表头同名，故用列名/行名断言）。
        assert!(!texts.iter().any(|text| text == t_static(strings::COL_SIZE)));
        assert!(!texts.iter().any(|text| text == "one"));

        // 点击“日志”页签：切换到日志面板（级别 / 关键字 / 任务过滤）。
        let log_label = strings::tab_count_label(&t(strings::TAB_LOGS), 0);
        let log_pos = rects
            .iter()
            .rev()
            .find(|(text, _)| *text == log_label)
            .map(|(_, rect)| rect.center())
            .expect("log tab rect");
        click_app_at(
            &ctx,
            &mut app,
            log_pos,
            egui::PointerButton::Primary,
            egui::Modifiers::NONE,
            1120.0,
            720.0,
        );
        assert_eq!(app.active_tab, MainTab::Logs);
        let _ = collect_app_text_rects(&ctx, &mut app, 1120.0, 720.0);
        let rects = collect_app_text_rects(&ctx, &mut app, 1120.0, 720.0);
        let texts: Vec<String> = rects.iter().map(|(text, _)| text.clone()).collect();
        assert!(texts.iter().any(|text| text == t_static(strings::LOG_LEVEL)));
        assert!(!texts.iter().any(|text| text == t_static(strings::RSS_ITEMS)));

        // 点击回“传输”页签：恢复任务表。
        let transfer_label = strings::tab_count_label(&t(strings::TAB_TRANSFER), 1);
        let transfer_pos = rects
            .iter()
            .rev()
            .find(|(text, _)| *text == transfer_label)
            .map(|(_, rect)| rect.center())
            .expect("transfer tab rect");
        click_app_at(
            &ctx,
            &mut app,
            transfer_pos,
            egui::PointerButton::Primary,
            egui::Modifiers::NONE,
            1120.0,
            720.0,
        );
        assert_eq!(app.active_tab, MainTab::Transfer);
        let _ = collect_app_text_rects(&ctx, &mut app, 1120.0, 720.0);
        let rects = collect_app_text_rects(&ctx, &mut app, 1120.0, 720.0);
        let texts: Vec<String> = rects.iter().map(|(text, _)| text.clone()).collect();
        assert!(texts.iter().any(|text| text == t_static(strings::COL_SIZE)));
        assert!(texts.iter().any(|text| text == "one"));
        assert!(!texts.iter().any(|text| text == t_static(strings::RSS_ITEMS)));
    }

    #[test]
    fn toolbar_add_link_opens_url_dialog_and_add_file_opens_add_dialog() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let mut app = app_with_snapshot(Vec::new());
        let ctx = egui::Context::default();

        // 预热一帧建立工具栏布局。
        run_app_frame(&ctx, &mut app, Vec::new(), 1120.0, 720.0);
        super::super::toolbar::probe::start();
        run_app_frame(&ctx, &mut app, Vec::new(), 1120.0, 720.0);
        let rects = super::super::toolbar::probe::take().expect("toolbar rects");
        let pos_of = |target: ToolbarAction| {
            rects
                .iter()
                .rev()
                .find(|(action, _)| *action == target)
                .map(|(_, rect)| rect.center())
                .unwrap_or_else(|| panic!("missing toolbar button {target:?}"))
        };

        click_app_at(
            &ctx,
            &mut app,
            pos_of(ToolbarAction::AddLink),
            egui::PointerButton::Primary,
            egui::Modifiers::NONE,
            1120.0,
            720.0,
        );
        assert!(app.url_dialog.open, "AddLink should open the URL dialog");
        assert!(!app.add_dialog.open);
        app.url_dialog.open = false;

        click_app_at(
            &ctx,
            &mut app,
            pos_of(ToolbarAction::AddFile),
            egui::PointerButton::Primary,
            egui::Modifiers::NONE,
            1120.0,
            720.0,
        );
        assert!(app.add_dialog.open, "AddFile should open the add dialog");
        assert!(!app.url_dialog.open);
    }

    #[test]
    fn secondary_windows_open_centered_in_main_window() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let mut app = app_with_snapshot(vec![status(1, TorrentState::Downloading, "one")]);
        let ctx = egui::Context::default();
        let width = 1120.0;
        let height = 720.0;
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, height));
        let assert_centered = |label: &str, rect: Option<egui::Rect>| {
            let rect = rect.unwrap_or_else(|| panic!("{label} area rect missing"));
            assert!(
                (rect.center().x - screen.center().x).abs() <= 1.0
                    && (rect.center().y - screen.center().y).abs() <= 1.0,
                "{label} not centered: {rect:?} vs screen {screen:?}"
            );
        };

        // 关于窗口。
        app.about_open = true;
        for _ in 0..5 {
            run_app_frame(&ctx, &mut app, Vec::new(), width, height);
        }
        let about_id = super::super::menubar::about_dialog_id();
        assert_centered("about", ctx.memory(|memory| memory.area_rect(about_id)));
        app.about_open = false;
        run_app_frame(&ctx, &mut app, Vec::new(), width, height);

        // 从 URL 下载窗口。
        app.url_dialog.open_new();
        for _ in 0..4 {
            run_app_frame(&ctx, &mut app, Vec::new(), width, height);
        }
        let url_id = super::super::dialogs::url_dialog_id();
        assert_centered("url", ctx.memory(|memory| memory.area_rect(url_id)));
        app.url_dialog.open = false;
        run_app_frame(&ctx, &mut app, Vec::new(), width, height);

        // 删除确认模态框。
        app.delete_confirm = Some(DeleteConfirmState {
            ids: vec![TorrentId(1)],
            delete_files: false,
        });
        for _ in 0..4 {
            run_app_frame(&ctx, &mut app, Vec::new(), width, height);
        }
        let delete_id = egui::Id::unique("rust_torrent_delete_confirm");
        assert_centered(
            "delete confirm",
            ctx.memory(|memory| memory.area_rect(delete_id)),
        );
    }

    #[test]
    fn url_dialog_counts_as_open_dialog_for_shortcuts() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let mut app = app_with_snapshot(vec![status(1, TorrentState::Downloading, "one")]);
        app.url_dialog.open_new();
        assert!(app.any_dialog_open());
        let ctx = egui::Context::default();
        // 对话框打开时 Ctrl+N 被忽略（不会叠加打开添加对话框）。
        run_shortcut_frame(&mut app, &ctx, egui::Key::N, egui::Modifiers::COMMAND);
        assert!(!app.add_dialog.open);
    }
}
