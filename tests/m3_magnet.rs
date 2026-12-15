mod common;

use std::time::Duration;

use rust_torrent::metainfo::MagnetLink;
use rust_torrent::session::{Session, SessionConfig, SessionError, TorrentState};

#[tokio::test]
async fn magnet_fetches_metadata_and_downloads() {
    let content: Vec<u8> = (0..70_000u32).map(|i| (i % 227) as u8).collect();
    let placeholder = common::single_file_torrent(
        "data.bin",
        &content,
        32_768,
        "http://127.0.0.1:1/announce",
    );
    let (peer_addr, peer_task) =
        common::spawn_metadata_peer(placeholder, content.clone()).await;
    let (tracker_addr, requests, tracker_task) =
        common::spawn_http_tracker(vec![peer_addr]).await;
    let tracker_url = format!("http://{tracker_addr}/announce");
    let meta = common::single_file_torrent("data.bin", &content, 32_768, &tracker_url);
    let encoded_tracker =
        percent_encoding::utf8_percent_encode(&tracker_url, percent_encoding::NON_ALPHANUMERIC)
            .to_string();
    let magnet_uri = format!(
        "magnet:?xt=urn:btih:{}&dn=data.bin&tr={}",
        meta.info_hash.to_hex(),
        encoded_tracker
    );
    let magnet = MagnetLink::parse(&magnet_uri).unwrap();

    let dir = common::TempDir::new();
    let session = Session::new(SessionConfig::default());
    let id = session.add_magnet(magnet, dir.path.clone()).unwrap();
    assert_eq!(session.status(id).unwrap().state, TorrentState::Queued);
    session
        .wait_for_completion(id, Duration::from_secs(20))
        .await
        .unwrap();

    let status = session.status(id).unwrap();
    assert_eq!(status.state, TorrentState::Completed);
    assert_eq!(status.name, "data.bin");
    assert_eq!(status.total_length, content.len() as u64);
    assert_eq!(status.total_pieces, 3);
    assert_eq!(std::fs::read(dir.path.join("data.bin")).unwrap(), content);
    assert!(requests
        .lock()
        .unwrap()
        .iter()
        .any(|request| request.contains("event=started")));

    peer_task.abort();
    tracker_task.abort();
}

#[tokio::test]
async fn magnet_without_trackers_fails() {
    let content: Vec<u8> = (0..1024u32).map(|i| (i % 251) as u8).collect();
    let placeholder =
        common::single_file_torrent("data.bin", &content, 16_384, "http://127.0.0.1:1/announce");
    let magnet_uri = format!("magnet:?xt=urn:btih:{}", placeholder.info_hash.to_hex());
    let magnet = MagnetLink::parse(&magnet_uri).unwrap();

    let dir = common::TempDir::new();
    let session = Session::new(SessionConfig::default());
    let id = session.add_magnet(magnet, dir.path.clone()).unwrap();
    let err = session
        .wait_for_completion(id, Duration::from_secs(5))
        .await
        .unwrap_err();
    assert!(matches!(err, SessionError::DownloadFailed(_)));

    let status = session.status(id).unwrap();
    assert_eq!(status.state, TorrentState::Failed);
    assert!(status
        .error
        .as_deref()
        .unwrap_or_default()
        .contains("no trackers"));
}

#[tokio::test]
async fn duplicate_magnet_is_rejected() {
    let content: Vec<u8> = (0..1024u32).map(|i| (i % 251) as u8).collect();
    let placeholder =
        common::single_file_torrent("data.bin", &content, 16_384, "http://127.0.0.1:1/announce");
    let first_uri = format!(
        "magnet:?xt=urn:btih:{}&dn=data.bin",
        placeholder.info_hash.to_hex()
    );
    let second_uri = format!(
        "magnet:?xt=urn:btih:{}&dn=other.bin",
        placeholder.info_hash.to_hex()
    );
    let first = MagnetLink::parse(&first_uri).unwrap();
    let second = MagnetLink::parse(&second_uri).unwrap();

    let dir = common::TempDir::new();
    let session = Session::new(SessionConfig::default());
    let id = session.add_magnet(first, dir.path.clone()).unwrap();
    let duplicate = session.add_magnet(second, dir.path.clone());
    assert!(matches!(
        duplicate,
        Err(SessionError::DuplicateTorrent(ref hash)) if hash == &placeholder.info_hash.to_hex()
    ));
    let _ = session.pause_torrent(id);
}
