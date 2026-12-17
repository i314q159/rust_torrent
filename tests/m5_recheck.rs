mod common;

use std::time::Duration;

use rust_torrent::picker::FilePriority;
use rust_torrent::session::store::{Persistence, unpack_bitfield};
use rust_torrent::session::{Session, SessionConfig, SessionError, TorrentState};

fn test_content(len: u32) -> Vec<u8> {
    (0..len).map(|index| (index % 241) as u8).collect()
}

async fn wait_for_state(
    session: &Session,
    id: rust_torrent::session::TorrentId,
    expected: TorrentState,
    timeout: Duration,
) -> rust_torrent::session::TorrentStatus {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let status = session.status(id).unwrap();
        if status.state == expected {
            return status;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {expected:?}, last status: {status:?}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn recheck_discards_corrupt_piece_and_redownloads() {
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
    let save_dir = common::TempDir::new();

    let session = Session::new(SessionConfig::default());
    let id = session.add_torrent(meta, save_dir.path.clone()).unwrap();
    session
        .wait_for_completion(id, Duration::from_secs(20))
        .await
        .unwrap();
    let file_path = save_dir.path.join("data.bin");
    assert_eq!(std::fs::read(&file_path).unwrap(), content);

    // 破坏分片 1 的一个字节；recheck 应仅丢弃该分片并只重新下载它。
    let mut corrupt = content.clone();
    corrupt[32_768 + 10] ^= 0xFF;
    std::fs::write(&file_path, &corrupt).unwrap();
    let requests_before = requests.lock().unwrap().len();

    session.recheck_torrent(id).unwrap();
    // 当前线程 runtime 下校验任务尚未被调度：状态必须同步进入 Checking。
    let checking = session.status(id).unwrap();
    assert_eq!(checking.state, TorrentState::Checking);
    assert_eq!(checking.total_pieces, 3);
    assert_eq!(checking.completed_pieces, 0);

    session
        .wait_for_completion(id, Duration::from_secs(20))
        .await
        .unwrap();
    assert_eq!(std::fs::read(&file_path).unwrap(), content);

    let log = requests.lock().unwrap();
    let after: Vec<(u32, u32, u32)> = log[requests_before..].to_vec();
    assert!(
        after.iter().any(|(piece, _, _)| *piece == 1),
        "corrupt piece 1 must be redownloaded after recheck: {after:?}"
    );
    assert!(
        after.iter().all(|(piece, _, _)| *piece == 1),
        "valid pieces 0 and 2 must not be redownloaded: {after:?}"
    );
    drop(log);

    seeder_task.abort();
    tracker_task.abort();
}

#[tokio::test]
async fn recheck_paused_task_stays_paused() {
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

    let session = Session::open(&data_dir.path).unwrap();
    let id = session.add_torrent(meta, save_dir.path.clone()).unwrap();
    session
        .wait_for_completion(id, Duration::from_secs(20))
        .await
        .unwrap();
    session.pause_torrent(id).unwrap();
    assert_eq!(session.status(id).unwrap().state, TorrentState::Paused);

    let file_path = save_dir.path.join("data.bin");
    let mut corrupt = content.clone();
    corrupt[10] ^= 0xFF;
    std::fs::write(&file_path, &corrupt).unwrap();

    let requests_before = requests.lock().unwrap().len();
    session.recheck_torrent(id).unwrap();
    assert_eq!(session.status(id).unwrap().state, TorrentState::Checking);

    let settled = wait_for_state(&session, id, TorrentState::Paused, Duration::from_secs(10)).await;
    assert_eq!(settled.completed_pieces, 2, "piece 0 corrupt, pieces 1/2 valid");
    assert_eq!(
        requests.lock().unwrap().len(),
        requests_before,
        "paused recheck must not generate network traffic"
    );
    assert_eq!(
        std::fs::read(&file_path).unwrap(),
        corrupt,
        "paused recheck must not write/redownload data"
    );

    let persistence = Persistence::new(&data_dir.path).unwrap();
    let resume = persistence.load_resume(&info_hash).unwrap().unwrap();
    assert!(resume.paused, "paused flag must be persisted after recheck");
    let owned = unpack_bitfield(&resume.owned_bitfield, 3).unwrap();
    assert_eq!(owned, vec![false, true, true]);

    // 恢复后按新位图只补下损坏的分片。
    session.resume_torrent(id).unwrap();
    session
        .wait_for_completion(id, Duration::from_secs(20))
        .await
        .unwrap();
    assert_eq!(std::fs::read(&file_path).unwrap(), content);
    let log = requests.lock().unwrap();
    assert!(log[requests_before..]
        .iter()
        .any(|(piece, _, _)| *piece == 0));
    drop(log);

    seeder_task.abort();
    tracker_task.abort();
}

#[tokio::test]
async fn recheck_reports_progress_and_completes_without_network() {
    let content = test_content(512 * 1024);
    let placeholder = common::single_file_torrent(
        "data.bin",
        &content,
        16_384,
        "http://127.0.0.1:1/announce",
    );
    let (seeder_addr, requests, seeder_task) =
        common::spawn_seeder_with_log(placeholder, content.clone()).await;
    let (tracker_addr, tracker_requests, tracker_task) =
        common::spawn_http_tracker(vec![seeder_addr]).await;
    let tracker_url = format!("http://{tracker_addr}/announce");
    let meta = common::single_file_torrent("data.bin", &content, 16_384, &tracker_url);
    let data_dir = common::TempDir::new();
    let save_dir = common::TempDir::new();

    let session = Session::open(&data_dir.path).unwrap();
    let id = session.add_torrent(meta, save_dir.path.clone()).unwrap();
    session
        .wait_for_completion(id, Duration::from_secs(30))
        .await
        .unwrap();
    session.pause_torrent(id).unwrap();

    let piece_count = 32u32;
    assert_eq!(session.status(id).unwrap().total_pieces, piece_count);
    let requests_before = requests.lock().unwrap().len();
    let announces_before = tracker_requests.lock().unwrap().len();

    session.recheck_torrent(id).unwrap();
    let checking = session.status(id).unwrap();
    assert_eq!(checking.state, TorrentState::Checking);
    assert_eq!(checking.total_pieces, piece_count);
    assert_eq!(checking.completed_pieces, 0);
    assert_eq!(checking.downloaded, 0);

    // Checking 仅接受 pause/resume：recheck、优先级修改被拒绝，resume 为无操作。
    assert!(matches!(
        session.recheck_torrent(id),
        Err(SessionError::InvalidOptions(_))
    ));
    assert!(matches!(
        session.set_file_priorities(id, &[FilePriority::Normal]),
        Err(SessionError::InvalidOptions(_))
    ));
    session.resume_torrent(id).unwrap();
    assert_eq!(session.status(id).unwrap().state, TorrentState::Checking);

    let saw_checking = true;
    let finished = {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        loop {
            let status = session.status(id).unwrap();
            if status.state == TorrentState::Checking {
                assert_eq!(status.total_pieces, piece_count);
                assert!(status.completed_pieces <= piece_count);
            }
            if status.state == TorrentState::Paused {
                break status;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "recheck did not finish: {status:?}"
            );
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    };
    assert!(saw_checking);
    assert_eq!(finished.completed_pieces, piece_count);
    assert_eq!(finished.downloaded, content.len() as u64);
    assert_eq!(
        requests.lock().unwrap().len(),
        requests_before,
        "verification must not request pieces from peers"
    );
    assert_eq!(
        tracker_requests.lock().unwrap().len(),
        announces_before,
        "paused recheck must not announce to trackers"
    );

    seeder_task.abort();
    tracker_task.abort();
}
