mod common;

use std::sync::Arc;
use std::time::Duration;

use rust_torrent::picker::FilePriority;
use rust_torrent::session::store::Persistence;
use rust_torrent::session::{
    AddTorrentOptions, FilePreview, MAX_TORRENT_BYTES, Session, SessionClient, SessionConfig,
    SessionError, SessionEvent, SessionSnapshot, TorrentId, TorrentInspection, TorrentState,
};
use tokio::sync::{broadcast, oneshot, watch};

fn make_bytes(len: usize, modulo: u32, salt: u8) -> Vec<u8> {
    (0..len)
        .map(|index| ((index as u32 % modulo) as u8).wrapping_add(salt))
        .collect()
}

async fn reply<T>(rx: oneshot::Receiver<Result<T, SessionError>>) -> Result<T, SessionError> {
    tokio::time::timeout(Duration::from_secs(10), rx)
        .await
        .expect("command reply timed out")
        .expect("command reply channel dropped")
}

async fn wait_for_state(
    snapshots: &mut watch::Receiver<Arc<SessionSnapshot>>,
    id: TorrentId,
    state: TorrentState,
    timeout: Duration,
) {
    let wait = async {
        loop {
            if let Some(status) = snapshots
                .borrow_and_update()
                .torrents
                .iter()
                .find(|status| status.id == id)
            {
                if status.state == state {
                    return;
                }
            }
            if snapshots.changed().await.is_err() {
                panic!("snapshot channel closed while waiting for {id:?} {state:?}");
            }
        }
    };
    tokio::time::timeout(timeout, wait)
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {id:?} to reach {state:?}"));
}

fn drain_events(events: &mut broadcast::Receiver<SessionEvent>) -> Vec<SessionEvent> {
    let mut collected = Vec::new();
    loop {
        match events.try_recv() {
            Ok(event) => collected.push(event),
            Err(broadcast::error::TryRecvError::Lagged(_)) => continue,
            Err(_) => break,
        }
    }
    collected
}

