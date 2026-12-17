//! 界面文案集中定义：所有用户可见文本均来自本模块，其他 UI 模块不得散落硬编码文案。
//!
//! 本模块只保存资源键与动态文案模板的调用封装；实际文案位于 locales/zh-CN.toml 与
//! locales/en-US.toml，由 super::i18n::t / super::i18n::t_fmt 按当前语言查询。
//!
//! # 约定
//!
//! - 用户可见文本常量：值是资源键（常量名全小写，首个 _ 换成 .，其余 _ 保留，
//!   例如 TOOLBAR_START -> toolbar.start）。使用点必须写成 t(strings::XXX)；
//!   键在两种语言中必须同时存在。
//! - 技术字面量（注册表路径 / ProgID / 文件扩展名等非文案值）：保持字面量，
//!   不参与本地化，使用点直接引用 strings::XXX。
//! - 动态文案函数：对应 tmpl.<函数名> 模板键，占位符统一为 {name}，
//!   由 super::i18n::t_fmt 替换；{percent} 需传入已格式化的一位小数百分比。

use super::i18n::{Language, t, t_fmt};

/// 应用标识（窗口标题、托盘提示等使用）。
pub const APP_NAME: &str = "app.name";
/// 窗口标题。
pub const WINDOW_TITLE: &str = "window.title";
/// 空值占位符（无数据时显示）。
pub const EMPTY_VALUE: &str = "empty.value";
/// 无穷大符号（比率为无穷时显示）。
pub const INFINITY_VALUE: &str = "infinity.value";
/// 预计剩余时间超过 99 小时时显示。
pub const ETA_OVER_LIMIT: &str = "eta.over_limit";
/// 表头升序排序指示符。
pub const SORT_ASC_SUFFIX: &str = "sort.asc_suffix";
/// 表头降序排序指示符。
pub const SORT_DESC_SUFFIX: &str = "sort.desc_suffix";

// ---- 工具栏 ----
pub const TOOLBAR_START: &str = "toolbar.start";
pub const TOOLBAR_PAUSE: &str = "toolbar.pause";
pub const TOOLBAR_RECHECK: &str = "toolbar.recheck";
pub const TOOLBAR_ADD: &str = "toolbar.add";
pub const TOOLBAR_SETTINGS: &str = "toolbar.settings";
pub const TOOLBAR_DELETE: &str = "toolbar.delete";
pub const TOOLBAR_START_HINT: &str = "toolbar.start_hint";
pub const TOOLBAR_PAUSE_HINT: &str = "toolbar.pause_hint";
pub const TOOLBAR_RECHECK_HINT: &str = "toolbar.recheck_hint";

// ---- 过滤侧栏 ----
pub const FILTERS_TITLE: &str = "filters.title";
pub const FILTER_ALL: &str = "filter.all";
pub const FILTER_DOWNLOADING: &str = "filter.downloading";
pub const FILTER_CHECKING: &str = "filter.checking";
pub const FILTER_COMPLETED: &str = "filter.completed";
pub const FILTER_PAUSED: &str = "filter.paused";
pub const FILTER_FAILED: &str = "filter.failed";
pub const FILTER_STOPPED: &str = "filter.stopped";
pub const FILTER_UPLOAD_PAUSED: &str = "filter.upload_paused";
pub const FILTER_DOWNLOAD_PAUSED: &str = "filter.download_paused";
pub const FILTER_MOVING: &str = "filter.moving";

// ---- 任务状态名 ----
pub const STATE_QUEUED: &str = "state.queued";
pub const STATE_DOWNLOADING: &str = "state.downloading";
pub const STATE_CHECKING: &str = "state.checking";
pub const STATE_COMPLETED: &str = "state.completed";
pub const STATE_SEEDING: &str = "state.seeding";
pub const STATE_PAUSED: &str = "state.paused";
pub const STATE_FAILED: &str = "state.failed";

// ---- 文件优先级 ----
pub const PRIORITY_SKIP: &str = "priority.skip";
pub const PRIORITY_LOW: &str = "priority.low";
pub const PRIORITY_NORMAL: &str = "priority.normal";
pub const PRIORITY_HIGH: &str = "priority.high";

// ---- 任务表头与空态 ----
pub const COL_NAME: &str = "col.name";
pub const COL_SIZE: &str = "col.size";
pub const COL_PROGRESS: &str = "col.progress";
pub const COL_STATE: &str = "col.state";
pub const COL_SEEDS: &str = "col.seeds";
pub const COL_PEERS: &str = "col.peers";
pub const COL_DOWN_SPEED: &str = "col.down_speed";
pub const COL_UP_SPEED: &str = "col.up_speed";
pub const COL_ETA: &str = "col.eta";
pub const COL_RATIO: &str = "col.ratio";
pub const EMPTY_TORRENT_LIST: &str = "empty.torrent_list";

// ---- 右键菜单 ----
pub const CTX_RESUME: &str = "ctx.resume";
pub const CTX_PAUSE: &str = "ctx.pause";
pub const CTX_RECHECK: &str = "ctx.recheck";
pub const CTX_REMOVE: &str = "ctx.remove";

// ---- 状态栏 ----
pub const STATUS_DOWNLOAD: &str = "status.download";
pub const STATUS_UPLOAD: &str = "status.upload";
pub const STATUS_PEERS: &str = "status.peers";
pub const STATUS_SEEDS: &str = "status.seeds";
pub const STATUS_TASKS: &str = "status.tasks";

// ---- 错误横幅与通知 ----
pub const ERROR_BANNER_TITLE: &str = "error.banner_title";
pub const ERROR_PREFIX: &str = "error.prefix";
pub const DISMISS: &str = "dismiss";
pub const TOAST_DISMISS: &str = "toast.dismiss";

// ---- 详情页签（任务 6 使用） ----
pub const DETAILS_TAB_GENERAL: &str = "details.tab_general";
pub const DETAILS_TAB_PEERS: &str = "details.tab_peers";
pub const DETAILS_TAB_TRACKERS: &str = "details.tab_trackers";
pub const DETAILS_TAB_FILES: &str = "details.tab_files";
pub const DETAILS_TAB_PIECES: &str = "details.tab_pieces";
pub const DETAILS_TAB_HTTP_SOURCES: &str = "details.tab_http_sources";
pub const NO_PEERS: &str = "no.peers";
pub const NO_HTTP_SOURCES: &str = "no.http_sources";
pub const NO_TRACKERS: &str = "no.trackers";

// ---- 详情面板：常规页签 ----
pub const DETAILS_LABEL_NAME: &str = "details.label_name";
pub const DETAILS_LABEL_INFO_HASH: &str = "details.label_info_hash";
pub const DETAILS_LABEL_STATE: &str = "details.label_state";
pub const DETAILS_LABEL_SAVE_PATH: &str = "details.label_save_path";
pub const DETAILS_LABEL_TOTAL_SIZE: &str = "details.label_total_size";
pub const DETAILS_LABEL_DOWNLOADED: &str = "details.label_downloaded";
pub const DETAILS_LABEL_UPLOADED: &str = "details.label_uploaded";
pub const DETAILS_LABEL_SELECTED_SIZE: &str = "details.label_selected_size";
pub const DETAILS_LABEL_SELECTED_DOWNLOADED: &str = "details.label_selected_downloaded";
pub const DETAILS_LABEL_DOWNLOAD_RATE: &str = "details.label_download_rate";
pub const DETAILS_LABEL_UPLOAD_RATE: &str = "details.label_upload_rate";
pub const DETAILS_LABEL_RATIO: &str = "details.label_ratio";
pub const DETAILS_LABEL_PIECES: &str = "details.label_pieces";
pub const DETAILS_LABEL_SEEDS_PEERS: &str = "details.label_seeds_peers";
pub const DETAILS_LABEL_ERROR: &str = "details.label_error";

