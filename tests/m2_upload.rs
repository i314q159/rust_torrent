mod common;

use std::time::{Duration, Instant};

use rust_torrent::session::{Session, SessionConfig};

#[tokio::test]
async fn downloads_from_and_uploads_to_peer() {
    let content: Vec<u8> = (0..70_000u32).map(|i| (i % 229) as u8).collect();
    let placeholder = common::single_file_torrent(
        "data.bin",
        &content,
        32_768,
        "http://127.0.0.1:1/announce",
    );
    let (peer_addr, uploaded, peer_task) =
        common::spawn_bidirectional_peer(placeholder, content.clone()).await;
    let (tracker_addr, _tracker_requests, tracker_task) =
        common::spawn_http_tracker(vec![peer_addr]).await;
    let tracker_url = format!("http://{tracker_addr}/announce");
    let meta = common::single_file_torrent("data.bin", &content, 32_768, &tracker_url);

    let dir = common::TempDir::new();
    let session = Session::new(SessionConfig::default());
    let id = session.add_torrent(meta, dir.path.clone()).unwrap();
    session
        .wait_for_completion(id, Duration::from_secs(10))
        .await
        .unwrap();
    assert_eq!(std::fs::read(dir.path.join("data.bin")).unwrap(), content);

    let deadline = Instant::now() + Duration::from_secs(10);
    let received_from_client = loop {
        if let Some(piece) = uploaded.lock().unwrap().clone() {
            break piece;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for client to serve uploaded piece"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(received_from_client.len(), 32_768);
    assert_eq!(received_from_client, content[..32_768]);

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if session.status(id).unwrap().uploaded >= 32_768 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "uploaded counter was not updated"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(session.status(id).unwrap().uploaded, 32_768);

    drop(session);
    peer_task.abort();
    tracker_task.abort();
}
