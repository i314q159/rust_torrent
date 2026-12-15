mod common;

use std::time::Duration;

use rust_torrent::session::{Session, SessionConfig, TorrentState};

#[tokio::test]
async fn pex_added_peer_is_used_for_download() {
    let content: Vec<u8> = (0..40_000u32).map(|i| (i % 219) as u8).collect();
    let placeholder = common::single_file_torrent(
        "data.bin",
        &content,
        16_384,
        "http://127.0.0.1:1/announce",
    );
    let info_hash = placeholder.info_hash.0;
    let (seeder_addr, seeder_task) =
        common::spawn_seeder(placeholder, content.clone()).await;
    let (announcer_addr, announcer_task) =
        common::spawn_pex_announcer(info_hash, vec![seeder_addr]).await;
    let (tracker_addr, _tracker_requests, tracker_task) =
        common::spawn_http_tracker(vec![announcer_addr]).await;
    let tracker_url = format!("http://{tracker_addr}/announce");
    let meta = common::single_file_torrent("data.bin", &content, 16_384, &tracker_url);

    let dir = common::TempDir::new();
    let session = Session::new(SessionConfig::default());
    let id = session.add_torrent(meta, dir.path.clone()).unwrap();
    session
        .wait_for_completion(id, Duration::from_secs(15))
        .await
        .unwrap();
    assert_eq!(session.status(id).unwrap().state, TorrentState::Completed);
    assert_eq!(std::fs::read(dir.path.join("data.bin")).unwrap(), content);

    seeder_task.abort();
    announcer_task.abort();
    tracker_task.abort();
}
