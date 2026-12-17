//! M6 Task 1（类别与标签）集成测试。
//!
//! 所有会话均指向临时数据目录；任务以 `start_paused = true` 添加，不产生任何
//! 网络访问；磁力链接使用合法的 40 位 hex info hash。

mod common;

use std::collections::BTreeSet;

use rust_torrent::metainfo::MagnetLink;
use rust_torrent::session::store::{Persistence, RESUME_VERSION};
use rust_torrent::session::{
    AddTorrentOptions, Session, SessionError, SessionSnapshot, TorrentId, TorrentStatus,
    TorrentState,
};

fn hex_hash(seed: u8) -> String {
    format!("{:02x}", seed).repeat(20)
}

fn paused_magnet(seed: u8, name: &str) -> MagnetLink {
    let uri = format!("magnet:?xt=urn:btih:{}&dn={}", hex_hash(seed), name);
    MagnetLink::parse(&uri).expect("valid magnet link")
}

fn find_status<'a>(snapshot: &'a SessionSnapshot, name: &str) -> &'a TorrentStatus {
    snapshot
        .torrents
        .iter()
        .find(|status| status.name == name)
        .unwrap_or_else(|| panic!("torrent {name:?} missing from snapshot"))
}

#[tokio::test]
async fn category_and_tags_persist_across_restart() {
    let data_dir = common::TempDir::new();
    let save_dir = common::TempDir::new();
    let torrent_info_hash;

    let (torrent_id, magnet_id) = {
        let session = Session::open(&data_dir.path).expect("open session");

        let meta = common::single_file_torrent(
            "movie.bin",
            b"m6 categories payload",
            16_384,
            "http://127.0.0.1:1/announce",
        );
        torrent_info_hash = meta.info_hash;
        let torrent_id = session
            .add_torrent_with_options(
                meta,
                AddTorrentOptions {
                    save_path: save_dir.path.clone(),
                    start_paused: true,
                    category: Some("  Movies  ".to_owned()),
                    tags: vec!["beta".to_owned(), "alpha".to_owned()],
                    ..Default::default()
                },
            )
            .expect("add torrent");

        // 磁力任务：添加后再设置类别与标签，验证 .magnet.json 同步持久化。
        let magnet_id = session
            .add_magnet_with_options(
                paused_magnet(0xAB, "magnet-task"),
                AddTorrentOptions {
                    save_path: save_dir.path.clone(),
                    start_paused: true,
                    ..Default::default()
                },
            )
            .expect("add magnet");
        session
            .set_category(magnet_id, Some("TV".to_owned()))
            .expect("set magnet category");
        session
            .add_tags(magnet_id, &["zeta".to_owned(), "alpha".to_owned()])
            .expect("add magnet tags");

        // 全局类别列表（校验、去重、排序）。
        session
            .set_categories(vec![
                " TV ".to_owned(),
                "Movies".to_owned(),
                "TV".to_owned(),
                "Movies".to_owned(),
            ])
            .expect("set categories");
        assert_eq!(session.categories(), vec!["Movies", "TV"]);

        // 状态、详情与快照立即可见。
        let torrent_status = session.status(torrent_id).expect("torrent status");
        assert_eq!(torrent_status.category.as_deref(), Some("Movies"));
        assert_eq!(torrent_status.tags, vec!["alpha", "beta"]);
        assert_eq!(torrent_status.state, TorrentState::Paused);

        let details = session.torrent_details(torrent_id).expect("torrent details");
        assert_eq!(details.category.as_deref(), Some("Movies"));
        assert_eq!(details.tags, vec!["alpha", "beta"]);

        let magnet_status = session.status(magnet_id).expect("magnet status");
        assert_eq!(magnet_status.category.as_deref(), Some("TV"));
        assert_eq!(magnet_status.tags, vec!["alpha", "zeta"]);
        let magnet_details = session.torrent_details(magnet_id).expect("magnet details");
        assert_eq!(magnet_details.category.as_deref(), Some("TV"));
        assert_eq!(magnet_details.tags, vec!["alpha", "zeta"]);

        let snapshot = session.snapshot();
        assert_eq!(snapshot.categories, vec!["Movies", "TV"]);
        assert_eq!(snapshot.tags, vec!["alpha", "beta", "zeta"]);
        assert_eq!(
            find_status(&snapshot, "movie.bin").category.as_deref(),
            Some("Movies")
        );
        assert_eq!(
            find_status(&snapshot, "magnet-task").category.as_deref(),
            Some("TV")
        );

        // resume 文件本身已写入类别/标签（v3）。
        let persistence = Persistence::new(&data_dir.path).expect("persistence");
        let resume = persistence
            .load_resume(&torrent_info_hash)
            .expect("load resume")
            .expect("resume exists");
        assert_eq!(resume.version, RESUME_VERSION);
        assert_eq!(resume.category.as_deref(), Some("Movies"));
        assert_eq!(resume.tags, vec!["alpha", "beta"]);

        (torrent_id, magnet_id)
    };

    // 重启后从 categories.json / resume / .magnet.json 恢复。
    let session = Session::open(&data_dir.path).expect("reopen session");
    assert!(
        session.load_errors().is_empty(),
        "unexpected load errors: {:?}",
        session.load_errors()
    );
    assert_eq!(session.categories(), vec!["Movies", "TV"]);

    let snapshot = session.snapshot();
    assert_eq!(snapshot.torrents.len(), 2);
    assert_eq!(snapshot.categories, vec!["Movies", "TV"]);
    assert_eq!(snapshot.tags, vec!["alpha", "beta", "zeta"]);

    let restored_torrent = find_status(&snapshot, "movie.bin");
    assert_eq!(restored_torrent.id, torrent_id);
    assert_eq!(restored_torrent.state, TorrentState::Paused);
    assert_eq!(restored_torrent.category.as_deref(), Some("Movies"));
    assert_eq!(restored_torrent.tags, vec!["alpha", "beta"]);

    let restored_magnet = find_status(&snapshot, "magnet-task");
    assert_eq!(restored_magnet.id, magnet_id);
    assert_eq!(restored_magnet.state, TorrentState::Paused);
    assert_eq!(restored_magnet.category.as_deref(), Some("TV"));
    assert_eq!(restored_magnet.tags, vec!["alpha", "zeta"]);

    let details = session
        .torrent_details(torrent_id)
        .expect("restored torrent details");
    assert_eq!(details.category.as_deref(), Some("Movies"));
    assert_eq!(details.tags, vec!["alpha", "beta"]);
    let magnet_details = session
        .torrent_details(magnet_id)
        .expect("restored magnet details");
    assert_eq!(magnet_details.category.as_deref(), Some("TV"));
    assert_eq!(magnet_details.tags, vec!["alpha", "zeta"]);

    // 清除类别并移除标签，验证持久化也跟随更新。
    session
        .set_category(torrent_id, Some("   ".to_owned()))
        .expect("clear category with whitespace");
    session
        .remove_tags(magnet_id, &["zeta".to_owned()])
        .expect("remove tag");
    assert_eq!(session.status(torrent_id).unwrap().category, None);
    assert_eq!(session.tags(), vec!["alpha", "beta"]);
    drop(session);

    let session = Session::open(&data_dir.path).expect("reopen after mutation");
    let snapshot = session.snapshot();
    assert_eq!(find_status(&snapshot, "movie.bin").category, None);
    assert_eq!(
        find_status(&snapshot, "magnet-task").tags,
        vec!["alpha".to_owned()]
    );
}