// ---- 详情面板：节点页签 ----
pub const PEERS_COL_COUNTRY: &str = "peers.col_country";
pub const PEERS_COL_ADDR: &str = "peers.col_addr";
pub const PEERS_COL_PORT: &str = "peers.col_port";
pub const PEERS_COL_CONNECTION: &str = "peers.col_connection";
pub const PEERS_COL_FLAGS: &str = "peers.col_flags";
pub const PEERS_COL_CLIENT: &str = "peers.col_client";
pub const PEERS_COL_DOWN_SPEED: &str = "peers.col_down_speed";
pub const PEERS_COL_UP_SPEED: &str = "peers.col_up_speed";
pub const PEERS_COL_PROGRESS: &str = "peers.col_progress";
pub const PEERS_CONNECTION_SEED: &str = "peers.connection_seed";
pub const PEERS_CONNECTION_PEER: &str = "peers.connection_peer";
pub const PEERS_COL_SEED: &str = "peers.col_seed";
pub const PEERS_COL_CHOKED_BY_PEER: &str = "peers.col_choked_by_peer";
pub const PEERS_COL_CHOKING_PEER: &str = "peers.col_choking_peer";
pub const YES: &str = "yes";
pub const NO: &str = "no";

// ---- 详情面板：Tracker 页签 ----
pub const TRACKER_COL_URL: &str = "tracker.col_url";
pub const TRACKER_COL_MESSAGE: &str = "tracker.col_message";

// ---- 详情面板：文件页签 ----
pub const FILES_COL_PATH: &str = "files.col_path";
pub const FILES_COL_SIZE: &str = "files.col_size";
pub const FILES_COL_DOWNLOADED: &str = "files.col_downloaded";
pub const FILES_COL_PRIORITY: &str = "files.col_priority";
pub const NO_FILES: &str = "no.files";

// ---- 详情面板：分片页签 ----
pub const NO_PIECE_MAP: &str = "no.piece_map";

// ---- 对话框与托盘（任务 7/8 使用） ----
pub const ADD_DIALOG_TITLE: &str = "add.dialog_title";
pub const DIALOG_CONFIRM: &str = "dialog.confirm";
pub const DIALOG_CANCEL: &str = "dialog.cancel";
pub const TRAY_SHOW: &str = "tray.show";
pub const TRAY_QUIT: &str = "tray.quit";

// ---- 工具栏操作提示 ----
pub const TOOLBAR_ADD_HINT: &str = "toolbar.add_hint";
pub const TOOLBAR_DELETE_HINT: &str = "toolbar.delete_hint";
pub const TOOLBAR_SETTINGS_HINT: &str = "toolbar.settings_hint";

// ---- 添加任务对话框 ----
pub const ADD_SOURCE_LABEL: &str = "add.source_label";
pub const ADD_SOURCE_HINT: &str = "add.source_hint";
pub const ADD_SOURCE_HELP: &str = "add.source_help";
pub const ADD_FILE_LABEL: &str = "add.file_label";
pub const ADD_CHOOSE_FILE: &str = "add.choose_file";
pub const ADD_FILE_FILTER: &str = "add.file_filter";
pub const ADD_FILE_FILTER_EXT: &str = "torrent";
pub const ADD_INSPECTING: &str = "add.inspecting";
pub const ADD_SELECT_ALL: &str = "add.select_all";
pub const ADD_SELECT_NONE: &str = "add.select_none";
pub const ADD_NO_FILES: &str = "add.no_files";
pub const ADD_SAVE_PATH_LABEL: &str = "add.save_path_label";
pub const DIALOG_BROWSE: &str = "dialog.browse";
pub const ADD_START_NOW: &str = "add.start_now";
pub const ADD_SUBMITTING: &str = "add.submitting";
pub const ADD_SAVE_PATH_REQUIRED: &str = "add.save_path_required";
pub const ADD_SOURCE_REQUIRED: &str = "add.source_required";
pub const ADD_SOURCE_INVALID: &str = "add.source_invalid";
pub const ADD_INSPECT_IN_PROGRESS: &str = "add.inspect_in_progress";

// ---- 设置对话框 ----
pub const SETTINGS_DIALOG_TITLE: &str = "settings.dialog_title";
pub const SETTINGS_SECTION_APPEARANCE: &str = "settings.section_appearance";
pub const SETTINGS_SECTION_CONNECTION: &str = "settings.section_connection";
pub const SETTINGS_SECTION_DIRECTORIES: &str = "settings.section_directories";
pub const SETTINGS_SECTION_LIMITS: &str = "settings.section_limits";
pub const SETTINGS_SECTION_PROTOCOL: &str = "settings.section_protocol";
pub const SETTINGS_SECTION_TRAY: &str = "settings.section_tray";
/// 设置“界面语言”下拉的字段标签。
pub const SETTINGS_LANGUAGE: &str = "settings.language";
/// 语言下拉中简体中文的显示名。
pub const SETTINGS_LANGUAGE_ZH_CN: &str = "settings.language_zh_cn";
/// 语言下拉中英文的显示名。
pub const SETTINGS_LANGUAGE_EN_US: &str = "settings.language_en_us";
pub const SETTINGS_LISTEN_PORT: &str = "settings.listen_port";
pub const SETTINGS_MAX_CONNECTIONS: &str = "settings.max_connections";
pub const SETTINGS_MAX_ACTIVE_DOWNLOADS: &str = "settings.max_active_downloads";
pub const SETTINGS_MAX_ACTIVE_SEEDS: &str = "settings.max_active_seeds";
pub const SETTINGS_RESTART_REQUIRED: &str = "settings.restart_required";
pub const SETTINGS_DOWNLOAD_DIR: &str = "settings.download_dir";
pub const SETTINGS_DOWNLOAD_LIMIT: &str = "settings.download_limit";
pub const SETTINGS_UPLOAD_LIMIT: &str = "settings.upload_limit";
pub const SETTINGS_LIMIT_HINT: &str = "settings.limit_hint";
pub const SETTINGS_ENABLE_PEX: &str = "settings.enable_pex";
pub const SETTINGS_ENABLE_DHT: &str = "settings.enable_dht";
pub const SETTINGS_DHT_NOTE: &str = "settings.dht_note";
pub const SETTINGS_START_MINIMIZED: &str = "settings.start_minimized";
pub const SETTINGS_MINIMIZE_TO_TRAY: &str = "settings.minimize_to_tray";
pub const SETTINGS_CLOSE_TO_TRAY: &str = "settings.close_to_tray";
pub const SETTINGS_SAVE: &str = "settings.save";
pub const SETTINGS_SAVING: &str = "settings.saving";
pub const SETTINGS_SAVED: &str = "settings.saved";

// ---- 删除确认 ----
pub const DELETE_CONFIRM_TITLE: &str = "delete.confirm_title";
pub const DELETE_CONFIRM_FILES: &str = "delete.confirm_files";
pub const DELETE_CONFIRM_BUTTON: &str = "delete.confirm_button";

// ---- 输入校验提示 ----
pub const INVALID_NON_NEGATIVE_INT: &str = "invalid.non_negative_int";
pub const NUMBER_TOO_LARGE: &str = "number.too_large";
pub const SETTINGS_ERR_DOWNLOAD_DIR: &str = "settings.err_download_dir";

/// 整数范围校验失败的统一提示。
pub fn invalid_int_range(min: impl std::fmt::Display, max: impl std::fmt::Display) -> String {
    let min = min.to_string();
    let max = max.to_string();
    t_fmt("tmpl.invalid_int_range", &[("min", &min), ("max", &max)])
}

/// 带字段名的设置校验错误，如 `监听端口: 请输入 1 到 65535 之间的整数`。
pub fn settings_field_error(field: &str, message: &str) -> String {
    t_fmt("tmpl.settings_field_error", &[("field", field), ("message", message)])
}

/// 标注需要重启后生效的配置项标题。
pub fn settings_restart_hint(label: &str) -> String {
    t_fmt("tmpl.settings_restart_hint", &[("label", label)])
}

/// 已选 .torrent 文件路径文本。
pub fn add_selected_file(path: &str) -> String {
    t_fmt("tmpl.add_selected_file", &[("path", path)])
}

/// 检视结果的种子名称。
pub fn add_inspection_name(name: &str) -> String {
    t_fmt("tmpl.add_inspection_name", &[("name", name)])
}

/// 检视结果的总大小。
pub fn add_inspection_size(size: &str) -> String {
    t_fmt("tmpl.add_inspection_size", &[("size", size)])
}

/// 检视结果的信息哈希。
pub fn add_inspection_hash(hash: &str) -> String {
    t_fmt("tmpl.add_inspection_hash", &[("hash", hash)])
}

