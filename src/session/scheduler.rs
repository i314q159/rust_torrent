#![allow(dead_code)] // 公开 API 供 M6 集成波接线（Session / UI / 持久化），当前尚未被调用。

//! 带宽调度与替代限速（M6 Task 5，模块侧）。
//!
//! 本模块只负责纯逻辑：数据模型、配置校验、按注入的本地时间求值当前命中条目，
//! 并把命中结果转换为供 Session 消费的限速决策 [`ResolvedLimits`]。
//!
//! 时间语义：
//! - 所有时间均为**本地时间**（`chrono::NaiveDateTime`），由调用方传入，
//!   不在本模块内读取真实时钟；Session 集成时应传 `chrono::Local::now().naive_local()`。
//! - 条目的 `start` / `end` 必须是 `"HH:MM"`（`00:00..=23:59`，严格两位，拒绝其他格式）。
//! - 窗口为**半开区间** `[start, end)`（秒级精度）：恰好等于 `start` 时命中，
//!   恰好等于 `end` 时不命中。
//! - `days` 为 `[周一, 周二, ..., 周日]`，`days[w]` 表示窗口 **start 所在星期几** 是否生效。
//! - 跨零点：`start > end` 时视为「start 当天到 end 次日」，跨越零点后的次日凌晨部分
//!   仍由 **start 所在日** 的 `days` 位决定（例如周一 `22:00-06:00` 覆盖周二 `00:00..06:00`，
//!   但周二自身的 `days` 位控制周二 `22:00` 起始的窗口）。
//! - `start == end`：视为 **全天**（在 `days` 选中的整天内始终命中，忽略具体时刻值）。
//!   例如 `00:00-00:00` 或 `08:00-08:00` 语义相同：所选的每个星期几的全天命中。
//! - 多个条目同时命中时，按 `entries` 顺序取**第一个**命中条目。
//! - 非法时间字符串的条目在求值时视为不命中（由 [`BandwidthSchedule::validate`] 负责拒绝）。
//!
//! Session 侧集成约定：
//! - 每秒调用 [`BandwidthSchedule::resolve_at`] 获取当前决策；
//! - `matched_entry.is_none()`（未命中或 `enabled == false`）时恢复用户设置的常规限速；
//! - `matched_entry.is_some()` 时直接应用条目给出的 `download_limit` / `upload_limit`
//!   与 `use_alt_limits`。

use std::fmt;

use chrono::{Datelike, NaiveDateTime, Timelike, Weekday};
use serde::{Deserialize, Serialize};

/// 调度条目数量上限（防止异常配置导致每秒求值开销过大）。
pub const MAX_SCHEDULE_ENTRIES: usize = 64;

/// 解析 `"HH:MM"` 格式的本地时间，返回 `(hour, minute)`。
///
/// 严格要求长度为 5 的 ASCII 字符串、冒号位于第 3 个字节、小时 `00..=23`、分钟 `00..=59`；
/// 拒绝 `"1:00"`、`"24:00"`、`"12:60"`、空白或其他任何格式。
pub fn parse_hhmm(s: &str) -> Option<(u32, u32)> {
    let bytes = s.as_bytes();
    if bytes.len() != 5 || bytes[2] != b':' {
        return None;
    }
    if !bytes[..2].iter().all(|b| b.is_ascii_digit())
        || !bytes[3..].iter().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let hour = u32::from(bytes[0] - b'0') * 10 + u32::from(bytes[1] - b'0');
    let minute = u32::from(bytes[3] - b'0') * 10 + u32::from(bytes[4] - b'0');
    if hour > 23 || minute > 59 {
        return None;
    }
    Some((hour, minute))
}

/// 把 `chrono::Weekday` 转为 `days` 数组下标（周一 = 0 .. 周日 = 6）。
pub fn weekday_index(weekday: Weekday) -> usize {
    weekday.num_days_from_monday() as usize
}

/// 解析 `"HH:MM"` 为「当日 0 点起的秒数」。
fn parse_hhmm_secs(s: &str) -> Option<u32> {
    let (hour, minute) = parse_hhmm(s)?;
    Some(hour * 3600 + minute * 60)
}