#[tokio::test]
async fn invalid_category_or_tag_is_rejected() {
    let data_dir = common::TempDir::new();
    let save_dir = common::TempDir::new();
    let session = Session::open(&data_dir.path).expect("open session");
    let id = session
        .add_magnet_with_options(
            paused_magnet(0x11, "invalid-check"),
            AddTorrentOptions {
                save_path: save_dir.path.clone(),
                start_paused: true,
                ..Default::default()
            },
        )
        .expect("add magnet");

    let too_long_category = "c".repeat(65);
    for bad in ["bad\ncategory", too_long_category.as_str()] {
        let result = session.set_category(id, Some(bad.to_owned()));
        assert!(
            matches!(result, Err(SessionError::InvalidOptions(_))),
            "category {bad:?} should be rejected, got {result:?}"
        );
    }
    // 空/纯空白类别表示清除（None），不是错误。
    session
        .set_category(id, Some("Movies".to_owned()))
        .expect("set category");
    session
        .set_category(id, Some(String::new()))
        .expect("empty category clears");
    assert_eq!(session.status(id).unwrap().category, None);
    session
        .set_category(id, Some("TV".to_owned()))
        .expect("set category again");
    session
        .set_category(id, Some("   ".to_owned()))
        .expect("whitespace category clears");
    assert_eq!(session.status(id).unwrap().category, None);

    let too_long_tag = "t".repeat(65);
    for bad in ["", "   ", "bad\ttag", too_long_tag.as_str()] {
        let result = session.add_tags(id, &[bad.to_owned()]);
        assert!(
            matches!(result, Err(SessionError::InvalidOptions(_))),
            "tag {bad:?} should be rejected, got {result:?}"
        );
    }

    // 超过 32 个去重标签被拒绝。
    let too_many: Vec<String> = (0..=32).map(|index| format!("tag-{index:02}")).collect();
    assert!(matches!(
        session.add_tags(id, &too_many),
        Err(SessionError::InvalidOptions(_))
    ));

    // 添加任务时显式选项同样校验。
    let bad_add = session.add_magnet_with_options(
        paused_magnet(0x22, "bad-options"),
        AddTorrentOptions {
            save_path: save_dir.path.clone(),
            start_paused: true,
            category: Some("bad\ncategory".to_owned()),
            ..Default::default()
        },
    );
    assert!(matches!(bad_add, Err(SessionError::InvalidOptions(_))));
    let bad_tags_add = session.add_magnet_with_options(
        paused_magnet(0x23, "bad-tags"),
        AddTorrentOptions {
            save_path: save_dir.path.clone(),
            start_paused: true,
            tags: vec!["ok".to_owned(), "bad\ntag".to_owned()],
            ..Default::default()
        },
    );
    assert!(matches!(bad_tags_add, Err(SessionError::InvalidOptions(_))));

    // 全局类别列表校验（空名、过多、控制字符）。
    let mut too_many_categories: Vec<String> =
        (0..=64).map(|index| format!("cat-{index:02}")).collect();
    assert!(matches!(
        session.set_categories(too_many_categories.clone()),
        Err(SessionError::InvalidOptions(_))
    ));
    too_many_categories.truncate(1);
    assert!(matches!(
        session.set_categories(vec!["".to_owned()]),
        Err(SessionError::InvalidOptions(_))
    ));
    assert!(matches!(
        session.set_categories(vec!["bad\u{7f}cat".to_owned()]),
        Err(SessionError::InvalidOptions(_))
    ));

    // 未知任务 id → UnknownTorrent。
    let missing = TorrentId(9999);
    assert!(matches!(
        session.set_category(missing, Some("Movies".to_owned())),
        Err(SessionError::UnknownTorrent(found)) if found == missing
    ));
    assert!(matches!(
        session.add_tags(missing, &["a".to_owned()]),
        Err(SessionError::UnknownTorrent(found)) if found == missing
    ));
    assert!(matches!(
        session.remove_tags(missing, &["a".to_owned()]),
        Err(SessionError::UnknownTorrent(found)) if found == missing
    ));

    // 失败的调用不改变既有状态。
    assert_eq!(session.status(id).unwrap().category, None);
    assert!(session.status(id).unwrap().tags.is_empty());
    assert_eq!(session.snapshot().torrents.len(), 1);
    assert!(session.categories().is_empty());
}