/// 检视结果的文件选择摘要。
pub fn add_files_summary(selected: usize, total: usize) -> String {
    let selected = selected.to_string();
    let total = total.to_string();
    t_fmt(
        "tmpl.add_files_summary",
        &[("selected", &selected), ("total", &total)],
    )
}

/// 添加来源解析失败的提示。
pub fn add_source_invalid(message: &str) -> String {
    t_fmt("tmpl.add_source_invalid", &[("message", message)])
}

/// 读取 .torrent 检视失败的提示。
pub fn inspect_failed(message: &str) -> String {
    t_fmt("tmpl.inspect_failed", &[("message", message)])
}

/// 添加任务命令失败的提示。
pub fn add_failed(message: &str) -> String {
    t_fmt("tmpl.add_failed", &[("message", message)])
}

/// 保存设置失败的提示。
pub fn settings_save_failed(message: &str) -> String {
    t_fmt("tmpl.settings_save_failed", &[("message", message)])
}

/// 删除确认说明。
pub fn delete_confirm_message(count: usize) -> String {
    let count = count.to_string();
    t_fmt("tmpl.delete_confirm_message", &[("count", &count)])
}

/// 删除成功后的汇总通知。
pub fn toast_removed(count: usize) -> String {
    let count = count.to_string();
    t_fmt("tmpl.toast_removed", &[("count", &count)])
}

/// 工具栏标题：应用名 + 版本号。
pub fn app_title() -> String {
    let app_name = t(APP_NAME);
    let version = env!("CARGO_PKG_VERSION").to_owned();
    t_fmt("tmpl.app_title", &[("app_name", &app_name), ("version", &version)])
}

/// 工具栏标题悬停提示：当前生效的下载目录。
pub fn download_dir_hint(dir: &str) -> String {
    t_fmt("tmpl.download_dir_hint", &[("dir", dir)])
}

/// 过滤项计数标签，如 `全部 (12)`。
pub fn filter_count_label(label: &str, count: usize) -> String {
    let count = count.to_string();
    t_fmt("tmpl.filter_count_label", &[("label", label), ("count", &count)])
}

/// 状态栏整行文本：下载/上传速率、DHT 节点、连接数、种子连接数与任务数。
pub fn status_bar_line(
    download_rate: &str,
    upload_rate: &str,
    dht_nodes: usize,
    connected_peers: usize,
    connected_seeds: usize,
    torrent_count: usize,
) -> String {
    let dht_nodes = dht_nodes.to_string();
    let connected_peers = connected_peers.to_string();
    let connected_seeds = connected_seeds.to_string();
    let torrent_count = torrent_count.to_string();
    t_fmt(
        "tmpl.status_bar_line",
        &[
            ("download_rate", download_rate),
            ("upload_rate", upload_rate),
            ("dht_nodes", &dht_nodes),
            ("connected_peers", &connected_peers),
            ("connected_seeds", &connected_seeds),
            ("torrent_count", &torrent_count),
        ],
    )
}

/// 打开数据目录失败时的启动错误文案。
pub fn startup_open_error(error: &str) -> String {
    t_fmt("tmpl.startup_open_error", &[("error", error)])
}

/// 会话命令发送失败或回执失败时的错误文案。
pub fn command_failed(error: &str) -> String {
    t_fmt("tmpl.command_failed", &[("error", error)])
}

/// 任务完成通知。
pub fn toast_completed(name: &str) -> String {
    t_fmt("tmpl.toast_completed", &[("name", name)])
}

/// 任务出错通知。
pub fn toast_error(name: &str, message: &str) -> String {
    t_fmt("tmpl.toast_error", &[("name", name), ("message", message)])
}

/// 磁力任务获取到元数据后的通知。
pub fn toast_metadata_loaded(name: &str) -> String {
    t_fmt("tmpl.toast_metadata_loaded", &[("name", name)])
}

/// 新任务添加成功通知。
pub fn toast_torrent_added(name: &str) -> String {
    t_fmt("tmpl.toast_torrent_added", &[("name", name)])
}

/// 分片完成比例文本，如 `3/10`。
pub fn piece_ratio(completed: usize, total: usize) -> String {
    let completed = completed.to_string();
    let total = total.to_string();
    t_fmt("tmpl.piece_ratio", &[("completed", &completed), ("total", &total)])
}

/// 种子/连接数量文本，如 `1/4`。
pub fn seed_peer_ratio(seeds: usize, peers: usize) -> String {
    let seeds = seeds.to_string();
    let peers = peers.to_string();
    t_fmt("tmpl.seed_peer_ratio", &[("seeds", &seeds), ("peers", &peers)])
}

/// 节点进度文本：已拥有分片/总分片 + 百分比。
pub fn peer_progress(pieces_have: u32, total_pieces: u32) -> String {
    let percent = if total_pieces == 0 {
        0.0
    } else {
        f64::from(pieces_have) / f64::from(total_pieces) * 100.0
    };
    let percent = format!("{percent:.1}");
    let pieces_have = pieces_have.to_string();
    let total_pieces = total_pieces.to_string();
    t_fmt(
        "tmpl.peer_progress",
        &[
            ("pieces_have", &pieces_have),
            ("total_pieces", &total_pieces),
            ("percent", &percent),
        ],
    )
}

/// 文件已下载量 + 百分比文本（如 `1.00 KiB (50.0%)`）。
pub fn file_progress(downloaded: &str, downloaded_bytes: u64, total_bytes: u64) -> String {
    let percent = if total_bytes == 0 {
        0.0
    } else {
        (downloaded_bytes.min(total_bytes) as f64 / total_bytes as f64) * 100.0
    };
    let percent = format!("{percent:.1}");
    t_fmt("tmpl.file_progress", &[("downloaded", downloaded), ("percent", &percent)])
}

/// 分片页签摘要，如 `已完成 3 / 10 分片`。
pub fn pieces_summary(completed: usize, total: usize) -> String {
    let completed = completed.to_string();
    let total = total.to_string();
    t_fmt("tmpl.pieces_summary", &[("completed", &completed), ("total", &total)])
}

// ---- 系统关联注册（任务 8 使用） ----
pub const WINDOWS_ONLY: &str = "windows.only";
pub const SETTINGS_SECTION_ASSOCIATION: &str = "settings.section_association";
pub const SETTINGS_ASSOCIATION_HINT: &str = "settings.association_hint";
pub const REGISTRY_BUTTON_TORRENT: &str = "registry.button_torrent";
pub const REGISTRY_BUTTON_MAGNET: &str = "registry.button_magnet";
pub const REGISTRY_CONFIRM_TITLE: &str = "registry.confirm_title";
pub const REGISTRY_CONFIRM_INTRO: &str = "registry.confirm_intro";
pub const REGISTRY_CONFIRM_TARGETS_LABEL: &str = "registry.confirm_targets_label";
pub const REGISTRY_CONFIRM_BUTTON: &str = "registry.confirm_button";
pub const REGISTRY_ACTION_TORRENT: &str = "registry.action_torrent";
pub const REGISTRY_ACTION_MAGNET: &str = "registry.action_magnet";
pub const REGISTRY_CLASSES_KEY: &str = r"Software\Classes";
pub const REGISTRY_CLASSES_DISPLAY: &str = "registry.classes_display";
pub const REGISTRY_TORRENT_EXT: &str = ".torrent";
pub const REGISTRY_TORRENT_PROG_ID: &str = "rust_torrent.torrent";
pub const REGISTRY_TORRENT_DESC: &str = "registry.torrent_desc";
pub const REGISTRY_TORRENT_COMMAND_SUBKEY: &str = r"rust_torrent.torrent\shell\open\command";
pub const REGISTRY_MAGNET_KEY: &str = "magnet";
pub const REGISTRY_MAGNET_DESC: &str = "registry.magnet_desc";
pub const REGISTRY_URL_PROTOCOL_VALUE: &str = "URL Protocol";
pub const REGISTRY_MAGNET_COMMAND_SUBKEY: &str = r"magnet\shell\open\command";

/// 创建托盘图标失败提示（加入启动错误横幅）。
pub fn tray_create_failed(detail: &str) -> String {
    t_fmt("tmpl.tray_create_failed", &[("detail", detail)])
}

/// 获取当前可执行文件路径失败提示。
pub fn current_exe_error(detail: &str) -> String {
    t_fmt("tmpl.current_exe_error", &[("detail", detail)])
}

