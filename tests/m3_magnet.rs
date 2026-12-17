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

#[tokio::test]
async fn magnet_ignores_poisoned_metadata_from_malicious_peer() {
    let content: Vec<u8> = (0..70_000u32).map(|i| (i % 227) as u8).collect();
    let placeholder = common::single_file_torrent(
        "data.bin",
        &content,
        32_768,
        "http://127.0.0.1:1/announce",
    );
    let info_hash = placeholder.info_hash.0;
    let (evil_addr, evil_task) = common::spawn_poison_metadata_peer(info_hash).await;
    let (honest_addr, honest_task) =
        common::spawn_metadata_peer(placeholder, content.clone()).await;
    let (tracker_addr, _requests, tracker_task) =
        common::spawn_http_tracker(vec![evil_addr, honest_addr]).await;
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
    session
        .wait_for_completion(id, Duration::from_secs(20))
        .await
        .unwrap();

    let status = session.status(id).unwrap();
    assert_eq!(status.state, TorrentState::Completed);
    assert_eq!(status.name, "data.bin");
    assert_eq!(status.total_length, content.len() as u64);
    assert_eq!(std::fs::read(dir.path.join("data.bin")).unwrap(), content);

    evil_task.abort();
    honest_task.abort();
    tracker_task.abort();
}

