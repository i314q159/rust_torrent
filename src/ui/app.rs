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
    SessionClient, SessionConfig, SessionError, SessionEvent, SessionSnapshot, TorrentId,
    TorrentState, TorrentStatus,
};

use super::format;
use super::state::{FilterState, SelectionState, SortSpec, filtered_sorted};
use super::strings;
use super::table::{TableAction, show_task_table};

/// toast 存活时长（秒级自动消失由每帧清理完成）。
const TOAST_TTL: Duration = Duration::from_secs(6);
/// 同时可见的 toast 上限（显示最近若干条）。
const TOAST_MAX_VISIBLE: usize = 5;
/// 队列中保留的 toast 上限，避免事件风暴无限增长。
const TOAST_MAX_STORED: usize = 32;
/// 兜底重绘间隔：即使没有快照/事件唤醒也定期刷新计时类展示。
const REPAINT_INTERVAL: Duration = Duration::from_millis(250);

const BANNER_BG: egui::Color32 = egui::Color32::from_rgb(255, 243, 196);
const BANNER_TEXT: egui::Color32 = egui::Color32::from_rgb(66, 48, 0);
const TOAST_BG: egui::Color32 = egui::Color32::from_rgb(30, 32, 36);
const TOAST_BORDER: egui::Color32 = egui::Color32::from_gray(90);
const TOAST_SUCCESS_TEXT: egui::Color32 = egui::Color32::from_rgb(130, 225, 150);
const TOAST_ERROR_TEXT: egui::Color32 = egui::Color32::from_rgb(255, 120, 120);

/// 一条临时通知。
#[derive(Debug, Clone)]
pub struct Toast {
    pub text: String,
    pub is_error: bool,
    pub created: Instant,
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
    filter: FilterState,
    sort: Option<SortSpec>,
    toasts: VecDeque<Toast>,
    /// 已发出但尚未收到回执的会话命令（pause/resume）。
    pending_ops: Vec<oneshot::Receiver<Result<(), SessionError>>>,
    /// 右键/工具栏删除选中的待确认任务 id（确认弹窗由后续任务接入）。
    pending_remove: Option<Vec<TorrentId>>,
    dismissed_errors: bool,
}

impl TorrentApp {
    /// 创建主应用。`wake` 为 `Some` 时在给定 tokio 运行时上启动后台任务：
    /// 快照变化或事件到达即调用 `egui_ctx.request_repaint()`，直到通道关闭。
    pub fn new(
        client: SessionClient,
        settings: SessionConfig,
        startup_errors: Vec<String>,
        wake: Option<(egui::Context, tokio::runtime::Handle)>,
    ) -> Self {
        let mut snapshot_rx = client.snapshot_receiver();
        let events_rx = client.subscribe_events();
        let initial = snapshot_rx.borrow_and_update().clone();
        let mut errors = startup_errors;
        errors.extend(client.load_errors());
        if let Some((egui_ctx, handle)) = wake {
            spawn_wake_tasks(
                client.snapshot_receiver(),
                client.subscribe_events(),
                egui_ctx,
                handle,
            );
        }
        Self {
            client,
            snapshot_rx,
            events_rx,
            snapshot: initial,
            settings,
            startup_errors: errors,
            selection: SelectionState::new(),
            filter: FilterState::All,
            sort: None,
            toasts: VecDeque::new(),
            pending_ops: Vec::new(),
            pending_remove: None,
            dismissed_errors: false,
        }
    }

    /// 测试辅助：直接替换当前快照（不影响 watch 订阅）；同时消费已到达的
    /// watch 更新，避免下一帧刷新立刻用发布器快照覆盖注入内容。
    #[cfg(test)]
    pub(crate) fn replace_snapshot_for_test(&mut self, snapshot: SessionSnapshot) {
        let _ = self.snapshot_rx.borrow_and_update();
        self.snapshot = Arc::new(snapshot);
    }

