//! M6 Task 2（自动管理规则）集成测试。
//!
//! 所有会话均指向临时数据目录；任务以 `start_paused = true` 添加且磁力链接使用
//! 合法 40 位 hex info hash，不访问网络。

mod common;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use rust_torrent::metainfo::MagnetLink;
use rust_torrent::session::store::Persistence;
use rust_torrent::session::{
    AddTorrentOptions, AutoRule, RuleContext, Session, SessionError, TorrentState,
};

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

fn hex_hash(seed: u8) -> String {
    format!("{:02x}", seed).repeat(20)
}

fn magnet_uri(seed: u8, name: &str, tracker: Option<&str>) -> String {
    let mut uri = format!("magnet:?xt=urn:btih:{}&dn={}", hex_hash(seed), name);
    if let Some(tracker) = tracker {
        uri.push_str("&tr=");
        uri.push_str(tracker);
    }
    uri
}

fn parse_magnet(uri: &str) -> MagnetLink {
    MagnetLink::parse(uri).expect("valid magnet link")
}

fn paused_options(save_path: &Path) -> AddTorrentOptions {
    AddTorrentOptions {
        save_path: save_path.to_path_buf(),
        start_paused: true,
        ..Default::default()
    }
}

fn enabled_rule(id: u64, name: &str) -> AutoRule {
    AutoRule {
        id,
        name: name.to_owned(),
        enabled: true,
        ..Default::default()
    }
}

