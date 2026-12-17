//! 任务列表纯逻辑：qBittorrent 风格筛选（状态/类别/标签/搜索）、排序与多选状态
//! （不依赖 egui，可独立单元测试）。

use std::collections::BTreeSet;

use crate::session::{SessionSnapshot, TorrentId, TorrentState, TorrentStatus};

use super::format;
use super::strings;
use super::i18n::t_static;

/// 可排序的列（与 qBittorrent 默认传输列表列一致）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SortColumn {
    Name,
    Size,
    Progress,
    State,
    Seeds,
    Peers,
    DownSpeed,
    UpSpeed,
    Eta,
    Ratio,
    /// 类别（按类别名升序；未分类排在最前）。
    Category,
    /// 标签（按标签列表升序比较）。
    Tags,
}

/// 排序方向。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortDirection {
    Ascending,
    Descending,
}

/// 当前排序规格。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SortSpec {
    pub column: SortColumn,
    pub direction: SortDirection,
}

/// 点击表头后的新排序：同列在升/降序间切换，异列切换为该列升序。
pub fn next_sort(current: Option<SortSpec>, column: SortColumn) -> SortSpec {
    match current {
        Some(spec) if spec.column == column => SortSpec {
            column,
            direction: match spec.direction {
                SortDirection::Ascending => SortDirection::Descending,
                SortDirection::Descending => SortDirection::Ascending,
            },
        },
        _ => SortSpec {
            column,
            direction: SortDirection::Ascending,
        },
    }
}

/// 搜索筛选依据（工具栏“过滤依据”下拉）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SearchField {
    #[default]
    Name,
    Hash,
}

impl SearchField {
    pub const ALL: [SearchField; 2] = [SearchField::Name, SearchField::Hash];

    pub fn label(self) -> &'static str {
        match self {
            SearchField::Name => t_static(strings::SEARCH_FIELD_NAME),
            SearchField::Hash => t_static(strings::SEARCH_FIELD_HASH),
        }
    }
}

/// qBittorrent 风格的传输列表状态筛选（左侧栏“状态”分组，共 14 项）。
///
/// 与 qBittorrent 的筛选语义对齐：
/// - `Downloading`：排队/下载中/校验中的运行任务；
/// - `Seeding`：已完成并处于做种态（`TorrentState::Completed`）；
/// - `Completed`：进度已达 100%（含已暂停的完成任务）；
/// - `Resumed`：未暂停的运行任务（排队/下载中/校验中/做种中）；
/// - `Stopped`：已停止（暂停态）；
/// - `Active` / `Inactive`：当前是否有上下行流量（速率 > 0 / == 0）；
/// - `Paused`：已暂停；
/// - `UploadPaused` / `DownloadPaused`：暂停态中已完成 / 未完成的任务；
/// - `Checking`：正在校验；
/// - `Moving`：正在移动（当前会话模型无移动态，始终不匹配）；
/// - `Errored`：错误状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum StatusFilter {
    #[default]
    All,
    Downloading,
    Seeding,
    Completed,
    Resumed,
    Stopped,
    Active,
    Inactive,
    Paused,
    UploadPaused,
    DownloadPaused,
    Checking,
    Moving,
    Errored,
}

impl StatusFilter {
    /// 侧栏“状态”分组按顺序展示的全部过滤项（与 qBittorrent 中文界面一致）。
    pub const ALL: [StatusFilter; 14] = [
        StatusFilter::All,
        StatusFilter::Downloading,
        StatusFilter::Seeding,
        StatusFilter::Completed,
        StatusFilter::Resumed,
        StatusFilter::Stopped,
        StatusFilter::Active,
        StatusFilter::Inactive,
        StatusFilter::Paused,
        StatusFilter::UploadPaused,
        StatusFilter::DownloadPaused,
        StatusFilter::Checking,
        StatusFilter::Moving,
        StatusFilter::Errored,
    ];

    /// 过滤项文案。
    pub fn label(self) -> &'static str {
        match self {
            StatusFilter::All => t_static(strings::FILTER_ALL),
            StatusFilter::Downloading => t_static(strings::FILTER_DOWNLOADING),
            StatusFilter::Seeding => t_static(strings::FILTER_SEEDING),
            StatusFilter::Completed => t_static(strings::FILTER_COMPLETED),
            StatusFilter::Resumed => t_static(strings::FILTER_RESUMED),
            StatusFilter::Stopped => t_static(strings::FILTER_STOPPED),
            StatusFilter::Active => t_static(strings::FILTER_ACTIVE),
            StatusFilter::Inactive => t_static(strings::FILTER_INACTIVE),
            StatusFilter::Paused => t_static(strings::FILTER_PAUSED),
            StatusFilter::UploadPaused => t_static(strings::FILTER_UPLOAD_PAUSED),
            StatusFilter::DownloadPaused => t_static(strings::FILTER_DOWNLOAD_PAUSED),
            StatusFilter::Checking => t_static(strings::FILTER_CHECKING),
            StatusFilter::Moving => t_static(strings::FILTER_MOVING),
            StatusFilter::Errored => t_static(strings::FILTER_FAILED),
        }
    }

    /// 任务是否命中该状态筛选。
    pub fn matches(self, status: &TorrentStatus) -> bool {
        match self {
            StatusFilter::All => true,
            StatusFilter::Downloading => matches!(
                status.state,
                TorrentState::Queued | TorrentState::Downloading | TorrentState::Checking
            ),
            StatusFilter::Seeding => status.state == TorrentState::Completed,
            StatusFilter::Completed => download_complete(status),
            StatusFilter::Resumed => matches!(
                status.state,
                TorrentState::Queued
                    | TorrentState::Downloading
                    | TorrentState::Checking
                    | TorrentState::Completed
            ),
            StatusFilter::Stopped => status.state == TorrentState::Paused,
            StatusFilter::Active => is_active(status),
            StatusFilter::Inactive => !is_active(status),
            StatusFilter::Paused => status.state == TorrentState::Paused,
            StatusFilter::UploadPaused => {
                status.state == TorrentState::Paused && download_complete(status)
            }
            StatusFilter::DownloadPaused => {
                status.state == TorrentState::Paused && !download_complete(status)
            }
            StatusFilter::Checking => status.state == TorrentState::Checking,
            StatusFilter::Moving => false,
            StatusFilter::Errored => status.state == TorrentState::Failed,
        }
    }
}

