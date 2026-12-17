//! 界面文案集中定义：所有用户可见文本均来自本模块，其他 UI 模块不得散落硬编码文案。

/// 应用标识（窗口标题、托盘提示等使用）。
pub const APP_NAME: &str = "rust_torrent";
/// 窗口标题。
pub const WINDOW_TITLE: &str = "rust_torrent";
/// 空值占位符（无数据时显示）。
pub const EMPTY_VALUE: &str = "—";
/// 无穷大符号（比率为无穷时显示）。
pub const INFINITY_VALUE: &str = "∞";
/// 预计剩余时间超过 99 小时时显示。
pub const ETA_OVER_LIMIT: &str = ">99h";
/// 表头升序排序指示符。
pub const SORT_ASC_SUFFIX: &str = " ▲";
/// 表头降序排序指示符。
pub const SORT_DESC_SUFFIX: &str = " ▼";

// ---- 工具栏 ----
pub const TOOLBAR_START: &str = "开始";
pub const TOOLBAR_PAUSE: &str = "暂停";
pub const TOOLBAR_RECHECK: &str = "重新校验";
pub const TOOLBAR_ADD: &str = "添加";
pub const TOOLBAR_SETTINGS: &str = "设置";
pub const TOOLBAR_DELETE: &str = "删除";
pub const TOOLBAR_START_HINT: &str = "开始选中的任务";
pub const TOOLBAR_PAUSE_HINT: &str = "暂停选中的任务";
pub const TOOLBAR_RECHECK_HINT: &str = "重新校验选中的任务";

// ---- 过滤侧栏 ----
pub const FILTERS_TITLE: &str = "筛选";
pub const FILTER_ALL: &str = "全部";
pub const FILTER_DOWNLOADING: &str = "下载";
pub const FILTER_CHECKING: &str = "正在检查";
pub const FILTER_COMPLETED: &str = "完成";
pub const FILTER_PAUSED: &str = "暂停";
pub const FILTER_FAILED: &str = "错误";
pub const FILTER_STOPPED: &str = "已停止";
pub const FILTER_UPLOAD_PAUSED: &str = "上传已暂停";
pub const FILTER_DOWNLOAD_PAUSED: &str = "下载已暂停";
pub const FILTER_MOVING: &str = "正在移动";

// ---- 任务状态名 ----
pub const STATE_QUEUED: &str = "排队中";
pub const STATE_DOWNLOADING: &str = "下载中";
pub const STATE_CHECKING: &str = "校验中";
pub const STATE_COMPLETED: &str = "已完成";
pub const STATE_SEEDING: &str = "做种中";
pub const STATE_PAUSED: &str = "已暂停";
pub const STATE_FAILED: &str = "错误";

// ---- 文件优先级 ----
pub const PRIORITY_SKIP: &str = "跳过";
pub const PRIORITY_LOW: &str = "低";
pub const PRIORITY_NORMAL: &str = "正常";
pub const PRIORITY_HIGH: &str = "高";

// ---- 任务表头与空态 ----
pub const COL_NAME: &str = "名称";
pub const COL_SIZE: &str = "选定大小";
pub const COL_PROGRESS: &str = "进度";
pub const COL_STATE: &str = "状态";
pub const COL_SEEDS: &str = "做种数";
pub const COL_PEERS: &str = "用户";
pub const COL_DOWN_SPEED: &str = "下载速度";
pub const COL_UP_SPEED: &str = "上传速度";
pub const COL_ETA: &str = "剩余时间";
pub const COL_RATIO: &str = "分享率";
pub const EMPTY_TORRENT_LIST: &str = "暂无任务，点击“添加”开始下载";

// ---- 右键菜单 ----
pub const CTX_RESUME: &str = "开始";
pub const CTX_PAUSE: &str = "暂停";
pub const CTX_RECHECK: &str = "重新校验";
pub const CTX_REMOVE: &str = "删除任务";

// ---- 状态栏 ----
pub const STATUS_DOWNLOAD: &str = "下载";
pub const STATUS_UPLOAD: &str = "上传";
pub const STATUS_PEERS: &str = "连接";
pub const STATUS_SEEDS: &str = "种子";
pub const STATUS_TASKS: &str = "任务";

// ---- 错误横幅与通知 ----
pub const ERROR_BANNER_TITLE: &str = "启动时遇到问题";
pub const ERROR_PREFIX: &str = "错误";
pub const DISMISS: &str = "关闭";
pub const TOAST_DISMISS: &str = "×";