fn abs_path(suffix: &str) -> PathBuf {
    // 每次调用都使用唯一目录，避免与并行测试/历史残留同名目录互相干扰前缀匹配。
    let dir = std::env::temp_dir().join(format!(
        "rust_torrent_m6_rules_{suffix}_{}_{}",
        std::process::id(),
        NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).expect("create temp rule path");
    dir
}

#[test]
fn rule_matches_by_tracker_path_and_name() {
    let base = abs_path("match");
    let nested = base.join("nested");
    std::fs::create_dir_all(&nested).expect("create nested dir");
    let other = abs_path("match_other");

    // tracker：不区分大小写子串。
    let mut tracker_rule = enabled_rule(1, "tracker");
    tracker_rule.match_tracker = Some("Example.COM".to_owned());
    assert!(tracker_rule.matches(&RuleContext::new(
        Some("http://tracker.example.com:6969/announce"),
        &base,
        "anything",
    )));
    assert!(!tracker_rule.matches(&RuleContext::new(
        Some("http://other.invalid/announce"),
        &base,
        "anything",
    )));
    assert!(!tracker_rule.matches(&RuleContext::new(
        None,
        &base,
        "anything",
    )));

    // 保存路径：前缀匹配。
    let mut path_rule = enabled_rule(2, "path");
    path_rule.match_save_path = Some(base.to_string_lossy().into_owned());
    assert!(path_rule.matches(&RuleContext::new(
        None,
        &nested,
        "name"
    )));
    assert!(!path_rule.matches(&RuleContext::new(
        None,
        &other,
        "name"
    )));

    // 名称：不区分大小写子串 + 通配符条件。
    let mut name_rule = enabled_rule(3, "name");
    name_rule.match_name = Some("UBUNTU".to_owned());
    assert!(name_rule.matches(&RuleContext::new(
        None,
        &base,
        "Ubuntu 24.04 LTS"
    )));
    assert!(!name_rule.matches(&RuleContext::new(
        None,
        &base,
        "Fedora 41"
    )));

    let mut wildcard_rule = enabled_rule(4, "wildcard");
    wildcard_rule.match_name_regex = Some("ubuntu-??.04*.iso".to_owned());
    assert!(wildcard_rule.matches(&RuleContext::new(
        None,
        &base,
        "UBUNTU-24.04-desktop.iso"
    )));
    assert!(!wildcard_rule.matches(&RuleContext::new(
        None,
        &base,
        "ubuntu-24.04-desktop.mkv"
    )));

    // 多条件 AND 组合。
    let mut combined = enabled_rule(5, "combined");
    combined.match_tracker = Some("tracker.example".to_owned());
    combined.match_name = Some("ubuntu".to_owned());
    combined.match_save_path = Some(base.to_string_lossy().into_owned());
    assert!(combined.matches(&RuleContext::new(
        Some("https://tracker.example/announce"),
        &nested,
        "Ubuntu ISO"
    )));
    assert!(!combined.matches(&RuleContext::new(
        Some("https://tracker.example/announce"),
        &nested,
        "Fedora ISO"
    )));
    assert!(!combined.matches(&RuleContext::new(
        Some("https://other.invalid/announce"),
        &nested,
        "Ubuntu ISO"
    )));

    // 禁用规则永不匹配。
    combined.enabled = false;
    assert!(!combined.matches(&RuleContext::new(
        Some("https://tracker.example/announce"),
        &nested,
        "Ubuntu ISO"
    )));
}

#[tokio::test]
async fn first_matching_rule_wins() {
    let data_dir = common::TempDir::new();
    let save_dir = common::TempDir::new();
    let session = Session::open(&data_dir.path).expect("open session");

    let mut low_id = enabled_rule(10, "low");
    low_id.match_name = Some("movie".to_owned());
    low_id.category = Some("FromLowId".to_owned());
    low_id.add_tags = vec!["low".to_owned()];

    let mut high_id = enabled_rule(20, "high");
    high_id.match_name = Some("movie".to_owned());
    high_id.category = Some("FromHighId".to_owned());
    high_id.add_tags = vec!["high".to_owned()];

    // 故意以非升序传入：set_auto_rules 必须按 id 升序保存。
    session
        .set_auto_rules(vec![high_id.clone(), low_id.clone()])
        .expect("set rules");
    let stored = session.auto_rules();
    assert_eq!(stored.iter().map(|rule| rule.id).collect::<Vec<_>>(), vec![10, 20]);

    // 第一条匹配（id 最小）生效，其他匹配规则不叠加。
    let id = session
        .add_magnet_with_options(
            parse_magnet(&magnet_uri(0x61, "movie-night", None)),
            paused_options(&save_dir.path),
        )
        .expect("add magnet");
    let status = session.status(id).expect("status");
    assert_eq!(status.category.as_deref(), Some("FromLowId"));
    assert_eq!(status.tags, vec!["low"]);

    // 禁用低 id 规则后，下一条匹配规则生效。
    low_id.enabled = false;
    session
        .set_auto_rules(vec![low_id, high_id])
        .expect("set rules with disabled low");
    let second = session
        .add_magnet_with_options(
            parse_magnet(&magnet_uri(0x62, "movie-second", None)),
            paused_options(&save_dir.path),
        )
        .expect("add second magnet");
    let status = session.status(second).expect("second status");
    assert_eq!(status.category.as_deref(), Some("FromHighId"));
    assert_eq!(status.tags, vec!["high"]);

    // 不匹配任何规则的名称不受影响。
    let unmatched = session
        .add_magnet_with_options(
            parse_magnet(&magnet_uri(0x63, "music-track", None)),
            paused_options(&save_dir.path),
        )
        .expect("add unmatched magnet");
    let status = session.status(unmatched).expect("unmatched status");
    assert_eq!(status.category, None);
    assert!(status.tags.is_empty());
}

#[tokio::test]
async fn rule_applies_on_add_and_persists() {
    let data_dir = common::TempDir::new();
    let save_dir = common::TempDir::new();
    let rule_dir = abs_path("add_rule_target");
    let rule_tracker = "tracker.example.com";
    let tracker_url = "http://tracker.example.com:6969/announce";
    let expected_magnet = parse_magnet(&magnet_uri(0x71, "tracked", Some(tracker_url)));

    {
        let session = Session::open(&data_dir.path).expect("open session");
        let mut rule = enabled_rule(5, "tracker rule");
        rule.match_tracker = Some(rule_tracker.to_owned());
        rule.category = Some("TrackerCat".to_owned());
        rule.save_path = Some(rule_dir.clone());
        rule.start_paused = Some(true);
        rule.add_tags = vec!["auto".to_owned(), "tracked".to_owned()];
        session.set_auto_rules(vec![rule.clone()]).expect("set rules");

        // 规则改写选项：保存路径、暂停、类别与标签。
        let id = session
            .add_magnet_with_options(
                expected_magnet.clone(),
                AddTorrentOptions {
                    save_path: save_dir.path.clone(),
                    start_paused: false,
                    tags: vec!["manual".to_owned()],
                    ..Default::default()
                },
            )
            .expect("add magnet");
        let status = session.status(id).expect("status");
        assert_eq!(status.state, TorrentState::Paused);
        assert_eq!(status.save_path, rule_dir);
        assert_eq!(status.category.as_deref(), Some("TrackerCat"));
        assert_eq!(status.tags, vec!["auto", "manual", "tracked"]);

        let details = session.torrent_details(id).expect("details");
        assert_eq!(details.save_path, rule_dir);
        assert_eq!(details.category.as_deref(), Some("TrackerCat"));
        assert_eq!(details.tags, vec!["auto", "manual", "tracked"]);

        let snapshot = session.snapshot();
        assert_eq!(snapshot.auto_rules, vec![rule.clone()]);
        let status = snapshot
            .torrents
            .iter()
            .find(|status| status.id == id)
            .expect("snapshot status");
        assert_eq!(status.category.as_deref(), Some("TrackerCat"));
        assert_eq!(status.save_path, rule_dir);

        // 规则与任务元数据都已落盘：磁力任务记录于 .magnet.json。
        let persistence = Persistence::new(&data_dir.path).expect("persistence");
        let raw_rules = std::fs::read_to_string(persistence.rules_path()).expect("rules.json");
        assert!(raw_rules.contains("TrackerCat"));
        let magnet_path = persistence.magnet_path(&expected_magnet.info_hash);
        let raw_magnet = std::fs::read_to_string(&magnet_path).expect("magnet record");
        assert!(raw_magnet.contains("TrackerCat"));
        assert!(raw_magnet.contains("auto"));
        assert!(raw_magnet.contains(&rule_dir.to_string_lossy().replace('\\', "\\\\")));
    }

    // 重启后规则与任务状态保持。
    let session = Session::open(&data_dir.path).expect("reopen session");
    assert!(
        session.load_errors().is_empty(),
        "unexpected load errors: {:?}",
        session.load_errors()
    );
    let rules = session.auto_rules();
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].id, 5);
    assert_eq!(rules[0].category.as_deref(), Some("TrackerCat"));
    assert_eq!(rules[0].add_tags, vec!["auto", "tracked"]);
    assert_eq!(rules[0].save_path, Some(rule_dir.clone()));
    assert_eq!(session.snapshot().auto_rules, rules);

    let snapshot = session.snapshot();
    assert_eq!(snapshot.torrents.len(), 1);
    let status = &snapshot.torrents[0];
    assert_eq!(status.state, TorrentState::Paused);
    assert_eq!(status.save_path, rule_dir);
    assert_eq!(status.category.as_deref(), Some("TrackerCat"));
    assert_eq!(status.tags, vec!["auto", "manual", "tracked"]);
}