/// 单条带宽调度条目。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ScheduleEntry {
    /// 生效星期，`[周一, 周二, ..., 周日]`；至少需要一天为 `true`。
    pub days: [bool; 7],
    /// 窗口开始时间 `"HH:MM"`（包含）。
    pub start: String,
    /// 窗口结束时间 `"HH:MM"`（不包含）；可小于 `start` 表示跨零点。
    pub end: String,
    /// 窗口内下载限速（字节/秒）；`None` 表示不限速。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub download_limit: Option<u64>,
    /// 窗口内上传限速（字节/秒）；`None` 表示不限速。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub upload_limit: Option<u64>,
    /// 窗口内是否启用替代限速。
    pub use_alt_limits: bool,
}

impl Default for ScheduleEntry {
    /// 默认条目：周一至周日整天（`00:00-00:00`，即 `start == end` 的全天语义）。
    fn default() -> Self {
        Self {
            days: [true; 7],
            start: "00:00".to_string(),
            end: "00:00".to_string(),
            download_limit: None,
            upload_limit: None,
            use_alt_limits: false,
        }
    }
}

impl ScheduleEntry {
    /// 校验该条目（时间格式 + 至少选中一天）。
    pub fn validate(&self) -> Result<(), ScheduleError> {
        validate_entry(self)
    }

    /// 判断该时刻（本地时间）是否落在本条目窗口内。
    ///
    /// 非法时间字符串或 `days` 全为 `false` 时返回 `false`。
    pub fn contains(&self, now: NaiveDateTime) -> bool {
        let (Some(start_secs), Some(end_secs)) =
            (parse_hhmm_secs(&self.start), parse_hhmm_secs(&self.end))
        else {
            return false;
        };
        let today = weekday_index(now.weekday());
        let secs = now.time().num_seconds_from_midnight();
        if start_secs == end_secs {
            // start == end：视为所选星期的全天。
            return self.days[today];
        }
        if start_secs < end_secs {
            // 常规窗口 [start, end)。
            return self.days[today] && secs >= start_secs && secs < end_secs;
        }
        // 跨零点窗口：start 当天 [start, 24:00) + 次日 [00:00, end)。
        let previous = (today + 6) % 7;
        (self.days[today] && secs >= start_secs)
            || (self.days[previous] && secs < end_secs)
    }
}

/// 校验单个条目。
pub fn validate_entry(entry: &ScheduleEntry) -> Result<(), ScheduleError> {
    if parse_hhmm(&entry.start).is_none() {
        return Err(ScheduleError::InvalidTime {
            field: "start",
            value: entry.start.clone(),
        });
    }
    if parse_hhmm(&entry.end).is_none() {
        return Err(ScheduleError::InvalidTime {
            field: "end",
            value: entry.end.clone(),
        });
    }
    if !entry.days.iter().any(|&day| day) {
        return Err(ScheduleError::NoDaysSelected);
    }
    Ok(())
}

/// 调度配置校验错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScheduleError {
    /// 时间字段不是合法的 `"HH:MM"`（`00:00..=23:59`）。
    InvalidTime {
        /// 字段名（`"start"` 或 `"end"`）。
        field: &'static str,
        /// 原始非法值。
        value: String,
    },
    /// `days` 没有选中任何一天。
    NoDaysSelected,
    /// 条目数量超过 [`MAX_SCHEDULE_ENTRIES`]。
    TooManyEntries {
        /// 允许的最大条目数。
        max: usize,
    },
}

impl fmt::Display for ScheduleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidTime { field, value } => write!(
                f,
                "invalid {field} time {value:?}: expected HH:MM within 00:00..=23:59"
            ),
            Self::NoDaysSelected => f.write_str("schedule entry must select at least one day"),
            Self::TooManyEntries { max } => {
                write!(f, "too many schedule entries: maximum is {max}")
            }
        }
    }
}

impl std::error::Error for ScheduleError {}

/// 带宽调度配置（对应 `config.toml` 的 `[schedule]` 表）。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct BandwidthSchedule {
    /// 是否启用调度；为 `false` 时任何时刻都不命中。
    pub enabled: bool,
    /// 调度条目；多个条目同时命中时取顺序第一个。
    pub entries: Vec<ScheduleEntry>,
}

impl BandwidthSchedule {
    /// 校验整个调度配置（条目数量上限 + 逐条目校验）。
    ///
    /// 即使 `enabled == false` 也会校验，避免保存非法配置。
    pub fn validate(&self) -> Result<(), ScheduleError> {
        if self.entries.len() > MAX_SCHEDULE_ENTRIES {
            return Err(ScheduleError::TooManyEntries {
                max: MAX_SCHEDULE_ENTRIES,
            });
        }
        for entry in &self.entries {
            validate_entry(entry)?;
        }
        Ok(())
    }

