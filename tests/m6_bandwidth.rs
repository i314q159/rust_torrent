//! M6 Task 5（带宽调度与替代限速）会话层集成测试。
//!
//! 所有时间均通过 `Session::set_schedule_time_for_tests` 注入，测试不依赖真实时钟。
//! 会话指向临时数据目录，无 torrent 任务，不访问网络。

mod common;

use chrono::{NaiveDate, NaiveDateTime};

use rust_torrent::session::{BandwidthSchedule, ScheduleEntry, Session, SessionConfig};

/// 构造本地时间（测试辅助）。
fn at(year: i32, month: u32, day: u32, hour: u32, minute: u32) -> NaiveDateTime {
    NaiveDate::from_ymd_opt(year, month, day)
        .unwrap()
        .and_hms_opt(hour, minute, 0)
        .unwrap()
}

/// 2024-01-01 是周一。
fn monday(hour: u32, minute: u32) -> NaiveDateTime {
    at(2024, 1, 1, hour, minute)
}

/// 2024-01-02 是周二。
fn tuesday(hour: u32, minute: u32) -> NaiveDateTime {
    at(2024, 1, 2, hour, minute)
}

fn entry(days: [bool; 7], start: &str, end: &str, down: Option<u64>, up: Option<u64>) -> ScheduleEntry {
    ScheduleEntry {
        days,
        start: start.to_owned(),
        end: end.to_owned(),
        download_limit: down,
        upload_limit: up,
        use_alt_limits: false,
    }
}

fn session_with_limits(down: Option<u64>, up: Option<u64>) -> (common::TempDir, Session) {
    let data_dir = common::TempDir::new();
    let session = Session::open(&data_dir.path).expect("open session");
    session
        .set_download_limit(down)
        .expect("set user download limit");
    session.set_upload_limit(up).expect("set user upload limit");
    (data_dir, session)
}

#[tokio::test]
async fn schedule_applies_limits_inside_window() {
    let (_data_dir, session) = session_with_limits(Some(10_000), Some(5_000));
    let schedule = BandwidthSchedule {
        enabled: true,
        entries: vec![entry(
            [true; 7],
            "09:00",
            "17:00",
            Some(1_000),
            Some(500),
        )],
    };
    session.set_schedule_time_for_tests(Some(monday(12, 0)));
    session.set_schedule(schedule).expect("set schedule");

    assert_eq!(session.download_limit(), Some(1_000));
    assert_eq!(session.upload_limit(), Some(500));
    let decision = session.schedule_decision();
    assert!(decision.is_matched());
    assert_eq!(decision.download_limit, Some(1_000));

    // 用户常规限制不变，离开窗口后恢复。
    assert_eq!(session.config().download_limit, Some(10_000));
    session.set_schedule_time_for_tests(Some(monday(18, 0)));
    assert_eq!(session.download_limit(), Some(10_000));
    assert_eq!(session.upload_limit(), Some(5_000));
    assert!(!session.schedule_decision().is_matched());
    drop(session);
}

#[tokio::test]
async fn window_across_midnight() {
    let (_data_dir, session) = session_with_limits(Some(20_000), Some(10_000));
    // 周一 22:00 - 次日 06:00（仅周一的 days 位生效）。
    let mut mon_only = [false; 7];
    mon_only[0] = true;
    let schedule = BandwidthSchedule {
        enabled: true,
        entries: vec![entry(mon_only, "22:00", "06:00", Some(2_000), Some(1_000))],
    };
    session.set_schedule_time_for_tests(Some(monday(23, 0)));
    session.set_schedule(schedule).expect("set schedule");

    // 周一 23:00 命中。
    assert_eq!(session.download_limit(), Some(2_000));
    // 周二 02:00 仍命中（由周一的 days 位控制）。
    session.set_schedule_time_for_tests(Some(tuesday(2, 0)));
    assert_eq!(session.download_limit(), Some(2_000));
    assert_eq!(session.upload_limit(), Some(1_000));
    // 周二 06:00 离开窗口，恢复常规限速。
    session.set_schedule_time_for_tests(Some(tuesday(6, 0)));
    assert_eq!(session.download_limit(), Some(20_000));
    // 周二 22:00 不命中（周二 days 位未选）。
    session.set_schedule_time_for_tests(Some(tuesday(22, 0)));
    assert_eq!(session.download_limit(), Some(20_000));
    drop(session);
}

