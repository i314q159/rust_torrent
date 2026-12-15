mod common;

use std::time::Duration;

use rust_torrent::session::{Session, SessionConfig, TorrentState};

#[tokio::test]
async fn downloads_single_file_torrent() {
    let content: Vec<u8> = (0..70_000u32).map(|i| (i % 251) as u8).collect();
    let placeholder = common::single_file_torrent(
        "data.bin",
        &content,
        32_768,
        "http://127.0.0.1:1/announce",
    );
    let (seeder_addr, seeder_task) = common::spawn_seeder(placeholder, content.clone()).await;
    let (tracker_addr, tracker_requests, tracker_task) =
        common::spawn_http_tracker(vec![seeder_addr]).await;
    let tracker_url = format!("http://{tracker_addr}/announce");
    let meta = common::single_file_torrent("data.bin", &content, 32_768, &tracker_url);

    let dir = common::TempDir::new();
    let session = Session::new(SessionConfig::default());
    let id = session.add_torrent(meta, dir.path.clone()).unwrap();
    session
        .wait_for_completion(id, Duration::from_secs(10))
        .await
        .unwrap();

    let status = session.status(id).unwrap();
    assert_eq!(status.state, TorrentState::Completed);
    assert_eq!(status.completed_pieces, status.total_pieces);
    assert_eq!(status.downloaded, content.len() as u64);
    assert_eq!(std::fs::read(dir.path.join("data.bin")).unwrap(), content);

    let requests = tracker_requests.lock().unwrap();
    assert!(
        requests
            .first()
            .is_some_and(|request| request.contains("event=started")),
        "tracker did not receive a started announce"
    );

    seeder_task.abort();
    tracker_task.abort();
}

#[tokio::test]
async fn downloads_multi_file_torrent_spanning_piece_boundaries() {
    let part_a: Vec<u8> = (0..20_000u32).map(|i| (i % 199) as u8).collect();
    let part_b: Vec<u8> = (0..45_000u32).map(|i| (i % 233) as u8).collect();
    let mut content = Vec::new();
    content.extend_from_slice(&part_a);
    content.extend_from_slice(&part_b);
    let files: [(&str, &[u8]); 2] = [("a.bin", &part_a), ("b.bin", &part_b)];

    let placeholder = common::multi_file_torrent(
        "bundle",
        &files,
        32_768,
        "http://127.0.0.1:1/announce",
    );
    let (seeder_addr, seeder_task) = common::spawn_seeder(placeholder, content).await;
    let (tracker_addr, _tracker_requests, tracker_task) =
        common::spawn_http_tracker(vec![seeder_addr]).await;
    let tracker_url = format!("http://{tracker_addr}/announce");
    let meta = common::multi_file_torrent("bundle", &files, 32_768, &tracker_url);

    let dir = common::TempDir::new();
    let session = Session::new(SessionConfig::default());
    let id = session.add_torrent(meta, dir.path.clone()).unwrap();
    session
        .wait_for_completion(id, Duration::from_secs(10))
        .await
        .unwrap();

    let status = session.status(id).unwrap();
    assert_eq!(status.state, TorrentState::Completed);
    assert_eq!(status.completed_pieces, status.total_pieces);
    assert_eq!(
        std::fs::read(dir.path.join("bundle").join("a.bin")).unwrap(),
        part_a
    );
    assert_eq!(
        std::fs::read(dir.path.join("bundle").join("b.bin")).unwrap(),
        part_b
    );

    seeder_task.abort();
    tracker_task.abort();
}