// ---- 详情页签（任务 6 使用） ----
pub const DETAILS_TAB_GENERAL: &str = "普通";
pub const DETAILS_TAB_PEERS: &str = "用户";
pub const DETAILS_TAB_TRACKERS: &str = "Tracker";
pub const DETAILS_TAB_FILES: &str = "内容";
pub const DETAILS_TAB_PIECES: &str = "分片";
pub const DETAILS_TAB_HTTP_SOURCES: &str = "HTTP 源";
pub const NO_PEERS: &str = "暂无已连接节点";
pub const NO_HTTP_SOURCES: &str = "暂无 HTTP 源";
pub const NO_TRACKERS: &str = "暂无 Tracker";

// ---- 详情面板：常规页签 ----
pub const DETAILS_LABEL_NAME: &str = "名称";
pub const DETAILS_LABEL_INFO_HASH: &str = "信息哈希";
pub const DETAILS_LABEL_STATE: &str = "状态";
pub const DETAILS_LABEL_SAVE_PATH: &str = "保存路径";
pub const DETAILS_LABEL_TOTAL_SIZE: &str = "总大小";
pub const DETAILS_LABEL_DOWNLOADED: &str = "已下载";
pub const DETAILS_LABEL_UPLOADED: &str = "已上传";
pub const DETAILS_LABEL_SELECTED_SIZE: &str = "已选大小";
pub const DETAILS_LABEL_SELECTED_DOWNLOADED: &str = "已选已下载";
pub const DETAILS_LABEL_DOWNLOAD_RATE: &str = "下载速度";
pub const DETAILS_LABEL_UPLOAD_RATE: &str = "上传速度";
pub const DETAILS_LABEL_RATIO: &str = "分享率";
pub const DETAILS_LABEL_PIECES: &str = "分片";
pub const DETAILS_LABEL_SEEDS_PEERS: &str = "种子/连接";
pub const DETAILS_LABEL_ERROR: &str = "错误信息";

// ---- 详情面板：节点页签 ----
pub const PEERS_COL_COUNTRY: &str = "国家/地区";
pub const PEERS_COL_ADDR: &str = "IP/地址";
pub const PEERS_COL_PORT: &str = "端口";
pub const PEERS_COL_CONNECTION: &str = "连接";
pub const PEERS_COL_FLAGS: &str = "标志";
pub const PEERS_COL_CLIENT: &str = "客户端";
pub const PEERS_COL_DOWN_SPEED: &str = "下载速度";
pub const PEERS_COL_UP_SPEED: &str = "上传速度";
pub const PEERS_COL_PROGRESS: &str = "进度";
pub const PEERS_CONNECTION_SEED: &str = "种子";
pub const PEERS_CONNECTION_PEER: &str = "用户";
pub const PEERS_COL_SEED: &str = "种子";
pub const PEERS_COL_CHOKED_BY_PEER: &str = "对方阻塞我";
pub const PEERS_COL_CHOKING_PEER: &str = "我阻塞对方";
pub const YES: &str = "是";
pub const NO: &str = "否";

// ---- 详情面板：Tracker 页签 ----
pub const TRACKER_COL_URL: &str = "地址";
pub const TRACKER_COL_MESSAGE: &str = "状态";

// ---- 详情面板：文件页签 ----
pub const FILES_COL_PATH: &str = "路径";
pub const FILES_COL_SIZE: &str = "大小";
pub const FILES_COL_DOWNLOADED: &str = "已下载";
pub const FILES_COL_PRIORITY: &str = "优先级";
pub const NO_FILES: &str = "暂无文件信息（磁力任务获取元数据后显示）";

// ---- 详情面板：分片页签 ----
pub const NO_PIECE_MAP: &str = "暂无分片进度数据";

// ---- 对话框与托盘（任务 7/8 使用） ----
pub const ADD_DIALOG_TITLE: &str = "添加任务";
pub const DIALOG_CONFIRM: &str = "确定";
pub const DIALOG_CANCEL: &str = "取消";
pub const TRAY_SHOW: &str = "显示主窗口";
pub const TRAY_QUIT: &str = "退出";

// ---- 工具栏操作提示 ----
pub const TOOLBAR_ADD_HINT: &str = "添加磁力链接、URL 或 .torrent 文件";
pub const TOOLBAR_DELETE_HINT: &str = "删除选中的任务";
pub const TOOLBAR_SETTINGS_HINT: &str = "打开设置";

// ---- 添加任务对话框 ----
pub const ADD_SOURCE_LABEL: &str = "磁力链接或 HTTP(S) URL";
pub const ADD_SOURCE_HINT: &str = "magnet:?xt=urn:btih:... 或 https://example.com/file.torrent";
pub const ADD_SOURCE_HELP: &str =
    "粘贴磁力链接或种子下载地址，也可从本地选择 .torrent 文件；已检视文件时优先按文件添加。";