    /// 每帧渲染入口；由 `eframe::App::ui` 调用，也供无头测试直接驱动。
    pub fn render(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.drain_events(&ctx);
        self.poll_pending_ops();
        self.refresh_snapshot();
        self.expire_toasts();
        ctx.request_repaint_after(REPAINT_INTERVAL);

        self.show_toolbar(ui);
        self.show_error_banner(ui);
        self.show_status_bar(ui);
        self.show_filter_sidebar(ui);
        self.show_central(ui);
        self.show_toasts(&ctx);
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

    fn refresh_snapshot(&mut self) {
        if self.snapshot_rx.has_changed().unwrap_or(false) {
            let updated = {
                let guard = self.snapshot_rx.borrow_and_update();
                Arc::clone(&guard)
            };
            self.snapshot = updated;
            let existing: Vec<TorrentId> = self
                .snapshot
                .torrents
                .iter()
                .map(|status| status.id)
                .collect();
            self.selection.prune(&existing);
        }
    }

    fn expire_toasts(&mut self) {
        while let Some(front) = self.toasts.front() {
            if front.created.elapsed() > TOAST_TTL {
                self.toasts.pop_front();
            } else {
                break;
            }
        }
    }

    fn push_toast(&mut self, text: String, is_error: bool) {
        while self.toasts.len() >= TOAST_MAX_STORED {
            self.toasts.pop_front();
        }
        self.toasts.push_back(Toast {
            text,
            is_error,
            created: Instant::now(),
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

    fn resume_selected(&mut self, ids: &[TorrentId]) {
        for &id in ids {
            let paused = self
                .snapshot
                .torrents
                .iter()
                .any(|status| status.id == id && status.state == TorrentState::Paused);
            if paused {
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

    /// 记录待删除任务：合并去重（确认弹窗由后续任务接入并消费该列表）。
    fn record_pending_remove(&mut self, ids: Vec<TorrentId>) {
        let mut pending = self.pending_remove.take().unwrap_or_default();
        for id in ids {
            if !pending.contains(&id) {
                pending.push(id);
            }
        }
        self.pending_remove = Some(pending);
    }

    fn show_toolbar(&mut self, ui: &mut egui::Ui) {
        egui::Panel::top("toolbar").show(ui, |ui| {
            ui.add_space(2.0);
            ui.horizontal(|ui| {
                let download_dir = format::effective_download_dir(&self.settings);
                ui.strong(strings::app_title())
                    .on_hover_text(strings::download_dir_hint(&download_dir.display().to_string()));
                ui.separator();
                let selected: Vec<TorrentId> = self.selection.iter().copied().collect();
                let has_selection = !selected.is_empty();
                let start = ui
                    .add_enabled(has_selection, egui::Button::new(strings::TOOLBAR_START))
                    .on_hover_text(strings::TOOLBAR_START_HINT);
                if start.clicked() {
                    self.resume_selected(&selected);
                }
                let pause = ui
                    .add_enabled(has_selection, egui::Button::new(strings::TOOLBAR_PAUSE))
                    .on_hover_text(strings::TOOLBAR_PAUSE_HINT);
                if pause.clicked() {
                    self.pause_selected(&selected);
                }
            });
            ui.add_space(2.0);
        });
    }

    fn show_error_banner(&mut self, ui: &mut egui::Ui) {
        if self.dismissed_errors || self.startup_errors.is_empty() {
            return;
        }
        egui::Panel::top("error_banner")
            .frame(
                egui::Frame::new()
                    .fill(BANNER_BG)
                    .inner_margin(8),
            )
            .show(ui, |ui| {
                ui.visuals_mut().override_text_color = Some(BANNER_TEXT);
                ui.horizontal(|ui| {
                    ui.strong(strings::ERROR_BANNER_TITLE);
                    if ui.button(strings::DISMISS).clicked() {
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
        let task_total = self.snapshot.torrents.len();
        let line = strings::status_bar_line(
            &format::format_rate(download_total),
            &format::format_rate(upload_total),
            peer_total,
            seed_total,
            task_total,
        );
        egui::Panel::bottom("status_bar").show(ui, |ui| {
            ui.add_space(2.0);
            ui.horizontal(|ui| {
                ui.label(line);
            });
            ui.add_space(2.0);
        });
    }

    fn show_filter_sidebar(&mut self, ui: &mut egui::Ui) {
        egui::Panel::left("filters")
            .resizable(false)
            .default_size(170.0)
            .show(ui, |ui| {
                ui.add_space(6.0);
                ui.strong(strings::FILTERS_TITLE);
                ui.separator();
                for filter in FilterState::ALL {
                    let count = self
                        .snapshot
                        .torrents
                        .iter()
                        .filter(|status| filter.matches(status))
                        .count();
                    let label = strings::filter_count_label(filter.label(), count);
                    if ui.selectable_label(self.filter == filter, label).clicked() {
                        self.filter = filter;
                    }
                }
            });
    }

    fn show_central(&mut self, ui: &mut egui::Ui) {
        let rows_owned: Vec<TorrentStatus> = filtered_sorted(&self.snapshot, self.filter, self.sort)
            .into_iter()
            .cloned()
            .collect();
        let mut actions = Vec::new();
        egui::CentralPanel::default().show(ui, |ui| {
            actions = show_task_table(ui, &rows_owned, &mut self.selection, &mut self.sort);
        });
        for action in actions {
            match action {
                TableAction::Pause(id) => {
                    let result = self.client.pause(id);
                    self.track_command(result);
                }
                TableAction::Resume(id) => {
                    let result = self.client.resume(id);
                    self.track_command(result);
                }
                TableAction::Remove(ids) => self.record_pending_remove(ids),
            }
        }
    }

    fn show_toasts(&mut self, ctx: &egui::Context) {
        if self.toasts.is_empty() {
            return;
        }
        let skip = self.toasts.len().saturating_sub(TOAST_MAX_VISIBLE);
        let mut dismiss = Vec::new();
        egui::Area::new(egui::Id::unique("rust_torrent_toast_overlay"))
            .anchor(egui::Align2::RIGHT_BOTTOM, egui::vec2(-12.0, -40.0))
            .order(egui::Order::Foreground)
            .interactable(true)
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(TOAST_BG)
                    .stroke(egui::Stroke::new(1.0, TOAST_BORDER))
                    .corner_radius(6)
                    .inner_margin(8)
                    .show(ui, |ui| {
                        ui.set_max_width(420.0);
                        for (index, toast) in self.toasts.iter().enumerate().skip(skip) {
                            ui.horizontal(|ui| {
                                let color = if toast.is_error {
                                    TOAST_ERROR_TEXT
                                } else {
                                    TOAST_SUCCESS_TEXT
                                };
                                ui.colored_label(color, toast.text.as_str());
                                if ui.small_button(strings::TOAST_DISMISS).clicked() {
                                    dismiss.push(index);
                                }
                            });
                        }
                    });
            });
        for index in dismiss.into_iter().rev() {
            if index < self.toasts.len() {
                self.toasts.remove(index);
            }
        }
    }
}

impl eframe::App for TorrentApp {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::Session;
    use crate::ui::state::{SelectModifiers, SortColumn, SortDirection};

    fn frame_input() -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1120.0, 720.0),
            )),
            ..Default::default()
        }
    }

    fn render_frames(ctx: &egui::Context, app: &mut TorrentApp, frames: usize) {
        for _ in 0..frames {
            let output = ctx.run_ui(frame_input(), |ui| app.render(ui));
            output.drop_without_applying_deltas();
        }
    }

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("build tokio runtime")
    }

    fn make_torrent(index: u64) -> TorrentStatus {
        const STATES: [TorrentState; 5] = [
            TorrentState::Queued,
            TorrentState::Downloading,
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
        }
    }

    #[test]
    fn headless_render_empty_session_does_not_panic() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let session = Session::new(SessionConfig::default());
        let client = SessionClient::spawn(session);
        let mut app = TorrentApp::new(client, SessionConfig::default(), Vec::new(), None);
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
        let wake = Some((ctx.clone(), runtime.handle().clone()));
        let mut app = TorrentApp::new(client, SessionConfig::default(), Vec::new(), wake);
        render_frames(&ctx, &mut app, 2);
        drop(app);
    }

    #[test]
    fn headless_render_many_torrents() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let session = Session::new(SessionConfig::default());
        let client = SessionClient::spawn(session);
        let mut app = TorrentApp::new(client, SessionConfig::default(), Vec::new(), None);
        // 等待并消费发布器启动后的首个空快照 tick，使后续 250 ms 周期内的渲染
        // 稳定使用注入的 2000 条快照。
        let deadline = Instant::now() + Duration::from_secs(2);
        while !app.snapshot_rx.has_changed().unwrap_or(false) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        let torrents: Vec<TorrentStatus> = (0..2000).map(make_torrent).collect();
        let ids: Vec<TorrentId> = torrents.iter().map(|status| status.id).collect();
        app.replace_snapshot_for_test(SessionSnapshot { torrents });
        assert_eq!(app.snapshot.torrents.len(), 2000);

        let ctx = egui::Context::default();
        let scenarios: [(FilterState, Option<SortSpec>); 3] = [
            (FilterState::All, None),
            (
                FilterState::Downloading,
                Some(SortSpec {
                    column: SortColumn::DownSpeed,
                    direction: SortDirection::Descending,
                }),
            ),
            (
                FilterState::All,
                Some(SortSpec {
                    column: SortColumn::Name,
                    direction: SortDirection::Ascending,
                }),
            ),
        ];
        for (filter, sort) in scenarios {
            app.filter = filter;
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
        app.filter = FilterState::All;
        app.sort = None;
        app.selection.select_all(&ids);
        assert_eq!(app.selection.len(), 2000);
        render_frames(&ctx, &mut app, 3);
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
        let mut app = TorrentApp::new(client, SessionConfig::default(), Vec::new(), None);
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
        let mut app = TorrentApp::new(client, SessionConfig::default(), Vec::new(), None);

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
        let mut app = TorrentApp::new(client, SessionConfig::default(), Vec::new(), None);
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
    fn pending_remove_deduplicates_ids() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let session = Session::new(SessionConfig::default());
        let client = SessionClient::spawn(session);
        let mut app = TorrentApp::new(client, SessionConfig::default(), Vec::new(), None);
        app.record_pending_remove(vec![TorrentId(1), TorrentId(2)]);
        app.record_pending_remove(vec![TorrentId(2), TorrentId(3)]);
        assert_eq!(
            app.pending_remove,
            Some(vec![TorrentId(1), TorrentId(2), TorrentId(3)])
        );
    }
}