#[tokio::test]
async fn tags_are_deduped_and_sorted() {
    let data_dir = common::TempDir::new();
    let save_dir = common::TempDir::new();
    let session = Session::open(&data_dir.path).expect("open session");
    let id = session
        .add_magnet_with_options(
            paused_magnet(0x33, "tags-order"),
            AddTorrentOptions {
                save_path: save_dir.path.clone(),
                start_paused: true,
                tags: vec![
                    "zeta".to_owned(),
                    "alpha".to_owned(),
                    "beta".to_owned(),
                    "alpha".to_owned(),
                    "zeta".to_owned(),
                ],
                ..Default::default()
            },
        )
        .expect("add magnet");

    let status = session.status(id).expect("status");
    assert_eq!(status.tags, vec!["alpha", "beta", "zeta"]);
    assert_eq!(
        session.torrent_details(id).expect("details").tags,
        vec!["alpha", "beta", "zeta"]
    );

    // 追加已有/新标签后仍保持升序去重。
    session
        .add_tags(
            id,
            &[
                "gamma".to_owned(),
                "beta".to_owned(),
                "delta".to_owned(),
            ],
        )
        .expect("add tags");
    assert_eq!(
        session.status(id).unwrap().tags,
        vec!["alpha", "beta", "delta", "gamma", "zeta"]
    );

    // 移除不存在的标签是空操作；移除多个后剩余仍有序。
    session
        .remove_tags(id, &["missing".to_owned(), "beta".to_owned(), "gamma".to_owned()])
        .expect("remove tags");
    assert_eq!(
        session.status(id).unwrap().tags,
        vec!["alpha", "delta", "zeta"]
    );

    // 全局标签并集为所有任务标签的排序去重集合。
    let other_id = session
        .add_magnet_with_options(
            paused_magnet(0x34, "tags-other"),
            AddTorrentOptions {
                save_path: save_dir.path.clone(),
                start_paused: true,
                tags: vec!["zeta".to_owned(), "omega".to_owned(), "alpha".to_owned()],
                ..Default::default()
            },
        )
        .expect("add second magnet");
    let union = session.tags();
    let expected: BTreeSet<String> = ["alpha", "delta", "zeta", "omega"]
        .into_iter()
        .map(str::to_owned)
        .collect();
    assert_eq!(union, expected.into_iter().collect::<Vec<_>>());
    assert_eq!(session.snapshot().tags, union);

    // 详情与状态同步（删除第二个任务后并集收缩）。
    session.remove_torrent(other_id, false).expect("remove second");
    assert_eq!(session.tags(), vec!["alpha", "delta", "zeta"]);
}