#[tokio::test]
async fn apply_to_existing_updates_matching_tasks() {
    let data_dir = common::TempDir::new();
    let save_dir = common::TempDir::new();
    let rule_dir = abs_path("existing_target");
    let session = Session::open(&data_dir.path).expect("open session");

    let matching = session
        .add_magnet_with_options(
            parse_magnet(&magnet_uri(0x81, "ubuntu-iso", None)),
            AddTorrentOptions {
                save_path: save_dir.path.clone(),
                start_paused: true,
                tags: vec!["base".to_owned()],
                ..Default::default()
            },
        )
        .expect("add matching magnet");
    let non_matching = session
        .add_magnet_with_options(
            parse_magnet(&magnet_uri(0x82, "fedora-iso", None)),
            paused_options(&save_dir.path),
        )
        .expect("add non-matching magnet");

    let mut matching_rule = enabled_rule(3, "ubuntu rule");
    matching_rule.match_name = Some("ubuntu".to_owned());
    matching_rule.category = Some("Linux".to_owned());
    matching_rule.save_path = Some(rule_dir.clone());
    matching_rule.start_paused = Some(false);
    matching_rule.add_tags = vec!["auto".to_owned(), "base".to_owned()];
    matching_rule.apply_to_existing = true;

    // 未设置 apply_to_existing 的规则不参与重应用（即使 id 更小且匹配）。
    let mut add_only_rule = enabled_rule(1, "add only");
    add_only_rule.match_name = Some("ubuntu".to_owned());
    add_only_rule.category = Some("ShouldNotApply".to_owned());
    add_only_rule.apply_to_existing = false;

    // 禁用规则也不参与重应用。
    let mut disabled_rule = enabled_rule(2, "disabled");
    disabled_rule.enabled = false;
    disabled_rule.match_name = Some("ubuntu".to_owned());
    disabled_rule.category = Some("Disabled".to_owned());
    disabled_rule.apply_to_existing = true;

    session
        .set_auto_rules(vec![matching_rule, add_only_rule, disabled_rule])
        .expect("set rules");

    // 现有任务尚未被规则改写。
    assert_eq!(session.status(matching).unwrap().category, None);

    let changed = session.apply_auto_rules_to_existing();
    assert_eq!(changed, 1, "only the matching task should change");

    let status = session.status(matching).expect("matching status");
    assert_eq!(status.category.as_deref(), Some("Linux"));
    assert_eq!(status.save_path, rule_dir);
    assert_eq!(status.tags, vec!["auto", "base"]);
    // start_paused 不应用于现有任务：仍保持暂停（原状态）。
    assert_eq!(status.state, TorrentState::Paused);

    let details = session.torrent_details(matching).expect("details");
    assert_eq!(details.category.as_deref(), Some("Linux"));
    assert_eq!(details.save_path, rule_dir);
    assert_eq!(details.tags, vec!["auto", "base"]);

    let other = session.status(non_matching).expect("other status");
    assert_eq!(other.category, None);
    assert!(other.tags.is_empty());
    assert_eq!(other.save_path, save_dir.path);

    // 再次应用无变化，返回 0。
    assert_eq!(session.apply_auto_rules_to_existing(), 0);

    // 新状态已持久化：重启后保留。
    drop(session);
    let session = Session::open(&data_dir.path).expect("reopen session");
    assert!(session.load_errors().is_empty(), "{:?}", session.load_errors());
    let status = session.status(matching).expect("restored matching");
    assert_eq!(status.category.as_deref(), Some("Linux"));
    assert_eq!(status.save_path, rule_dir);
    assert_eq!(status.tags, vec!["auto", "base"]);

    // 磁力任务记录本身也带有更新后的保存路径/类别/标签。
    let persistence = Persistence::new(&data_dir.path).expect("persistence");
    let info_hash = parse_magnet(&magnet_uri(0x81, "ubuntu-iso", None)).info_hash;
    let saved = persistence
        .load_resume(&info_hash)
        .expect("load resume");
    assert!(saved.is_none(), "magnet-only task has no resume file");
    let magnet_path = persistence.magnet_path(&info_hash);
    let raw = std::fs::read_to_string(magnet_path).expect("magnet record");
    assert!(raw.contains("Linux"));
    assert!(raw.contains("auto"));
}