pub const ADD_FILE_LABEL: &str = "种子文件";
pub const ADD_CHOOSE_FILE: &str = "选择 .torrent 文件…";
pub const ADD_FILE_FILTER: &str = "Torrent";
pub const ADD_FILE_FILTER_EXT: &str = "torrent";
pub const ADD_INSPECTING: &str = "正在读取种子信息…";
pub const ADD_SELECT_ALL: &str = "全选";
pub const ADD_SELECT_NONE: &str = "全不选";
pub const ADD_NO_FILES: &str = "此种子不包含文件";
pub const ADD_SAVE_PATH_LABEL: &str = "保存路径";
pub const DIALOG_BROWSE: &str = "浏览…";
pub const ADD_START_NOW: &str = "立即开始";
pub const ADD_SUBMITTING: &str = "正在添加…";
pub const ADD_SAVE_PATH_REQUIRED: &str = "请填写保存路径";
pub const ADD_SOURCE_REQUIRED: &str = "请输入磁力链接或 HTTP(S) URL，或选择 .torrent 文件";
pub const ADD_SOURCE_INVALID: &str = "请输入有效的磁力链接或 http(s) URL";
pub const ADD_INSPECT_IN_PROGRESS: &str = "正在检视 .torrent 文件，请稍候";

// ---- 设置对话框 ----
pub const SETTINGS_DIALOG_TITLE: &str = "设置";
pub const SETTINGS_SECTION_CONNECTION: &str = "连接";
pub const SETTINGS_SECTION_DIRECTORIES: &str = "目录";
pub const SETTINGS_SECTION_LIMITS: &str = "限速";
pub const SETTINGS_SECTION_PROTOCOL: &str = "协议";
pub const SETTINGS_SECTION_TRAY: &str = "启动与托盘";
pub const SETTINGS_LISTEN_PORT: &str = "监听端口";
pub const SETTINGS_MAX_CONNECTIONS: &str = "每任务最大连接数";
pub const SETTINGS_MAX_ACTIVE_DOWNLOADS: &str = "最大同时下载数";
pub const SETTINGS_MAX_ACTIVE_SEEDS: &str = "最大同时做种数";
pub const SETTINGS_RESTART_REQUIRED: &str = "重启后生效";
pub const SETTINGS_DOWNLOAD_DIR: &str = "默认下载目录";
pub const SETTINGS_DOWNLOAD_LIMIT: &str = "下载限速 (KiB/s)";
pub const SETTINGS_UPLOAD_LIMIT: &str = "上传限速 (KiB/s)";
pub const SETTINGS_LIMIT_HINT: &str = "0 表示不限速";
pub const SETTINGS_ENABLE_PEX: &str = "启用 PEX";
pub const SETTINGS_ENABLE_DHT: &str = "启用 DHT";
pub const SETTINGS_DHT_NOTE: &str = "启用后通过 DHT 自动发现 peer；运行状态与节点数见状态栏";
pub const SETTINGS_START_MINIMIZED: &str = "启动时最小化到托盘";
pub const SETTINGS_MINIMIZE_TO_TRAY: &str = "最小化到托盘";
pub const SETTINGS_CLOSE_TO_TRAY: &str = "关闭按钮最小化到托盘";
pub const SETTINGS_SAVE: &str = "保存";
pub const SETTINGS_SAVING: &str = "正在保存…";
pub const SETTINGS_SAVED: &str = "设置已保存";

// ---- 删除确认 ----
pub const DELETE_CONFIRM_TITLE: &str = "删除任务";
pub const DELETE_CONFIRM_FILES: &str = "同时删除下载的文件";
pub const DELETE_CONFIRM_BUTTON: &str = "删除";

// ---- 输入校验提示 ----
pub const INVALID_NON_NEGATIVE_INT: &str = "请输入非负整数";
pub const NUMBER_TOO_LARGE: &str = "数值过大";
pub const SETTINGS_ERR_DOWNLOAD_DIR: &str = "默认下载目录不能为空";

/// 整数范围校验失败的统一提示。
pub fn invalid_int_range(min: impl std::fmt::Display, max: impl std::fmt::Display) -> String {
    format!("请输入 {min} 到 {max} 之间的整数")
}

/// 带字段名的设置校验错误，如 `监听端口: 请输入 1 到 65535 之间的整数`。
pub fn settings_field_error(field: &str, message: &str) -> String {
    format!("{field}: {message}")
}

/// 标注需要重启后生效的配置项标题。
pub fn settings_restart_hint(label: &str) -> String {
    format!("{label}（{SETTINGS_RESTART_REQUIRED}）")
}

/// 已选 .torrent 文件路径文本。
pub fn add_selected_file(path: &str) -> String {
    format!("已选文件: {path}")
}

/// 检视结果的种子名称。
pub fn add_inspection_name(name: &str) -> String {
    format!("名称: {name}")
}