#[tokio::test]
async fn batch_set_category_applies_to_all_selected() {
    let data_dir = common::TempDir::new();
    let save_dir = common::TempDir::new();
    let session = Session::open(&data_dir.path).expect("open session");

    let mut selected = Vec::new();
    for index in 0..3u8 {
        let id = session
            .add_magnet_with_options(
                paused_magnet(0x40 + index, &format!("batch-{index}")),
                AddTorrentOptions {
                    save_path: save_dir.path.clone(),
                    start_paused: true,
                    ..Default::default()
                },
            )
            .expect("add magnet");
        selected.push(id);
    }
    let untouched = session
        .add_magnet_with_options(
            paused_magnet(0x4F, "batch-untouched"),
            AddTorrentOptions {
                save_path: save_dir.path.clone(),
                start_paused: true,
                category: Some("Other".to_owned()),
                ..Default::default()
            },
        )
        .expect("add untouched magnet");

    // 批量设置 = 对选中 id 逐个 set_category。
    for id in &selected {
        session
            .set_category(*id, Some("  Batch  ".to_owned()))
            .expect("batch set category");
    }

    for id in &selected {
        let status = session.status(*id).expect("status");
        assert_eq!(status.category.as_deref(), Some("Batch"));
        assert_eq!(
            session.torrent_details(*id).expect("details").category.as_deref(),
            Some("Batch")
        );
    }
    assert_eq!(
        session.status(untouched).unwrap().category.as_deref(),
        Some("Other")
    );

    let snapshot = session.snapshot();
    let batch_count = snapshot
        .torrents
        .iter()
        .filter(|status| status.category.as_deref() == Some("Batch"))
        .count();
    assert_eq!(batch_count, 3);
    assert_eq!(snapshot.torrents.len(), 4);

    // 批量清除类别（None）。
    for id in &selected {
        session.set_category(*id, None).expect("clear category");
    }
    assert!(selected
        .iter()
        .all(|id| session.status(*id).unwrap().category.is_none()));
    assert_eq!(
        session.status(untouched).unwrap().category.as_deref(),
        Some("Other")
    );
}