#[tokio::test]
async fn torrent_serves_metadata_to_peer_with_non_default_id() {
    let content: Vec<u8> = (0..70_000u32).map(|i| (i % 227) as u8).collect();
    let placeholder = common::single_file_torrent(
        "data.bin",
        &content,
        32_768,
        "http://127.0.0.1:1/announce",
    );
    let info_bytes = rust_torrent::bencode::raw_dict_value(&placeholder.raw_bytes, b"info")
        .unwrap()
        .unwrap()
        .to_vec();
    let (requester_addr, requester_result, requester_task) =
        common::spawn_metadata_requester(placeholder.clone(), content.clone()).await;
    let (seeder_addr, seeder_task) = common::spawn_seeder(placeholder, content.clone()).await;
    let (tracker_addr, _requests, tracker_task) =
        common::spawn_http_tracker(vec![requester_addr, seeder_addr]).await;
    let tracker_url = format!("http://{tracker_addr}/announce");
    let meta = common::single_file_torrent("data.bin", &content, 32_768, &tracker_url);

    let dir = common::TempDir::new();
    let session = Session::new(SessionConfig::default());
    let id = session.add_torrent(meta, dir.path.clone()).unwrap();
    session
        .wait_for_completion(id, Duration::from_secs(15))
        .await
        .unwrap();
    assert_eq!(session.status(id).unwrap().state, TorrentState::Completed);
    assert_eq!(std::fs::read(dir.path.join("data.bin")).unwrap(), content);

    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let served = loop {
        if let Some(bytes) = requester_result.lock().unwrap().clone() {
            break bytes;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "requester peer did not receive metadata Data and out-of-range Reject"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(served, info_bytes);

    requester_task.abort();
    seeder_task.abort();
    tracker_task.abort();
}

#[tokio::test]
async fn magnet_abandons_peer_stalled_on_wrong_total_size() {
    let content: Vec<u8> = (0..70_000u32).map(|i| (i % 227) as u8).collect();
    let placeholder = common::single_file_torrent(
        "data.bin",
        &content,
        32_768,
        "http://127.0.0.1:1/announce",
    );
    let info_hash = placeholder.info_hash.0;
    let (stall_addr, stall_task) = common::spawn_stall_metadata_peer(info_hash).await;
    let (honest_addr, honest_task) =
        common::spawn_metadata_peer(placeholder, content.clone()).await;
    let (tracker_addr, _requests, tracker_task) =
        common::spawn_http_tracker(vec![stall_addr, honest_addr]).await;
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
    // 首个来源错误宣告 total_size=20000 后停发分片：应在单次尝试超时（6s）后被放弃，
    // 并由诚实 peer 在整体 20s 超时内完成。
    session
        .wait_for_completion(id, Duration::from_secs(20))
        .await
        .unwrap();

    let status = session.status(id).unwrap();
    assert_eq!(status.state, TorrentState::Completed);
    assert_eq!(status.name, "data.bin");
    assert_eq!(std::fs::read(dir.path.join("data.bin")).unwrap(), content);

    stall_task.abort();
    honest_task.abort();
    tracker_task.abort();
}

#[tokio::test]
async fn pause_during_metadata_fetch_aborts_peer_tasks() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use rust_torrent::wire::ext::{
        EXT_HANDSHAKE_ID, ExtendedHandshake, MetadataMessage, UT_METADATA_ID,
    };
    use rust_torrent::wire::{Handshake, Message};

    let content: Vec<u8> = (0..1024u32).map(|i| (i % 251) as u8).collect();
    let placeholder = common::single_file_torrent(
        "data.bin",
        &content,
        16_384,
        "http://127.0.0.1:1/announce",
    );
    let info_hash = placeholder.info_hash.0;
    let info_hex = placeholder.info_hash.to_hex();

    // 卡死的 metadata peer：完成握手与扩展握手、宣告 ut_metadata，但对 metadata
    // 请求永不回复；同时记录客户端是否已发出 metadata 请求、连接是否被客户端关闭。
    let request_seen = Arc::new(AtomicBool::new(false));
    let connection_closed = Arc::new(AtomicBool::new(false));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let peer_addr = listener.local_addr().unwrap();
    let request_seen_server = Arc::clone(&request_seen);
    let closed_server = Arc::clone(&connection_closed);
    let stall_task = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut handshake_buf = [0u8; 68];
        socket.read_exact(&mut handshake_buf).await.unwrap();
        socket
            .write_all(&Handshake::new(info_hash, *b"-RT9007-stallmeta001").encode())
            .await
            .unwrap();
        let ext_handshake = ExtendedHandshake {
            ut_metadata: Some(UT_METADATA_ID),
            ut_pex: None,
            listen_port: None,
        }
        .encode();
        socket
            .write_all(
                &Message::Extended {
                    id: EXT_HANDSHAKE_ID,
                    payload: ext_handshake,
                }
                .encode(),
            )
            .await
            .unwrap();

        let mut len_buf = [0u8; 4];
        loop {
            if socket.read_exact(&mut len_buf).await.is_err() {
                closed_server.store(true, Ordering::SeqCst);
                break;
            }
            let len = u32::from_be_bytes(len_buf) as usize;
            if len == 0 {
                continue;
            }
            let mut body = vec![0u8; len];
            if socket.read_exact(&mut body).await.is_err() {
                closed_server.store(true, Ordering::SeqCst);
                break;
            }
            if let Ok(Message::Extended { id, payload }) = Message::decode(&body) {
                if id == UT_METADATA_ID && MetadataMessage::decode(&payload).is_ok() {
                    request_seen_server.store(true, Ordering::SeqCst);
                }
            }
        }
    });

    let (tracker_addr, _requests, tracker_task) =
        common::spawn_http_tracker(vec![peer_addr]).await;
    let tracker_url = format!("http://{tracker_addr}/announce");
    let encoded_tracker =
        percent_encoding::utf8_percent_encode(&tracker_url, percent_encoding::NON_ALPHANUMERIC)
            .to_string();
    let magnet_uri = format!("magnet:?xt=urn:btih:{info_hex}&dn=data.bin&tr={encoded_tracker}");
    let magnet = MagnetLink::parse(&magnet_uri).unwrap();

    let dir = common::TempDir::new();
    let session = Session::new(SessionConfig::default());
    let id = session.add_magnet(magnet, dir.path.clone()).unwrap();

    // 等待 fetch_metadata 已向卡死 peer 发出 metadata 请求（确认处于拉取阶段）。
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !request_seen.load(Ordering::SeqCst) && std::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        request_seen.load(Ordering::SeqCst),
        "metadata request should be sent before pause"
    );

    // 暂停磁力任务：Drop guard 必须 abort 已建立的 metadata peer 任务并关闭连接。
    session.pause_torrent(id).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !connection_closed.load(Ordering::SeqCst) && std::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        connection_closed.load(Ordering::SeqCst),
        "metadata peer connection must be closed after pausing the magnet task"
    );

    stall_task.abort();
    tracker_task.abort();
}