#[tokio::test]
async fn client_drives_add_pause_resume_remove_and_details() {
    let piece_length = 16_384u32;
    let data1 = make_bytes(70 * 1024, 251, 7);
    let data2 = make_bytes(40_000, 233, 3);
    let placeholder1 = common::single_file_torrent(
        "first.bin",
        &data1,
        piece_length,
        "http://127.0.0.1:1/announce",
    );
    let placeholder2 = common::single_file_torrent(
        "second.bin",
        &data2,
        piece_length,
        "http://127.0.0.1:1/announce",
    );
    let (seeder1_addr, seeder1_task) = common::spawn_seeder(placeholder1, data1.clone()).await;
    let (seeder2_addr, seeder2_task) = common::spawn_seeder(placeholder2, data2.clone()).await;
    let (tracker_addr, _tracker_requests, tracker_task) =
        common::spawn_http_tracker(vec![seeder1_addr, seeder2_addr]).await;
    let tracker_url = format!("http://{tracker_addr}/announce");
    let meta1 = common::single_file_torrent("first.bin", &data1, piece_length, &tracker_url);
    let meta2 = common::single_file_torrent("second.bin", &data2, piece_length, &tracker_url);

    let data_dir = common::TempDir::new();
    let save_dir = common::TempDir::new();
    let torrent_dir = common::TempDir::new();
    let first_path = torrent_dir.path.join("first.torrent");
    let second_path = torrent_dir.path.join("second.torrent");
    std::fs::write(&first_path, &meta1.raw_bytes).unwrap();
    std::fs::write(&second_path, &meta2.raw_bytes).unwrap();

    let session = Session::open(&data_dir.path).unwrap();
    let client = SessionClient::spawn(session);
    assert!(client.load_errors().is_empty());
    assert_eq!(client.initial_config().max_connections, 50);
    let mut snapshots = client.snapshot_receiver();
    let mut events = client.subscribe_events();

    let inspection: TorrentInspection = reply(client.inspect_torrent(first_path.clone()).unwrap())
        .await
        .unwrap();
    assert_eq!(inspection.name, "first.bin");
    assert_eq!(inspection.info_hash, meta1.info_hash.to_hex());
    assert_eq!(inspection.total_length, data1.len() as u64);
    assert_eq!(inspection.piece_length, piece_length);
    assert_eq!(
        inspection.files,
        vec![FilePreview {
            path: "first.bin".to_owned(),
            length: data1.len() as u64,
        }]
    );
    assert_eq!(inspection.trackers, vec![tracker_url.clone()]);

    let options = AddTorrentOptions {
        save_path: save_dir.path.clone(),
        file_priorities: vec![],
        start_paused: false,
        ..Default::default()
    };
    let id1 = reply(client.add_torrent_file(first_path, options.clone()).unwrap())
        .await
        .unwrap();
    wait_for_state(
        &mut snapshots,
        id1,
        TorrentState::Completed,
        Duration::from_secs(15),
    )
    .await;

    let completed_events = drain_events(&mut events);
    assert!(
        completed_events.iter().any(|event| matches!(
            event,
            SessionEvent::Completed { id, name } if *id == id1 && name == "first.bin"
        )),
        "missing Completed event for id1: {completed_events:?}"
    );

    let details = tokio::time::timeout(Duration::from_secs(10), client.details(id1).unwrap())
        .await
        .expect("details reply timed out")
        .expect("details reply channel dropped")
        .expect("details for id1 should exist");
    assert_eq!(details.id, id1);
    assert_eq!(details.name, "first.bin");
    assert_eq!(details.save_path, save_dir.path);
    assert_eq!(details.files.len(), 1);
    assert_eq!(details.files[0].path, "first.bin");
    assert_eq!(details.files[0].length, data1.len() as u64);
    assert_eq!(details.files[0].downloaded, data1.len() as u64);
    let expected_pieces = (data1.len() as u64).div_ceil(u64::from(piece_length)) as usize;
    assert_eq!(details.pieces_owned.len(), expected_pieces);
    assert!(details.pieces_owned.iter().all(|owned| *owned));
    let mut peers = details.peers;
    let peer_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while peers.is_empty() {
        assert!(
            tokio::time::Instant::now() < peer_deadline,
            "expected client.details peers to be populated"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
        peers = tokio::time::timeout(Duration::from_secs(10), client.details(id1).unwrap())
            .await
            .expect("details reply timed out")
            .expect("details reply channel dropped")
            .expect("details for id1 should exist")
            .peers;
    }
    assert!(
        peers.iter().any(|peer| peer.addr == seeder1_addr),
        "expected seeder {seeder1_addr} in details peers: {peers:?}"
    );

    // 错误长度不改变优先级，只验证命令转发与会话错误回传。
    let err = reply(client.set_file_priorities(id1, vec![]).unwrap())
        .await
        .unwrap_err();
    assert!(
        matches!(err, SessionError::InvalidOptions(_)),
        "unexpected error: {err:?}"
    );

    // 成功路径：把已完成任务改为 High，验证详情与落盘 resume 更新。
    reply(client.set_file_priorities(id1, vec![FilePriority::High]).unwrap())
        .await
        .unwrap();
    let promoted_details =
        tokio::time::timeout(Duration::from_secs(10), client.details(id1).unwrap())
            .await
            .expect("promoted details reply timed out")
            .expect("promoted details reply channel dropped")
            .expect("details for id1 should exist");
    assert_eq!(promoted_details.files.len(), 1);
    assert_eq!(promoted_details.files[0].priority, FilePriority::High);
    let resume = Persistence::new(&data_dir.path)
        .unwrap()
        .load_resume(&meta1.info_hash)
        .unwrap()
        .expect("resume for id1 should exist");
    assert_eq!(resume.file_priorities, vec![FilePriority::High.as_u8()]);

    let id2 = reply(client.add_torrent_file(second_path, options).unwrap())
        .await
        .unwrap();
    wait_for_state(
        &mut snapshots,
        id2,
        TorrentState::Completed,
        Duration::from_secs(15),
    )
    .await;
    let second_events = drain_events(&mut events);
    assert!(
        second_events.iter().any(|event| matches!(
            event,
            SessionEvent::Completed { id, name } if *id == id2 && name == "second.bin"
        )),
        "missing Completed event for id2: {second_events:?}"
    );

    reply(client.pause(id2).unwrap()).await.unwrap();
    wait_for_state(
        &mut snapshots,
        id2,
        TorrentState::Paused,
        Duration::from_secs(5),
    )
    .await;
    reply(client.resume(id2).unwrap()).await.unwrap();
    wait_for_state(
        &mut snapshots,
        id2,
        TorrentState::Completed,
        Duration::from_secs(15),
    )
    .await;

    reply(client.remove(id2, true).unwrap()).await.unwrap();
    let removed_from_snapshot = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if !snapshots
                .borrow_and_update()
                .torrents
                .iter()
                .any(|status| status.id == id2)
            {
                return true;
            }
            if snapshots.changed().await.is_err() {
                return false;
            }
        }
    })
    .await
    .unwrap_or(false);
    assert!(removed_from_snapshot, "timed out waiting for removal from snapshot");
    assert!(save_dir.path.join("first.bin").exists());
    assert!(!save_dir.path.join("second.bin").exists());
    let saw_removed = tokio::time::timeout(Duration::from_secs(5), async {
        let mut seen = drain_events(&mut events);
        loop {
            if seen.iter().any(|event| matches!(
                event,
                SessionEvent::Removed { id, name } if *id == id2 && name == "second.bin"
            )) {
                return true;
            }
            match events.recv().await {
                Ok(event) => seen.push(event),
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => return false,
            }
        }
    })
    .await
    .unwrap_or(false);
    assert!(saw_removed, "missing Removed event for id2");

    let updated = reply(
        client
            .update_config(SessionConfig {
                download_limit: Some(65536),
                max_connections: 999,
                ..client.initial_config()
            })
            .unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(updated.max_connections, 200);
    assert_eq!(updated.download_limit, Some(65536));

    drop(client);
    let session_released = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if snapshots.changed().await.is_err() {
                return true;
            }
        }
    })
    .await
    .unwrap_or(false);
    assert!(session_released, "client did not release session after drop");

    let reopened = Session::open(&data_dir.path).unwrap();
    let config = reopened.config();
    assert_eq!(config.max_connections, 200);
    assert_eq!(config.download_limit, Some(65536));
    drop(reopened);

    seeder1_task.abort();
    seeder2_task.abort();
    tracker_task.abort();
}