/// 检视结果的总大小。
pub fn add_inspection_size(size: &str) -> String {
    format!("总大小: {size}")
}

/// 检视结果的信息哈希。
pub fn add_inspection_hash(hash: &str) -> String {
    format!("信息哈希: {hash}")
}

/// 检视结果的文件选择摘要。
pub fn add_files_summary(selected: usize, total: usize) -> String {
    format!("文件（已选 {selected}/{total}）")
}

/// 添加来源解析失败的提示。
pub fn add_source_invalid(message: &str) -> String {
    format!("无效的添加来源: {message}")
}

/// 读取 .torrent 检视失败的提示。
pub fn inspect_failed(message: &str) -> String {
    format!("读取种子失败: {message}")
}

/// 添加任务命令失败的提示。
pub fn add_failed(message: &str) -> String {
    format!("添加任务失败: {message}")
}

/// 保存设置失败的提示。
pub fn settings_save_failed(message: &str) -> String {
    format!("保存设置失败: {message}")
}

/// 删除确认说明。
pub fn delete_confirm_message(count: usize) -> String {
    format!("确定删除选中的 {count} 个任务吗？")
}

/// 删除成功后的汇总通知。
pub fn toast_removed(count: usize) -> String {
    format!("已删除 {count} 个任务")
}

/// 工具栏标题：应用名 + 版本号。
pub fn app_title() -> String {
    format!("{} v{}", APP_NAME, env!("CARGO_PKG_VERSION"))
}

/// 工具栏标题悬停提示：当前生效的下载目录。
pub fn download_dir_hint(dir: &str) -> String {
    format!("下载目录: {dir}")
}

/// 过滤项计数标签，如 `全部 (12)`。
pub fn filter_count_label(label: &str, count: usize) -> String {
    format!("{label} ({count})")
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
    format!(
        "{}: {}  {}: {}  {}: {}  {}: {}  {}: {}  {}: {}",
        STATUS_DOWNLOAD,
        download_rate,
        STATUS_UPLOAD,
        upload_rate,
        STATUS_DHT_NODES,
        dht_nodes,
        STATUS_PEERS,
        connected_peers,
        STATUS_SEEDS,
        connected_seeds,
        STATUS_TASKS,
        torrent_count,
    )
}

/// 打开数据目录失败时的启动错误文案。
pub fn startup_open_error(error: &str) -> String {
    format!("加载数据目录失败: {error}")
}

/// 会话命令发送失败或回执失败时的错误文案。
pub fn command_failed(error: &str) -> String {
    format!("操作失败: {error}")
}

/// 任务完成通知。
pub fn toast_completed(name: &str) -> String {
    format!("下载完成: {name}")
}

/// 任务出错通知。
pub fn toast_error(name: &str, message: &str) -> String {
    format!("{ERROR_PREFIX}: {name} - {message}")
}

/// 磁力任务获取到元数据后的通知。
pub fn toast_metadata_loaded(name: &str) -> String {
    format!("已获取元数据: {name}")
}

/// 新任务添加成功通知。
pub fn toast_torrent_added(name: &str) -> String {
    format!("已添加任务: {name}")
}

/// 分片完成比例文本，如 `3/10`。
pub fn piece_ratio(completed: usize, total: usize) -> String {
    format!("{completed}/{total}")
}

/// 种子/连接数量文本，如 `1/4`。
pub fn seed_peer_ratio(seeds: usize, peers: usize) -> String {
    format!("{seeds}/{peers}")
}

/// 节点进度文本：已拥有分片/总分片 + 百分比。
pub fn peer_progress(pieces_have: u32, total_pieces: u32) -> String {
    let percent = if total_pieces == 0 {
        0.0
    } else {
        f64::from(pieces_have) / f64::from(total_pieces) * 100.0
    };
    format!("{pieces_have}/{total_pieces} ({percent:.1}%)")
}

/// 文件已下载量 + 百分比文本（如 `1.00 KiB (50.0%)`）。
pub fn file_progress(downloaded: &str, downloaded_bytes: u64, total_bytes: u64) -> String {
    let percent = if total_bytes == 0 {
        0.0
    } else {
        (downloaded_bytes.min(total_bytes) as f64 / total_bytes as f64) * 100.0
    };
    format!("{downloaded} ({percent:.1}%)")
}

/// 分片页签摘要，如 `已完成 3 / 10 分片`。
pub fn pieces_summary(completed: usize, total: usize) -> String {
    format!("已完成 {completed} / {total} 分片")
}

// ---- 系统关联注册（任务 8 使用） ----
pub const WINDOWS_ONLY: &str = "仅支持 Windows";
pub const SETTINGS_SECTION_ASSOCIATION: &str = "系统关联";
pub const SETTINGS_ASSOCIATION_HINT: &str =
    "将当前程序注册为 .torrent 文件与 magnet: 链接的默认打开方式（仅写入当前用户注册表，确认后才会写入）。";
