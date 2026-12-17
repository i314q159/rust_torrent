mod common;

use std::time::Duration;

use rust_torrent::picker::FilePriority::{High, Low, Normal, Skip};
use rust_torrent::session::store::Persistence;
use rust_torrent::session::{AddTorrentOptions, Session, SessionConfig, TorrentState};

fn make_bytes(len: usize, modulo: u32, salt: u8) -> Vec<u8> {
    (0..len)
        .map(|index| ((index as u32 % modulo) as u8).wrapping_add(salt))
        .collect()
}

fn concat_files(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut content = Vec::new();
    for (_, data) in files {
        content.extend_from_slice(data);
    }
    content
}

#[tokio::test]
async fn skipped_file_is_not_downloaded_and_absent() {
    let files_data = [
        ("part_a.bin", make_bytes(32_768, 251, 1)),
        ("part_b.bin", make_bytes(32_768, 241, 2)),
        ("part_c.bin", make_bytes(32_768, 239, 3)),
    ];
    let files: Vec<(&str, &[u8])> = files_data
        .iter()
        .map(|(name, data)| (*name, data.as_slice()))
        .collect();
    let content = concat_files(&files);
    let placeholder = common::multi_file_torrent(
        "bundle",
        &files,
        16_384,
        "http://127.0.0.1:1/announce",
    );
    let (seeder_addr, requests, seeder_task) =
        common::spawn_seeder_with_log(placeholder, content).await;
    let (tracker_addr, _tracker_requests, tracker_task) =
        common::spawn_http_tracker(vec![seeder_addr]).await;
    let tracker_url = format!("http://{tracker_addr}/announce");
    let meta = common::multi_file_torrent("bundle", &files, 16_384, &tracker_url);

    let dir = common::TempDir::new();
    let session = Session::new(SessionConfig::default());
    let id = session
        .add_torrent_with_options(
            meta,
            AddTorrentOptions {
                save_path: dir.path.clone(),
                file_priorities: vec![Normal, Skip, Normal],
                start_paused: false,
                ..Default::default()
            },
        )
        .unwrap();
    session
        .wait_for_completion(id, Duration::from_secs(15))
        .await
        .unwrap();

    let status = session.status(id).unwrap();
    assert_eq!(status.state, TorrentState::Completed);
    assert_eq!(status.completed_pieces, 4);
    assert!(status.error.is_none(), "{:?}", status.error);

    let root = dir.path.join("bundle");
    assert!(
        !root.join("part_b.bin").exists(),
        "skipped file must not be created"
    );
    assert_eq!(
        std::fs::read(root.join("part_a.bin")).unwrap(),
        files_data[0].1
    );
    assert_eq!(
        std::fs::read(root.join("part_c.bin")).unwrap(),
        files_data[2].1
    );

    let log = requests.lock().unwrap();
    assert!(
        !log.iter().any(|(index, _, _)| *index == 2 || *index == 3),
        "pieces owned exclusively by the skipped file must not be requested: {log:?}"
    );
    drop(log);

    drop(session);
    seeder_task.abort();
    tracker_task.abort();
}