/// 注册表写入失败提示（附目标键路径与系统错误）。
pub fn registry_write_error(target: &str, detail: &str) -> String {
    t_fmt("tmpl.registry_write_error", &[("target", target), ("detail", detail)])
}

/// 注册表写入成功提示。
pub fn registry_success(action: &str) -> String {
    t_fmt("tmpl.registry_success", &[("action", action)])
}

/// 注册请求整体失败提示。
pub fn registry_failed(detail: &str) -> String {
    t_fmt("tmpl.registry_failed", &[("detail", detail)])
}

/// 确认弹窗中 .torrent 关联将写入的注册表项与值。
pub fn registry_torrent_target_lines(command: &str) -> Vec<String> {
    let prog_id = t("registry.torrent_prog_id");
    let desc = t("registry.torrent_desc");
    vec![
        t_fmt("tmpl.registry_torrent_target_line1", &[("prog_id", &prog_id)]),
        t_fmt(
            "tmpl.registry_torrent_target_line2",
            &[("prog_id", &prog_id), ("desc", &desc)],
        ),
        t_fmt(
            "tmpl.registry_torrent_target_line3",
            &[("prog_id", &prog_id), ("command", command)],
        ),
    ]
}

/// 确认弹窗中 magnet: 协议将写入的注册表项与值。
pub fn registry_magnet_target_lines(command: &str) -> Vec<String> {
    let desc = t("registry.magnet_desc");
    vec![
        t_fmt("tmpl.registry_magnet_target_line1", &[("desc", &desc)]),
        t_fmt("tmpl.registry_magnet_target_line2", &[]),
        t_fmt("tmpl.registry_magnet_target_line3", &[("command", command)]),
    ]
}

// ===========================================================================
// UI 打磨新增文案（按负责模块分区）。
// 约定：每个分区只在本分区锚点注释之后追加常量/函数，不得改动其他分区与上方既有内容；
// 并行修改时若发现本分区内容丢失，重新读取本文件后再补写。
// ===========================================================================

// ---- [UI-POLISH: app/window/tray] ----

// 托盘菜单扩展：添加任务 / 全部开始 / 全部暂停（显示主窗口、退出沿用既有常量）。
pub const TRAY_ADD: &str = "tray.add";
pub const TRAY_START_ALL: &str = "tray.start_all";
pub const TRAY_PAUSE_ALL: &str = "tray.pause_all";

// P1-08：托盘创建失败时的恢复指引（作为启动横幅的独立提示行追加）。
pub const TRAY_CREATE_FAILED_RECOVERY_HINT: &str = "tray.create_failed_recovery_hint";

// P1-06：详情面板标题、关闭按钮与其悬停说明（关闭后保留选择集，切换选中任务自动展开）。
pub const DETAILS_PANEL_TITLE: &str = "details.panel_title";
pub const DETAILS_PANEL_CLOSE: &str = "details.panel_close";
pub const DETAILS_PANEL_CLOSE_HINT: &str = "details.panel_close_hint";
pub const DETAILS_SPEED_BUTTON: &str = "details.speed_button";
pub const DETAILS_SPEED_TITLE: &str = "details.speed_title";
pub const DETAILS_SPEED_DOWNLOAD: &str = "details.speed_download";
pub const DETAILS_SPEED_UPLOAD: &str = "details.speed_upload";
pub const DETAILS_SPEED_EMPTY: &str = "details.speed_empty";

// P1-01 建议 3：工具栏按钮的快捷键提示后缀（与既有按钮说明拼接，不改既有文案）。
pub const SHORTCUT_HINT_SPACE: &str = "shortcut.hint_space";
pub const SHORTCUT_HINT_DELETE: &str = "shortcut.hint_delete";
pub const SHORTCUT_HINT_ADD: &str = "shortcut.hint_add";
pub const SHORTCUT_HINT_SETTINGS: &str = "shortcut.hint_settings";

// P2-03：工具栏按钮悬停时展示当前选中数量。
pub fn selected_count_hint(count: usize) -> String {
    let count = count.to_string();
    t_fmt("tmpl.selected_count_hint", &[("count", &count)])
}

// P2-02：库中有任务但当前筛选无匹配时的空态文案（传给 table 代理的空态渲染函数）。
pub const EMPTY_FILTERED_TORRENT_LIST: &str = "empty.filtered_torrent_list";

// P2-06：toast 悬停暂停自动消失的提示。
pub const TOAST_HOVER_PAUSE_HINT: &str = "toast.hover_pause_hint";

// ---- [UI-POLISH: dialogs] ----

// 添加任务对话框：来源输入框的“粘贴 / 清空”与即时校验提示（不阻塞提交）。
pub const ADD_PASTE: &str = "add.paste";
pub const ADD_CLEAR: &str = "add.clear";
pub const ADD_CLEAR_FILE: &str = "add.clear_file";
pub const ADD_SOURCE_HINT_VALID_MAGNET: &str = "add.source_hint_valid_magnet";
pub const ADD_SOURCE_HINT_VALID_URL: &str = "add.source_hint_valid_url";
pub const ADD_SOURCE_HINT_INVALID: &str = "add.source_hint_invalid";

// 对话框底部的键盘操作提示（仅提示，不改变任何快捷键语义）。
pub const DIALOG_KEYBOARD_HINT: &str = "dialog.keyboard_hint";

// 设置对话框：关键字段悬停说明（单位 / 取值范围 / 生效时机）。
pub const SETTINGS_TIP_LISTEN_PORT: &str = "settings.tip_listen_port";
pub const SETTINGS_TIP_MAX_CONNECTIONS: &str = "settings.tip_max_connections";
pub const SETTINGS_TIP_MAX_ACTIVE_DOWNLOADS: &str = "settings.tip_max_active_downloads";
pub const SETTINGS_TIP_MAX_ACTIVE_SEEDS: &str = "settings.tip_max_active_seeds";
pub const SETTINGS_TIP_DOWNLOAD_LIMIT: &str = "settings.tip_download_limit";
pub const SETTINGS_TIP_UPLOAD_LIMIT: &str = "settings.tip_upload_limit";
pub const SETTINGS_TIP_DOWNLOAD_DIR: &str = "settings.tip_download_dir";

// 删除确认：多选数量与“同时删除下载的文件”的风险说明（仅文案，不改删除行为）。
pub fn delete_confirm_count_line(count: usize) -> String {
    let count = count.to_string();
    t_fmt("tmpl.delete_confirm_count_line", &[("count", &count)])
}
pub const DELETE_CONFIRM_FILES_KEEP_NOTE: &str = "delete.confirm_files_keep_note";
pub const DELETE_CONFIRM_FILES_DELETE_WARNING: &str = "delete.confirm_files_delete_warning";

// ---- [UI-POLISH: details] ----

// 常规页签：信息哈希/保存路径一键复制与页内短暂反馈。
pub const DETAILS_COPY_BUTTON: &str = "details.copy_button";
pub const DETAILS_COPY_HASH_HINT: &str = "details.copy_hash_hint";
pub const DETAILS_COPY_PATH_HINT: &str = "details.copy_path_hint";
pub const DETAILS_COPIED: &str = "details.copied";

// 文件页签：批量设置全部文件优先级的快捷按钮。
pub const FILES_BATCH_TITLE: &str = "files.batch_title";
pub const FILES_BATCH_SKIP: &str = "files.batch_skip";
pub const FILES_BATCH_LOW: &str = "files.batch_low";
pub const FILES_BATCH_NORMAL: &str = "files.batch_normal";
pub const FILES_BATCH_HIGH: &str = "files.batch_high";

/// 批量优先级按钮的悬停说明。
pub fn files_batch_hint(priority_label: &str) -> String {
    t_fmt("tmpl.files_batch_hint", &[("priority_label", priority_label)])
}

/// 文件“已下载”列悬停提示：精确字节数与完成百分比。
pub fn file_downloaded_tooltip(downloaded: u64, total: u64) -> String {
    let percent = if total == 0 {
        0.0
    } else {
        (downloaded.min(total) as f64 / total as f64) * 100.0
    };
    let percent = format!("{percent:.1}");
    let downloaded = downloaded.to_string();
    let total = total.to_string();
    t_fmt(
        "tmpl.file_downloaded_tooltip",
        &[
            ("downloaded", &downloaded),
            ("total", &total),
            ("percent", &percent),
        ],
    )
}