#[tokio::test]
async fn days_filter() {
    let (_data_dir, session) = session_with_limits(Some(30_000), None);
    // 仅周三 08:00-09:00（2024-01-03 是周三）。
    let mut wed_only = [false; 7];
    wed_only[2] = true;
    let schedule = BandwidthSchedule {
        enabled: true,
        entries: vec![entry(wed_only, "08:00", "09:00", Some(3_000), None)],
    };
    session.set_schedule_time_for_tests(Some(monday(8, 30)));
    session.set_schedule(schedule).expect("set schedule");

    // 周一不命中，保持用户限速。
    assert_eq!(session.download_limit(), Some(30_000));
    assert!(!session.schedule_decision().is_matched());
    // 周三命中。
    session.set_schedule_time_for_tests(Some(at(2024, 1, 3, 8, 30)));
    assert_eq!(session.download_limit(), Some(3_000));
    assert!(session.schedule_decision().is_matched());
    // 周四不命中。
    session.set_schedule_time_for_tests(Some(at(2024, 1, 4, 8, 30)));
    assert_eq!(session.download_limit(), Some(30_000));
    drop(session);
}

#[tokio::test]
async fn alt_toggle_switches_immediately() {
    let data_dir = common::TempDir::new();
    {
        let session = Session::open(&data_dir.path).expect("open session");
        session
            .set_download_limit(Some(40_000))
            .expect("set user download limit");
        session
            .set_upload_limit(Some(20_000))
            .expect("set user upload limit");
        session
            .set_alt_limits_values(Some(4_000), Some(2_000))
            .expect("set alt values");
        session.set_schedule_time_for_tests(Some(monday(12, 0)));

        // 关闭时保持常规限速。
        assert_eq!(session.download_limit(), Some(40_000));
        assert!(!session.alt_limits_enabled());

        // 开启立即切换到替代限速。
        session.set_alt_limits(true).expect("enable alt limits");
        assert_eq!(session.download_limit(), Some(4_000));
        assert_eq!(session.upload_limit(), Some(2_000));
        assert!(session.alt_limits_enabled());
        assert!(session.snapshot().alt_limits_active);

        // toggle 立即切回常规限速。
        let enabled = session.toggle_alt_limits().expect("toggle alt limits");
        assert!(!enabled);
        assert_eq!(session.download_limit(), Some(40_000));
        assert!(!session.snapshot().alt_limits_active);

        // 重新开启并修改替代值立即反映到限速器。
        session.toggle_alt_limits().expect("toggle on");
        session
            .set_alt_limits_values(Some(8_000), Some(1_000))
            .expect("update alt values");
        assert_eq!(session.download_limit(), Some(8_000));
        assert_eq!(session.upload_limit(), Some(1_000));
    }

    // 持久化后重新打开仍保留替代限速开关与限速值。
    let reopened = Session::open(&data_dir.path).expect("reopen session");
    assert!(reopened.alt_limits_enabled());
    assert_eq!(reopened.alt_download_limit(), Some(8_000));
    assert_eq!(reopened.alt_upload_limit(), Some(1_000));
    assert_eq!(reopened.download_limit(), Some(8_000));
    assert_eq!(reopened.upload_limit(), Some(1_000));
    drop(reopened);
}

#[tokio::test]
async fn schedule_disabled_restores_user_limits() {
    let (_data_dir, session) = session_with_limits(Some(50_000), Some(25_000));
    session
        .set_alt_limits_values(Some(5_000), Some(2_500))
        .expect("set alt values");
    session.set_alt_limits(true).expect("enable alt");
    assert_eq!(session.download_limit(), Some(5_000));

    session.set_schedule_time_for_tests(Some(monday(12, 0)));
    let schedule = BandwidthSchedule {
        enabled: true,
        entries: vec![entry([true; 7], "00:00", "00:00", Some(500), Some(250))],
    };
    session.set_schedule(schedule.clone()).expect("set schedule");
    // 命中调度时替代开关被覆盖，调度值生效。
    assert_eq!(session.download_limit(), Some(500));
    assert_eq!(session.upload_limit(), Some(250));

    // 禁用调度后恢复用户替代限速。
    let mut disabled = schedule;
    disabled.enabled = false;
    session.set_schedule(disabled).expect("disable schedule");
    assert!(!session.schedule_decision().is_matched());
    assert_eq!(session.download_limit(), Some(5_000));
    assert_eq!(session.upload_limit(), Some(2_500));

    // 关闭替代限速后恢复常规限速。
    session.set_alt_limits(false).expect("disable alt");
    assert_eq!(session.download_limit(), Some(50_000));
    assert_eq!(session.upload_limit(), Some(25_000));

    // 非法配置被拒绝，当前配置与限速不受影响。
    let invalid = BandwidthSchedule {
        enabled: true,
        entries: vec![entry([true; 7], "25:00", "09:00", None, None)],
    };
    assert!(session.set_schedule(invalid).is_err());
    assert_eq!(session.download_limit(), Some(50_000));
    assert!(!session.schedule().enabled);
    drop(session);
}

// 确保 SessionConfig 的反序列化兼容（仅为断言默认字段存在）。
#[test]
fn session_config_defaults_include_bandwidth_fields() {
    let config = SessionConfig::default();
    assert_eq!(config.alt_download_limit, None);
    assert_eq!(config.alt_upload_limit, None);
    assert!(!config.alt_limits_enabled);
    assert!(!config.schedule.enabled);
    assert!(config.schedule.entries.is_empty());
}
