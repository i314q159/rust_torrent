//! 搜索对话框：插件下拉、分类下拉、关键字输入、结果虚拟化表格与添加操作。
//!
//! 搜索在会话侧异步执行（HTTP 抓取），UI 只负责下发命令并轮询 oneshot 回执；
//! 绘制路径不阻塞等待。明确不支持 HTML 抓取型站点：仅支持 RSS / JSON 插件。

use std::path::PathBuf;

use eframe::egui;
use egui_extras::{Column, TableBuilder};
use tokio::sync::oneshot;
use tokio::sync::oneshot::error::TryRecvError;

use crate::session::{
    AddTorrentOptions, SearchPluginInfo, SearchResult, SessionClient, SessionError, TorrentId,
};

use super::dialogs::UiNotice;
use super::format;
use super::strings;
use super::theme;
use super::i18n::{t, t_static};

/// 结果表格行高（像素）。
const RESULT_ROW_HEIGHT: f32 = 22.0;
/// 结果表格各列宽度（内部宽度，不含 cell margin）。
const COL_NAME_WIDTH: f32 = 220.0;
const COL_SIZE_WIDTH: f32 = 80.0;
const COL_SEEDERS_WIDTH: f32 = 60.0;
const COL_LEECHERS_WIDTH: f32 = 60.0;
const COL_SOURCE_WIDTH: f32 = 120.0;

/// 搜索对话框状态：插件列表、查询条件、结果与在途命令回执。
pub struct SearchDialogState {
    /// 对话框是否打开。
    pub open: bool,
    /// 已加载的搜索插件。
    pub plugins: Vec<SearchPluginInfo>,
    /// 当前选择的插件名。
    pub selected_plugin: Option<String>,
    /// 当前选择的分类（`None` 表示插件默认分类）。
    pub selected_category: Option<String>,
    /// 查询关键字。
    pub query: String,
    /// 搜索结果。
    pub results: Vec<SearchResult>,
    /// 当前选中的结果下标。
    pub selected: Option<usize>,
    /// 内联错误提示。
    pub error: Option<String>,
    /// 是否有命令在途。
    pub busy: bool,
    /// 插件列表是否已加载。
    loaded: bool,
    pending_plugins: Option<oneshot::Receiver<Vec<SearchPluginInfo>>>,
    pending_search: Option<oneshot::Receiver<Result<Vec<SearchResult>, SessionError>>>,
    pending_add: Option<oneshot::Receiver<Result<TorrentId, SessionError>>>,
}

impl Default for SearchDialogState {
    fn default() -> Self {
        Self {
            open: false,
            plugins: Vec::new(),
            selected_plugin: None,
            selected_category: None,
            query: String::new(),
            results: Vec::new(),
            selected: None,
            error: None,
            busy: false,
            loaded: false,
            pending_plugins: None,
            pending_search: None,
            pending_add: None,
        }
    }
}

impl SearchDialogState {
    /// 打开搜索对话框（保留上次的关键字与插件选择，便于重复查询）。
    pub fn open_new(&mut self) {
        self.open = true;
    }

    /// 是否有命令在途。
    fn has_pending(&self) -> bool {
        self.pending_plugins.is_some()
            || self.pending_search.is_some()
            || self.pending_add.is_some()
    }

    /// 当前选中的结果。
    fn selected_result(&self) -> Option<&SearchResult> {
        self.selected.and_then(|index| self.results.get(index))
    }

    /// 当前插件的分类列表。
    fn categories(&self) -> Vec<String> {
        self.selected_plugin
            .as_ref()
            .and_then(|name| self.plugins.iter().find(|plugin| plugin.name == *name))
            .map(|plugin| plugin.categories.clone())
            .unwrap_or_default()
    }
}

/// 渲染搜索对话框（打开时）；返回是否处理了命令回执。
pub fn show_search_dialog(
    ctx: &egui::Context,
    state: &mut SearchDialogState,
    client: &SessionClient,
    save_path: &PathBuf,
    notices: &mut Vec<UiNotice>,
) {
    poll_pending(state, notices);
    if state.open && !state.loaded {
        state.loaded = true;
        if let Ok(receiver) = client.search_plugins() {
            state.pending_plugins = Some(receiver);
            state.busy = true;
        }
    }
    if !state.open {
        return;
    }
    let mut submit = false;
    let mut add = false;
    let mut close = false;
    egui::Window::new(t(strings::SEARCH_DIALOG_TITLE))
        .id(egui::Id::unique("rust_torrent_search_dialog"))
        .collapsible(false)
        .resizable(true)
        .default_width(640.0)
        .default_height(460.0)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            submit = show_query_row(ui, state);
            ui.separator();
            show_results(ui, &state.results, &mut state.selected);
            ui.separator();
            ui.horizontal(|ui| {
                let can_add = state.selected_result().is_some() && !state.busy;
                if ui
                    .add_enabled(can_add, egui::Button::new(t(strings::SEARCH_ADD)))
                    .clicked()
                {
                    add = true;
                }
                if ui.button(t(strings::DIALOG_CLOSE)).clicked() {
                    close = true;
                }
            });
            if state.busy {
                ui.label(t(strings::SEARCH_BUSY));
            }
        });
    if close {
        state.open = false;
    }
    if submit {
        request_search(state, client);
    }
    if add {
        if let Some(result) = state.selected_result().cloned() {
            request_add(state, client, result, save_path);
        }
    }
}