#[tokio::test]
async fn client_adds_torrent_from_http_url_and_rejects_invalid_responses() {
    let content = make_bytes(40_000, 233, 7);
    let placeholder = common::single_file_torrent(
        "data.bin",
        &content,
        16_384,
        "http://127.0.0.1:1/announce",
    );
    let (seeder_addr, seeder_task) = common::spawn_seeder(placeholder, content.clone()).await;
    let (tracker_addr, _tracker_requests, tracker_task) =
        common::spawn_http_tracker(vec![seeder_addr]).await;
    let tracker_url = format!("http://{tracker_addr}/announce");
    let meta = common::single_file_torrent("data.bin", &content, 16_384, &tracker_url);

    let (http_addr, http_task) = common::spawn_http_file(meta.raw_bytes.clone(), 200).await;
    let save_dir = common::TempDir::new();
    let client = SessionClient::spawn(Session::new(SessionConfig::default()));
    let mut snapshots = client.snapshot_receiver();
    let options = AddTorrentOptions {
        save_path: save_dir.path.clone(),
        file_priorities: vec![],
        start_paused: false,
        ..Default::default()
    };

    let id = reply(
        client
            .add_torrent_url(format!("http://{http_addr}/file.torrent"), options.clone())
            .unwrap(),
    )
    .await
    .unwrap();
    wait_for_state(
        &mut snapshots,
        id,
        TorrentState::Completed,
        Duration::from_secs(15),
    )
    .await;
    assert_eq!(
        std::fs::read(save_dir.path.join("data.bin")).unwrap(),
        content
    );
    http_task.abort();

    let (big_addr, big_task) =
        common::spawn_http_file(vec![0u8; MAX_TORRENT_BYTES + 1], 200).await;
    let err = reply(
        client
            .add_torrent_url(format!("http://{big_addr}/big.torrent"), options.clone())
            .unwrap(),
    )
    .await
    .unwrap_err();
    match &err {
        SessionError::InvalidTorrent(message) => {
            assert!(message.contains("exceeds"), "unexpected message: {message}")
        }
        other => panic!("expected InvalidTorrent for oversize body, got {other:?}"),
    }
    big_task.abort();

    let (not_found_addr, not_found_task) =
        common::spawn_http_file(b"missing".to_vec(), 404).await;
    let err = reply(
        client
            .add_torrent_url(
                format!("http://{not_found_addr}/missing.torrent"),
                options.clone(),
            )
            .unwrap(),
    )
    .await
    .unwrap_err();
    match &err {
        SessionError::TorrentFetch(message) => {
            assert!(message.contains("404"), "unexpected message: {message}")
        }
        other => panic!("expected TorrentFetch for 404, got {other:?}"),
    }
    not_found_task.abort();

    let err = reply(
        client
            .add_torrent_url("ftp://example.com/x".to_owned(), options.clone())
            .unwrap(),
    )
    .await
    .unwrap_err();
    assert!(
        matches!(&err, SessionError::TorrentFetch(message) if message.contains("unsupported URL scheme")),
        "unexpected error: {err:?}"
    );

    let missing = save_dir.path.join("does-not-exist.torrent");
    let err = client
        .inspect_torrent(missing)
        .unwrap()
        .await
        .unwrap()
        .unwrap_err();
    assert!(
        matches!(&err, SessionError::InvalidTorrent(message) if !message.is_empty()),
        "unexpected error: {err:?}"
    );

    // 稀疏超限本地文件：metadata 快速路径直接拒绝，不实际读取 10 MiB+ 数据。
    let oversize_path = save_dir.path.join("oversize.torrent");
    let oversize_file = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&oversize_path)
        .unwrap();
    oversize_file
        .set_len(MAX_TORRENT_BYTES as u64 + 1)
        .unwrap();
    drop(oversize_file);
    let err = tokio::time::timeout(
        Duration::from_secs(5),
        client.inspect_torrent(oversize_path.clone()).unwrap(),
    )
    .await
    .expect("inspect oversize timed out")
    .unwrap()
    .unwrap_err();
    assert!(
        matches!(&err, SessionError::InvalidTorrent(message) if message.contains("exceeds")),
        "unexpected inspect error: {err:?}"
    );
    let err = tokio::time::timeout(
        Duration::from_secs(5),
        client
            .add_torrent_file(oversize_path, options)
            .unwrap(),
    )
    .await
    .expect("add oversize timed out")
    .unwrap()
    .unwrap_err();
    assert!(
        matches!(&err, SessionError::InvalidTorrent(message) if message.contains("exceeds")),
        "unexpected add error: {err:?}"
    );

    drop(client);
    seeder_task.abort();
    tracker_task.abort();
}