// 分片页签：颜色图例与单元格悬停提示。
pub const PIECE_LEGEND_TITLE: &str = "piece.legend_title";
pub const PIECE_LEGEND_EMPTY: &str = "piece.legend_empty";
pub const PIECE_LEGEND_PARTIAL: &str = "piece.legend_partial";
pub const PIECE_LEGEND_FULL: &str = "piece.legend_full";
pub const PIECE_STATUS_DONE: &str = "piece.status_done";
pub const PIECE_STATUS_MISSING: &str = "piece.status_missing";

/// 单个分片单元格提示（序号使用从 1 开始的人类编号）。
pub fn piece_tooltip_single(index: usize, owned: bool) -> String {
    let status = if owned {
        t("piece.status_done")
    } else {
        t("piece.status_missing")
    };
    let index = index.to_string();
    t_fmt("tmpl.piece_tooltip_single", &[("index", &index), ("status", &status)])
}

/// 聚合分片区间单元格提示：序号区间、片数与完成情况。
pub fn piece_tooltip_range(start: usize, end: usize, owned: usize, total: usize) -> String {
    let percent = if total == 0 {
        0.0
    } else {
        owned as f64 / total as f64 * 100.0
    };
    let percent = format!("{percent:.1}");
    let start = start.to_string();
    let end = end.to_string();
    let owned = owned.to_string();
    let total = total.to_string();
    t_fmt(
        "tmpl.piece_tooltip_range",
        &[
            ("start", &start),
            ("end", &end),
            ("total", &total),
            ("owned", &owned),
            ("percent", &percent),
        ],
    )
}

// ---- [UI-POLISH: table/state] ----

// 表头悬停提示：说明点击排序与再次点击切换方向。
pub const TABLE_HEADER_SORT_HINT: &str = "table.header_sort_hint";

// 右键菜单：全选当前可见行、复制右键行名称。
pub const TABLE_MENU_SELECT_ALL: &str = "table.menu_select_all";
pub const TABLE_MENU_COPY_NAME: &str = "table.menu_copy_name";

/// 进度列悬停提示：百分比 + 已下载 / 总大小（字节文本由调用方用 `format_size` 格式化）。
pub fn table_progress_tooltip(percent: f32, downloaded: &str, total: &str) -> String {
    let percent = format!("{percent:.1}");
    t_fmt(
        "tmpl.table_progress_tooltip",
        &[("percent", &percent), ("downloaded", downloaded), ("total", total)],
    )
}

/// 失败任务状态列前缀符号（与错误色配合，避免仅靠颜色编码区分失败状态）。
pub const TABLE_STATE_FAILED_PREFIX: &str = "table.state_failed_prefix";

// ===========================================================================
// qBittorrent 风格主窗口（菜单栏 / 图标工具栏 / 筛选侧栏 / 搜索筛选行 / 状态栏 / 关于）
// ===========================================================================

// ---- 菜单栏 ----
pub const MENU_FILE: &str = "menu.file";
pub const MENU_EDIT: &str = "menu.edit";
pub const MENU_VIEW: &str = "menu.view";
pub const MENU_TOOLS: &str = "menu.tools";
pub const MENU_HELP: &str = "menu.help";
pub const MENU_FILE_ADD_FILE: &str = "menu.file_add_file";
pub const MENU_FILE_ADD_LINK: &str = "menu.file_add_link";
pub const MENU_FILE_EXIT: &str = "menu.file_exit";
pub const MENU_EDIT_RESUME: &str = "menu.edit_resume";
pub const MENU_EDIT_PAUSE: &str = "menu.edit_pause";
pub const MENU_EDIT_RECHECK: &str = "menu.edit_recheck";
pub const MENU_EDIT_DELETE: &str = "menu.edit_delete";
pub const MENU_EDIT_SELECT_ALL: &str = "menu.edit_select_all";
pub const MENU_EDIT_SELECT_NONE: &str = "menu.edit_select_none";
pub const MENU_VIEW_TOOLBAR: &str = "menu.view_toolbar";
pub const MENU_VIEW_STATUSBAR: &str = "menu.view_statusbar";
pub const MENU_VIEW_FILTERS: &str = "menu.view_filters";
pub const MENU_VIEW_SEARCH: &str = "menu.view_search";
pub const MENU_VIEW_DETAILS: &str = "menu.view_details";
pub const MENU_TOOLS_OPTIONS: &str = "menu.tools_options";
pub const MENU_HELP_ABOUT: &str = "menu.help_about";

// ---- 关于对话框 ----
pub const ABOUT_DIALOG_TITLE: &str = "about.dialog_title";
pub const ABOUT_DESCRIPTION: &str = "about.description";
pub const DIALOG_CLOSE: &str = "dialog.close";

// ---- 图标工具栏 ----
pub const TOOLBAR_ADD_LINK: &str = "toolbar.add_link";
pub const TOOLBAR_ADD_FILE: &str = "toolbar.add_file";
pub const TOOLBAR_ADD_LINK_HINT: &str = "toolbar.add_link_hint";
pub const TOOLBAR_ADD_FILE_HINT: &str = "toolbar.add_file_hint";

// ---- 筛选侧栏（状态/类别/标签/Tracker 分组） ----
pub const FILTER_SECTION_STATUS: &str = "filter.section_status";
pub const FILTER_SECTION_CATEGORIES: &str = "filter.section_categories";
pub const FILTER_SECTION_TAGS: &str = "filter.section_tags";
pub const FILTER_SECTION_TRACKERS: &str = "filter.section_trackers";
pub const FILTER_SEEDING: &str = "filter.seeding";
pub const FILTER_RESUMED: &str = "filter.resumed";
pub const FILTER_ACTIVE: &str = "filter.active";
pub const FILTER_INACTIVE: &str = "filter.inactive";
pub const FILTER_CATEGORIES_ALL: &str = "filter.categories_all";
pub const FILTER_CATEGORIES_UNCATEGORIZED: &str = "filter.categories_uncategorized";
pub const FILTER_TAGS_ALL: &str = "filter.tags_all";
pub const FILTER_TAGS_UNTAGGED: &str = "filter.tags_untagged";
pub const FILTER_TRACKERS_ALL: &str = "filter.trackers_all";
pub const FILTER_TRACKERS_MISSING: &str = "filter.trackers_missing";
pub const FILTER_TRACKERS_ERROR: &str = "filter.trackers_error";
pub const FILTER_TRACKERS_OTHER_ERROR: &str = "filter.trackers_other_error";
pub const FILTER_TRACKERS_WARNING: &str = "filter.trackers_warning";

// ---- 搜索筛选行 ----
pub const SEARCH_FILTER_HINT: &str = "search.filter_hint";
pub const SEARCH_FILTER_CLEAR: &str = "search.filter_clear";
pub const SEARCH_FIELD_LABEL: &str = "search.field_label";
pub const SEARCH_FIELD_NAME: &str = "search.field_name";
pub const SEARCH_FIELD_HASH: &str = "search.field_hash";
pub const SEARCH_LOCK_HINT: &str = "search.lock_hint";

// ---- 状态栏补充 ----
pub const STATUS_CONNECTED: &str = "status.connected";
pub const STATUS_DISCONNECTED: &str = "status.disconnected";
pub const STATUS_DHT_NODES: &str = "status.dht_nodes";
pub const STATUS_PORT_MAPPINGS: &str = "status.port_mappings";


// ---- 主窗口页签（传输 / RSS） ----
pub const TAB_TRANSFER: &str = "tab.transfer";
pub const TAB_RSS: &str = "tab.rss";
pub const RSS_EMPTY: &str = "rss.empty";

// ---- 从 URL 下载对话框 ----
pub const URL_DIALOG_TITLE: &str = "url.dialog_title";
pub const URL_DIALOG_LABEL: &str = "url.dialog_label";
pub const URL_DIALOG_HINT: &str = "url.dialog_hint";
pub const URL_DIALOG_DOWNLOAD: &str = "url.dialog_download";
pub const URL_DIALOG_EMPTY: &str = "url.dialog_empty";
pub const URL_DIALOG_INVALID: &str = "url.dialog_invalid";
pub const URL_DIALOG_ADDED: &str = "url.dialog_added";

