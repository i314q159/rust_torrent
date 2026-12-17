mod common;

use std::time::Duration;

use rust_torrent::metainfo::MagnetLink;
use rust_torrent::session::store::{Persistence, pack_bitfield};
use rust_torrent::session::{
    AddTorrentOptions, Session, TorrentId, TorrentState,
};

fn test_content(len: u32) -> Vec<u8> {
    (0..len).map(|index| (index % 239) as u8).collect()
}

async fn wait_until_completed_pieces(
    session: &Session,
    id: TorrentId,
    minimum: u32,
    timeout: Duration,
) {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let status = session.status(id).unwrap();
        if status.completed_pieces >= minimum {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {minimum} completed pieces: {status:?}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn paused_state_survives_restart() {
    let content = test_content(70_000);
    let placeholder = common::single_file_torrent(
        "data.bin",
        &content,
        32_768,
        "http://127.0.0.1:1/announce",
    );
    let (seeder_addr, requests, seeder_task) =
        common::spawn_seeder_with_log(placeholder, content.clone()).await;
    let (tracker_addr, tracker_requests, tracker_task) =
        common::spawn_http_tracker(vec![seeder_addr]).await;
    let tracker_url = format!("http://{tracker_addr}/announce");
    let meta = common::single_file_torrent("data.bin", &content, 32_768, &tracker_url);
    let info_hash = meta.info_hash;
    let data_dir = common::TempDir::new();
    let save_dir = common::TempDir::new();

    {
        let session = Session::open(&data_dir.path).unwrap();
        session.set_download_limit(Some(32_768)).unwrap();
        let id = session.add_torrent(meta, save_dir.path.clone()).unwrap();
        wait_until_completed_pieces(&session, id, 1, Duration::from_secs(10)).await;
        session.pause_torrent(id).unwrap();
        assert_eq!(
            session.status(id).unwrap().state,
            TorrentState::Paused
        );

        let persistence = Persistence::new(&data_dir.path).unwrap();
        let resume = persistence.load_resume(&info_hash).unwrap().unwrap();
        assert!(resume.paused, "pause_torrent must persist paused=true");
        assert!(
            resume.owned_bitfield.chars().any(|ch| ch != '0'),
            "at least one owned piece should be recorded"
        );
    }

    let requests_before_reopen = requests.lock().unwrap().len();
    let announces_before_reopen = tracker_requests.lock().unwrap().len();

    let session = Session::open(&data_dir.path).unwrap();
    assert!(
        session.load_errors().is_empty(),
        "unexpected load errors: {:?}",
        session.load_errors()
    );
    let snapshot = session.snapshot();
    assert_eq!(snapshot.torrents.len(), 1);
    let id = snapshot.torrents[0].id;
    assert_eq!(snapshot.torrents[0].state, TorrentState::Paused);

    // 暂停状态下重启不得自动启动任务或产生网络流量。
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(session.status(id).unwrap().state, TorrentState::Paused);
    assert_eq!(
        requests.lock().unwrap().len(),
        requests_before_reopen,
        "restored paused task must not request pieces"
    );
    assert_eq!(
        tracker_requests.lock().unwrap().len(),
        announces_before_reopen,
        "restored paused task must not announce"
    );

    // 显式恢复后继续完成下载并落盘一致内容。
    session.resume_torrent(id).unwrap();
    session
        .wait_for_completion(id, Duration::from_secs(20))
        .await
        .unwrap();
    assert_eq!(
        std::fs::read(save_dir.path.join("data.bin")).unwrap(),
        content
    );
    assert!(requests.lock().unwrap().len() > requests_before_reopen);
    let persistence = Persistence::new(&data_dir.path).unwrap();
    let resume = persistence.load_resume(&info_hash).unwrap().unwrap();
    assert!(!resume.paused, "resume must persist paused=false");

    seeder_task.abort();
    tracker_task.abort();
}

#[tokio::test]
async fn magnet_task_survives_restart_before_metadata() {
    let content = test_content(70_000);
    let placeholder = common::single_file_torrent(
        "data.bin",
        &content,
        32_768,
        "http://127.0.0.1:1/announce",
    );
    let (peer_addr, peer_task) =
        common::spawn_metadata_peer(placeholder, content.clone()).await;
    let (tracker_addr, tracker_requests, tracker_task) =
        common::spawn_http_tracker(vec![peer_addr]).await;
    let tracker_url = format!("http://{tracker_addr}/announce");
    let meta = common::single_file_torrent("data.bin", &content, 32_768, &tracker_url);
    let info_hash = meta.info_hash;
    let encoded_tracker =
        percent_encoding::utf8_percent_encode(&tracker_url, percent_encoding::NON_ALPHANUMERIC)
            .to_string();
    let magnet_uri = format!(
        "magnet:?xt=urn:btih:{}&dn=data.bin&tr={}",
        info_hash.to_hex(),
        encoded_tracker
    );
    let magnet = MagnetLink::parse(&magnet_uri).unwrap();
    let data_dir = common::TempDir::new();
    let save_dir = common::TempDir::new();
    let persistence = Persistence::new(&data_dir.path).unwrap();
    let magnet_path = persistence.magnet_path(&info_hash);

    {
        let session = Session::open(&data_dir.path).unwrap();
        let id = session
            .add_magnet_with_options(
                magnet.clone(),
                AddTorrentOptions {
                    save_path: save_dir.path.clone(),
                    file_priorities: Vec::new(),
                    start_paused: true,
                    super_seeding: false,
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(session.status(id).unwrap().state, TorrentState::Paused);
        assert_eq!(
            session.torrent_details(id).unwrap().info_hash,
            Some(info_hash.to_hex())
        );
        assert!(
            magnet_path.exists(),
            "magnet record must be saved before metadata"
        );
    }

    let announces_before_reopen = tracker_requests.lock().unwrap().len();
    let session = Session::open(&data_dir.path).unwrap();
    assert!(
        session.load_errors().is_empty(),
        "unexpected load errors: {:?}",
        session.load_errors()
    );
    let snapshot = session.snapshot();
    assert_eq!(snapshot.torrents.len(), 1);
    let id = snapshot.torrents[0].id;
    assert_eq!(snapshot.torrents[0].name, "data.bin");
    assert_eq!(
        snapshot.torrents[0].state,
        TorrentState::Paused,
        "restored magnet must preserve paused state"
    );
    assert_eq!(
        session.torrent_details(id).unwrap().info_hash,
        Some(info_hash.to_hex())
    );
    assert!(magnet_path.exists());
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(
        tracker_requests.lock().unwrap().len(),
        announces_before_reopen,
        "paused restored magnet must not announce before resume"
    );

    session.resume_torrent(id).unwrap();
    session
        .wait_for_completion(id, Duration::from_secs(25))
        .await
        .unwrap();
    let status = session.status(id).unwrap();
    assert_eq!(status.state, TorrentState::Completed);
    assert_eq!(status.name, "data.bin");
    assert_eq!(status.total_pieces, 3);
    assert_eq!(
        std::fs::read(save_dir.path.join("data.bin")).unwrap(),
        content
    );
    assert!(
        !magnet_path.exists(),
        ".magnet.json must be deleted once metadata is loaded"
    );
    assert!(persistence.load_magnets().is_empty());
    assert!(persistence.torrent_path(&info_hash).exists());
    let resume = persistence.load_resume(&info_hash).unwrap().unwrap();
    assert!(!resume.paused);
    assert!(tracker_requests.lock().unwrap().len() > announces_before_reopen);

    peer_task.abort();
    tracker_task.abort();
}

#[tokio::test]
async fn resume_v1_without_paused_field_loads() {
    let content = test_content(70_000);
    let placeholder = common::single_file_torrent(
        "data.bin",
        &content,
        32_768,
        "http://127.0.0.1:1/announce",
    );
    let (seeder_addr, requests, seeder_task) =
        common::spawn_seeder_with_log(placeholder, content.clone()).await;
    let (tracker_addr, _tracker_requests, tracker_task) =
        common::spawn_http_tracker(vec![seeder_addr]).await;
    let tracker_url = format!("http://{tracker_addr}/announce");
    let meta = common::single_file_torrent("data.bin", &content, 32_768, &tracker_url);
    let info_hash = meta.info_hash;
    let data_dir = common::TempDir::new();
    let save_dir = common::TempDir::new();
    let persistence = Persistence::new(&data_dir.path).unwrap();
    persistence.save_torrent(&meta).unwrap();

    // 手写 v1 resume：缺少 paused 字段，必须按缺省 false 加载并自动开始。
    let legacy = serde_json::json!({
        "version": 1,
        "info_hash": info_hash.to_hex(),
        "save_path": save_dir.path,
        "owned_bitfield": pack_bitfield(&[false, false, false]),
        "files": [],
        "file_priorities": [],
    });
    let text = serde_json::to_string_pretty(&legacy).unwrap();
    assert!(!text.contains("paused"));
    std::fs::write(persistence.resume_path(&info_hash), text).unwrap();

    let session = Session::open(&data_dir.path).unwrap();
    assert!(
        session.load_errors().is_empty(),
        "v1 resume must load without errors: {:?}",
        session.load_errors()
    );
    let snapshot = session.snapshot();
    assert_eq!(snapshot.torrents.len(), 1);
    let id = snapshot.torrents[0].id;
    assert_ne!(
        snapshot.torrents[0].state,
        TorrentState::Paused,
        "v1 resume without paused must load as non-paused"
    );

    session
        .wait_for_completion(id, Duration::from_secs(20))
        .await
        .unwrap();
    assert_eq!(
        std::fs::read(save_dir.path.join("data.bin")).unwrap(),
        content
    );
    assert!(!requests.lock().unwrap().is_empty());

    seeder_task.abort();
    tracker_task.abort();
}

#[tokio::test]
async fn removing_paused_magnet_deletes_record_and_restart_does_not_restore() {
    let content = test_content(1024);
    let placeholder = common::single_file_torrent(
        "data.bin",
        &content,
        16_384,
        "http://127.0.0.1:1/announce",
    );
    let info_hash = placeholder.info_hash;
    let magnet = MagnetLink {
        info_hash,
        display_name: Some("data.bin".to_owned()),
        trackers: Vec::new(),
        web_seeds: Vec::new(),
    };
    let data_dir = common::TempDir::new();
    let save_dir = common::TempDir::new();
    let persistence = Persistence::new(&data_dir.path).unwrap();
    let magnet_path = persistence.magnet_path(&info_hash);

    let session = Session::open(&data_dir.path).unwrap();
    let id = session
        .add_magnet_with_options(
            magnet,
            AddTorrentOptions {
                save_path: save_dir.path.clone(),
                file_priorities: Vec::new(),
                start_paused: true,
                super_seeding: false,
                ..Default::default()
            },
        )
        .unwrap();
    assert!(magnet_path.exists());
    session.remove_torrent(id, false).unwrap();
    assert!(!magnet_path.exists());
    assert!(persistence.load_magnets().is_empty());
    drop(session);

    let reopened = Session::open(&data_dir.path).unwrap();
    assert!(reopened.load_errors().is_empty());
    assert!(reopened.snapshot().torrents.is_empty());
}
