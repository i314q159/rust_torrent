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