/// 主窗口页签计数标签，如 `传输 (3)`。
pub fn tab_count_label(label: &str, count: usize) -> String {
    let count = count.to_string();
    t_fmt("tmpl.tab_count_label", &[("label", label), ("count", &count)])
}

/// 状态栏 DHT 节点文本，如 `DHT: 7 节点`。
pub fn dht_nodes_label(nodes: usize) -> String {
    let nodes = nodes.to_string();
    t_fmt("tmpl.dht_nodes_label", &[("nodes", &nodes)])
}

/// 语言在设置下拉中的显示文案键（各语言用自己的语言名称标注）。
pub fn language_label_key(language: Language) -> &'static str {
    match language {
        Language::ZhCn => SETTINGS_LANGUAGE_ZH_CN,
        Language::EnUs => SETTINGS_LANGUAGE_EN_US,
    }
}

/// URL 对话框逐行校验失败文案。
pub fn url_dialog_invalid(line: &str) -> String {
    t_fmt("tmpl.url_dialog_invalid", &[("line", line)])
}

// ===========================================================================
// M6 UI：类别与标签（Task 1）、自动管理规则（Task 2）、带宽调度与替代限速（Task 5）
// ===========================================================================

// ---- 表格列与右键菜单（类别 / 标签） ----
/// 表格“类别”列表头。
pub const COL_CATEGORY: &str = "col.category";
/// 表格“标签”列表头。
pub const COL_TAGS: &str = "col.tags";
/// 右键菜单“设置类别…”。
pub const CTX_SET_CATEGORY: &str = "ctx.set_category";
/// 右键菜单“添加标签…”。
pub const CTX_ADD_TAGS: &str = "ctx.add_tags";
/// 右键菜单“移除标签…”。
pub const CTX_REMOVE_TAGS: &str = "ctx.remove_tags";

// ---- 类别 / 标签对话框 ----
/// “设置类别”对话框标题。
pub const META_SET_CATEGORY_TITLE: &str = "meta.set_category_title";
/// “添加标签”对话框标题。
pub const META_ADD_TAGS_TITLE: &str = "meta.add_tags_title";
/// “移除标签”对话框标题。
pub const META_REMOVE_TAGS_TITLE: &str = "meta.remove_tags_title";
/// 类别输入框标签。
pub const META_CATEGORY_LABEL: &str = "meta.category_label";
/// 类别下拉中的“清除类别”项。
pub const META_CATEGORY_NONE: &str = "meta.category_none";
/// 类别下拉中的“新建类别…”项。
pub const META_CATEGORY_NEW: &str = "meta.category_new";
/// 标签输入框标签。
pub const META_TAGS_LABEL: &str = "meta.tags_label";
/// 标签输入框提示（分隔符说明）。
pub const META_TAGS_HINT: &str = "meta.tags_hint";
/// 所选任务没有任何标签时的提示。
pub const META_NO_TAGS: &str = "meta.no_tags";
/// 类别 / 标签输入为空时的校验提示。
pub const META_ERR_EMPTY: &str = "meta.err_empty";

// ---- 自动管理规则 ----
/// 设置对话框“自动管理”分区标题。
pub const SETTINGS_SECTION_RULES: &str = "settings.section_rules";
/// 规则列表标题。
pub const RULES_TITLE: &str = "rules.title";
/// 新建规则按钮。
pub const RULES_NEW: &str = "rules.new";
/// 编辑规则按钮。
pub const RULES_EDIT: &str = "rules.edit";
/// 删除规则按钮。
pub const RULES_DELETE: &str = "rules.delete";
/// “对现有任务重新应用”按钮。
pub const RULES_APPLY_EXISTING: &str = "rules.apply_existing";
/// 规则保存成功提示。
pub const RULES_SAVED: &str = "rules.saved";
/// 尚无规则时的提示。
pub const RULES_EMPTY: &str = "rules.empty";
/// 规则名称字段标签。
pub const RULES_NAME: &str = "rules.name";
/// 规则启用开关标签。
pub const RULES_ENABLED: &str = "rules.enabled";
/// 匹配 tracker 字段标签。
pub const RULES_MATCH_TRACKER: &str = "rules.match_tracker";
/// 匹配保存路径字段标签。
pub const RULES_MATCH_SAVE_PATH: &str = "rules.match_save_path";
/// 匹配名称关键字字段标签。
pub const RULES_MATCH_NAME: &str = "rules.match_name";
/// 匹配名称通配符字段标签。
pub const RULES_MATCH_NAME_REGEX: &str = "rules.match_name_regex";
/// 目标类别字段标签。
pub const RULES_CATEGORY: &str = "rules.category";
/// 目标保存路径字段标签。
pub const RULES_SAVE_PATH: &str = "rules.save_path";
/// 启动方式字段标签。
pub const RULES_START_PAUSED: &str = "rules.start_paused";
/// 启动方式：不改变。
pub const RULES_START_KEEP: &str = "rules.start_keep";
/// 启动方式：暂停。
pub const RULES_START_PAUSED_VALUE: &str = "rules.start_paused_value";
/// 启动方式：立即开始。
pub const RULES_START_ACTIVE: &str = "rules.start_active";
/// 规则添加标签字段标签。
pub const RULES_ADD_TAGS: &str = "rules.add_tags";
/// 规则“同时应用到现有任务”开关标签。
pub const RULES_APPLY_TO_EXISTING: &str = "rules.apply_to_existing";
/// 规则名称为空的校验提示。
pub const RULES_ERR_NAME: &str = "rules.err_name";
/// 规则保存路径非绝对路径的校验提示。
pub const RULES_ERR_SAVE_PATH: &str = "rules.err_save_path";
/// 规则“匹配条件”分组标题。
pub const RULES_CONDITIONS: &str = "rules.conditions";
/// 规则“执行动作”分组标题。
pub const RULES_ACTIONS: &str = "rules.actions";
/// 保存规则按钮。
pub const RULES_SAVE: &str = "rules.save";

// ---- 带宽调度与替代限速 ----
/// 设置对话框“带宽调度”分区标题。
pub const SETTINGS_SECTION_SCHEDULE: &str = "settings.section_schedule";
/// 时段表标题。
pub const SCHEDULE_TITLE: &str = "schedule.title";
/// 新建时段按钮。
pub const SCHEDULE_NEW: &str = "schedule.new";
/// 编辑时段按钮。
pub const SCHEDULE_EDIT: &str = "schedule.edit";
/// 删除时段按钮。
pub const SCHEDULE_DELETE: &str = "schedule.delete";
/// “启用带宽调度”开关标签。
pub const SCHEDULE_ENABLE: &str = "schedule.enable";
/// 时段开始时间字段标签。
pub const SCHEDULE_START: &str = "schedule.start";
/// 时段结束时间字段标签。
pub const SCHEDULE_END: &str = "schedule.end";
/// 时段生效星期分组标题。
pub const SCHEDULE_DAYS: &str = "schedule.days";
/// 时段内下载限速字段标签。
pub const SCHEDULE_DOWNLOAD_LIMIT: &str = "schedule.download_limit";
/// 时段内上传限速字段标签。
pub const SCHEDULE_UPLOAD_LIMIT: &str = "schedule.upload_limit";
/// 时段“使用替代限速”开关标签。
pub const SCHEDULE_USE_ALT: &str = "schedule.use_alt";
/// 保存带宽调度按钮。
pub const SCHEDULE_SAVE: &str = "schedule.save";
/// 带宽调度保存成功提示。
pub const SCHEDULE_SAVED: &str = "schedule.saved";
/// 尚无时段时的提示。
pub const SCHEDULE_EMPTY: &str = "schedule.empty";
/// 时间格式非法的校验提示。
pub const SCHEDULE_ERR_TIME: &str = "schedule.err_time";
/// 未选择任何星期的校验提示。
pub const SCHEDULE_ERR_DAYS: &str = "schedule.err_days";
/// 限速“不限速”文案。
pub const SCHEDULE_UNLIMITED: &str = "schedule.unlimited";
/// 替代下载限速字段标签。
pub const SCHEDULE_ALT_DOWNLOAD: &str = "schedule.alt_download";
/// 替代上传限速字段标签。
pub const SCHEDULE_ALT_UPLOAD: &str = "schedule.alt_upload";
/// 星期一（调度生效日）。
pub const SCHEDULE_DAY_MON: &str = "schedule.day_mon";
/// 星期二（调度生效日）。
pub const SCHEDULE_DAY_TUE: &str = "schedule.day_tue";
/// 星期三（调度生效日）。
pub const SCHEDULE_DAY_WED: &str = "schedule.day_wed";
/// 星期四（调度生效日）。
pub const SCHEDULE_DAY_THU: &str = "schedule.day_thu";
/// 星期五（调度生效日）。
pub const SCHEDULE_DAY_FRI: &str = "schedule.day_fri";
/// 星期六（调度生效日）。
pub const SCHEDULE_DAY_SAT: &str = "schedule.day_sat";
/// 星期日（调度生效日）。
pub const SCHEDULE_DAY_SUN: &str = "schedule.day_sun";