/// 是否已下载完成：状态为 `Completed`，或总长度非 0 且已下载不少于总长度。
fn download_complete(status: &TorrentStatus) -> bool {
    status.state == TorrentState::Completed
        || (status.total_length > 0 && status.downloaded >= status.total_length)
}

/// 当前是否有传输活动（上下行速率任一大于 0）。
fn is_active(status: &TorrentStatus) -> bool {
    status.download_rate > 0 || status.upload_rate > 0
}

/// 左侧栏“类别”分组筛选项。
///
/// - `All`：不限类别；
/// - `Uncategorized`：仅未分类（`category == None`）的任务；
/// - `Named`：指定类别（与状态筛选取交集）。
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub enum CategoryFilter {
    #[default]
    All,
    Uncategorized,
    Named(String),
}

impl CategoryFilter {
    pub const ALL: [CategoryFilter; 2] = [CategoryFilter::All, CategoryFilter::Uncategorized];

    /// 筛选项文案：固定项取自语言包，具名项直接显示类别名。
    pub fn label(&self) -> String {
        match self {
            CategoryFilter::All => t_static(strings::FILTER_CATEGORIES_ALL).to_owned(),
            CategoryFilter::Uncategorized => {
                t_static(strings::FILTER_CATEGORIES_UNCATEGORIZED).to_owned()
            }
            CategoryFilter::Named(name) => name.clone(),
        }
    }

    /// 任务是否命中该类别筛选。
    pub fn matches(&self, status: &TorrentStatus) -> bool {
        match self {
            CategoryFilter::All => true,
            CategoryFilter::Uncategorized => status.category.is_none(),
            CategoryFilter::Named(name) => status.category.as_deref() == Some(name.as_str()),
        }
    }
}

/// 左侧栏“标签”分组筛选项。
///
/// - `All`：不限标签；
/// - `Untagged`：仅无标签的任务；
/// - `Named`：指定标签（任务标签集合包含该标签即命中）。
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub enum TagFilter {
    #[default]
    All,
    Untagged,
    Named(String),
}

impl TagFilter {
    pub const ALL: [TagFilter; 2] = [TagFilter::All, TagFilter::Untagged];

    /// 筛选项文案：固定项取自语言包，具名项直接显示标签名。
    pub fn label(&self) -> String {
        match self {
            TagFilter::All => t_static(strings::FILTER_TAGS_ALL).to_owned(),
            TagFilter::Untagged => t_static(strings::FILTER_TAGS_UNTAGGED).to_owned(),
            TagFilter::Named(name) => name.clone(),
        }
    }

    /// 任务是否命中该标签筛选。
    pub fn matches(&self, status: &TorrentStatus) -> bool {
        match self {
            TagFilter::All => true,
            TagFilter::Untagged => status.tags.is_empty(),
            TagFilter::Named(name) => status.tags.iter().any(|tag| tag == name),
        }
    }
}

/// 详情面板页签（顺序与 qBittorrent 中文界面一致：普通、Tracker、用户、HTTP 源、内容）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum DetailTab {
    #[default]
    General,
    Peers,
    Trackers,
    HttpSources,
    Files,
    /// 分片进度页签（保留为可渲染页签，不在默认页签栏中展示）。
    Pieces,
}

impl DetailTab {
    /// 按展示顺序排列的全部页签（与 qBittorrent 详情页签顺序一致）。
    pub const ALL: [DetailTab; 5] = [
        DetailTab::General,
        DetailTab::Trackers,
        DetailTab::Peers,
        DetailTab::HttpSources,
        DetailTab::Files,
    ];

    /// 页签中文文案。
    pub fn label(self) -> &'static str {
        match self {
            DetailTab::General => t_static(strings::DETAILS_TAB_GENERAL),
            DetailTab::Peers => t_static(strings::DETAILS_TAB_PEERS),
            DetailTab::Trackers => t_static(strings::DETAILS_TAB_TRACKERS),
            DetailTab::HttpSources => t_static(strings::DETAILS_TAB_HTTP_SOURCES),
            DetailTab::Files => t_static(strings::DETAILS_TAB_FILES),
            DetailTab::Pieces => t_static(strings::DETAILS_TAB_PIECES),
        }
    }
}

/// 传输列表的组合筛选条件：状态 + 类别 + 标签 + 搜索文本。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TorrentFilter {
    pub status: StatusFilter,
    pub category: CategoryFilter,
    pub tag: TagFilter,
    /// 搜索文本（不区分大小写的子串匹配，空白视为不过滤）。
    pub query: String,
    /// 搜索依据：名称（默认）或信息哈希。
    pub field: SearchField,
}

impl TorrentFilter {
    /// 任务是否同时满足全部筛选条件。
    pub fn matches(&self, status: &TorrentStatus) -> bool {
        self.status.matches(status)
            && self.category.matches(status)
            && self.tag.matches(status)
            && query_matches(&self.query, self.field, status)
    }

    /// 是否处于默认筛选（无任何过滤）。
    pub fn is_default(&self) -> bool {
        self.status == StatusFilter::All
            && self.category == CategoryFilter::All
            && self.tag == TagFilter::All
            && self.query.trim().is_empty()
    }
}

/// 搜索文本匹配：不区分大小写；`Name` 依据匹配任务名称，`Hash` 依据匹配 BitTorrent v2 信息哈希。
pub fn query_matches(query: &str, field: SearchField, status: &TorrentStatus) -> bool {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return true;
    }
    match field {
        SearchField::Name => status.name.to_lowercase().contains(&query),
        SearchField::Hash => status
            .info_hash_v2
            .as_deref()
            .is_some_and(|hash| hash.to_lowercase().contains(&query)),
    }
}

/// 按筛选条件过滤并按指定列排序任务快照，返回借用视图。
/// 无排序时保持 id 升序；排序列值相等时始终以 id 升序打破平局（不随方向反转）。
pub fn filtered_sorted<'a>(
    snapshot: &'a SessionSnapshot,
    filter: &TorrentFilter,
    sort: Option<SortSpec>,
) -> Vec<&'a TorrentStatus> {
    let mut rows: Vec<&TorrentStatus> = snapshot
        .torrents
        .iter()
        .filter(|status| filter.matches(status))
        .collect();
    match sort {
        None => rows.sort_by_key(|status| status.id),
        Some(spec) => rows.sort_by(|a, b| {
            let ordering = compare_column(spec.column, a, b);
            let ordering = match spec.direction {
                SortDirection::Ascending => ordering,
                SortDirection::Descending => ordering.reverse(),
            };
            ordering.then_with(|| a.id.cmp(&b.id))
        }),
    }
    rows
}

