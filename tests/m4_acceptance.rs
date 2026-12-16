mod common;

use std::sync::Arc;
use std::time::Duration;

use rust_torrent::picker::FilePriority;
use rust_torrent::picker::FilePriority::{Normal, Skip};
use rust_torrent::session::store::Persistence;
use rust_torrent::session::{
    AddTorrentOptions, Session, SessionClient, SessionConfig, SessionEvent, SessionSnapshot,
    TorrentDetails, TorrentId, TorrentState, TorrentStatus,
};
use tokio::sync::{broadcast, oneshot, watch};

const PIECE_LENGTH: u32 = 16_384;
const FILE_SIZE: usize = 32_768;
const REPLY_TIMEOUT: Duration = Duration::from_secs(10);
const STATE_TIMEOUT: Duration = Duration::from_secs(15);
const SHORT_TIMEOUT: Duration = Duration::from_secs(5);
const POLL_INTERVAL: Duration = Duration::from_millis(20);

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

async fn reply<T>(rx: oneshot::Receiver<T>) -> T {
    tokio::time::timeout(REPLY_TIMEOUT, rx)
        .await
        .expect("command reply timed out")
        .expect("command reply channel dropped")
}

/// 通过 watch 快照等待指定任务进入目标状态，并返回匹配时刻的状态副本。
async fn wait_for_state(
    snapshots: &mut watch::Receiver<Arc<SessionSnapshot>>,
    id: TorrentId,
    state: TorrentState,
) -> TorrentStatus {
    let wait = async {
        loop {
            {
                let snapshot = snapshots.borrow_and_update();
                if let Some(status) = snapshot.torrents.iter().find(|status| status.id == id) {
                    if status.state == state {
                        return status.clone();
                    }
                }
            }
            if snapshots.changed().await.is_err() {
                panic!("snapshot channel closed while waiting for {id:?} {state:?}");
            }
        }
    };
    tokio::time::timeout(STATE_TIMEOUT, wait)
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {id:?} to reach {state:?}"))
}

/// 通过 watch 快照等待指定任务从快照中消失。
async fn wait_for_removal(
    snapshots: &mut watch::Receiver<Arc<SessionSnapshot>>,
    id: TorrentId,
) {
    let wait = async {
        loop {
            let present = {
                let snapshot = snapshots.borrow_and_update();
                snapshot.torrents.iter().any(|status| status.id == id)
            };
            if !present {
                return;
            }
            if snapshots.changed().await.is_err() {
                panic!("snapshot channel closed while waiting for {id:?} removal");
            }
        }
    };
    tokio::time::timeout(SHORT_TIMEOUT, wait)
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {id:?} removal"))
}

/// 轮询 client.details，直到目标文件的优先级变为期望值（带超时）。
async fn wait_for_file_priority(
    client: &SessionClient,
    id: TorrentId,
    file_index: usize,
    expected: FilePriority,
) -> TorrentDetails {
    let deadline = tokio::time::Instant::now() + SHORT_TIMEOUT;
    loop {
        let details = reply(client.details(id).expect("enqueue details"))
            .await
            .expect("details missing for torrent");
        if details
            .files
            .get(file_index)
            .is_some_and(|file| file.priority == expected)
        {
            return details;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for file {file_index} priority {expected:?}: {details:?}"
        );
        tokio::time::sleep(POLL_INTERVAL).await;
    }
}

/// 在超时内等待匹配的 Completed 事件（容忍广播滞后；不依赖一次性 drain 的事件时序）。
async fn wait_for_completed_event(
    events: &mut broadcast::Receiver<SessionEvent>,
    id: TorrentId,
    name: &str,
) {
    let wait = async {
        loop {
            match events.recv().await {
                Ok(SessionEvent::Completed {
                    id: event_id,
                    name: event_name,
                }) if event_id == id && event_name.as_str() == name => return,
                Ok(_) => {}
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => {
                    panic!("event channel closed while waiting for Completed of {id:?}")
                }
            }
        }
    };
    tokio::time::timeout(SHORT_TIMEOUT, wait)
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for Completed event of {id:?} ({name})"));
}