// ---- 工具栏 / 托盘 / 状态栏：替代限速 ----
/// 工具栏“替代限速”按钮标题。
pub const TOOLBAR_ALT_LIMITS: &str = "toolbar.alt_limits";
/// 工具栏“替代限速”按钮说明。
pub const TOOLBAR_ALT_LIMITS_HINT: &str = "toolbar.alt_limits_hint";
/// 托盘菜单“替代限速”项。
pub const TRAY_ALT_LIMITS: &str = "tray.alt_limits";
/// 状态栏替代限速生效标记。
pub const STATUS_ALT_LIMITS: &str = "status.alt_limits";

/// 类别 / 标签对话框的目标任务提示，如 `将应用到 3 个任务`。
pub fn meta_target_hint(count: usize) -> String {
    let count = count.to_string();
    t_fmt("tmpl.meta_target_hint", &[("count", &count)])
}

/// 规则重新应用完成提示，如 `已对 5 个任务重新应用规则`。
pub fn rules_applied(count: usize) -> String {
    let count = count.to_string();
    t_fmt("tmpl.rules_applied", &[("count", &count)])
}

/// 带宽调度条目摘要（星期 / 时间窗 / 限速）。
pub fn schedule_entry_summary(days: &str, time_range: &str, limits: &str) -> String {
    t_fmt(
        "tmpl.schedule_entry_summary",
        &[
            ("days", days),
            ("time_range", time_range),
            ("limits", limits),
        ],
    )
}

/// 带宽调度条目的时间窗文本，如 `22:00 - 06:00`。
pub fn schedule_time_range(start: &str, end: &str) -> String {
    t_fmt(
        "tmpl.schedule_time_range",
        &[("start", start), ("end", end)],
    )
}

/// 带宽调度条目的限速摘要文本。
pub fn schedule_limits(download: &str, upload: &str) -> String {
    t_fmt(
        "tmpl.schedule_limits",
        &[("download", download), ("upload", upload)],
    )
}
// ============================================================================
// M6 UI：RSS 面板（Task 3）、搜索对话框（Task 4）、种子制作（Task 6）、日志与统计（Task 7）
// ============================================================================

// ---- RSS 面板 ----
/// RSS 面板“订阅”分区标题。
pub const RSS_FEEDS: &str = "rss.feeds";
/// RSS 面板“规则”分区标题。
pub const RSS_RULES: &str = "rss.rules";
/// RSS 面板“条目”分区标题。
pub const RSS_ITEMS: &str = "rss.items";
/// 新建订阅按钮。
pub const RSS_ADD_FEED: &str = "rss.add_feed";
/// 编辑订阅按钮。
pub const RSS_EDIT_FEED: &str = "rss.edit_feed";
/// 删除订阅按钮。
pub const RSS_REMOVE_FEED: &str = "rss.remove_feed";
/// 订阅名称字段标签。
pub const RSS_FEED_NAME: &str = "rss.feed_name";
/// 订阅地址字段标签。
pub const RSS_FEED_URL: &str = "rss.feed_url";
/// 订阅启用开关标签。
pub const RSS_FEED_ENABLED: &str = "rss.feed_enabled";
/// 订阅刷新间隔字段标签。
pub const RSS_FEED_INTERVAL: &str = "rss.feed_interval";
/// 刷新全部订阅按钮。
pub const RSS_REFRESH_ALL: &str = "rss.refresh_all";
/// 刷新单个订阅按钮。
pub const RSS_REFRESH: &str = "rss.refresh";
/// 下载 RSS 条目按钮。
pub const RSS_DOWNLOAD: &str = "rss.download";
/// RSS 错误列表标题。
pub const RSS_ERRORS: &str = "rss.errors";
/// 尚无订阅时的提示。
pub const RSS_NO_FEEDS: &str = "rss.no_feeds";
/// 尚无条目时的提示。
pub const RSS_NO_ITEMS: &str = "rss.no_items";
/// 尚无规则时的提示。
pub const RSS_NO_RULES: &str = "rss.no_rules";
/// 新建规则按钮。
pub const RSS_ADD_RULE: &str = "rss.add_rule";
/// 编辑规则按钮。
pub const RSS_EDIT_RULE: &str = "rss.edit_rule";
/// 删除规则按钮。
pub const RSS_REMOVE_RULE: &str = "rss.remove_rule";
/// 规则名称字段标签。
pub const RSS_RULE_NAME: &str = "rss.rule_name";
/// 规则启用开关标签。
pub const RSS_RULE_ENABLED: &str = "rss.rule_enabled";
/// 规则适用订阅字段标签。
pub const RSS_RULE_FEEDS: &str = "rss.rule_feeds";
/// 规则标题必须包含字段标签。
pub const RSS_RULE_MUST_CONTAIN: &str = "rss.rule_must_contain";
/// 规则标题不得包含字段标签。
pub const RSS_RULE_MUST_NOT_CONTAIN: &str = "rss.rule_must_not_contain";
/// 规则目标类别字段标签。
pub const RSS_RULE_CATEGORY: &str = "rss.rule_category";
/// 规则目标保存路径字段标签。
pub const RSS_RULE_SAVE_PATH: &str = "rss.rule_save_path";
/// 规则添加标签字段标签。
pub const RSS_RULE_TAGS: &str = "rss.rule_tags";
/// 规则“添加后暂停”开关标签。
pub const RSS_RULE_START_PAUSED: &str = "rss.rule_start_paused";
/// RSS 条目状态：待处理。
pub const RSS_STATE_PENDING: &str = "rss.state_pending";
/// RSS 条目状态：已下载。
pub const RSS_STATE_DOWNLOADED: &str = "rss.state_downloaded";
/// RSS 条目状态：失败。
pub const RSS_STATE_FAILED: &str = "rss.state_failed";
/// RSS 面板忙碌提示。
pub const RSS_BUSY: &str = "rss.busy";
/// RSS 订阅编辑对话框标题。
pub const RSS_FEED_DIALOG_TITLE: &str = "rss.feed_dialog_title";
/// RSS 规则编辑对话框标题。
pub const RSS_RULE_DIALOG_TITLE: &str = "rss.rule_dialog_title";
/// RSS 面板保存按钮。
pub const RSS_SAVE: &str = "rss.save";
/// RSS 面板“添加”短按钮文案（列表头部操作）。
pub const RSS_ADD: &str = "rss.add";
/// RSS 面板“编辑”短按钮文案（列表头部操作）。
pub const RSS_EDIT: &str = "rss.edit";
/// RSS 面板“删除”短按钮文案（列表头部操作）。
pub const RSS_REMOVE: &str = "rss.remove";

// ---- 搜索对话框 ----
/// 搜索对话框标题。
pub const SEARCH_DIALOG_TITLE: &str = "search.dialog_title";
/// 搜索插件字段标签。
pub const SEARCH_PLUGIN: &str = "search.plugin";
/// 搜索分类字段标签。
pub const SEARCH_CATEGORY: &str = "search.category";
/// 搜索关键字字段标签。
pub const SEARCH_KEYWORD: &str = "search.keyword";
/// 执行搜索按钮。
pub const SEARCH_RUN: &str = "search.run";
/// 把搜索结果加入会话按钮。
pub const SEARCH_ADD: &str = "search.add";
/// 搜索结果分区标题。
pub const SEARCH_RESULTS: &str = "search.results";
/// 尚无搜索结果时的提示。
pub const SEARCH_NO_RESULTS: &str = "search.no_results";
/// 没有可用搜索插件时的提示。
pub const SEARCH_NO_PLUGINS: &str = "search.no_plugins";
/// 搜索能力边界说明（不支持 HTML 抓取型站点）。
pub const SEARCH_UNSUPPORTED_HTML: &str = "search.unsupported_html";
/// 搜索忙碌提示。
pub const SEARCH_BUSY: &str = "search.busy";
/// 搜索结果表“名称”列。
pub const SEARCH_COL_NAME: &str = "search.col_name";
/// 搜索结果表“大小”列。
pub const SEARCH_COL_SIZE: &str = "search.col_size";
/// 搜索结果表“种子”列。
pub const SEARCH_COL_SEEDERS: &str = "search.col_seeders";
/// 搜索结果表“下载”列。
pub const SEARCH_COL_LEECHERS: &str = "search.col_leechers";
/// 搜索结果表“来源”列。
pub const SEARCH_COL_SOURCE: &str = "search.col_source";
/// 搜索结果已加入会话提示。
pub const SEARCH_ADDED: &str = "search.added";