pub const REGISTRY_BUTTON_TORRENT: &str = "关联 .torrent 文件";
pub const REGISTRY_BUTTON_MAGNET: &str = "注册 magnet: 协议";
pub const REGISTRY_CONFIRM_TITLE: &str = "确认写入注册表";
pub const REGISTRY_CONFIRM_INTRO: &str =
    "即将写入当前用户注册表 HKCU\\Software\\Classes，不会修改系统级设置或其他用户配置。";
pub const REGISTRY_CONFIRM_TARGETS_LABEL: &str = "将写入以下注册表项与值：";
pub const REGISTRY_CONFIRM_BUTTON: &str = "确认写入";
pub const REGISTRY_ACTION_TORRENT: &str = ".torrent 文件关联";
pub const REGISTRY_ACTION_MAGNET: &str = "magnet: 协议";
pub const REGISTRY_CLASSES_KEY: &str = r"Software\Classes";
pub const REGISTRY_CLASSES_DISPLAY: &str = r"HKCU\Software\Classes";
pub const REGISTRY_TORRENT_EXT: &str = ".torrent";
pub const REGISTRY_TORRENT_PROG_ID: &str = "rust_torrent.torrent";
pub const REGISTRY_TORRENT_DESC: &str = "BitTorrent 种子文件";
pub const REGISTRY_TORRENT_COMMAND_SUBKEY: &str = r"rust_torrent.torrent\shell\open\command";
pub const REGISTRY_MAGNET_KEY: &str = "magnet";
pub const REGISTRY_MAGNET_DESC: &str = "URL:BitTorrent Magnet Link";
pub const REGISTRY_URL_PROTOCOL_VALUE: &str = "URL Protocol";
pub const REGISTRY_MAGNET_COMMAND_SUBKEY: &str = r"magnet\shell\open\command";

/// 创建托盘图标失败提示（加入启动错误横幅）。
pub fn tray_create_failed(detail: &str) -> String {
    format!("创建托盘图标失败: {detail}")
}

/// 获取当前可执行文件路径失败提示。
pub fn current_exe_error(detail: &str) -> String {
    format!("无法获取当前程序路径: {detail}")
}

/// 注册表写入失败提示（附目标键路径与系统错误）。
pub fn registry_write_error(target: &str, detail: &str) -> String {
    format!("写入注册表失败（{target}）: {detail}")
}

/// 注册表写入成功提示。
pub fn registry_success(action: &str) -> String {
    format!("已写入注册表: {action}")
}

/// 注册请求整体失败提示。
pub fn registry_failed(detail: &str) -> String {
    format!("注册失败: {detail}")
}

/// 确认弹窗中 .torrent 关联将写入的注册表项与值。
pub fn registry_torrent_target_lines(command: &str) -> Vec<String> {
    vec![
        format!(
            "HKCU\\Software\\Classes\\.torrent = {REGISTRY_TORRENT_PROG_ID}"
        ),
        format!(
            "HKCU\\Software\\Classes\\{REGISTRY_TORRENT_PROG_ID} = {REGISTRY_TORRENT_DESC}"
        ),
        format!(
            "HKCU\\Software\\Classes\\{REGISTRY_TORRENT_PROG_ID}\\shell\\open\\command = {command}"
        ),
    ]
}

/// 确认弹窗中 magnet: 协议将写入的注册表项与值。
pub fn registry_magnet_target_lines(command: &str) -> Vec<String> {
    vec![
        format!("HKCU\\Software\\Classes\\magnet = {REGISTRY_MAGNET_DESC}"),
        "HKCU\\Software\\Classes\\magnet\\URL Protocol = \"\"".to_owned(),
        format!("HKCU\\Software\\Classes\\magnet\\shell\\open\\command = {command}"),
    ]
}

// ===========================================================================
// UI 打磨新增文案（按负责模块分区）。
// 约定：每个分区只在本分区锚点注释之后追加常量/函数，不得改动其他分区与上方既有内容；
// 并行修改时若发现本分区内容丢失，重新读取本文件后再补写。
// ===========================================================================

// ---- [UI-POLISH: app/window/tray] ----

// 托盘菜单扩展：添加任务 / 全部开始 / 全部暂停（显示主窗口、退出沿用既有常量）。
pub const TRAY_ADD: &str = "添加任务…";
pub const TRAY_START_ALL: &str = "全部开始";
pub const TRAY_PAUSE_ALL: &str = "全部暂停";