#[tokio::test]
async fn m4_acceptance_flow_through_client() {
    // 3 个文件各 32 KiB，piece_length = 16_384：合计 6 个分片（文件 0/1/2 各占 2 片）。
    let files_data = [
        ("part_a.bin", make_bytes(FILE_SIZE, 251, 1)),
        ("part_b.bin", make_bytes(FILE_SIZE, 241, 2)),
        ("part_c.bin", make_bytes(FILE_SIZE, 239, 3)),
    ];
    let files: Vec<(&str, &[u8])> = files_data
        .iter()
        .map(|(name, data)| (*name, data.as_slice()))
        .collect();
    let content = concat_files(&files);
    assert_eq!(content.len(), 3 * FILE_SIZE);

    let placeholder = common::multi_file_torrent(
        "bundle",
        &files,
        PIECE_LENGTH,
        "http://127.0.0.1:1/announce",
    );
    let (seeder_addr, seeder_requests, seeder_task) =
        common::spawn_seeder_with_log(placeholder, content.clone()).await;
    let (tracker_addr, _tracker_requests, tracker_task) =
        common::spawn_http_tracker(vec![seeder_addr]).await;
    let tracker_url = format!("http://{tracker_addr}/announce");
    let meta = common::multi_file_torrent("bundle", &files, PIECE_LENGTH, &tracker_url);
    let info_hash = meta.info_hash;
    let info_hash_hex = info_hash.to_hex();

    let data_dir = common::TempDir::new();
    let save_dir = common::TempDir::new();
    let torrent_dir = common::TempDir::new();
    let torrent_path = torrent_dir.path.join("bundle.torrent");
    std::fs::write(&torrent_path, &meta.raw_bytes).unwrap();
    let keep_path = save_dir.path.join("keep.txt");
    std::fs::write(&keep_path, b"keep me").unwrap();

    // 1) 打开数据目录并启动面向 UI 的客户端。
    let session = Session::open(&data_dir.path).unwrap();
    let client = SessionClient::spawn(session);
    assert!(
        client.load_errors().is_empty(),
        "unexpected load errors: {:?}",
        client.load_errors()
    );
    assert_eq!(client.initial_config(), SessionConfig::default());
    let mut snapshots = client.snapshot_receiver();
    let mut events = client.subscribe_events();

    // 2) 通过 .torrent 文件路径 + 默认选项（全部 Normal、立即开始）添加任务。
    let id = reply(
        client
            .add_torrent_file(
                torrent_path,
                AddTorrentOptions {
                    save_path: save_dir.path.clone(),
                    file_priorities: vec![],
                    start_paused: false,
                    ..Default::default()
                },
            )
            .expect("enqueue add_torrent_file"),
    )
    .await
    .expect("add_torrent_file failed");

    // 3) 通过 snapshot_receiver 等待 Completed（15 s 超时），并检查文件内容。
    let completed = wait_for_state(&mut snapshots, id, TorrentState::Completed).await;
    assert_eq!(completed.name, "bundle");
    assert_eq!(completed.total_length, content.len() as u64);
    assert_eq!(completed.total_pieces, 6);
    assert_eq!(completed.completed_pieces, 6);
    assert_eq!(completed.downloaded, content.len() as u64);
    assert_eq!(completed.selected_length, content.len() as u64);
    assert_eq!(completed.selected_downloaded, content.len() as u64);
    assert_eq!(completed.save_path, save_dir.path);
    assert!(completed.error.is_none(), "unexpected error: {:?}", completed.error);

    wait_for_completed_event(&mut events, id, "bundle").await;

    let root = save_dir.path.join("bundle");
    for (name, expected) in &files_data {
        let path = root.join(name);
        let actual = std::fs::read(&path)
            .unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()));
        assert_eq!(&actual, expected, "content mismatch for {}", path.display());
    }

    let details = reply(client.details(id).expect("enqueue details"))
        .await
        .expect("details missing after completion");
    assert_eq!(details.id, id);
    assert_eq!(details.name, "bundle");
    assert_eq!(details.info_hash.as_deref(), Some(info_hash_hex.as_str()));
    assert_eq!(details.save_path, save_dir.path);
    assert_eq!(details.files.len(), 3);
    for (index, file) in details.files.iter().enumerate() {
        assert_eq!(file.index, index);
        assert_eq!(file.path, files_data[index].0);
        assert_eq!(file.length, FILE_SIZE as u64);
        assert_eq!(file.downloaded, FILE_SIZE as u64);
        assert_eq!(file.priority, Normal);
    }
    assert_eq!(details.pieces_owned, vec![true; 6]);

    // 4) 暂停并等待 Paused；恢复后重新校验已拥有分片并回到 Completed，不重复下载。
    reply(client.pause(id).expect("enqueue pause"))
        .await
        .expect("pause failed");
    let paused = wait_for_state(&mut snapshots, id, TorrentState::Paused).await;
    assert_eq!(paused.state, TorrentState::Paused);
    let requests_at_pause = seeder_requests.lock().unwrap().len();

    reply(client.resume(id).expect("enqueue resume"))
        .await
        .expect("resume failed");
    let resumed = wait_for_state(&mut snapshots, id, TorrentState::Completed).await;
    assert_eq!(resumed.completed_pieces, 6);
    assert_eq!(resumed.downloaded, content.len() as u64);
    let requests_after_resume = seeder_requests.lock().unwrap().len();
    assert_eq!(
        requests_after_resume, requests_at_pause,
        "resuming a completed torrent must verify existing pieces without re-downloading"
    );

    // 5) 将文件 1 置 Skip：等待详情优先级生效，并验证 .resume.json 持久化。
    reply(
        client
            .set_file_priorities(id, vec![Normal, Skip, Normal])
            .expect("enqueue set_file_priorities"),
    )
    .await
    .expect("set_file_priorities failed");
    let updated = wait_for_file_priority(&client, id, 1, Skip).await;
    assert_eq!(updated.files[0].priority, Normal);
    assert_eq!(updated.files[1].priority, Skip);
    assert_eq!(updated.files[2].priority, Normal);

    let persistence = Persistence::new(&data_dir.path).unwrap();
    let resume_path = persistence.resume_path(&info_hash);
    let resume_text = std::fs::read_to_string(&resume_path)
        .unwrap_or_else(|err| panic!("failed to read {}: {err}", resume_path.display()));
    let resume_json: serde_json::Value =
        serde_json::from_str(&resume_text).expect("resume file must be valid JSON");
    assert_eq!(
        resume_json["file_priorities"],
        serde_json::json!([2, 0, 2]),
        "{resume_text}"
    );
    let stored_resume = persistence
        .load_resume(&info_hash)
        .unwrap()
        .expect("resume data should exist");
    assert_eq!(stored_resume.info_hash, info_hash_hex);
    assert_eq!(stored_resume.save_path, save_dir.path);
    assert_eq!(stored_resume.file_priorities, vec![2, 0, 2]);

    // 6) 通过客户端更新配置：校验规范化后的返回值与磁盘持久化。
    let desired_config = SessionConfig {
        listen_port: 6887,
        download_limit: Some(1_048_576),
        upload_limit: Some(262_144),
        max_active_downloads: 4,
        max_active_seeds: 5,
        max_connections: 120,
        download_dir: save_dir.path.clone(),
        dht_enabled: false,
        pex_enabled: false,
        minimize_to_tray: false,
        close_to_tray: true,
        start_minimized: true,
        ..SessionConfig::default()
    };
    let applied = reply(
        client
            .update_config(desired_config.clone())
            .expect("enqueue update_config"),
    )
    .await
    .expect("update_config failed");
    assert_eq!(applied, desired_config);
    assert_eq!(
        persistence.load_config().unwrap(),
        Some(desired_config.clone())
    );

    // 7) 删除任务并同时删除数据文件：状态、数据文件与持久化文件全部清理。
    reply(client.remove(id, true).expect("enqueue remove"))
        .await
        .expect("remove failed");
    wait_for_removal(&mut snapshots, id).await;
    assert_eq!(
        reply(client.details(id).expect("enqueue details")).await,
        None,
        "removed torrent must not expose details"
    );
    assert!(!root.exists(), "torrent data directory should be deleted");
    for (name, _) in &files_data {
        assert!(!root.join(name).exists(), "data file should be deleted: {name}");
    }
    assert_eq!(std::fs::read(&keep_path).unwrap(), b"keep me");
    assert!(!persistence.torrent_path(&info_hash).exists());
    assert!(!persistence.resume_path(&info_hash).exists());
    assert!(persistence.config_path().exists());

    // 8) 重新 Session::open：配置保持持久化，已删除任务不会恢复。
    drop(client);
    let reopened = Session::open(&data_dir.path).unwrap();
    assert!(
        reopened.load_errors().is_empty(),
        "unexpected load errors after reopen: {:?}",
        reopened.load_errors()
    );
    assert_eq!(reopened.config(), desired_config);
    assert_eq!(reopened.download_limit(), desired_config.download_limit);
    assert_eq!(reopened.upload_limit(), desired_config.upload_limit);
    assert!(
        reopened.snapshot().torrents.is_empty(),
        "removed torrent must not be restored after restart"
    );
    drop(reopened);

    seeder_task.abort();
    tracker_task.abort();
}