fn compare_column(column: SortColumn, a: &TorrentStatus, b: &TorrentStatus) -> std::cmp::Ordering {
    match column {
        SortColumn::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
        SortColumn::Size => a.total_length.cmp(&b.total_length),
        SortColumn::Progress => {
            format::progress_fraction(a).total_cmp(&format::progress_fraction(b))
        }
        SortColumn::State => {
            format::state_label(a.state).cmp(format::state_label(b.state))
        }
        SortColumn::Seeds => a.connected_seeds.cmp(&b.connected_seeds),
        SortColumn::Peers => a.connected_peers.cmp(&b.connected_peers),
        SortColumn::DownSpeed => a.download_rate.cmp(&b.download_rate),
        SortColumn::UpSpeed => a.upload_rate.cmp(&b.upload_rate),
        SortColumn::Eta => eta_key(a).total_cmp(&eta_key(b)),
        SortColumn::Ratio => ratio_key(a).total_cmp(&ratio_key(b)),
        SortColumn::Category => category_key(a).cmp(&category_key(b)),
        SortColumn::Tags => tags_key(a).cmp(&tags_key(b)),
    }
}

/// 类别排序键：未分类（`None`）排在最前，其余按类别名字节序比较。
fn category_key(status: &TorrentStatus) -> (u8, &str) {
    match status.category.as_deref() {
        Some(category) => (1, category),
        None => (0, ""),
    }
}

/// 标签排序键：按标签列表逐项比较（标签已升序去重）。
fn tags_key(status: &TorrentStatus) -> &[String] {
    &status.tags
}

/// ETA 排序键（秒）：剩余为 0 视为 0；速率为 0 且仍有剩余视为无穷大。
fn eta_key(status: &TorrentStatus) -> f64 {
    let remaining = status
        .selected_length
        .saturating_sub(status.selected_downloaded);
    if remaining == 0 {
        return 0.0;
    }
    if status.download_rate == 0 {
        return f64::INFINITY;
    }
    remaining as f64 / status.download_rate as f64
}

/// 分享率排序键：两者皆 0 视为 0；下载为 0 且上传大于 0 视为无穷大。
fn ratio_key(status: &TorrentStatus) -> f64 {
    if status.downloaded == 0 {
        return if status.uploaded == 0 {
            0.0
        } else {
            f64::INFINITY
        };
    }
    status.uploaded as f64 / status.downloaded as f64
}

/// 表格单击修饰键（由 egui 输入状态转换而来）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SelectModifiers {
    pub ctrl: bool,
    pub shift: bool,
}

/// 任务表选择状态：记录选中集合、shift 选区锚点与焦点行。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SelectionState {
    selected: BTreeSet<TorrentId>,
    anchor: Option<TorrentId>,
    focus: Option<TorrentId>,
    /// 表格区域是否持有键盘导航焦点：由 table.rs 在指针按下位于表格内/外时维护。
    /// 仅用于决定是否响应方向键，不参与选择集合语义。
    keyboard_active: bool,
}

impl SelectionState {
    pub fn new() -> Self {
        Self::default()
    }

    /// 处理行单击：`shift` 从锚点到 `id` 在 `visible_order` 中全选（锚点缺失/不可见时退化为普通点击）；
    /// `ctrl` 切换 `id`；普通点击仅选中 `id`。三种情况都会更新焦点，普通/ctrl 点击同时更新锚点。
    pub fn click(&mut self, id: TorrentId, visible_order: &[TorrentId], modifiers: SelectModifiers) {
        if modifiers.shift {
            if let Some(anchor) = self.anchor
                && let (Some(anchor_index), Some(id_index)) = (
                    visible_order.iter().position(|row| *row == anchor),
                    visible_order.iter().position(|row| *row == id),
                )
            {
                let (start, end) = if anchor_index <= id_index {
                    (anchor_index, id_index)
                } else {
                    (id_index, anchor_index)
                };
                self.selected.clear();
                if let Some(range) = visible_order.get(start..=end) {
                    self.selected.extend(range.iter().copied());
                }
                self.focus = Some(id);
                return;
            }
            self.select_only(id);
            return;
        }
        if modifiers.ctrl {
            if !self.selected.remove(&id) {
                self.selected.insert(id);
            }
            self.anchor = Some(id);
            self.focus = Some(id);
            return;
        }
        self.select_only(id);
    }

    /// 处理行右键：若 `id` 未选中则仅选中它并重设锚点；始终保持其选中并设为焦点。
    /// 已选中行（可能是多选之一）右键不会破坏多选。
    pub fn right_click(&mut self, id: TorrentId, _visible_order: &[TorrentId]) {
        if !self.selected.contains(&id) {
            self.selected.clear();
            self.selected.insert(id);
            self.anchor = Some(id);
        }
        self.focus = Some(id);
    }

    /// 全选当前可见行；锚点为第一行，焦点为最后一行。
    pub fn select_all(&mut self, visible_order: &[TorrentId]) {
        self.selected = visible_order.iter().copied().collect();
        self.anchor = visible_order.first().copied();
        self.focus = visible_order.last().copied();
    }

    /// 清空选择、锚点与焦点。
    pub fn clear(&mut self) {
        self.selected.clear();
        self.anchor = None;
        self.focus = None;
    }

    /// 移除已不存在的任务 id，并修正锚点/焦点（不存在则置空）。
    pub fn prune(&mut self, existing: &[TorrentId]) {
        let existing: BTreeSet<TorrentId> = existing.iter().copied().collect();
        self.selected.retain(|id| existing.contains(id));
        self.anchor = self.anchor.filter(|id| existing.contains(id));
        self.focus = self.focus.filter(|id| existing.contains(id));
    }

    pub fn contains(&self, id: TorrentId) -> bool {
        self.selected.contains(&id)
    }

    pub fn len(&self) -> usize {
        self.selected.len()
    }