// P1-08：托盘创建失败时的恢复指引（作为启动横幅的独立提示行追加）。
pub const TRAY_CREATE_FAILED_RECOVERY_HINT: &str =
    "提示：托盘不可用时，点关闭按钮将直接退出程序；若窗口意外消失，重新启动本程序即可唤起窗口。";

// P1-06：详情面板标题、关闭按钮与其悬停说明（关闭后保留选择集，切换选中任务自动展开）。
pub const DETAILS_PANEL_TITLE: &str = "任务详情";
pub const DETAILS_PANEL_CLOSE: &str = "关闭";
pub const DETAILS_PANEL_CLOSE_HINT: &str = "关闭详情面板，保留当前选择；切换选中任务后自动重新展开";
pub const DETAILS_SPEED_BUTTON: &str = "速度";
pub const DETAILS_SPEED_TITLE: &str = "传输速度";
pub const DETAILS_SPEED_DOWNLOAD: &str = "下载速度";
pub const DETAILS_SPEED_UPLOAD: &str = "上传速度";
pub const DETAILS_SPEED_EMPTY: &str = "暂无速度数据";

// P1-01 建议 3：工具栏按钮的快捷键提示后缀（与既有按钮说明拼接，不改既有文案）。
pub const SHORTCUT_HINT_SPACE: &str = "快捷键：Space（开始/暂停）";
pub const SHORTCUT_HINT_DELETE: &str = "快捷键：Delete";
pub const SHORTCUT_HINT_ADD: &str = "快捷键：Ctrl+N";
pub const SHORTCUT_HINT_SETTINGS: &str = "快捷键：Ctrl+,";

// P2-03：工具栏按钮悬停时展示当前选中数量。
pub fn selected_count_hint(count: usize) -> String {
    format!("已选 {count} 项")
}

// P2-02：库中有任务但当前筛选无匹配时的空态文案（传给 table 代理的空态渲染函数）。
pub const EMPTY_FILTERED_TORRENT_LIST: &str = "当前筛选下没有任务";

// P2-06：toast 悬停暂停自动消失的提示。
pub const TOAST_HOVER_PAUSE_HINT: &str = "悬停可暂停自动消失";

// ---- [UI-POLISH: dialogs] ----

// 添加任务对话框：来源输入框的“粘贴 / 清空”与即时校验提示（不阻塞提交）。
pub const ADD_PASTE: &str = "粘贴";
pub const ADD_CLEAR: &str = "清空";
pub const ADD_CLEAR_FILE: &str = "清除已选文件";
pub const ADD_SOURCE_HINT_VALID_MAGNET: &str = "已识别为磁力链接";
pub const ADD_SOURCE_HINT_VALID_URL: &str = "已识别为 HTTP(S) 下载地址";
pub const ADD_SOURCE_HINT_INVALID: &str =
    "当前内容不是有效的磁力链接或 HTTP(S) URL，提交时会再次校验";

// 对话框底部的键盘操作提示（仅提示，不改变任何快捷键语义）。
pub const DIALOG_KEYBOARD_HINT: &str = "Enter 提交 · Esc 关闭";

// 设置对话框：关键字段悬停说明（单位 / 取值范围 / 生效时机）。
pub const SETTINGS_TIP_LISTEN_PORT: &str = "监听端口，取值范围 1–65535";
pub const SETTINGS_TIP_MAX_CONNECTIONS: &str = "每个任务的最大连接数，取值范围 1–200";
pub const SETTINGS_TIP_MAX_ACTIVE_DOWNLOADS: &str =
    "同时下载的任务数上限，取值范围 1–1024；修改后重启程序生效";
pub const SETTINGS_TIP_MAX_ACTIVE_SEEDS: &str =
    "同时做种的任务数上限，取值范围 1–1024；修改后重启程序生效";
pub const SETTINGS_TIP_DOWNLOAD_LIMIT: &str = "下载限速，单位 KiB/s；填 0 表示不限速";
pub const SETTINGS_TIP_UPLOAD_LIMIT: &str = "上传限速，单位 KiB/s；填 0 表示不限速";
pub const SETTINGS_TIP_DOWNLOAD_DIR: &str = "新添加任务的默认保存目录";

// 删除确认：多选数量与“同时删除下载的文件”的风险说明（仅文案，不改删除行为）。
pub fn delete_confirm_count_line(count: usize) -> String {
    format!("将删除选中的 {count} 个任务。")
}
pub const DELETE_CONFIRM_FILES_KEEP_NOTE: &str =
    "未勾选：仅移除任务记录，保留已下载到磁盘的文件。";
pub const DELETE_CONFIRM_FILES_DELETE_WARNING: &str =
    "已勾选：将同时永久删除这些任务已下载到磁盘的文件，且不可恢复，请谨慎操作。";

// ---- [UI-POLISH: details] ----