/// 渲染插件 / 分类 / 关键字输入行；返回是否应当发起搜索。
fn show_query_row(ui: &mut egui::Ui, state: &mut SearchDialogState) -> bool {
    let mut requested = false;
    ui.horizontal(|ui| {
        ui.label(t(strings::SEARCH_PLUGIN));
        let plugin_names: Vec<String> = state
            .plugins
            .iter()
            .map(|plugin| plugin.name.clone())
            .collect();
        egui::ComboBox::from_id_salt("search_plugin_combo")
            .selected_text(
                state
                    .selected_plugin
                    .clone()
                    .unwrap_or_else(|| t(strings::SEARCH_PLUGIN)),
            )
            .show_ui(ui, |ui| {
                if state.plugins.is_empty() {
                    ui.label(t(strings::SEARCH_NO_PLUGINS));
                }
                for name in &plugin_names {
                    ui.selectable_value(
                        &mut state.selected_plugin,
                        Some(name.clone()),
                        name.as_str(),
                    );
                }
            });
        ui.label(t(strings::SEARCH_CATEGORY));
        let categories = state.categories();
        egui::ComboBox::from_id_salt("search_category_combo")
            .selected_text(
                state
                    .selected_category
                    .clone()
                    .unwrap_or_else(|| t(strings::SEARCH_CATEGORY)),
            )
            .show_ui(ui, |ui| {
                for category in &categories {
                    ui.selectable_value(
                        &mut state.selected_category,
                        Some(category.clone()),
                        category.as_str(),
                    );
                }
            });
        ui.label(t(strings::SEARCH_KEYWORD));
        let response = ui.text_edit_singleline(&mut state.query);
        if response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter)) {
            requested = true;
        }
        if ui
            .add_enabled(!state.busy, egui::Button::new(t(strings::SEARCH_RUN)))
            .clicked()
        {
            requested = true;
        }
    });
    // 明确说明能力边界：不支持 HTML 抓取型站点。
    ui.label(
        egui::RichText::new(t(strings::SEARCH_UNSUPPORTED_HTML)).color(theme::current(ui).weak_text),
    );
    requested
}

/// 渲染结果表格（虚拟化：只渲染可见行）。
fn show_results(ui: &mut egui::Ui, results: &[SearchResult], selected: &mut Option<usize>) {
    ui.horizontal(|ui| {
        ui.strong(t(strings::SEARCH_RESULTS));
        ui.label(strings::search_result_count(results.len()));
    });
    if results.is_empty() {
        ui.label(t(strings::SEARCH_NO_RESULTS));
        return;
    }
    let builder = TableBuilder::new(ui)
        .id_salt("search_result_table")
        .striped(true)
        .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
        .column(Column::exact(COL_NAME_WIDTH))
        .column(Column::exact(COL_SIZE_WIDTH))
        .column(Column::exact(COL_SEEDERS_WIDTH))
        .column(Column::exact(COL_LEECHERS_WIDTH))
        .column(Column::exact(COL_SOURCE_WIDTH));
    builder
        .header(22.0, |mut header| {
            header.col(|ui| {
                ui.strong(t_static(strings::SEARCH_COL_NAME));
            });
            header.col(|ui| {
                ui.strong(t_static(strings::SEARCH_COL_SIZE));
            });
            header.col(|ui| {
                ui.strong(t_static(strings::SEARCH_COL_SEEDERS));
            });
            header.col(|ui| {
                ui.strong(t_static(strings::SEARCH_COL_LEECHERS));
            });
            header.col(|ui| {
                ui.strong(t_static(strings::SEARCH_COL_SOURCE));
            });
        })
        .body(|body| {
            body.rows(RESULT_ROW_HEIGHT, results.len(), |mut row| {
                    let index = row.index();
                    let Some(result) = results.get(index) else {
                        return;
                    };
                    let is_selected = *selected == Some(index);
                    row.set_selected(is_selected);
                    row.col(|ui| {
                        let response = ui.add(
                            egui::Label::new(result.title.as_str())
                                .truncate()
                                .show_tooltip_when_elided(false),
                        );
                        if response.clicked() {
                            *selected = Some(index);
                        }
                        response.on_hover_text(result.title.clone());
                    });
                    row.col(|ui| {
                        ui.label(match result.size {
                            Some(size) => format::format_size(size),
                            None => t_static(strings::EMPTY_VALUE).to_owned(),
                        });
                    });
                    row.col(|ui| {
                        ui.label(match result.seeders {
                            Some(count) => count.to_string(),
                            None => t_static(strings::EMPTY_VALUE).to_owned(),
                        });
                    });
                    row.col(|ui| {
                        ui.label(match result.leechers {
                            Some(count) => count.to_string(),
                            None => t_static(strings::EMPTY_VALUE).to_owned(),
                        });
                    });
                    row.col(|ui| {
                        ui.label(result.source.as_str());
                    });
                },
            );
        });
}