    /// 返回在给定本地时间命中的第一个条目；未启用或未命中返回 `None`。
    pub fn active_entry_at(&self, now: NaiveDateTime) -> Option<&ScheduleEntry> {
        if !self.enabled {
            return None;
        }
        self.entries.iter().find(|entry| entry.contains(now))
    }

    /// 求值给定本地时间对应的限速决策。
    ///
    /// 命中时返回该条目的限速字段与 `use_alt_limits`，并附带克隆的 `matched_entry`；
    /// 未命中或 `enabled == false` 时返回全默认值（`matched_entry` 为 `None`），
    /// 表示 Session 应恢复用户常规限速。
    pub fn resolve_at(&self, now: NaiveDateTime) -> ResolvedLimits {
        match self.active_entry_at(now) {
            Some(entry) => ResolvedLimits::from_entry(entry),
            None => ResolvedLimits::default(),
        }
    }
}

/// 调度命中的限速决策，供 Session 侧应用。
///
/// - `matched_entry.is_none()`：未命中或调度禁用 → 恢复用户设置的常规限速；
/// - `matched_entry.is_some()`：直接应用 `download_limit` / `upload_limit` 与
///   `use_alt_limits`。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ResolvedLimits {
    /// 命中的下载限速（字节/秒）。
    pub download_limit: Option<u64>,
    /// 命中的上传限速（字节/秒）。
    pub upload_limit: Option<u64>,
    /// 命中的条目是否要求启用替代限速。
    pub use_alt_limits: bool,
    /// 命中的条目本身；`None` 表示未命中/调度禁用。
    pub matched_entry: Option<ScheduleEntry>,
}

impl ResolvedLimits {
    /// 由命中条目构造限速决策。
    pub fn from_entry(entry: &ScheduleEntry) -> Self {
        Self {
            download_limit: entry.download_limit,
            upload_limit: entry.upload_limit,
            use_alt_limits: entry.use_alt_limits,
            matched_entry: Some(entry.clone()),
        }
    }