// 常规页签：信息哈希/保存路径一键复制与页内短暂反馈。
pub const DETAILS_COPY_BUTTON: &str = "复制";
pub const DETAILS_COPY_HASH_HINT: &str = "复制信息哈希到剪贴板";
pub const DETAILS_COPY_PATH_HINT: &str = "复制保存路径到剪贴板";
pub const DETAILS_COPIED: &str = "已复制";

// 文件页签：批量设置全部文件优先级的快捷按钮。
pub const FILES_BATCH_TITLE: &str = "批量设置：";
pub const FILES_BATCH_SKIP: &str = "全部跳过";
pub const FILES_BATCH_LOW: &str = "全部低";
pub const FILES_BATCH_NORMAL: &str = "全部正常";
pub const FILES_BATCH_HIGH: &str = "全部高";

/// 批量优先级按钮的悬停说明。
pub fn files_batch_hint(priority_label: &str) -> String {
    format!("将所有文件的优先级统一设为“{priority_label}”")
}

/// 文件“已下载”列悬停提示：精确字节数与完成百分比。
pub fn file_downloaded_tooltip(downloaded: u64, total: u64) -> String {
    let percent = if total == 0 {
        0.0
    } else {
        (downloaded.min(total) as f64 / total as f64) * 100.0
    };
    format!("已下载 {downloaded} / {total} 字节（{percent:.1}%）")
}

// 分片页签：颜色图例与单元格悬停提示。
pub const PIECE_LEGEND_TITLE: &str = "图例：";
pub const PIECE_LEGEND_EMPTY: &str = "未完成";
pub const PIECE_LEGEND_PARTIAL: &str = "部分完成";
pub const PIECE_LEGEND_FULL: &str = "已完成";
pub const PIECE_STATUS_DONE: &str = "已完成";
pub const PIECE_STATUS_MISSING: &str = "未完成";

/// 单个分片单元格提示（序号使用从 1 开始的人类编号）。
pub fn piece_tooltip_single(index: usize, owned: bool) -> String {
    let status = if owned {
        PIECE_STATUS_DONE
    } else {
        PIECE_STATUS_MISSING
    };
    format!("分片 #{index}：{status}")
}

/// 聚合分片区间单元格提示：序号区间、片数与完成情况。
pub fn piece_tooltip_range(start: usize, end: usize, owned: usize, total: usize) -> String {
    let percent = if total == 0 {
        0.0
    } else {
        owned as f64 / total as f64 * 100.0
    };
    format!(
        "分片 #{start}–#{end}（共 {total} 片）\n已完成 {owned}/{total}（{percent:.1}%）"
    )
}

// ---- [UI-POLISH: table/state] ----

// 表头悬停提示：说明点击排序与再次点击切换方向。
pub const TABLE_HEADER_SORT_HINT: &str = "点击按此列排序，再次点击切换升序/降序";

// 右键菜单：全选当前可见行、复制右键行名称。
pub const TABLE_MENU_SELECT_ALL: &str = "全选";
pub const TABLE_MENU_COPY_NAME: &str = "复制名称";

/// 进度列悬停提示：百分比 + 已下载 / 总大小（字节文本由调用方用 `format_size` 格式化）。
pub fn table_progress_tooltip(percent: f32, downloaded: &str, total: &str) -> String {
    format!("{percent:.1}%  已下载 {downloaded} / 总大小 {total}")
}

/// 失败任务状态列前缀符号（与错误色配合，避免仅靠颜色编码区分失败状态）。
pub const TABLE_STATE_FAILED_PREFIX: &str = "●";

// ===========================================================================
// qBittorrent 风格主窗口（菜单栏 / 图标工具栏 / 筛选侧栏 / 搜索筛选行 / 状态栏 / 关于）
// ===========================================================================

// ---- 菜单栏 ----
pub const MENU_FILE: &str = "文件(F)";
pub const MENU_EDIT: &str = "编辑(E)";
pub const MENU_VIEW: &str = "视图(V)";
pub const MENU_TOOLS: &str = "工具(T)";
pub const MENU_HELP: &str = "帮助(H)";
pub const MENU_FILE_ADD_FILE: &str = "添加 Torrent 文件…";
pub const MENU_FILE_ADD_LINK: &str = "添加 Torrent 链接…";
pub const MENU_FILE_EXIT: &str = "退出";
pub const MENU_EDIT_RESUME: &str = "开始";
pub const MENU_EDIT_PAUSE: &str = "暂停";
pub const MENU_EDIT_RECHECK: &str = "重新校验";
pub const MENU_EDIT_DELETE: &str = "删除";
pub const MENU_EDIT_SELECT_ALL: &str = "全选";
pub const MENU_EDIT_SELECT_NONE: &str = "全不选";
pub const MENU_VIEW_TOOLBAR: &str = "顶部工具栏";
pub const MENU_VIEW_STATUSBAR: &str = "状态栏";
pub const MENU_VIEW_FILTERS: &str = "筛选侧边栏";
pub const MENU_VIEW_SEARCH: &str = "搜索筛选";
pub const MENU_VIEW_DETAILS: &str = "任务详情";
pub const MENU_TOOLS_OPTIONS: &str = "选项…";
pub const MENU_HELP_ABOUT: &str = "关于…";