/// 下发搜索命令。
fn request_search(state: &mut SearchDialogState, client: &SessionClient) {
    let Some(plugin) = state.selected_plugin.clone() else {
        state.error = Some(t(strings::SEARCH_NO_PLUGINS));
        return;
    };
    let query = state.query.trim().to_owned();
    if query.is_empty() {
        state.error = Some(t(strings::SEARCH_KEYWORD));
        return;
    }
    state.error = None;
    match client.search(plugin, query, state.selected_category.clone()) {
        Ok(receiver) => {
            state.pending_search = Some(receiver);
            state.busy = true;
        }
        Err(err) => {
            state.error = Some(err.to_string());
            state.busy = false;
        }
    }
}

/// 下发“把搜索结果加入会话”命令。
fn request_add(
    state: &mut SearchDialogState,
    client: &SessionClient,
    result: SearchResult,
    save_path: &PathBuf,
) {
    let options = AddTorrentOptions::new(save_path.clone());
    match client.add_search_result(result, options) {
        Ok(receiver) => {
            state.pending_add = Some(receiver);
            state.busy = true;
        }
        Err(err) => {
            state.error = Some(err.to_string());
            state.busy = false;
        }
    }
}

/// 轮询在途回执。
fn poll_pending(state: &mut SearchDialogState, notices: &mut Vec<UiNotice>) {
    if let Some(mut receiver) = state.pending_plugins.take() {
        match receiver.try_recv() {
            Err(TryRecvError::Empty) => state.pending_plugins = Some(receiver),
            Ok(plugins) => {
                state.plugins = plugins;
                if state.selected_plugin.is_none()
                    && let Some(first) = state.plugins.first()
                {
                    state.selected_plugin = Some(first.name.clone());
                }
            }
            Err(TryRecvError::Closed) => state.error = Some(t(strings::SEARCH_NO_PLUGINS)),
        }
    }
    if let Some(mut receiver) = state.pending_search.take() {
        match receiver.try_recv() {
            Err(TryRecvError::Empty) => state.pending_search = Some(receiver),
            Ok(Ok(results)) => {
                state.results = results;
                state.selected = None;
            }
            Ok(Err(err)) => {
                state.error = Some(err.to_string());
                notices.push(UiNotice {
                    text: err.to_string(),
                    is_error: true,
                });
            }
            Err(TryRecvError::Closed) => state.error = Some(t(strings::SEARCH_NO_PLUGINS)),
        }
    }
    if let Some(mut receiver) = state.pending_add.take() {
        match receiver.try_recv() {
            Err(TryRecvError::Empty) => state.pending_add = Some(receiver),
            Ok(Ok(_id)) => {
                notices.push(UiNotice {
                    text: t(strings::SEARCH_ADDED),
                    is_error: false,
                });
            }
            Ok(Err(err)) => {
                state.error = Some(err.to_string());
                notices.push(UiNotice {
                    text: err.to_string(),
                    is_error: true,
                });
            }
            Err(TryRecvError::Closed) => state.error = Some(t(strings::SEARCH_NO_PLUGINS)),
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
    fn search_dialog_reports_missing_plugin_and_keyword() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let client = SessionClient::spawn(Session::new(SessionConfig::default()));
        let mut state = SearchDialogState::default();
        state.open_new();
        let mut notices: Vec<UiNotice> = Vec::new();
        // 未选择插件时发起搜索应给出内联错误而不是 panic。
        request_search(&mut state, &client);
        assert!(state.error.is_some());
        state.selected_plugin = Some("demo".to_owned());
        state.query = "   ".to_owned();
        request_search(&mut state, &client);
        assert!(state.error.is_some());
        notices.clear();
    }

    #[test]
    fn search_dialog_renders_without_panic() {
        let runtime = runtime();
        let _enter = runtime.enter();
        let client = SessionClient::spawn(Session::new(SessionConfig::default()));
        let ctx = egui::Context::default();
        let mut state = SearchDialogState::default();
        state.open_new();
        let mut notices: Vec<UiNotice> = Vec::new();
        let output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1120.0, 720.0),
                )),
                ..Default::default()
            },
            |ui| {
                show_search_dialog(
                    ui.ctx(),
                    &mut state,
                    &client,
                    &PathBuf::from("C:/downloads"),
                    &mut notices,
                )
            },
        );
        output.drop_without_applying_deltas();
    }
}

