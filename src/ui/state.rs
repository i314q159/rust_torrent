//! 任务列表纯逻辑：过滤、排序与多选状态（不依赖 egui，可独立单元测试）。

use std::collections::BTreeSet;

use crate::session::{SessionSnapshot, TorrentId, TorrentState, TorrentStatus};

use super::format;
use super::strings;

/// 可排序的列。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SortColumn {
    Name,
    Size,
    Progress,
    State,
    Peers,
    DownSpeed,
    UpSpeed,
    Eta,
    Ratio,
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

/// 状态过滤项。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterState {
    All,
    Downloading,
    Checking,
    Completed,
    Paused,
    Failed,
}

impl FilterState {
    /// 侧栏按顺序展示的全部过滤项。
    pub const ALL: [FilterState; 6] = [
        FilterState::All,
        FilterState::Downloading,
        FilterState::Checking,
        FilterState::Completed,
        FilterState::Paused,
        FilterState::Failed,
    ];

    /// 过滤项中文文案。
    pub fn label(self) -> &'static str {
        match self {
            FilterState::All => strings::FILTER_ALL,
            FilterState::Downloading => strings::FILTER_DOWNLOADING,
            FilterState::Checking => strings::FILTER_CHECKING,
            FilterState::Completed => strings::FILTER_COMPLETED,
            FilterState::Paused => strings::FILTER_PAUSED,
            FilterState::Failed => strings::FILTER_FAILED,
        }
    }

    /// 任务是否属于该过滤项；`Downloading` 同时包含 `Queued` 与 `Downloading`。
    pub fn matches(self, status: &TorrentStatus) -> bool {
        match self {
            FilterState::All => true,
            FilterState::Downloading => matches!(
                status.state,
                TorrentState::Queued | TorrentState::Downloading
            ),
            FilterState::Checking => status.state == TorrentState::Checking,
            FilterState::Completed => status.state == TorrentState::Completed,
            FilterState::Paused => status.state == TorrentState::Paused,
            FilterState::Failed => status.state == TorrentState::Failed,
        }
    }
}

/// 详情面板页签。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum DetailTab {
    #[default]
    General,
    Peers,
    Trackers,
    Files,
    Pieces,
}

impl DetailTab {
    /// 按展示顺序排列的全部页签。
    pub const ALL: [DetailTab; 5] = [
        DetailTab::General,
        DetailTab::Peers,
        DetailTab::Trackers,
        DetailTab::Files,
        DetailTab::Pieces,
    ];

    /// 页签中文文案。
    pub fn label(self) -> &'static str {
        match self {
            DetailTab::General => strings::DETAILS_TAB_GENERAL,
            DetailTab::Peers => strings::DETAILS_TAB_PEERS,
            DetailTab::Trackers => strings::DETAILS_TAB_TRACKERS,
            DetailTab::Files => strings::DETAILS_TAB_FILES,
            DetailTab::Pieces => strings::DETAILS_TAB_PIECES,
        }
    }
}