// ---- 关于对话框 ----
pub const ABOUT_DIALOG_TITLE: &str = "关于";
pub const ABOUT_DESCRIPTION: &str = "基于 Rust 与 egui 构建的 BitTorrent 客户端";
pub const DIALOG_CLOSE: &str = "关闭";

// ---- 图标工具栏 ----
pub const TOOLBAR_ADD_LINK: &str = "添加 Torrent 链接";
pub const TOOLBAR_ADD_FILE: &str = "添加 Torrent 文件";
pub const TOOLBAR_ADD_LINK_HINT: &str = "添加磁力链接或 HTTP(S) Torrent 地址";
pub const TOOLBAR_ADD_FILE_HINT: &str = "选择本地 .torrent 文件并添加";

// ---- 筛选侧栏（状态/类别/标签/Tracker 分组） ----
pub const FILTER_SECTION_STATUS: &str = "状态";
pub const FILTER_SECTION_CATEGORIES: &str = "类别";
pub const FILTER_SECTION_TAGS: &str = "标签";
pub const FILTER_SECTION_TRACKERS: &str = "TRACKER";
pub const FILTER_SEEDING: &str = "做种";
pub const FILTER_RESUMED: &str = "正运行";
pub const FILTER_ACTIVE: &str = "活动";
pub const FILTER_INACTIVE: &str = "空闲";
pub const FILTER_CATEGORIES_ALL: &str = "全部";
pub const FILTER_CATEGORIES_UNCATEGORIZED: &str = "未分类";
pub const FILTER_TAGS_ALL: &str = "全部";
pub const FILTER_TAGS_UNTAGGED: &str = "无标签";
pub const FILTER_TRACKERS_ALL: &str = "全部";
pub const FILTER_TRACKERS_MISSING: &str = "缺少 Tracker";
pub const FILTER_TRACKERS_ERROR: &str = "Tracker 错误";
pub const FILTER_TRACKERS_OTHER_ERROR: &str = "其他错误";
pub const FILTER_TRACKERS_WARNING: &str = "警告";

// ---- 搜索筛选行 ----
pub const SEARCH_FILTER_HINT: &str = "过滤 Torrent...";
pub const SEARCH_FILTER_CLEAR: &str = "清空搜索";
pub const SEARCH_FIELD_LABEL: &str = "过滤依据:";
pub const SEARCH_FIELD_NAME: &str = "名称";
pub const SEARCH_FIELD_HASH: &str = "哈希";
pub const SEARCH_LOCK_HINT: &str = "锁定筛选";

// ---- 状态栏补充 ----
pub const STATUS_CONNECTED: &str = "已连接";
pub const STATUS_DISCONNECTED: &str = "未连接";
pub const STATUS_DHT_NODES: &str = "DHT 节点";
pub const STATUS_PORT_MAPPINGS: &str = "端口映射";


// ---- 主窗口页签（传输 / RSS） ----
pub const TAB_TRANSFER: &str = "传输";
pub const TAB_RSS: &str = "RSS";
pub const RSS_EMPTY: &str = "暂无 RSS 订阅";

// ---- 从 URL 下载对话框 ----
pub const URL_DIALOG_TITLE: &str = "从 URL 下载";
pub const URL_DIALOG_LABEL: &str = "添加 torrent 链接";
pub const URL_DIALOG_HINT: &str = "每一行一个链接（支持 HTTP 链接、磁力链接和哈希值）";
pub const URL_DIALOG_DOWNLOAD: &str = "下载";
pub const URL_DIALOG_EMPTY: &str = "请输入至少一个链接";
pub const URL_DIALOG_INVALID: &str = "无效的链接";
pub const URL_DIALOG_ADDED: &str = "正在添加链接…";

/// 主窗口页签计数标签，如 `传输 (3)`。
pub fn tab_count_label(label: &str, count: usize) -> String {
    format!("{label} ({count})")
}

/// 状态栏 DHT 节点文本，如 `DHT: 7 节点`。
pub fn dht_nodes_label(nodes: usize) -> String {
    format!("DHT: {nodes} 节点")
}

/// URL 对话框逐行校验失败文案。
pub fn url_dialog_invalid(line: &str) -> String {
    format!("{URL_DIALOG_INVALID}: {line}")
}
