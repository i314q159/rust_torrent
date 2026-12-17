//! 系统托盘：分组右键菜单（显示主窗口 / 添加任务 / 全部开始 / 全部暂停 / 退出）
//! 与托盘图标点击事件，经通道送往 UI 线程轮询。
//!
//! 托盘图标必须在运行中的 winit 事件循环线程创建；`TorrentApp::new` 由 eframe
//! 在主线程创建窗口后调用，满足该要求。无头测试不调用 `create_tray`。

use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};

use eframe::egui;
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};

use super::icon;
use super::strings;
use super::i18n::t;

/// 托盘菜单项 id：显示主窗口。
pub(crate) const MENU_ID_SHOW: &str = "show";
/// 托盘菜单项 id：添加任务…。
pub(crate) const MENU_ID_ADD: &str = "add";
/// 托盘菜单项 id：全部开始。
pub(crate) const MENU_ID_START_ALL: &str = "start_all";
/// 托盘菜单项 id：全部暂停。
pub(crate) const MENU_ID_PAUSE_ALL: &str = "pause_all";
/// 托盘菜单项 id：退出。
pub(crate) const MENU_ID_QUIT: &str = "quit";

/// 托盘产生的用户动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    Show,
    Add,
    StartAll,
    PauseAll,
    Quit,
}

/// 托盘句柄：持有托盘图标（Drop 时移除）与动作接收端。
pub struct TrayManager {
    _icon: tray_icon::TrayIcon,
    actions: Receiver<TrayAction>,
}

impl TrayManager {
    /// 排空自上次轮询以来的全部托盘动作。
    pub fn poll(&self) -> Vec<TrayAction> {
        let mut actions = Vec::new();
        while let Ok(action) = self.actions.try_recv() {
            actions.push(action);
        }
        actions
    }
}

/// 菜单项 id 到托盘动作的纯映射（便于单元测试）。
pub(crate) fn menu_action(id: &str) -> Option<TrayAction> {
    match id {
        MENU_ID_SHOW => Some(TrayAction::Show),
        MENU_ID_ADD => Some(TrayAction::Add),
        MENU_ID_START_ALL => Some(TrayAction::StartAll),
        MENU_ID_PAUSE_ALL => Some(TrayAction::PauseAll),
        MENU_ID_QUIT => Some(TrayAction::Quit),
        _ => None,
    }
}

/// 构建分组托盘菜单：窗口操作 / 任务批量操作 / 退出。
///
/// 菜单 id 与 [`TrayAction`] 的对应关系由 [`menu_action`] 统一维护。
fn build_menu() -> Result<Menu, tray_icon::menu::Error> {
    let menu = Menu::new();

    let show_item = MenuItem::with_id(MENU_ID_SHOW, t(strings::TRAY_SHOW), true, None);
    let add_item = MenuItem::with_id(MENU_ID_ADD, t(strings::TRAY_ADD), true, None);
    let task_separator = PredefinedMenuItem::separator();

    let start_all_item =
        MenuItem::with_id(MENU_ID_START_ALL, t(strings::TRAY_START_ALL), true, None);
    let pause_all_item =
        MenuItem::with_id(MENU_ID_PAUSE_ALL, t(strings::TRAY_PAUSE_ALL), true, None);
    let quit_separator = PredefinedMenuItem::separator();

    let quit_item = MenuItem::with_id(MENU_ID_QUIT, t(strings::TRAY_QUIT), true, None);

    menu.append_items(&[
        &show_item,
        &add_item,
        &task_separator,
        &start_all_item,
        &pause_all_item,
        &quit_separator,
        &quit_item,
    ])?;
    Ok(menu)
}

/// 在已运行的事件循环线程上创建系统托盘图标与菜单。
///
/// `MenuEvent` 与 `TrayIconEvent` 的事件处理器是进程级单例，只能设置一次；
/// 主实例仅在真实 GUI 启动时调用一次。任何一步失败都转为 `Err(String)`，
/// 由调用方展示在错误横幅中，不让应用崩溃。
pub fn create_tray(ctx: &egui::Context) -> Result<TrayManager, String> {
    let (sender, actions) = mpsc::channel::<TrayAction>();

    let menu_sender = Mutex::new(sender.clone());
    let menu_ctx = ctx.clone();
    let menu_handler: Arc<dyn Fn(MenuEvent) + Send + Sync + 'static> =
        Arc::new(move |event: MenuEvent| {
            let Some(action) = menu_action(event.id.as_ref()) else {
                return;
            };
            if let Ok(sender) = menu_sender.lock() {
                let _ = sender.send(action);
            }
            menu_ctx.request_repaint();
        });
    let _ = MenuEvent::set_event_handler(Some(menu_handler));

    let tray_sender = Mutex::new(sender);
    let tray_ctx = ctx.clone();
    TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
        let action = match &event {
            TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            }
            | TrayIconEvent::DoubleClick {
                button: MouseButton::Left,
                ..
            } => Some(TrayAction::Show),
            _ => None,
        };
        let Some(action) = action else {
            return;
        };
        if let Ok(sender) = tray_sender.lock() {
            let _ = sender.send(action);
        }
        tray_ctx.request_repaint();
    }));

    let menu = build_menu().map_err(|err| format!("attach tray menu items: {err}"))?;

    let (rgba, width, height) = icon::tray_icon_data();
    let tray_icon =
        Icon::from_rgba(rgba, width, height).map_err(|err| format!("build tray icon: {err}"))?;
    let icon = TrayIconBuilder::new()
        .with_tooltip(t(strings::APP_NAME))
        .with_icon(tray_icon)
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .build()
        .map_err(|err| format!("create tray icon: {err}"))?;

    Ok(TrayManager {
        _icon: icon,
        actions,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_ids_map_to_all_tray_actions() {
        assert_eq!(menu_action("show"), Some(TrayAction::Show));
        assert_eq!(menu_action("add"), Some(TrayAction::Add));
        assert_eq!(menu_action("start_all"), Some(TrayAction::StartAll));
        assert_eq!(menu_action("pause_all"), Some(TrayAction::PauseAll));
        assert_eq!(menu_action("quit"), Some(TrayAction::Quit));
        assert_eq!(menu_action("other"), None);
        assert_eq!(menu_action(""), None);
    }

    #[test]
    fn menu_id_constants_are_unique_and_map_to_actions() {
        let pairs = [
            (MENU_ID_SHOW, TrayAction::Show),
            (MENU_ID_ADD, TrayAction::Add),
            (MENU_ID_START_ALL, TrayAction::StartAll),
            (MENU_ID_PAUSE_ALL, TrayAction::PauseAll),
            (MENU_ID_QUIT, TrayAction::Quit),
        ];
        let mut seen = std::collections::HashSet::new();
        for (id, action) in pairs {
            assert!(!id.is_empty());
            assert_eq!(menu_action(id), Some(action));
            assert!(seen.insert(id), "菜单 id 重复: {id}");
        }
    }
}