    /// 是否命中调度（`true` 表示应按本决策覆盖常规限速）。
    pub fn is_matched(&self) -> bool {
        self.matched_entry.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    /// 构造本地时间；测试辅助。
    fn at(year: i32, month: u32, day: u32, hour: u32, minute: u32, second: u32) -> NaiveDateTime {
        NaiveDate::from_ymd_opt(year, month, day)
            .unwrap()
            .and_hms_opt(hour, minute, second)
            .unwrap()
    }

    /// 仅在指定星期（`days` 下标：周一 = 0）生效的条目。
    fn entry_on(days: [bool; 7], start: &str, end: &str) -> ScheduleEntry {
        ScheduleEntry {
            days,
            start: start.to_string(),
            end: end.to_string(),
            download_limit: Some(1000),
            upload_limit: Some(500),
            use_alt_limits: true,
        }
    }

    fn monday_only() -> [bool; 7] {
        [true, false, false, false, false, false, false]
    }

    #[test]
    fn parse_hhmm_accepts_valid_and_rejects_invalid() {
        assert_eq!(parse_hhmm("00:00"), Some((0, 0)));
        assert_eq!(parse_hhmm("23:59"), Some((23, 59)));
        assert_eq!(parse_hhmm("09:05"), Some((9, 5)));
        for bad in [
            "", "1:00", "09:5", "9:5", "24:00", "12:60", "12:00:00", "ab:cd", " 09:00", "09:00 ",
            "09-00", "09:0", "000:00", "-1:00", "１２:00",
        ] {
            assert_eq!(parse_hhmm(bad), None, "should reject {bad:?}");
        }
    }

    #[test]
    fn weekday_index_is_monday_zero() {
        // 2024-01-01 是周一，2024-01-07 是周日。
        assert_eq!(weekday_index(at(2024, 1, 1, 0, 0, 0).weekday()), 0);
        assert_eq!(weekday_index(at(2024, 1, 7, 0, 0, 0).weekday()), 6);
    }

    #[test]
    fn schedule_applies_limits_inside_window() {
        let schedule = BandwidthSchedule {
            enabled: true,
            entries: vec![entry_on(
                [true, true, true, true, true, false, false],
                "09:00",
                "17:00",
            )],
        };
        // 2024-01-01 周一
        let inside = at(2024, 1, 1, 12, 0, 0);
        let active = schedule.active_entry_at(inside);
        assert!(active.is_some());
        let resolved = schedule.resolve_at(inside);
        assert_eq!(resolved.download_limit, Some(1000));
        assert_eq!(resolved.upload_limit, Some(500));
        assert!(resolved.use_alt_limits);
        assert!(resolved.is_matched());
        assert!(resolved.matched_entry.is_some());

        // 半开区间 [09:00, 17:00)：start 命中，end 不命中。
        assert!(schedule.active_entry_at(at(2024, 1, 1, 9, 0, 0)).is_some());
        assert!(schedule.active_entry_at(at(2024, 1, 1, 16, 59, 59)).is_some());
        assert!(schedule.active_entry_at(at(2024, 1, 1, 8, 59, 59)).is_none());
        assert!(schedule.active_entry_at(at(2024, 1, 1, 17, 0, 0)).is_none());
    }

    #[test]
    fn window_outside_does_not_match() {
        let schedule = BandwidthSchedule {
            enabled: true,
            entries: vec![entry_on([true; 7], "09:00", "17:00")],
        };
        let outside = at(2024, 1, 2, 17, 0, 0);
        assert!(schedule.active_entry_at(outside).is_none());
        let resolved = schedule.resolve_at(outside);
        assert_eq!(resolved, ResolvedLimits::default());
        assert_eq!(resolved.download_limit, None);
        assert_eq!(resolved.upload_limit, None);
        assert!(!resolved.use_alt_limits);
        assert!(!resolved.is_matched());
    }

    #[test]
    fn window_across_midnight() {
        // 仅周一 22:00 - 次日 06:00。
        let entry = entry_on(monday_only(), "22:00", "06:00");
        // 2024-01-01 周一
        assert!(!entry.contains(at(2024, 1, 1, 21, 59, 59)));
        assert!(entry.contains(at(2024, 1, 1, 22, 0, 0)));
        assert!(entry.contains(at(2024, 1, 1, 23, 59, 59)));
        // 2024-01-02 周二（由周一的 days 位控制）
        assert!(entry.contains(at(2024, 1, 2, 0, 0, 0)));
        assert!(entry.contains(at(2024, 1, 2, 5, 59, 59)));
        assert!(!entry.contains(at(2024, 1, 2, 6, 0, 0)));
        // 周二 22:00 不命中（周二 days 位为 false）。
        assert!(!entry.contains(at(2024, 1, 2, 22, 0, 0)));
        // 周日边界：2024-01-07 周日 23:00 不命中；周一 01:00 也不命中（周日未选）。
        assert!(!entry.contains(at(2024, 1, 7, 23, 0, 0)));
        assert!(!entry.contains(at(2024, 1, 1, 1, 0, 0)));

        // 周二选中、周一不选：周二 02:00 不命中，周二 22:30 与周三 01:00 命中。
        let tuesday = entry_on([false, true, false, false, false, false, false], "22:00", "06:00");
        assert!(!tuesday.contains(at(2024, 1, 2, 2, 0, 0)));
        assert!(tuesday.contains(at(2024, 1, 2, 22, 30, 0)));
        assert!(tuesday.contains(at(2024, 1, 3, 1, 0, 0)));
        assert!(!tuesday.contains(at(2024, 1, 3, 6, 0, 0)));
    }

    #[test]
    fn window_across_midnight_to_exact_midnight_end() {
        // end == 00:00 时跨零点窗口只在 start 当天生效。
        let entry = entry_on(monday_only(), "22:00", "00:00");
        assert!(entry.contains(at(2024, 1, 1, 22, 0, 0)));
        assert!(entry.contains(at(2024, 1, 1, 23, 59, 59)));
        assert!(!entry.contains(at(2024, 1, 2, 0, 0, 0)));
    }

    #[test]
    fn days_filter() {
        // 周一、周三、周五 08:00-09:00。
        let entry = entry_on(
            [true, false, true, false, true, false, false],
            "08:00",
            "09:00",
        );
        assert!(entry.contains(at(2024, 1, 1, 8, 30, 0))); // 周一
        assert!(!entry.contains(at(2024, 1, 2, 8, 30, 0))); // 周二
        assert!(entry.contains(at(2024, 1, 3, 8, 30, 0))); // 周三
        assert!(!entry.contains(at(2024, 1, 4, 8, 30, 0))); // 周四
        assert!(entry.contains(at(2024, 1, 5, 8, 30, 0))); // 周五
        assert!(!entry.contains(at(2024, 1, 6, 8, 30, 0))); // 周六
        assert!(!entry.contains(at(2024, 1, 7, 8, 30, 0))); // 周日

        let schedule = BandwidthSchedule {
            enabled: true,
            entries: vec![entry],
        };
        let monday_time = at(2024, 1, 1, 8, 30, 0);
        let tuesday_time = at(2024, 1, 2, 8, 30, 0);
        assert!(schedule.active_entry_at(monday_time).is_some());
        assert!(schedule.active_entry_at(tuesday_time).is_none());
    }

    #[test]
    fn start_equals_end_is_full_day() {
        let entry = entry_on(monday_only(), "00:00", "00:00");
        assert!(entry.contains(at(2024, 1, 1, 0, 0, 0)));
        assert!(entry.contains(at(2024, 1, 1, 12, 34, 56)));
        assert!(entry.contains(at(2024, 1, 1, 23, 59, 59)));
        assert!(!entry.contains(at(2024, 1, 2, 0, 0, 0)));
        assert_eq!(entry.validate(), Ok(()));

        // 非零点 start == end 同样视为全天。
        let any = entry_on([true; 7], "08:30", "08:30");
        assert!(any.contains(at(2024, 1, 1, 3, 0, 0)));
        assert!(any.contains(at(2024, 1, 1, 23, 59, 59)));
    }

    #[test]
    fn first_matching_entry_wins() {
        let first = ScheduleEntry {
            download_limit: Some(111),
            ..entry_on([true; 7], "08:00", "20:00")
        };
        let second = ScheduleEntry {
            download_limit: Some(222),
            ..entry_on([true; 7], "00:00", "23:59")
        };
        let schedule = BandwidthSchedule {
            enabled: true,
            entries: vec![first, second],
        };
        let resolved = schedule.resolve_at(at(2024, 1, 1, 12, 0, 0));
        assert_eq!(resolved.download_limit, Some(111));
    }

    #[test]
    fn schedule_disabled_restores_user_limits() {
        // 即使时间命中条目，禁用时也必须返回默认决策（恢复用户常规限速）。
        let schedule = BandwidthSchedule {
            enabled: false,
            entries: vec![entry_on([true; 7], "00:00", "00:00")],
        };
        let now = at(2024, 1, 1, 12, 0, 0);
        assert!(schedule.active_entry_at(now).is_none());
        let resolved = schedule.resolve_at(now);
        assert_eq!(resolved, ResolvedLimits::default());
        assert!(!resolved.is_matched());
        assert_eq!(resolved.download_limit, None);
        assert_eq!(resolved.upload_limit, None);
        assert!(!resolved.use_alt_limits);
    }

    #[test]
    fn alt_limits_toggle_switches_immediately() {
        let mut schedule = BandwidthSchedule {
            enabled: true,
            entries: vec![entry_on([true; 7], "00:00", "00:00")],
        };
        let now = at(2024, 1, 1, 12, 0, 0);
        assert!(schedule.resolve_at(now).use_alt_limits);

        // 修改条目后下一次求值立即反映（无缓存/无需重新构建）。
        schedule.entries[0].use_alt_limits = false;
        let resolved = schedule.resolve_at(now);
        assert!(resolved.is_matched());
        assert!(!resolved.use_alt_limits);

        // 切换 enabled 也立即生效。
        schedule.entries[0].use_alt_limits = true;
        schedule.enabled = false;
        assert_eq!(schedule.resolve_at(now), ResolvedLimits::default());
        schedule.enabled = true;
        assert!(schedule.resolve_at(now).use_alt_limits);
    }

    #[test]
    fn invalid_entries_rejected_by_validation() {
        let mut entry = entry_on([true; 7], "08:00", "09:00");
        assert_eq!(entry.validate(), Ok(()));
        assert_eq!(validate_entry(&entry), Ok(()));

        entry.start = "25:00".to_string();
        assert_eq!(
            entry.validate(),
            Err(ScheduleError::InvalidTime {
                field: "start",
                value: "25:00".to_string(),
            })
        );
        // 非法时间求值时视为不命中。
        assert!(!entry.contains(at(2024, 1, 1, 12, 0, 0)));

        let mut bad_end = entry_on([true; 7], "08:00", "9:00");
        assert_eq!(
            bad_end.validate(),
            Err(ScheduleError::InvalidTime {
                field: "end",
                value: "9:00".to_string(),
            })
        );
        bad_end.end = "09:00".to_string();

        let no_days = entry_on([false; 7], "08:00", "09:00");
        assert_eq!(no_days.validate(), Err(ScheduleError::NoDaysSelected));
        assert!(!no_days.contains(at(2024, 1, 1, 8, 30, 0)));

        // 超出条目上限被拒。
        let too_many = BandwidthSchedule {
            enabled: true,
            entries: vec![entry_on([true; 7], "08:00", "09:00"); MAX_SCHEDULE_ENTRIES + 1],
        };
        assert_eq!(
            too_many.validate(),
            Err(ScheduleError::TooManyEntries {
                max: MAX_SCHEDULE_ENTRIES
            })
        );
        let at_limit = BandwidthSchedule {
            enabled: false,
            entries: vec![entry_on([true; 7], "08:00", "09:00"); MAX_SCHEDULE_ENTRIES],
        };
        assert_eq!(at_limit.validate(), Ok(()));

        // 非法条目在调度求值时跳过，不 panic。
        let schedule = BandwidthSchedule {
            enabled: true,
            entries: vec![
                entry_on([true; 7], "bad", "09:00"),
                entry_on([true; 7], "08:00", "10:00"),
            ],
        };
        assert!(schedule.validate().is_err());
        assert!(schedule.active_entry_at(at(2024, 1, 1, 9, 0, 0)).is_some());
    }

    #[test]
    fn serde_toml_and_json_roundtrip() {
        let schedule = BandwidthSchedule {
            enabled: true,
            entries: vec![
                ScheduleEntry {
                    days: [true, true, true, true, true, false, false],
                    start: "01:00".to_string(),
                    end: "07:00".to_string(),
                    download_limit: Some(1_000_000),
                    upload_limit: Some(250_000),
                    use_alt_limits: true,
                },
                ScheduleEntry {
                    days: monday_only(),
                    start: "23:00".to_string(),
                    end: "06:30".to_string(),
                    download_limit: None,
                    upload_limit: Some(10),
                    use_alt_limits: false,
                },
            ],
        };
        assert_eq!(schedule.validate(), Ok(()));

        let json = serde_json::to_string(&schedule).unwrap();
        let from_json: BandwidthSchedule = serde_json::from_str(&json).unwrap();
        assert_eq!(from_json, schedule);

        let toml_text = toml::to_string(&schedule).unwrap();
        let from_toml: BandwidthSchedule = toml::from_str(&toml_text).unwrap();
        assert_eq!(from_toml, schedule);
    }

    #[test]
    fn serde_defaults_fill_missing_fields() {
        let json = r#"{
            "enabled": true,
            "entries": [
                { "start": "01:00", "end": "06:00" }
            ]
        }"#;
        let parsed: BandwidthSchedule = serde_json::from_str(json).unwrap();
        assert!(parsed.enabled);
        assert_eq!(parsed.entries.len(), 1);
        let entry = &parsed.entries[0];
        assert_eq!(entry.days, [true; 7]);
        assert_eq!(entry.download_limit, None);
        assert_eq!(entry.upload_limit, None);
        assert!(!entry.use_alt_limits);
        assert_eq!(parsed.validate(), Ok(()));

        let toml_text = r#"
enabled = true

[[entries]]
start = "22:00"
end = "06:00"
"#;
        let parsed_toml: BandwidthSchedule = toml::from_str(toml_text).unwrap();
        assert_eq!(parsed_toml.entries.len(), 1);
        assert_eq!(parsed_toml.entries[0].days, [true; 7]);
        assert_eq!(parsed_toml.entries[0].start, "22:00");
        assert_eq!(parsed_toml.entries[0].end, "06:00");

        // 空表/缺省配置也能反序列化（兼容旧 config.toml）。
        let empty: BandwidthSchedule = serde_json::from_str("{}").unwrap();
        assert_eq!(empty, BandwidthSchedule::default());
        assert!(!empty.enabled);
        assert!(empty.entries.is_empty());
        let empty_toml: BandwidthSchedule = toml::from_str("").unwrap();
        assert_eq!(empty_toml, BandwidthSchedule::default());
    }
}