#[tokio::test]
async fn high_priority_file_is_requested_before_low_priority() {
    let files_data = [
        ("low.bin", make_bytes(65_536, 251, 1)),
        ("high.bin", make_bytes(65_536, 241, 2)),
    ];
    let files: Vec<(&str, &[u8])> = files_data
        .iter()
        .map(|(name, data)| (*name, data.as_slice()))
        .collect();
    let content = concat_files(&files);
    let placeholder = common::multi_file_torrent(
        "bundle",
        &files,
        16_384,
        "http://127.0.0.1:1/announce",
    );
    let (seeder_addr, requests, seeder_task) =
        common::spawn_seeder_with_log(placeholder, content).await;
    let (tracker_addr, _tracker_requests, tracker_task) =
        common::spawn_http_tracker(vec![seeder_addr]).await;
    let tracker_url = format!("http://{tracker_addr}/announce");
    let meta = common::multi_file_torrent("bundle", &files, 16_384, &tracker_url);

    let dir = common::TempDir::new();
    let session = Session::new(SessionConfig::default());
    let id = session
        .add_torrent_with_options(
            meta,
            AddTorrentOptions {
                save_path: dir.path.clone(),
                file_priorities: vec![Low, High],
                start_paused: false,
                ..Default::default()
            },
        )
        .unwrap();
    session
        .wait_for_completion(id, Duration::from_secs(15))
        .await
        .unwrap();
    let status = session.status(id).unwrap();
    assert_eq!(status.state, TorrentState::Completed);
    assert_eq!(status.completed_pieces, 8);

    // 分片 0..=3 属于 low.bin，分片 4..=7 属于 high.bin。
    let log = requests.lock().unwrap();
    let mut order: Vec<u32> = Vec::new();
    for (index, _, _) in log.iter() {
        if !order.contains(index) {
            order.push(*index);
        }
    }
    assert_eq!(
        order.len(),
        8,
        "all 8 pieces should be requested at least once: {order:?}"
    );
    let first_low = order
        .iter()
        .position(|piece| *piece < 4)
        .expect("low priority pieces should eventually be requested");
    assert_eq!(
        first_low, 4,
        "all 4 high priority pieces must be requested before any low priority piece: {order:?}"
    );
    assert!(
        order[..first_low].iter().all(|piece| *piece >= 4),
        "unexpected low priority piece before high priority layer finished: {order:?}"
    );
    assert!(
        order[first_low..].iter().all(|piece| *piece < 4),
        "unexpected high priority piece after low priority layer started: {order:?}"
    );
    drop(log);

    drop(session);
    seeder_task.abort();
    tracker_task.abort();
}

#[tokio::test]
async fn set_file_priorities_persists_and_applies_on_restart() {
    let files_data = [
        ("part_a.bin", make_bytes(32_768, 251, 1)),
        ("part_b.bin", make_bytes(32_768, 241, 2)),
        ("part_c.bin", make_bytes(32_768, 239, 3)),
    ];
    let files: Vec<(&str, &[u8])> = files_data
        .iter()
        .map(|(name, data)| (*name, data.as_slice()))
        .collect();
    let content = concat_files(&files);
    let placeholder = common::multi_file_torrent(
        "bundle",
        &files,
        16_384,
        "http://127.0.0.1:1/announce",
    );
    let (seeder_addr, seeder_task) = common::spawn_seeder(placeholder, content).await;
    let (tracker_addr, _tracker_requests, tracker_task) =
        common::spawn_http_tracker(vec![seeder_addr]).await;
    let tracker_url = format!("http://{tracker_addr}/announce");
    let meta = common::multi_file_torrent("bundle", &files, 16_384, &tracker_url);
    let info_hash = meta.info_hash;

    let data_dir = common::TempDir::new();
    let save_dir = common::TempDir::new();
    let session = Session::open(&data_dir.path).unwrap();
    assert!(
        session.load_errors().is_empty(),
        "{:?}",
        session.load_errors()
    );
    let id = session
        .add_torrent_with_options(
            meta,
            AddTorrentOptions {
                save_path: save_dir.path.clone(),
                file_priorities: Vec::new(),
                start_paused: false,
                ..Default::default()
            },
        )
        .unwrap();
    session
        .wait_for_completion(id, Duration::from_secs(15))
        .await
        .unwrap();

    session
        .set_file_priorities(id, &[Normal, Skip, Normal])
        .unwrap();
    session
        .wait_for_completion(id, Duration::from_secs(15))
        .await
        .unwrap();
    let status = session.status(id).unwrap();
    assert_eq!(status.state, TorrentState::Completed);
    assert_eq!(status.completed_pieces, 6);

    let resume_path = data_dir
        .path
        .join("torrents")
        .join(format!("{}.resume.json", info_hash.to_hex()));
    let resume_text = std::fs::read_to_string(&resume_path).unwrap();
    let resume_json: serde_json::Value = serde_json::from_str(&resume_text).unwrap();
    assert_eq!(
        resume_json["file_priorities"],
        serde_json::json!([2, 0, 2]),
        "{resume_text}"
    );
    let persistence = Persistence::new(&data_dir.path).unwrap();
    let loaded = persistence.load_resume(&info_hash).unwrap().unwrap();
    assert_eq!(loaded.file_priorities, vec![2, 0, 2]);

    drop(session);
    let reopened = Session::open(&data_dir.path).unwrap();
    assert!(
        reopened.load_errors().is_empty(),
        "{:?}",
        reopened.load_errors()
    );
    let snapshot = reopened.snapshot();
    assert_eq!(snapshot.torrents.len(), 1);
    let restored_id = snapshot.torrents[0].id;
    reopened
        .wait_for_completion(restored_id, Duration::from_secs(15))
        .await
        .unwrap();

    let config = reopened.config();
    assert_eq!(config, SessionConfig::default());
    assert_eq!(config.max_connections, 50);
    assert!(config.pex_enabled);
    assert!(config.dht_enabled);
    assert!(config.minimize_to_tray);
    assert!(!config.close_to_tray);
    assert!(!config.start_minimized);
    assert!(config.download_dir.as_os_str().is_empty());

    drop(reopened);
    seeder_task.abort();
    tracker_task.abort();
}