/// 过滤并按指定列排序任务快照，返回借用视图。
/// 无排序时保持 id 升序；排序列值相等时始终以 id 升序打破平局（不随方向反转）。
pub fn filtered_sorted<'a>(
    snapshot: &'a SessionSnapshot,
    filter: FilterState,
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
        SortColumn::Peers => (a.connected_seeds, a.connected_peers)
            .cmp(&(b.connected_seeds, b.connected_peers)),
        SortColumn::DownSpeed => a.download_rate.cmp(&b.download_rate),
        SortColumn::UpSpeed => a.upload_rate.cmp(&b.upload_rate),
        SortColumn::Eta => eta_key(a).total_cmp(&eta_key(b)),
        SortColumn::Ratio => ratio_key(a).total_cmp(&ratio_key(b)),
    }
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
    fn filter_matches_each_state() {
        let cases = [
            (TorrentState::Queued, [true, true, false, false, false, false]),
            (
                TorrentState::Downloading,
                [true, true, false, false, false, false],
            ),
            (
                TorrentState::Checking,
                [true, false, true, false, false, false],
            ),
            (
                TorrentState::Completed,
                [true, false, false, true, false, false],
            ),
            (
                TorrentState::Paused,
                [true, false, false, false, true, false],
            ),
            (
                TorrentState::Failed,
                [true, false, false, false, false, true],
            ),
        ];
        for (state, expected) in cases {
            let item = status(1, state, "x");
            for (index, filter) in FilterState::ALL.iter().enumerate() {
                assert_eq!(
                    filter.matches(&item),
                    expected[index],
                    "state={state:?} filter={filter:?}"
                );
            }
        }
    }

    #[test]
    fn filter_labels_come_from_strings() {
        assert_eq!(FilterState::All.label(), strings::FILTER_ALL);
        assert_eq!(FilterState::Downloading.label(), strings::FILTER_DOWNLOADING);
        assert_eq!(FilterState::Checking.label(), strings::FILTER_CHECKING);
        assert_eq!(FilterState::Completed.label(), strings::FILTER_COMPLETED);
        assert_eq!(FilterState::Paused.label(), strings::FILTER_PAUSED);
        assert_eq!(FilterState::Failed.label(), strings::FILTER_FAILED);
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
        let f = status(6, TorrentState::Checking, "f");
        let snap = snapshot(vec![a, b, c, d, e, f]);

        assert_eq!(
            ids(&filtered_sorted(&snap, FilterState::All, None)),
            vec![1, 2, 3, 4, 5, 6]
        );
        assert_eq!(
            ids(&filtered_sorted(&snap, FilterState::Downloading, None)),
            vec![1, 2]
        );
        assert_eq!(
            ids(&filtered_sorted(&snap, FilterState::Checking, None)),
            vec![6]
        );
        assert_eq!(
            ids(&filtered_sorted(&snap, FilterState::Completed, None)),
            vec![3]
        );
        assert_eq!(
            ids(&filtered_sorted(&snap, FilterState::Paused, None)),
            vec![4]
        );
        assert_eq!(
            ids(&filtered_sorted(&snap, FilterState::Failed, None)),
            vec![5]
        );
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
        assert_eq!(ids(&filtered_sorted(&snap, FilterState::All, asc)), vec![2, 1, 3]);
        let desc = Some(SortSpec {
            column: SortColumn::Name,
            direction: SortDirection::Descending,
        });
        assert_eq!(ids(&filtered_sorted(&snap, FilterState::All, desc)), vec![3, 1, 2]);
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
        assert_eq!(ids(&filtered_sorted(&snap, FilterState::All, size_asc)), vec![1, 2, 3]);

        let speed_desc = Some(SortSpec {
            column: SortColumn::DownSpeed,
            direction: SortDirection::Descending,
        });
        assert_eq!(ids(&filtered_sorted(&snap, FilterState::All, speed_desc)), vec![1, 3, 2]);

        let progress_asc = Some(SortSpec {
            column: SortColumn::Progress,
            direction: SortDirection::Ascending,
        });
        assert_eq!(ids(&filtered_sorted(&snap, FilterState::All, progress_asc)), vec![3, 2, 1]);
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
                ids(&filtered_sorted(&snap, FilterState::All, spec)),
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
        assert_eq!(ids(&filtered_sorted(&snap, FilterState::All, asc)), vec![3, 2, 1]);
        let desc = Some(SortSpec {
            column: SortColumn::Eta,
            direction: SortDirection::Descending,
        });
        assert_eq!(ids(&filtered_sorted(&snap, FilterState::All, desc)), vec![1, 2, 3]);
    }

    #[test]
    fn sort_by_ratio_and_peers() {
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
        assert_eq!(ids(&filtered_sorted(&snap, FilterState::All, ratio_asc)), vec![3, 2, 1]);

        let peers_asc = Some(SortSpec {
            column: SortColumn::Peers,
            direction: SortDirection::Ascending,
        });
        assert_eq!(ids(&filtered_sorted(&snap, FilterState::All, peers_asc)), vec![1, 3, 2]);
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
}