#[tokio::test]
async fn invalid_rule_is_rejected() {
    let data_dir = common::TempDir::new();
    let save_dir = common::TempDir::new();
    let session = Session::open(&data_dir.path).expect("open session");

    // 空名称。
    let mut empty_name = enabled_rule(1, "");
    assert!(matches!(
        session.set_auto_rules(vec![empty_name.clone()]),
        Err(SessionError::InvalidOptions(_))
    ));
    empty_name.name = "   ".to_owned();
    assert!(matches!(
        session.set_auto_rules(vec![empty_name.clone()]),
        Err(SessionError::InvalidOptions(_))
    ));

    // 相对保存路径。
    let mut relative_path = enabled_rule(2, "relative");
    relative_path.save_path = Some(PathBuf::from("relative/downloads"));
    assert!(matches!(
        session.set_auto_rules(vec![relative_path]),
        Err(SessionError::InvalidOptions(_))
    ));

    // 非法类别与标签。
    let mut bad_category = enabled_rule(3, "bad category");
    bad_category.category = Some("bad\ncategory".to_owned());
    assert!(matches!(
        session.set_auto_rules(vec![bad_category]),
        Err(SessionError::InvalidOptions(_))
    ));
    let mut bad_tags = enabled_rule(4, "bad tags");
    bad_tags.add_tags = vec!["bad\ttag".to_owned()];
    assert!(matches!(
        session.set_auto_rules(vec![bad_tags]),
        Err(SessionError::InvalidOptions(_))
    ));

    // 非法条件（控制字符）。
    let mut bad_condition = enabled_rule(5, "bad condition");
    bad_condition.match_name = Some("bad\u{0}name".to_owned());
    assert!(matches!(
        session.set_auto_rules(vec![bad_condition]),
        Err(SessionError::InvalidOptions(_))
    ));

    // 重复 id 被拒绝。
    let first = enabled_rule(7, "first");
    let second = enabled_rule(7, "second");
    assert!(matches!(
        session.set_auto_rules(vec![first, second]),
        Err(SessionError::InvalidOptions(_))
    ));

    // 失败的调用不改变既有规则，也不写 rules.json。
    assert!(session.auto_rules().is_empty());
    let persistence = Persistence::new(&data_dir.path).expect("persistence");
    assert!(!persistence.rules_path().exists());

    // 合法规则可保存，且持久化文件损坏时 open 容错为空并记录 load_error。
    session
        .set_auto_rules(vec![enabled_rule(9, "valid")])
        .expect("valid rule");
    assert_eq!(session.auto_rules().len(), 1);
    std::fs::write(persistence.rules_path(), "{not valid json").expect("corrupt rules");
    drop(session);

    let reopened = Session::open(&data_dir.path).expect("open tolerates corrupt rules");
    assert!(reopened.auto_rules().is_empty());
    assert!(
        reopened
            .load_errors()
            .iter()
            .any(|error| error.contains("rules")),
        "expected corrupt-rules load_error, got {:?}",
        reopened.load_errors()
    );
    // 损坏规则不阻止会话继续添加任务（未匹配任何规则）。
    let id = reopened
        .add_magnet_with_options(
            parse_magnet(&magnet_uri(0x91, "after-corrupt", None)),
            paused_options(&save_dir.path),
        )
        .expect("add magnet after corrupt rules");
    assert_eq!(reopened.status(id).unwrap().category, None);
}