// ---- 种子制作对话框 ----
/// 种子制作对话框标题。
pub const CREATE_DIALOG_TITLE: &str = "create.dialog_title";
/// 选择内容目录按钮。
pub const CREATE_CHOOSE_DIR: &str = "create.choose_dir";
/// 内容目录字段标签。
pub const CREATE_ROOT_LABEL: &str = "create.root_label";
/// 文件数标签。
pub const CREATE_FILE_COUNT: &str = "create.file_count";
/// 总大小标签。
pub const CREATE_TOTAL_SIZE: &str = "create.total_size";
/// 目录中没有文件时的提示。
pub const CREATE_NO_FILES: &str = "create.no_files";
/// 种子版本字段标签。
pub const CREATE_VERSION: &str = "create.version";
/// 种子版本：v1。
pub const CREATE_VERSION_V1: &str = "create.version_v1";
/// 种子版本：hybrid。
pub const CREATE_VERSION_HYBRID: &str = "create.version_hybrid";
/// 种子版本：v2。
pub const CREATE_VERSION_V2: &str = "create.version_v2";
/// 分片长度字段标签。
pub const CREATE_PIECE_LENGTH: &str = "create.piece_length";
/// 分片长度非法提示。
pub const CREATE_PIECE_LENGTH_INVALID: &str = "create.piece_length_invalid";
/// tracker 列表字段标签。
pub const CREATE_TRACKERS: &str = "create.trackers";
/// web seed 列表字段标签。
pub const CREATE_WEB_SEEDS: &str = "create.web_seeds";
/// 私有种子开关标签。
pub const CREATE_PRIVATE: &str = "create.private";
/// 注释字段标签。
pub const CREATE_COMMENT: &str = "create.comment";
/// 制作进度提示。
pub const CREATE_BUSY: &str = "create.busy";
/// “保存 .torrent”按钮。
pub const CREATE_SAVE: &str = "create.save";
/// “保存并加入会话”按钮。
pub const CREATE_SAVE_AND_ADD: &str = "create.save_and_add";
/// 种子已保存提示。
pub const CREATE_SAVED: &str = "create.saved";
/// 未选择内容目录时的提示。
pub const CREATE_SELECT_DIR: &str = "create.select_dir";
/// info hash (v1) 标签。
pub const CREATE_INFO_HASH_V1: &str = "create.info_hash_v1";
/// info hash (v2) 标签。
pub const CREATE_INFO_HASH_V2: &str = "create.info_hash_v2";

// ---- 日志面板 ----
/// 主窗口“日志”页签。
pub const TAB_LOGS: &str = "tab.logs";
/// 日志级别过滤标签。
pub const LOG_LEVEL: &str = "log.level";
/// 日志关键字过滤标签。
pub const LOG_KEYWORD: &str = "log.keyword";
/// 日志任务过滤标签。
pub const LOG_TASK: &str = "log.task";
/// 日志任务过滤的“全部任务”项。
pub const LOG_ALL_TASKS: &str = "log.all_tasks";
/// 导出日志按钮。
pub const LOG_EXPORT: &str = "log.export";
/// 日志已导出提示。
pub const LOG_EXPORTED: &str = "log.exported";
/// 尚无日志时的提示。
pub const LOG_NO_ENTRIES: &str = "log.no_entries";
/// 日志面板忙碌提示。
pub const LOG_BUSY: &str = "log.busy";
/// 日志级别：调试。
pub const LOG_LEVEL_DEBUG: &str = "log.level_debug";
/// 日志级别：信息。
pub const LOG_LEVEL_INFO: &str = "log.level_info";
/// 日志级别：警告。
pub const LOG_LEVEL_WARN: &str = "log.level_warn";
/// 日志级别：错误。
pub const LOG_LEVEL_ERROR: &str = "log.level_error";

// ---- 统计对话框 ----
/// 统计对话框标题。
pub const STATS_DIALOG_TITLE: &str = "stats.dialog_title";
/// 全局累计统计分区标题。
pub const STATS_GLOBAL: &str = "stats.global";
/// 全局累计下载标签。
pub const STATS_SESSION_DOWNLOADED: &str = "stats.session_downloaded";
/// 全局累计上传标签。
pub const STATS_SESSION_UPLOADED: &str = "stats.session_uploaded";
/// 全局累计运行时长标签。
pub const STATS_TOTAL_UPTIME: &str = "stats.total_uptime";
/// 全局累计添加任务数标签。
pub const STATS_TORRENTS_ADDED: &str = "stats.torrents_added";
/// 全局累计完成任务数标签。
pub const STATS_TORRENTS_COMPLETED: &str = "stats.torrents_completed";
/// 每任务统计分区标题。
pub const STATS_TASKS: &str = "stats.tasks";
/// 统计表“上传”列。
pub const STATS_COL_UPLOADED: &str = "stats.col_uploaded";
/// 统计表“下载”列。
pub const STATS_COL_DOWNLOADED: &str = "stats.col_downloaded";
/// 统计表“做种时长”列。
pub const STATS_COL_SEEDING: &str = "stats.col_seeding";
/// 统计表“完成次数”列。
pub const STATS_COL_COMPLETED: &str = "stats.col_completed";
/// 统计柱状图标题。
pub const STATS_CHART: &str = "stats.chart";
/// 导出统计文本按钮。
pub const STATS_EXPORT_TEXT: &str = "stats.export_text";
/// 导出统计 CSV 按钮。
pub const STATS_EXPORT_CSV: &str = "stats.export_csv";
/// 统计已导出提示。
pub const STATS_EXPORTED: &str = "stats.exported";
/// 尚无任务统计时的提示。
pub const STATS_NO_TASKS: &str = "stats.no_tasks";

// ---- 菜单（工具） ----
/// 菜单“工具 → 搜索…”。
pub const MENU_TOOLS_SEARCH: &str = "menu.tools_search";
/// 菜单“工具 → 制作种子…”。
pub const MENU_TOOLS_CREATE: &str = "menu.tools_create";
/// 菜单“工具 → 统计…”。
pub const MENU_TOOLS_STATS: &str = "menu.tools_stats";

/// RSS 刷新完成提示，如 `刷新完成，新增 3 个条目`。
pub fn rss_refresh_done(count: usize) -> String {
    let count = count.to_string();
    t_fmt("tmpl.rss_refresh_done", &[("count", &count)])
}

/// 搜索结果数量提示，如 `找到 12 条结果`。
pub fn search_result_count(count: usize) -> String {
    let count = count.to_string();
    t_fmt("tmpl.search_result_count", &[("count", &count)])
}

/// 制作结果摘要，如 `12 个文件，共 34.5 MiB`。
pub fn create_file_summary(count: usize, size: &str) -> String {
    let count = count.to_string();
    t_fmt("tmpl.create_file_summary", &[("count", &count), ("size", size)])
}

/// 种子保存提示，如 `种子已保存到 C:\\data\\x.torrent`。
pub fn create_saved(path: &str) -> String {
    t_fmt("tmpl.create_saved", &[("path", path)])
}

/// 统计导出提示，如 `统计已导出到 C:\\data\\stats.csv`。
pub fn stats_exported(path: &str) -> String {
    t_fmt("tmpl.stats_exported", &[("path", path)])
}

/// 日志导出提示，如 `日志已导出到 C:\\data\\logs.txt`。
pub fn logs_exported(path: &str) -> String {
    t_fmt("tmpl.logs_exported", &[("path", path)])
}

