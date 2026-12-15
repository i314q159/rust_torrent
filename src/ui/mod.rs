//! egui 桌面界面：集中管理文案、格式化、图标、列表状态、虚拟化表格与主应用。
//!
//! 模块依赖方向：`ui → session`（仅使用 `crate::session` 的公共接口）与 ui 内部模块。

pub mod app;
pub mod details;
pub mod dialogs;
pub mod format;
pub mod icon;
pub mod instance;
pub mod integration;
pub mod paths;
pub mod state;
pub mod strings;
pub mod table;
pub mod tray;

use std::sync::Arc;

use anyhow::anyhow;
use eframe::egui;
use tokio::runtime::Builder;

use crate::session::{Session, SessionClient, SessionConfig};

/// 启动桌面界面：解析数据目录、单实例获取/参数转发、创建 tokio 运行时、
/// 打开（或回退新建）会话，并以 glow 渲染器运行 eframe 原生窗口。
///
/// 次实例将命令行参数转发给已运行的主实例后直接退出；主实例解析启动参数
/// （磁力链接/URL/.torrent 文件）交给应用预填添加对话框，并创建系统托盘图标，
/// 支持最小化/关闭到托盘与从托盘恢复窗口。
pub fn run() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let data_dir = paths::data_dir();
    // 单实例互斥锁名按数据目录派生：同目录保持单实例，不同数据目录（RUST_TORRENT_DATA_DIR）互不冲突。
    let app_id = instance::scoped_app_id(&data_dir);
    let (guard, receiver) = match instance::acquire(&app_id, &data_dir, &args)
        .map_err(|err| anyhow!("{err}"))?
    {
        instance::InstanceOutcome::Forwarded => return Ok(()),
        instance::InstanceOutcome::Primary { guard, receiver } => (guard, receiver),
    };
    let startup_inputs = instance::parse_startup_args(&args);
    let runtime = Builder::new_multi_thread().enable_all().build()?;

    let (client, settings, startup_errors, handle) = {
        let _guard = runtime.enter();
        let mut startup_errors = Vec::new();
        let session = match Session::open(&data_dir) {
            Ok(session) => session,
            Err(err) => {
                startup_errors.push(strings::startup_open_error(&err.to_string()));
                Session::new(SessionConfig::default())
            }
        };
        let client = SessionClient::spawn(session);
        let settings = client.initial_config();
        let handle = runtime.handle().clone();
        (client, settings, startup_errors, handle)
    };

    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1120.0, 720.0])
            .with_min_inner_size([800.0, 500.0])
            .with_icon(Arc::new(icon::app_icon())),
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };

    eframe::run_native(
        strings::WINDOW_TITLE,
        native_options,
        Box::new(move |cc| {
            Ok(Box::new(app::TorrentApp::new(
                client,
                settings,
                startup_errors,
                Some((cc.egui_ctx.clone(), handle)),
                startup_inputs,
                Some(receiver),
            )))
        }),
    )
    .map_err(|err| anyhow!("{err}"))?;
    // 主实例守卫存活到 eframe 退出之后：期间保持单实例锁并监听转发参数，
    // 退出时 Drop 停止监听线程并删除端口文件。
    drop(guard);
    Ok(())
}