/// BF-PS-05：已拥有但被 Skip 的分片，其字节不得计入启动校验后的 `downloaded`，
/// 使 announce 的 `left` 与选择性下载口径一致。场景：下全量 → 跳过中间文件（片 2、3）
/// → 持久化并重启 → 断言 downloaded 只含 4 个非 Skip 片（65536），而非全部 6 片（98304）。
#[tokio::test]
async fn skipped_owned_pieces_excluded_from_downloaded_stat() {
    let files_data = [
        ("part_a.bin", make_bytes(32_768, 251, 1)),
        ("part_b.bin", make_bytes(32_768, 241, 2)),
        ("part_c.bin", make_bytes(32_768, 239, 3)),
    ];
    let files: Vec<(&str, &[u8])> = files_data
        .iter()
        .map(|(name, data)| (*name, data.as_slice()))
        .collect();
    let content = concat_files(&files);
    let placeholder = common::multi_file_torrent(
        "bundle",
        &files,
        16_384,
        "http://127.0.0.1:1/announce",
    );
    let (seeder_addr, seeder_task) = common::spawn_seeder(placeholder, content.clone()).await;
    let (tracker_addr, _tracker_requests, tracker_task) =
        common::spawn_http_tracker(vec![seeder_addr]).await;
    let tracker_url = format!("http://{tracker_addr}/announce");
    let meta = common::multi_file_torrent("bundle", &files, 16_384, &tracker_url);

    let data_dir = common::TempDir::new();
    let save_dir = common::TempDir::new();

    // Session A：全量下载（所有文件 Normal），downloaded 应为全部 6 片 = 98304。
    let session = Session::open(&data_dir.path).unwrap();
    let id = session
        .add_torrent_with_options(
            meta.clone(),
            AddTorrentOptions {
                save_path: save_dir.path.clone(),
                file_priorities: vec![Normal, Normal, Normal],
                start_paused: false,
                super_seeding: false,
                ..Default::default()
            },
        )
        .unwrap();
    session
        .wait_for_completion(id, Duration::from_secs(15))
        .await
        .unwrap();
    let full_status = session.status(id).unwrap();
    assert_eq!(full_status.completed_pieces, 6);
    assert_eq!(
        full_status.downloaded,
        6 * 16_384,
        "baseline full download should count all six pieces"
    );

    // 跳过中间文件（片 2、3）：owned 位图保留，优先级持久化为 [2,0,2] 并重启。
    session
        .set_file_priorities(id, &[Normal, Skip, Normal])
        .unwrap();
    session
        .wait_for_completion(id, Duration::from_secs(15))
        .await
        .unwrap();
    drop(session);

    // Session B：重启后启动校验仍认可磁盘上的全部 6 片，但 downloaded 只累加非 Skip 片。
    let reopened = Session::open(&data_dir.path).unwrap();
    assert!(
        reopened.load_errors().is_empty(),
        "{:?}",
        reopened.load_errors()
    );
    let restored_id = reopened.snapshot().torrents[0].id;
    reopened
        .wait_for_completion(restored_id, Duration::from_secs(15))
        .await
        .unwrap();
    let status = reopened.status(restored_id).unwrap();
    assert_eq!(
        status.completed_pieces, 6,
        "all six pieces remain verified owned on disk"
    );
    assert_eq!(
        status.downloaded,
        4 * 16_384,
        "Skip-owned pieces 2,3 must be excluded from downloaded: {:?}",
        status
    );

    drop(reopened);
    seeder_task.abort();
    tracker_task.abort();
}

