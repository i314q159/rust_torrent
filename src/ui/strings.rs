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
pub const TOOLBAR_ADD: &str = "添加";
pub const TOOLBAR_SETTINGS: &str = "设置";
pub const TOOLBAR_DELETE: &str = "删除";
pub const TOOLBAR_START_HINT: &str = "开始选中的任务";
pub const TOOLBAR_PAUSE_HINT: &str = "暂停选中的任务";

// ---- 过滤侧栏 ----
pub const FILTERS_TITLE: &str = "筛选";
pub const FILTER_ALL: &str = "全部";
pub const FILTER_DOWNLOADING: &str = "下载中";
pub const FILTER_COMPLETED: &str = "已完成";
pub const FILTER_PAUSED: &str = "已暂停";
pub const FILTER_FAILED: &str = "错误";

// ---- 任务状态名 ----
pub const STATE_QUEUED: &str = "排队中";
pub const STATE_DOWNLOADING: &str = "下载中";
pub const STATE_COMPLETED: &str = "已完成";
pub const STATE_PAUSED: &str = "已暂停";
pub const STATE_FAILED: &str = "错误";

// ---- 文件优先级 ----
pub const PRIORITY_SKIP: &str = "跳过";
pub const PRIORITY_LOW: &str = "低";
pub const PRIORITY_NORMAL: &str = "正常";
pub const PRIORITY_HIGH: &str = "高";

// ---- 任务表头与空态 ----
pub const COL_NAME: &str = "名称";
pub const COL_SIZE: &str = "大小";
pub const COL_PROGRESS: &str = "进度";
pub const COL_STATE: &str = "状态";
pub const COL_PEERS: &str = "种子/连接";
pub const COL_DOWN_SPEED: &str = "下载速度";
pub const COL_UP_SPEED: &str = "上传速度";
pub const COL_ETA: &str = "剩余时间";
pub const COL_RATIO: &str = "分享率";
pub const EMPTY_TORRENT_LIST: &str = "暂无任务，点击“添加”开始下载";

// ---- 右键菜单 ----
pub const CTX_RESUME: &str = "开始";
pub const CTX_PAUSE: &str = "暂停";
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
pub const DETAILS_TAB_GENERAL: &str = "常规";
pub const DETAILS_TAB_PEERS: &str = "节点";
pub const DETAILS_TAB_TRACKERS: &str = "Tracker";
pub const DETAILS_TAB_FILES: &str = "文件";
pub const DETAILS_TAB_PIECES: &str = "分片";
pub const NO_PEERS: &str = "暂无已连接节点";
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
pub const PEERS_COL_ADDR: &str = "地址";
pub const PEERS_COL_PROGRESS: &str = "进度";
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
pub const SETTINGS_DHT_NOTE: &str = "当前版本仅保存设置，DHT 自动发现将在后续里程碑接入";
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

/// 状态栏整行文本：下载/上传速率、连接数、种子连接数与任务数。
pub fn status_bar_line(
    download_rate: &str,
    upload_rate: &str,
    connected_peers: usize,
    connected_seeds: usize,
    torrent_count: usize,
) -> String {
    format!(
        "{}: {}  {}: {}  {}: {}  {}: {}  {}: {}",
        STATUS_DOWNLOAD,
        download_rate,
        STATUS_UPLOAD,
        upload_rate,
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
pub const REGISTRY_CONFIRM_COMMAND_LABEL: &str = "写入的打开命令：";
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