#[tokio::test]
async fn pex_disabled_prevents_pex_peer_discovery() {
    let content: Vec<u8> = (0..40_000u32).map(|index| (index % 219) as u8).collect();
    let placeholder = common::single_file_torrent(
        "data.bin",
        &content,
        16_384,
        "http://127.0.0.1:1/announce",
    );
    let info_hash = placeholder.info_hash.0;
    let (seeder_addr, seeder_task) = common::spawn_seeder(placeholder, content.clone()).await;
    let (announcer_addr, announcer_task) =
        common::spawn_pex_announcer(info_hash, vec![seeder_addr]).await;
    let (tracker_addr, _tracker_requests, tracker_task) =
        common::spawn_http_tracker(vec![announcer_addr]).await;
    let tracker_url = format!("http://{tracker_addr}/announce");
    let meta = common::single_file_torrent("data.bin", &content, 16_384, &tracker_url);

    let dir = common::TempDir::new();
    let session = Session::new(SessionConfig {
        pex_enabled: false,
        ..SessionConfig::default()
    });
    let id = session.add_torrent(meta, dir.path.clone()).unwrap();
    tokio::time::sleep(Duration::from_millis(800)).await;
    let status = session.status(id).expect("status for added torrent");
    assert_ne!(
        status.state,
        TorrentState::Completed,
        "PEX-disabled session must not complete via a PEX-discovered peer"
    );
    assert_eq!(
        status.completed_pieces, 0,
        "PEX-disabled session must not receive pieces via PEX"
    );
    assert_eq!(status.downloaded, 0);

    drop(session);
    seeder_task.abort();
    announcer_task.abort();
    tracker_task.abort();
}

#[tokio::test]
async fn client_captures_load_errors_at_startup() {
    let data_dir = common::TempDir::new();
    let torrents_dir = data_dir.path.join("torrents");
    std::fs::create_dir_all(&torrents_dir).unwrap();
    std::fs::write(torrents_dir.join("broken.torrent"), b"definitely not bencode").unwrap();

    let session = Session::open(&data_dir.path).unwrap();
    let client = SessionClient::spawn(session);
    let errors = client.load_errors();
    assert!(!errors.is_empty(), "expected load errors");
    assert!(
        errors.iter().any(|error| error.contains("broken.torrent")),
        "load errors should mention the corrupt file: {errors:?}"
    );
    drop(client);
}