#[tokio::test]
async fn selection_prunes_when_category_filter_hides_task() {
    let data_dir = common::TempDir::new();
    let save_dir = common::TempDir::new();
    let session = Session::open(&data_dir.path).expect("open session");

    let movies_id = session
        .add_magnet_with_options(
            paused_magnet(0x51, "filter-movie"),
            AddTorrentOptions {
                save_path: save_dir.path.clone(),
                start_paused: true,
                category: Some("Movies".to_owned()),
                tags: vec!["hd".to_owned()],
                ..Default::default()
            },
        )
        .expect("add movie magnet");
    let tv_id = session
        .add_magnet_with_options(
            paused_magnet(0x52, "filter-tv"),
            AddTorrentOptions {
                save_path: save_dir.path.clone(),
                start_paused: true,
                category: Some("TV".to_owned()),
                tags: vec!["hd".to_owned()],
                ..Default::default()
            },
        )
        .expect("add tv magnet");

    // 会话层过滤语义：状态暴露 category/tags，可直接按类别/标签筛选。
    let snapshot = session.snapshot();
    let mut selected: Vec<TorrentId> = snapshot.torrents.iter().map(|s| s.id).collect();
    selected.sort();
    assert_eq!(selected, vec![movies_id, tv_id]);

    let visible_ids = |snapshot: &SessionSnapshot, category: &str| -> Vec<TorrentId> {
        snapshot
            .torrents
            .iter()
            .filter(|status| status.category.as_deref() == Some(category))
            .map(|status| status.id)
            .collect()
    };

    // 选择类别过滤器 "Movies"：TV 任务被隐藏，选择集裁剪为仅 Movies。
    let visible = visible_ids(&snapshot, "Movies");
    assert_eq!(visible, vec![movies_id]);
    selected.retain(|id| visible.contains(id));
    assert_eq!(selected, vec![movies_id]);

    // 标签过滤同样可见：两个任务都带 "hd" 标签。
    let hd_visible: Vec<TorrentId> = snapshot
        .torrents
        .iter()
        .filter(|status| status.tags.iter().any(|tag| tag == "hd"))
        .map(|status| status.id)
        .collect();
    assert_eq!(hd_visible.len(), 2);

    // 修改 TV 任务类别为 Movies 后重新过滤：两个任务都可见。
    session
        .set_category(tv_id, Some("Movies".to_owned()))
        .expect("move tv to Movies");
    let snapshot = session.snapshot();
    let visible = visible_ids(&snapshot, "Movies");
    assert_eq!(visible.len(), 2);
    assert!(visible.contains(&movies_id));
    assert!(visible.contains(&tv_id));

    // 清除类别后不再命中 "Movies" 过滤器。
    session.set_category(movies_id, None).expect("clear movie cat");
    let snapshot = session.snapshot();
    let visible = visible_ids(&snapshot, "Movies");
    assert_eq!(visible, vec![tv_id]);
}
