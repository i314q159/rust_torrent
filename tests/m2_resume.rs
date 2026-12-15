mod common;

use std::time::{Duration, Instant};

use rust_torrent::session::store::{Persistence, unpack_bitfield};
use rust_torrent::session::{Session, SessionConfig, TorrentId, TorrentState};

async fn wait_until_completed_pieces(
    session: &Session,
    id: TorrentId,
    minimum: u32,
    timeout: Duration,
) {
    let deadline = Instant::now() + timeout;
    loop {
        let status = session.status(id).unwrap();
        if status.completed_pieces >= minimum {
            assert_eq!(
                status.connected_peers, 1,
                "expected the single seeder connection to be counted: {status:?}"
            );
            return;
        }
        if status.state == TorrentState::Failed {
            panic!("download failed: {:?}", status.error);
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {minimum} completed pieces: {status:?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn download_limit_bounds_speed() {
    let content: Vec<u8> = (0..70_000u32).map(|i| (i % 251) as u8).collect();
    let placeholder = common::single_file_torrent(
        "data.bin",
        &content,
        32_768,
        "http://127.0.0.1:1/announce",
    );
    let (seeder_addr, seeder_task) =
        common::spawn_seeder(placeholder, content.clone()).await;
    let (tracker_addr, _requests, tracker_task) =
        common::spawn_http_tracker(vec![seeder_addr]).await;
    let tracker_url = format!("http://{tracker_addr}/announce");
    let meta = common::single_file_torrent("data.bin", &content, 32_768, &tracker_url);

    let dir = common::TempDir::new();
    let config = SessionConfig {
        download_limit: Some(32_768),
        ..SessionConfig::default()
    };
    let session = Session::new(config);
    let start = Instant::now();
    let id = session.add_torrent(meta, dir.path.clone()).unwrap();
    session
        .wait_for_completion(id, Duration::from_secs(15))
        .await
        .unwrap();
    let elapsed = start.elapsed();
    assert!(
        elapsed >= Duration::from_millis(1_500),
        "download was not rate limited enough: {elapsed:?}"
    );
    assert_eq!(session.status(id).unwrap().downloaded, content.len() as u64);
    assert_eq!(std::fs::read(dir.path.join("data.bin")).unwrap(), content);

    seeder_task.abort();
    tracker_task.abort();
}

#[tokio::test]
async fn pause_stops_download_traffic_and_resume_completes() {
    let content: Vec<u8> = (0..70_000u32).map(|i| (i % 241) as u8).collect();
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

    let dir = common::TempDir::new();
    let config = SessionConfig {
        download_limit: Some(32_768),
        ..SessionConfig::default()
    };
    let session = Session::new(config);
    let id = session.add_torrent(meta, dir.path.clone()).unwrap();
    wait_until_completed_pieces(&session, id, 1, Duration::from_secs(10)).await;

    session.pause_torrent(id).unwrap();
    tokio::time::sleep(Duration::from_millis(150)).await;
    let paused = session.status(id).unwrap();
    assert_eq!(paused.state, TorrentState::Paused);
    let downloaded_at_pause = paused.downloaded;
    let requests_at_pause = requests.lock().unwrap().len();

    tokio::time::sleep(Duration::from_millis(400)).await;
    let paused_later = session.status(id).unwrap();
    assert_eq!(paused_later.state, TorrentState::Paused);
    assert_eq!(paused_later.downloaded, downloaded_at_pause);
    assert_eq!(requests.lock().unwrap().len(), requests_at_pause);

    session.resume_torrent(id).unwrap();
    session
        .wait_for_completion(id, Duration::from_secs(15))
        .await
        .unwrap();
    assert_eq!(std::fs::read(dir.path.join("data.bin")).unwrap(), content);

    seeder_task.abort();
    tracker_task.abort();
}

#[tokio::test]
async fn queue_limits_active_downloads() {
    let content_a: Vec<u8> = (0..20_000u32).map(|i| (i % 211) as u8).collect();
    let content_b: Vec<u8> = (0..20_000u32).map(|i| (i % 223) as u8).collect();

    let placeholder_a = common::single_file_torrent(
        "a.bin",
        &content_a,
        16_384,
        "http://127.0.0.1:1/announce",
    );
    let placeholder_b = common::single_file_torrent(
        "b.bin",
        &content_b,
        16_384,
        "http://127.0.0.1:1/announce",
    );
    let (seeder_a, task_a) =
        common::spawn_seeder(placeholder_a, content_a.clone()).await;
    let (seeder_b, task_b) =
        common::spawn_seeder(placeholder_b, content_b.clone()).await;
    let (tracker_a, _ra, tracker_task_a) =
        common::spawn_http_tracker(vec![seeder_a]).await;
    let (tracker_b, _rb, tracker_task_b) =
        common::spawn_http_tracker(vec![seeder_b]).await;
    let meta_a = common::single_file_torrent(
        "a.bin",
        &content_a,
        16_384,
        &format!("http://{tracker_a}/announce"),
    );
    let meta_b = common::single_file_torrent(
        "b.bin",
        &content_b,
        16_384,
        &format!("http://{tracker_b}/announce"),
    );

    let dir_a = common::TempDir::new();
    let dir_b = common::TempDir::new();
    let config = SessionConfig {
        download_limit: Some(32_768),
        max_active_downloads: 1,
        ..SessionConfig::default()
    };
    let session = Session::new(config);
    let id_a = session.add_torrent(meta_a, dir_a.path.clone()).unwrap();
    let id_b = session.add_torrent(meta_b, dir_b.path.clone()).unwrap();

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let snapshot = session.snapshot();
        let states: Vec<TorrentState> = snapshot.torrents.iter().map(|s| s.state).collect();
        if states.contains(&TorrentState::Downloading) {
            assert!(
                states.contains(&TorrentState::Queued),
                "expected one queued torrent, got {states:?}"
            );
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for queue state: {states:?}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    session
        .wait_for_completion(id_a, Duration::from_secs(15))
        .await
        .unwrap();
    session
        .wait_for_completion(id_b, Duration::from_secs(15))
        .await
        .unwrap();
    assert_eq!(std::fs::read(dir_a.path.join("a.bin")).unwrap(), content_a);
    assert_eq!(std::fs::read(dir_b.path.join("b.bin")).unwrap(), content_b);

    task_a.abort();
    task_b.abort();
    tracker_task_a.abort();
    tracker_task_b.abort();
}

#[tokio::test]
async fn restart_restores_resume_progress() {
    let content: Vec<u8> = (0..70_000u32).map(|i| (i % 239) as u8).collect();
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
    let data_dir = common::TempDir::new();
    let save_dir = common::TempDir::new();
    let meta = common::single_file_torrent("data.bin", &content, 32_768, &tracker_url);
    let info_hash = meta.info_hash;

    {
        let session = Session::open(&data_dir.path).unwrap();
        session.set_download_limit(Some(32_768)).unwrap();
        let id = session.add_torrent(meta, save_dir.path.clone()).unwrap();
        wait_until_completed_pieces(&session, id, 1, Duration::from_secs(10)).await;
        session.pause_torrent(id).unwrap();
    }

    let persistence = Persistence::new(&data_dir.path).unwrap();
    let resume = persistence.load_resume(&info_hash).unwrap().unwrap();
    let owned = unpack_bitfield(&resume.owned_bitfield, 3).unwrap();
    assert!(owned.iter().any(|bit| *bit));
    let owned_piece_bytes: u64 = owned
        .iter()
        .enumerate()
        .filter(|(_, bit)| **bit)
        .map(|(index, _)| {
            let start = index as u64 * 32_768;
            (content.len() as u64 - start).min(32_768)
        })
        .sum();
    let requests_before_restart = requests.lock().unwrap().len();

    let session = Session::open(&data_dir.path).unwrap();
    assert_eq!(session.download_limit(), Some(32_768));
    let id = session
        .snapshot()
        .torrents
        .first()
        .expect("restored torrent")
        .id;
    session
        .wait_for_completion(id, Duration::from_secs(15))
        .await
        .unwrap();
    assert_eq!(std::fs::read(save_dir.path.join("data.bin")).unwrap(), content);

    let log = requests.lock().unwrap();
    let post_restart_bytes: u64 = log[requests_before_restart..]
        .iter()
        .map(|(_, _, length)| u64::from(*length))
        .sum();
    assert_eq!(
        post_restart_bytes,
        content.len() as u64 - owned_piece_bytes,
        "already-owned pieces should not be downloaded again"
    );
    drop(log);

    seeder_task.abort();
    tracker_task.abort();
}

#[tokio::test]
async fn startup_verification_discards_corrupt_owned_pieces() {
    let content: Vec<u8> = (0..70_000u32).map(|i| (i % 233) as u8).collect();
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
    let data_dir = common::TempDir::new();
    let save_dir = common::TempDir::new();
    let meta = common::single_file_torrent("data.bin", &content, 32_768, &tracker_url);
    let info_hash = meta.info_hash;

    {
        let session = Session::open(&data_dir.path).unwrap();
        session.set_download_limit(Some(32_768)).unwrap();
        let id = session.add_torrent(meta, save_dir.path.clone()).unwrap();
        wait_until_completed_pieces(&session, id, 1, Duration::from_secs(10)).await;
        session.pause_torrent(id).unwrap();
    }

    let persistence = Persistence::new(&data_dir.path).unwrap();
    let resume = persistence.load_resume(&info_hash).unwrap().unwrap();
    let owned = unpack_bitfield(&resume.owned_bitfield, 3).unwrap();
    assert!(owned.iter().any(|bit| *bit));

    // 破坏已写出的文件内容，重启后启动校验应清除受影响的已拥有位并重新下载
    std::fs::write(save_dir.path.join("data.bin"), vec![0u8; content.len()]).unwrap();
    let requests_before_restart = requests.lock().unwrap().len();

    let session = Session::open(&data_dir.path).unwrap();
    let id = session
        .snapshot()
        .torrents
        .first()
        .expect("restored torrent")
        .id;
    session
        .wait_for_completion(id, Duration::from_secs(20))
        .await
        .unwrap();
    assert_eq!(std::fs::read(save_dir.path.join("data.bin")).unwrap(), content);

    let log = requests.lock().unwrap();
    let post_restart_bytes: u64 = log[requests_before_restart..]
        .iter()
        .map(|(_, _, length)| u64::from(*length))
        .sum();
    assert_eq!(post_restart_bytes, content.len() as u64);
    drop(log);

    seeder_task.abort();
    tracker_task.abort();
}