/// BF-CMD-02：单条命令 panic 不得杀死 actor；panic 命令回复 Internal，随后命令仍正常服务。
#[tokio::test]
async fn actor_survives_panicking_command_and_replies_error() {
    let client = SessionClient::spawn(Session::new(SessionConfig::default()));

    // 第一条 panic 命令：被 catch_unwind 隔离并回复 Internal，actor 循环继续。
    let err = reply(client.panic_for_test().unwrap())
        .await
        .unwrap_err();
    assert!(
        matches!(err, SessionError::Internal(_)),
        "expected Internal error from injected panic, got {err:?}"
    );

    // actor 仍存活：普通 Details 命令正常回复（不存在的 id → None）。
    let details = tokio::time::timeout(
        Duration::from_secs(5),
        client.details(TorrentId(999_999)).unwrap(),
    )
    .await
    .expect("details reply timed out after panic")
    .expect("details reply channel dropped after panic");
    assert!(details.is_none());

    // 再来一条 panic 命令，确认循环未因第一次 panic 退出。
    let err2 = reply(client.panic_for_test().unwrap())
        .await
        .unwrap_err();
    assert!(matches!(err2, SessionError::Internal(_)));

    let details2 = tokio::time::timeout(
        Duration::from_secs(5),
        client.details(TorrentId(999_998)).unwrap(),
    )
    .await
    .expect("second details reply timed out")
    .expect("second details channel dropped");
    assert!(details2.is_none());

    drop(client);
}

/// BF-CMD-01：删除大量文件（阻塞删盘）期间，actor 必须继续服务后续命令，
/// 而不是在命令 actor 内同步阻塞到删盘完成。
#[tokio::test]
async fn remove_with_many_files_does_not_block_subsequent_commands() {
    // 构造一个含大量小文件的多文件 torrent，使删盘成为可观测的阻塞操作。
    let file_count = 1200usize;
    let owned: Vec<(String, Vec<u8>)> = (0..file_count)
        .map(|index| {
            (
                format!("file_{index:04}.bin"),
                make_bytes(512, 251, (index % 251) as u8),
            )
        })
        .collect();
    let files: Vec<(&str, &[u8])> = owned
        .iter()
        .map(|(name, data)| (name.as_str(), data.as_slice()))
        .collect();

    let placeholder = common::multi_file_torrent(
        "many",
        &files,
        16_384,
        "http://127.0.0.1:1/announce",
    );
    let (seeder_addr, seeder_task) =
        common::spawn_seeder(placeholder, concat_files(&files)).await;
    let (tracker_addr, _tracker_requests, tracker_task) =
        common::spawn_http_tracker(vec![seeder_addr]).await;
    let tracker_url = format!("http://{tracker_addr}/announce");
    let meta = common::multi_file_torrent("many", &files, 16_384, &tracker_url);

    let data_dir = common::TempDir::new();
    let save_dir = common::TempDir::new();
    let torrent_dir = common::TempDir::new();
    let torrent_path = torrent_dir.path.join("many.torrent");
    std::fs::write(&torrent_path, &meta.raw_bytes).unwrap();

    let session = Session::open(&data_dir.path).unwrap();
    let client = SessionClient::spawn(session);
    let mut snapshots = client.snapshot_receiver();

    let options = AddTorrentOptions {
        save_path: save_dir.path.clone(),
        file_priorities: vec![],
        start_paused: false,
        super_seeding: false,
        ..Default::default()
    };
    let id = reply(client.add_torrent_file(torrent_path, options).unwrap())
        .await
        .unwrap();
    wait_for_state(
        &mut snapshots,
        id,
        TorrentState::Completed,
        Duration::from_secs(15),
    )
    .await;

    // 发起 Remove（delete_files=true），不等待其完成。
    let remove_rx = client.remove(id, true).unwrap();

    // 立即投递一条廉价命令：若 actor 被同步删盘阻塞，这里会超时。
    let probe_start = tokio::time::Instant::now();
    let probe = tokio::time::timeout(
        Duration::from_secs(10),
        client.details(TorrentId(999_999)).unwrap(),
    )
    .await
    .expect("subsequent command was blocked by remove")
    .expect("probe channel dropped");
    let probe_elapsed = probe_start.elapsed();
    assert!(probe.is_none());
    assert!(
        probe_elapsed < Duration::from_secs(5),
        "actor blocked for {probe_elapsed:?} while removing files"
    );

    // Remove 最终成功，且所有文件被删除。
    reply(remove_rx).await.unwrap();
    let bundle_dir = save_dir.path.join("many");
    assert!(
        !bundle_dir.exists(),
        "bundle directory should be removed after delete"
    );
    for index in 0..file_count {
        assert!(
            !bundle_dir.join(format!("file_{index:04}.bin")).exists(),
            "file {index} should be deleted"
        );
    }

    drop(client);
    seeder_task.abort();
    tracker_task.abort();
}

fn concat_files(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut content = Vec::new();
    for (_, data) in files {
        content.extend_from_slice(data);
    }
    content
}