    pub fn is_empty(&self) -> bool {
        self.selected.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &TorrentId> {
        self.selected.iter()
    }

    pub fn focus(&self) -> Option<TorrentId> {
        self.focus
    }

    pub fn anchor(&self) -> Option<TorrentId> {
        self.anchor
    }

    /// 表格键盘导航是否处于激活状态（最近一次指针按下位于表格区域内）。
    pub fn keyboard_active(&self) -> bool {
        self.keyboard_active
    }

    /// 设置表格键盘导航激活状态（由表格 UI 在指针按下时维护）。
    pub fn set_keyboard_active(&mut self, active: bool) {
        self.keyboard_active = active;
    }

    fn select_only(&mut self, id: TorrentId) {
        self.selected.clear();
        self.selected.insert(id);
        self.anchor = Some(id);
        self.focus = Some(id);
    }
}

/// 表格键盘导航方向（与 egui 按键解耦，便于纯逻辑单测）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavDirection {
    /// 上一行（无焦点时落到末行）。
    Up,
    /// 下一行（无焦点时落到首行）。
    Down,
    /// 首行。
    Home,
    /// 末行。
    End,
}

/// 计算键盘导航后的目标行在 `visible_order` 中的下标。
///
/// - `Home`/`End` 始终跳到首行/末行；
/// - `Up`/`Down` 以当前焦点行为基准移动一格并钳制在首尾；无焦点时
///   `Down` 落到首行、`Up` 落到末行（与常见列表控件一致）；
/// - 空列表返回 `None`。
pub fn keyboard_target_index(
    visible_order: &[TorrentId],
    focus: Option<TorrentId>,
    direction: NavDirection,
) -> Option<usize> {
    let len = visible_order.len();
    if len == 0 {
        return None;
    }
    let focus_index = focus.and_then(|id| visible_order.iter().position(|row| *row == id));
    Some(match direction {
        NavDirection::Home => 0,
        NavDirection::End => len - 1,
        NavDirection::Up => match focus_index {
            Some(index) => index.saturating_sub(1),
            None => len - 1,
        },
        NavDirection::Down => match focus_index {
            Some(index) => (index + 1).min(len - 1),
            None => 0,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::i18n::t;
    use std::path::PathBuf;

    fn status(id: u64, state: TorrentState, name: &str) -> TorrentStatus {
        TorrentStatus {
            id: TorrentId(id),
            state,
            name: name.to_owned(),
            total_length: 1000,
            downloaded: 0,
            uploaded: 0,
            total_pieces: 10,
            completed_pieces: 0,
            connected_peers: 0,
            error: None,
            download_rate: 0,
            upload_rate: 0,
            connected_seeds: 0,
            selected_length: 1000,
            selected_downloaded: 0,
            save_path: PathBuf::new(),
            ..Default::default()
        }
    }

    fn snapshot(statuses: Vec<TorrentStatus>) -> SessionSnapshot {
        SessionSnapshot {
            torrents: statuses,
            ..Default::default()
        }
    }

    fn ids(rows: &[&TorrentStatus]) -> Vec<u64> {
        rows.iter().map(|status| status.id.0).collect()
    }

    #[test]
    fn status_filter_matches_each_state() {
        let mut complete = status(1, TorrentState::Completed, "done");
        complete.downloaded = complete.total_length;
        // 顺序：All, Downloading, Seeding, Completed, Resumed, Stopped, Active, Inactive,
        //       Paused, UploadPaused, DownloadPaused, Checking, Moving, Errored
        let cases: [(TorrentStatus, [bool; 14]); 6] = [
            (status(2, TorrentState::Queued, "q"), [true, true, false, false, true, false, false, true, false, false, false, false, false, false]),
            (status(3, TorrentState::Downloading, "d"), [true, true, false, false, true, false, false, true, false, false, false, false, false, false]),
            (status(4, TorrentState::Checking, "c"), [true, true, false, false, true, false, false, true, false, false, false, true, false, false]),
            (complete.clone(), [true, false, true, true, true, false, false, true, false, false, false, false, false, false]),
            (status(5, TorrentState::Paused, "p"), [true, false, false, false, false, true, false, true, true, false, true, false, false, false]),
            (status(6, TorrentState::Failed, "f"), [true, false, false, false, false, false, false, true, false, false, false, false, false, true]),
        ];
        for (item, expected) in cases {
            for (index, filter) in StatusFilter::ALL.iter().enumerate() {
                assert_eq!(
                    filter.matches(&item),
                    expected[index],
                    "state={:?} filter={filter:?}",
                    item.state
                );
            }
        }
        // 已暂停但下载进度已满：同时命中 Completed 与 UploadPaused，不命中 Seeding/DownloadPaused。
        let mut paused_done = status(7, TorrentState::Paused, "paused-done");
        paused_done.total_length = 100;
        paused_done.downloaded = 100;
        assert!(StatusFilter::Completed.matches(&paused_done));
        assert!(StatusFilter::UploadPaused.matches(&paused_done));
        assert!(!StatusFilter::DownloadPaused.matches(&paused_done));
        assert!(!StatusFilter::Seeding.matches(&paused_done));
        // 未完成的暂停任务命中 DownloadPaused。
        let paused_partial = status(8, TorrentState::Paused, "paused-partial");
        assert!(StatusFilter::DownloadPaused.matches(&paused_partial));
        assert!(!StatusFilter::UploadPaused.matches(&paused_partial));
    }

    #[test]
    fn active_inactive_and_stopped_filters_use_rates_and_state() {
        let mut active = status(1, TorrentState::Downloading, "active");
        active.download_rate = 10;
        let mut seeding = status(2, TorrentState::Completed, "seeding");
        seeding.upload_rate = 5;
        let idle = status(5, TorrentState::Paused, "idle");

        assert!(StatusFilter::Active.matches(&active));
        assert!(StatusFilter::Active.matches(&seeding));
        assert!(!StatusFilter::Active.matches(&idle));
        assert!(StatusFilter::Inactive.matches(&idle));
        assert!(StatusFilter::Stopped.matches(&idle));
        assert!(!StatusFilter::Stopped.matches(&active));
        // 当前会话模型没有“正在移动”状态：始终不匹配任何任务。
        assert!(StatusFilter::ALL
            .iter()
            .all(|filter| *filter != StatusFilter::Moving || !filter.matches(&active)));
    }

    #[test]
    fn filter_labels_come_from_strings() {
        assert_eq!(StatusFilter::All.label(), t(strings::FILTER_ALL));
        assert_eq!(StatusFilter::Downloading.label(), t(strings::FILTER_DOWNLOADING));
        assert_eq!(StatusFilter::Seeding.label(), t(strings::FILTER_SEEDING));
        assert_eq!(StatusFilter::Completed.label(), t(strings::FILTER_COMPLETED));
        assert_eq!(StatusFilter::Resumed.label(), t(strings::FILTER_RESUMED));
        assert_eq!(StatusFilter::Stopped.label(), t(strings::FILTER_STOPPED));
        assert_eq!(StatusFilter::Paused.label(), t(strings::FILTER_PAUSED));
        assert_eq!(StatusFilter::UploadPaused.label(), t(strings::FILTER_UPLOAD_PAUSED));
        assert_eq!(
            StatusFilter::DownloadPaused.label(),
            t(strings::FILTER_DOWNLOAD_PAUSED)
        );
        assert_eq!(StatusFilter::Checking.label(), t(strings::FILTER_CHECKING));
        assert_eq!(StatusFilter::Moving.label(), t(strings::FILTER_MOVING));
        assert_eq!(StatusFilter::Active.label(), t(strings::FILTER_ACTIVE));
        assert_eq!(StatusFilter::Inactive.label(), t(strings::FILTER_INACTIVE));
        assert_eq!(StatusFilter::Errored.label(), t(strings::FILTER_FAILED));
        assert_eq!(CategoryFilter::All.label(), t(strings::FILTER_CATEGORIES_ALL));
        assert_eq!(
            CategoryFilter::Uncategorized.label(),
            t(strings::FILTER_CATEGORIES_UNCATEGORIZED)
        );
        assert_eq!(TagFilter::All.label(), t(strings::FILTER_TAGS_ALL));
        assert_eq!(TagFilter::Untagged.label(), t(strings::FILTER_TAGS_UNTAGGED));
        assert_eq!(SearchField::Name.label(), t(strings::SEARCH_FIELD_NAME));
        assert_eq!(SearchField::Hash.label(), t(strings::SEARCH_FIELD_HASH));
    }

    #[test]
    fn filtered_sorted_filters_and_defaults_to_id_order() {
        let mut a = status(3, TorrentState::Completed, "c");
        a.total_length = 30;
        let mut b = status(1, TorrentState::Queued, "a");
        b.total_length = 10;
        let mut c = status(2, TorrentState::Downloading, "b");
        c.total_length = 20;
        let d = status(4, TorrentState::Paused, "d");
        let e = status(5, TorrentState::Failed, "e");
        let snap = snapshot(vec![a, b, c, d, e]);

        let by = |status: StatusFilter| TorrentFilter {
            status,
            ..Default::default()
        };
        assert_eq!(
            ids(&filtered_sorted(&snap, &TorrentFilter::default(), None)),
            vec![1, 2, 3, 4, 5]
        );
        assert_eq!(
            ids(&filtered_sorted(&snap, &by(StatusFilter::Downloading), None)),
            vec![1, 2]
        );
        assert_eq!(
            ids(&filtered_sorted(&snap, &by(StatusFilter::Seeding), None)),
            vec![3]
        );
        assert_eq!(
            ids(&filtered_sorted(&snap, &by(StatusFilter::Paused), None)),
            vec![4]
        );
        assert_eq!(
            ids(&filtered_sorted(&snap, &by(StatusFilter::Errored), None)),
            vec![5]
        );
    }

    #[test]
    fn query_filters_by_name_and_hash_case_insensitively() {
        let mut alpha = status(1, TorrentState::Downloading, "Alpha.Movie");
        alpha.info_hash_v2 = Some("ABCDEF0123456789".to_owned());
        let beta = status(2, TorrentState::Downloading, "beta-linux");
        let snap = snapshot(vec![alpha, beta]);

        let with_query = |query: &str| TorrentFilter {
            query: query.to_owned(),
            ..Default::default()
        };
        let with_hash_query = |query: &str| TorrentFilter {
            query: query.to_owned(),
            field: SearchField::Hash,
            ..Default::default()
        };
        // 默认按名称过滤：名称匹配、大小写不敏感；哈希不参与名称过滤。
        assert_eq!(ids(&filtered_sorted(&snap, &with_query("alpha"), None)), vec![1]);
        assert_eq!(ids(&filtered_sorted(&snap, &with_query("LINUX"), None)), vec![2]);
        assert!(filtered_sorted(&snap, &with_query("abcdef01"), None).is_empty());
        assert_eq!(ids(&filtered_sorted(&snap, &with_query("  "), None)), vec![1, 2]);
        assert!(filtered_sorted(&snap, &with_query("nomatch"), None).is_empty());
        // 按哈希过滤：仅匹配 info_hash_v2，名称不参与。
        assert_eq!(ids(&filtered_sorted(&snap, &with_hash_query("abcdef01"), None)), vec![1]);
        assert!(filtered_sorted(&snap, &with_hash_query("alpha"), None).is_empty());
        assert_eq!(ids(&filtered_sorted(&snap, &with_hash_query("  "), None)), vec![1, 2]);

        // 组合筛选：状态 + 查询取交集。
        let combined = TorrentFilter {
            status: StatusFilter::Downloading,
            query: "beta".to_owned(),
            ..Default::default()
        };
        assert_eq!(ids(&filtered_sorted(&snap, &combined, None)), vec![2]);
        assert!(!combined.is_default());
        assert!(TorrentFilter::default().is_default());
    }

    #[test]
    fn category_and_tag_filters_keep_all_rows_for_current_snapshot() {
        let snap = snapshot(vec![
            status(1, TorrentState::Downloading, "a"),
            status(2, TorrentState::Completed, "b"),
        ]);
        for category in CategoryFilter::ALL {
            for tag in TagFilter::ALL {
                let filter = TorrentFilter {
                    category: category.clone(),
                    tag: tag.clone(),
                    ..Default::default()
                };
                assert_eq!(ids(&filtered_sorted(&snap, &filter, None)), vec![1, 2]);
            }
        }
    }

    #[test]
    fn sort_by_name_is_case_insensitive_with_direction() {
        let snap = snapshot(vec![
            status(1, TorrentState::Queued, "beta"),
            status(2, TorrentState::Queued, "Alpha"),
            status(3, TorrentState::Queued, "gamma"),
        ]);
        let asc = Some(SortSpec {
            column: SortColumn::Name,
            direction: SortDirection::Ascending,
        });
        assert_eq!(
            ids(&filtered_sorted(&snap, &TorrentFilter::default(), asc)),
            vec![2, 1, 3]
        );
        let desc = Some(SortSpec {
            column: SortColumn::Name,
            direction: SortDirection::Descending,
        });
        assert_eq!(
            ids(&filtered_sorted(&snap, &TorrentFilter::default(), desc)),
            vec![3, 1, 2]
        );
    }

    #[test]
    fn sort_by_size_speed_and_progress() {
        let mut small = status(1, TorrentState::Downloading, "small");
        small.total_length = 10;
        small.download_rate = 50;
        small.selected_length = 100;
        small.selected_downloaded = 90;
        let mut medium = status(2, TorrentState::Downloading, "medium");
        medium.total_length = 20;
        medium.download_rate = 10;
        medium.selected_length = 100;
        medium.selected_downloaded = 60;
        let mut large = status(3, TorrentState::Downloading, "large");
        large.total_length = 30;
        large.download_rate = 30;
        large.selected_length = 100;
        large.selected_downloaded = 10;
        let snap = snapshot(vec![medium, large, small]);

        let size_asc = Some(SortSpec {
            column: SortColumn::Size,
            direction: SortDirection::Ascending,
        });
        assert_eq!(
            ids(&filtered_sorted(&snap, &TorrentFilter::default(), size_asc)),
            vec![1, 2, 3]
        );

        let speed_desc = Some(SortSpec {
            column: SortColumn::DownSpeed,
            direction: SortDirection::Descending,
        });
        assert_eq!(
            ids(&filtered_sorted(&snap, &TorrentFilter::default(), speed_desc)),
            vec![1, 3, 2]
        );

        let progress_asc = Some(SortSpec {
            column: SortColumn::Progress,
            direction: SortDirection::Ascending,
        });
        assert_eq!(
            ids(&filtered_sorted(&snap, &TorrentFilter::default(), progress_asc)),
            vec![3, 2, 1]
        );
    }

    #[test]
    fn sort_ties_break_by_id_ascending_in_both_directions() {
        let snap = snapshot(vec![
            status(5, TorrentState::Queued, "same"),
            status(2, TorrentState::Queued, "same"),
            status(9, TorrentState::Queued, "same"),
        ]);
        for direction in [SortDirection::Ascending, SortDirection::Descending] {
            let spec = Some(SortSpec {
                column: SortColumn::Name,
                direction,
            });
            assert_eq!(
                ids(&filtered_sorted(&snap, &TorrentFilter::default(), spec)),
                vec![2, 5, 9]
            );
        }
    }

    #[test]
    fn sort_by_eta_treats_zero_rate_as_infinite() {
        let mut forever = status(1, TorrentState::Downloading, "forever");
        forever.selected_length = 1000;
        forever.selected_downloaded = 0;
        forever.download_rate = 0;
        let mut fast = status(2, TorrentState::Downloading, "fast");
        fast.selected_length = 1000;
        fast.selected_downloaded = 0;
        fast.download_rate = 100;
        let mut done = status(3, TorrentState::Downloading, "done");
        done.selected_length = 1000;
        done.selected_downloaded = 1000;
        done.download_rate = 0;
        let snap = snapshot(vec![forever, fast, done]);

        let asc = Some(SortSpec {
            column: SortColumn::Eta,
            direction: SortDirection::Ascending,
        });
        assert_eq!(
            ids(&filtered_sorted(&snap, &TorrentFilter::default(), asc)),
            vec![3, 2, 1]
        );
        let desc = Some(SortSpec {
            column: SortColumn::Eta,
            direction: SortDirection::Descending,
        });
        assert_eq!(
            ids(&filtered_sorted(&snap, &TorrentFilter::default(), desc)),
            vec![1, 2, 3]
        );
    }

    #[test]
    fn sort_by_ratio_seeds_and_peers() {
        let mut inf = status(1, TorrentState::Downloading, "inf");
        inf.uploaded = 10;
        inf.downloaded = 0;
        inf.connected_seeds = 0;
        inf.connected_peers = 9;
        let mut normal = status(2, TorrentState::Downloading, "normal");
        normal.uploaded = 20;
        normal.downloaded = 10;
        normal.connected_seeds = 2;
        normal.connected_peers = 0;
        let mut zero = status(3, TorrentState::Downloading, "zero");
        zero.connected_seeds = 1;
        zero.connected_peers = 5;
        let snap = snapshot(vec![inf, normal, zero]);

        let ratio_asc = Some(SortSpec {
            column: SortColumn::Ratio,
            direction: SortDirection::Ascending,
        });
        assert_eq!(
            ids(&filtered_sorted(&snap, &TorrentFilter::default(), ratio_asc)),
            vec![3, 2, 1]
        );

        let seeds_asc = Some(SortSpec {
            column: SortColumn::Seeds,
            direction: SortDirection::Ascending,
        });
        assert_eq!(
            ids(&filtered_sorted(&snap, &TorrentFilter::default(), seeds_asc)),
            vec![1, 3, 2]
        );

        let peers_asc = Some(SortSpec {
            column: SortColumn::Peers,
            direction: SortDirection::Ascending,
        });
        assert_eq!(
            ids(&filtered_sorted(&snap, &TorrentFilter::default(), peers_asc)),
            vec![2, 3, 1]
        );
    }

    #[test]
    fn next_sort_toggles_same_column_and_resets_on_new_column() {
        let first = next_sort(None, SortColumn::Name);
        assert_eq!(
            first,
            SortSpec {
                column: SortColumn::Name,
                direction: SortDirection::Ascending
            }
        );
        let second = next_sort(Some(first), SortColumn::Name);
        assert_eq!(second.direction, SortDirection::Descending);
        let third = next_sort(Some(second), SortColumn::Name);
        assert_eq!(third.direction, SortDirection::Ascending);
        let other = next_sort(Some(second), SortColumn::Size);
        assert_eq!(
            other,
            SortSpec {
                column: SortColumn::Size,
                direction: SortDirection::Ascending
            }
        );
    }

    fn order() -> Vec<TorrentId> {
        vec![TorrentId(1), TorrentId(2), TorrentId(3), TorrentId(4)]
    }

    #[test]
    fn selection_plain_click_selects_only_clicked_row() {
        let mut selection = SelectionState::new();
        selection.click(TorrentId(2), &order(), SelectModifiers::default());
        assert_eq!(selection.len(), 1);
        assert!(selection.contains(TorrentId(2)));
        assert_eq!(selection.focus(), Some(TorrentId(2)));
        assert_eq!(selection.anchor(), Some(TorrentId(2)));

        selection.click(TorrentId(4), &order(), SelectModifiers::default());
        assert_eq!(selection.len(), 1);
        assert!(!selection.contains(TorrentId(2)));
        assert!(selection.contains(TorrentId(4)));
    }

    #[test]
    fn selection_ctrl_click_toggles_rows() {
        let mut selection = SelectionState::new();
        let visible = order();
        selection.click(TorrentId(2), &visible, SelectModifiers::default());
        selection.click(
            TorrentId(4),
            &visible,
            SelectModifiers {
                ctrl: true,
                shift: false,
            },
        );
        assert_eq!(selection.len(), 2);
        assert!(selection.contains(TorrentId(2)));
        assert!(selection.contains(TorrentId(4)));
        assert_eq!(selection.focus(), Some(TorrentId(4)));

        selection.click(
            TorrentId(2),
            &visible,
            SelectModifiers {
                ctrl: true,
                shift: false,
            },
        );
        assert_eq!(selection.len(), 1);
        assert!(!selection.contains(TorrentId(2)));
        assert!(selection.contains(TorrentId(4)));
    }

    #[test]
    fn selection_shift_click_selects_range_from_anchor() {
        let mut selection = SelectionState::new();
        let visible = order();
        selection.click(TorrentId(1), &visible, SelectModifiers::default());
        selection.click(
            TorrentId(3),
            &visible,
            SelectModifiers {
                ctrl: false,
                shift: true,
            },
        );
        let selected: Vec<TorrentId> = selection.iter().copied().collect();
        assert_eq!(selected, vec![TorrentId(1), TorrentId(2), TorrentId(3)]);
        assert_eq!(selection.focus(), Some(TorrentId(3)));
        assert_eq!(selection.anchor(), Some(TorrentId(1)));

        // 反向 shift：从锚点 1 到 4 仍选 1..=4（锚点保持不变）。
        selection.click(
            TorrentId(4),
            &visible,
            SelectModifiers {
                ctrl: false,
                shift: true,
            },
        );
        assert_eq!(selection.len(), 4);
        assert_eq!(selection.anchor(), Some(TorrentId(1)));
        assert_eq!(selection.focus(), Some(TorrentId(4)));
    }

    #[test]
    fn selection_shift_without_anchor_behaves_like_plain_click() {
        let mut selection = SelectionState::new();
        let visible = order();
        selection.click(
            TorrentId(3),
            &visible,
            SelectModifiers {
                ctrl: false,
                shift: true,
            },
        );
        assert_eq!(selection.len(), 1);
        assert!(selection.contains(TorrentId(3)));
        assert_eq!(selection.anchor(), Some(TorrentId(3)));
        assert_eq!(selection.focus(), Some(TorrentId(3)));
    }

    #[test]
    fn selection_shift_with_hidden_anchor_falls_back_to_plain_click() {
        let mut selection = SelectionState::new();
        selection.click(TorrentId(1), &order(), SelectModifiers::default());
        // 当前可见列表不含锚点 1（例如被过滤掉）。
        selection.click(
            TorrentId(3),
            &[TorrentId(2), TorrentId(3)],
            SelectModifiers {
                ctrl: false,
                shift: true,
            },
        );
        assert_eq!(selection.len(), 1);
        assert!(selection.contains(TorrentId(3)));
        assert_eq!(selection.anchor(), Some(TorrentId(3)));
    }

    #[test]
    fn right_click_preserves_multi_selection_or_selects_row() {
        let mut selection = SelectionState::new();
        let visible = order();
        selection.click(TorrentId(1), &visible, SelectModifiers::default());
        selection.click(
            TorrentId(3),
            &visible,
            SelectModifiers {
                ctrl: true,
                shift: false,
            },
        );
        // 右键已选中的多选之一：保留多选并更新焦点。
        selection.right_click(TorrentId(1), &visible);
        assert_eq!(selection.len(), 2);
        assert!(selection.contains(TorrentId(1)));
        assert!(selection.contains(TorrentId(3)));
        assert_eq!(selection.focus(), Some(TorrentId(1)));

        // 右键未选中的行：仅选中该行。
        selection.right_click(TorrentId(4), &visible);
        assert_eq!(selection.len(), 1);
        assert!(selection.contains(TorrentId(4)));
        assert_eq!(selection.focus(), Some(TorrentId(4)));
        assert_eq!(selection.anchor(), Some(TorrentId(4)));
    }

    #[test]
    fn select_all_and_clear() {
        let mut selection = SelectionState::new();
        let visible = order();
        selection.select_all(&visible);
        assert_eq!(selection.len(), 4);
        assert_eq!(selection.anchor(), Some(TorrentId(1)));
        assert_eq!(selection.focus(), Some(TorrentId(4)));

        selection.clear();
        assert!(selection.is_empty());
        assert_eq!(selection.focus(), None);
        assert_eq!(selection.anchor(), None);
    }

    #[test]
    fn prune_removes_missing_ids_and_fixes_anchor_and_focus() {
        let mut selection = SelectionState::new();
        let visible = order();
        selection.click(TorrentId(1), &visible, SelectModifiers::default());
        selection.click(
            TorrentId(4),
            &visible,
            SelectModifiers {
                ctrl: true,
                shift: false,
            },
        );
        // 锚点=4、焦点=4；保留 1 与 4 中的 4 被删除，锚点/焦点应清空。
        selection.prune(&[TorrentId(1), TorrentId(2), TorrentId(3)]);
        assert_eq!(selection.len(), 1);
        assert!(selection.contains(TorrentId(1)));
        assert_eq!(selection.anchor(), None);
        assert_eq!(selection.focus(), None);

        // 再次选中 2，只删除无关 id 时锚点/焦点保留。
        selection.click(TorrentId(2), &visible, SelectModifiers::default());
        selection.prune(&[TorrentId(2), TorrentId(3)]);
        assert!(selection.contains(TorrentId(2)));
        assert_eq!(selection.anchor(), Some(TorrentId(2)));
        assert_eq!(selection.focus(), Some(TorrentId(2)));
    }

    #[test]
    fn keyboard_target_index_moves_and_clamps_with_focus() {
        let order = order();
        // 焦点在第 2 行（下标 1）：上/下各移动一格并钳制。
        assert_eq!(
            keyboard_target_index(&order, Some(TorrentId(2)), NavDirection::Up),
            Some(0)
        );
        assert_eq!(
            keyboard_target_index(&order, Some(TorrentId(2)), NavDirection::Down),
            Some(2)
        );
        assert_eq!(
            keyboard_target_index(&order, Some(TorrentId(1)), NavDirection::Up),
            Some(0)
        );
        assert_eq!(
            keyboard_target_index(&order, Some(TorrentId(4)), NavDirection::Down),
            Some(3)
        );
        // Home/End 始终跳到首/末行。
        assert_eq!(
            keyboard_target_index(&order, Some(TorrentId(3)), NavDirection::Home),
            Some(0)
        );
        assert_eq!(
            keyboard_target_index(&order, Some(TorrentId(2)), NavDirection::End),
            Some(3)
        );
    }

    #[test]
    fn keyboard_target_index_without_focus_uses_list_convention() {
        let order = order();
        // 无焦点：Down 落首行，Up 落末行（与常见列表控件一致）。
        assert_eq!(
            keyboard_target_index(&order, None, NavDirection::Down),
            Some(0)
        );
        assert_eq!(
            keyboard_target_index(&order, None, NavDirection::Up),
            Some(3)
        );
        assert_eq!(
            keyboard_target_index(&order, None, NavDirection::Home),
            Some(0)
        );
        assert_eq!(
            keyboard_target_index(&order, None, NavDirection::End),
            Some(3)
        );
        // 焦点 id 已不在可见列表（被过滤）时按无焦点处理。
        assert_eq!(
            keyboard_target_index(&order, Some(TorrentId(99)), NavDirection::Down),
            Some(0)
        );
        // 空列表返回 None。
        assert_eq!(
            keyboard_target_index(&[], Some(TorrentId(1)), NavDirection::Down),
            None
        );
    }

    #[test]
    fn keyboard_active_flag_defaults_off_and_can_be_toggled() {
        let mut selection = SelectionState::new();
        assert!(!selection.keyboard_active());
        selection.set_keyboard_active(true);
        assert!(selection.keyboard_active());
        selection.set_keyboard_active(false);
        assert!(!selection.keyboard_active());
    }

    #[test]
    fn named_category_and_tag_filters_match_only_matching_rows() {
        let mut movie = status(1, TorrentState::Downloading, "movie");
        movie.category = Some("电影".to_owned());
        movie.tags = vec!["1080p".to_owned(), "字幕".to_owned()];
        let mut book = status(2, TorrentState::Downloading, "book");
        book.category = Some("书籍".to_owned());
        book.tags = vec!["epub".to_owned()];
        let plain = status(3, TorrentState::Downloading, "plain");
        let snap = snapshot(vec![movie, book, plain]);

        let by_category = |name: &str| TorrentFilter {
            category: CategoryFilter::Named(name.to_owned()),
            ..Default::default()
        };
        let by_tag = |name: &str| TorrentFilter {
            tag: TagFilter::Named(name.to_owned()),
            ..Default::default()
        };

        assert_eq!(ids(&filtered_sorted(&snap, &by_category("电影"), None)), vec![1]);
        assert_eq!(ids(&filtered_sorted(&snap, &by_category("书籍"), None)), vec![2]);
        assert!(filtered_sorted(&snap, &by_category("不存在"), None).is_empty());
        assert_eq!(ids(&filtered_sorted(&snap, &by_tag("1080p"), None)), vec![1]);
        assert_eq!(ids(&filtered_sorted(&snap, &by_tag("epub"), None)), vec![2]);
        assert!(filtered_sorted(&snap, &by_tag("missing"), None).is_empty());

        // 未分类 / 无标签：只命中没有类别 / 标签的任务。
        let uncategorized = TorrentFilter {
            category: CategoryFilter::Uncategorized,
            ..Default::default()
        };
        assert_eq!(ids(&filtered_sorted(&snap, &uncategorized, None)), vec![3]);
        let untagged = TorrentFilter {
            tag: TagFilter::Untagged,
            ..Default::default()
        };
        assert_eq!(ids(&filtered_sorted(&snap, &untagged, None)), vec![3]);

        // 与状态筛选组合：取交集。
        let combined = TorrentFilter {
            status: StatusFilter::Downloading,
            category: CategoryFilter::Named("电影".to_owned()),
            tag: TagFilter::Named("字幕".to_owned()),
            ..Default::default()
        };
        assert_eq!(ids(&filtered_sorted(&snap, &combined, None)), vec![1]);
        assert!(!combined.is_default());
    }

    #[test]
    fn named_filter_labels_use_resource_text_or_raw_name() {
        assert_eq!(CategoryFilter::All.label(), t(strings::FILTER_CATEGORIES_ALL));
        assert_eq!(TagFilter::All.label(), t(strings::FILTER_TAGS_ALL));
        assert_eq!(
            CategoryFilter::Named("电影".to_owned()).label(),
            "电影".to_owned()
        );
        assert_eq!(TagFilter::Named("1080p".to_owned()).label(), "1080p".to_owned());
    }

    #[test]
    fn sort_by_category_and_tags_uses_metadata() {
        let mut tagged = status(1, TorrentState::Downloading, "a");
        tagged.category = Some("书籍".to_owned());
        tagged.tags = vec!["epub".to_owned()];
        let mut movie = status(2, TorrentState::Downloading, "b");
        movie.category = Some("电影".to_owned());
        movie.tags = vec!["1080p".to_owned(), "字幕".to_owned()];
        let plain = status(3, TorrentState::Downloading, "c");
        let snap = snapshot(vec![movie, tagged, plain]);

        let category_asc = Some(SortSpec {
            column: SortColumn::Category,
            direction: SortDirection::Ascending,
        });
        // 未分类排在最前，其余按类别名排序。
        assert_eq!(
            ids(&filtered_sorted(&snap, &TorrentFilter::default(), category_asc)),
            vec![3, 1, 2]
        );

        let tags_asc = Some(SortSpec {
            column: SortColumn::Tags,
            direction: SortDirection::Ascending,
        });
        // 标签列表逐项比较：无标签最前，"1080p" < "epub"。
        assert_eq!(
            ids(&filtered_sorted(&snap, &TorrentFilter::default(), tags_asc)),
            vec![3, 2, 1]
        );
    }
}
