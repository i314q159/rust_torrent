use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::mpsc;

use super::peer::{self, PeerEvent};
use super::*;
use crate::picker::BlockId;
use crate::wire::{Handshake, Message};

#[test]
fn peer_id_has_expected_prefix_and_is_unique() {
    let first = super::generate_peer_id();
    let second = super::generate_peer_id();
    assert_eq!(&first[..8], b"-RT0100-");
    assert_ne!(first, second);
}

#[test]
fn new_session_has_empty_snapshot() {
    let session = Session::new(SessionConfig::default());
    assert!(session.snapshot().torrents.is_empty());
    assert_eq!(session.status(TorrentId(1)), None);
    assert_eq!(&session.peer_id()[..8], b"-RT0100-");
}

#[test]
fn decode_bitfield_maps_bits_in_network_order() {
    let bits = peer::decode_bitfield(&[0b1010_0000, 0b0100_0000], 10);
    assert_eq!(
        bits,
        vec![
            true, false, true, false, false, false, false, false, false, true
        ]
    );
}

#[tokio::test]
async fn peer_worker_handshakes_and_emits_events() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let info_hash = [0x11u8; 20];
    let our_peer_id = [0x22u8; 20];
    let remote_peer_id = [0x33u8; 20];

    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut handshake_buf = [0u8; 68];
        socket.read_exact(&mut handshake_buf).await.unwrap();
        let client_handshake = Handshake::decode(&handshake_buf).unwrap();
        assert_eq!(client_handshake.info_hash, info_hash);
        assert_eq!(client_handshake.peer_id, our_peer_id);
        socket
            .write_all(&Handshake::new(info_hash, remote_peer_id).encode())
            .await
            .unwrap();

        let mut interested = [0u8; 5];
        socket.read_exact(&mut interested).await.unwrap();
        assert_eq!(interested, [0, 0, 0, 1, 2]);

        socket
            .write_all(&Message::Bitfield(vec![0b1010_0000]).encode())
            .await
            .unwrap();
        socket.write_all(&Message::Unchoke.encode()).await.unwrap();

        let mut request = [0u8; 17];
        socket.read_exact(&mut request).await.unwrap();
        let message = Message::decode(&request[4..]).unwrap();
        assert_eq!(
            message,
            Message::Request {
                index: 2,
                begin: 0,
                length: 16,
            }
        );
        socket
            .write_all(
                &Message::Piece {
                    index: 2,
                    begin: 0,
                    data: vec![1, 2, 3],
                }
                .encode(),
            )
            .await
            .unwrap();
    });

    let (events_tx, mut events_rx) = mpsc::channel(16);
    let handle = peer::spawn_peer(7, addr, info_hash, our_peer_id, 3, events_tx);
    handle.ctrl_tx.send(peer::PeerCommand::Interested).unwrap();
    handle.cmd_tx.send(peer::PeerCommand::Request(BlockId { piece: 2, begin: 0, length: 16 })).await.unwrap();

    let mut bitfield = None;
    let mut unchoked = false;
    let mut block_data = None;
    let mut disconnected = false;
    for _ in 0..4 {
        let event = tokio::time::timeout(Duration::from_secs(5), events_rx.recv())
            .await
            .unwrap()
            .unwrap();
        match event {
            PeerEvent::Bitfield { peer, pieces } => {
                assert_eq!(peer, 7);
                bitfield = Some(pieces);
            }
            PeerEvent::Unchoked { peer } => {
                assert_eq!(peer, 7);
                unchoked = true;
            }
            PeerEvent::Block { peer, block, data } => {
                assert_eq!(peer, 7);
                block_data = Some((block, data));
            }
            PeerEvent::Disconnected { peer, .. } => {
                assert_eq!(peer, 7);
                disconnected = true;
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }
    assert_eq!(bitfield, Some(vec![true, false, true]));
    assert!(unchoked);
    assert_eq!(
        block_data,
        Some((
            BlockId {
                piece: 2,
                begin: 0,
                length: 3,
            },
            vec![1, 2, 3],
        ))
    );
    assert!(disconnected);
    server.await.unwrap();
    handle.task.await.unwrap();
}

#[tokio::test]
async fn dropping_session_aborts_running_tasks() {
    let session = Session::new(SessionConfig::default());
    let task = tokio::spawn(async {
        tokio::time::sleep(Duration::from_secs(3600)).await;
    });
    let abort_handle = task.abort_handle();
    session.inner.tasks.lock().unwrap().insert(TorrentId(99), task);

    drop(session);

    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if abort_handle.is_finished() {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("aborted task should finish promptly");
}

#[test]
fn default_config_has_expected_limits_and_queue_sizes() {
    let config = SessionConfig::default();
    assert_eq!(config.listen_port, DEFAULT_LISTEN_PORT);
    assert_eq!(config.download_limit, None);
    assert_eq!(config.upload_limit, None);
    assert_eq!(config.max_active_downloads, DEFAULT_MAX_ACTIVE_DOWNLOADS);
    assert_eq!(config.max_active_seeds, DEFAULT_MAX_ACTIVE_SEEDS);
}

#[tokio::test]
async fn peer_worker_surfaces_interested_and_request_events() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let info_hash = [0x44u8; 20];
    let our_peer_id = [0x55u8; 20];
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut hs = [0u8; 68];
        socket.read_exact(&mut hs).await.unwrap();
        let handshake = Handshake::decode(&hs).unwrap();
        assert_eq!(handshake.info_hash, info_hash);
        socket
            .write_all(&Handshake::new(info_hash, [0x66u8; 20]).encode())
            .await
            .unwrap();
        let mut interested = [0u8; 5];
        socket.read_exact(&mut interested).await.unwrap();
        socket.write_all(&Message::Interested.encode()).await.unwrap();
        socket
            .write_all(
                &Message::Request {
                    index: 1,
                    begin: 0,
                    length: 16,
                }
                .encode(),
            )
            .await
            .unwrap();
    });

    let (events_tx, mut events_rx) = mpsc::channel(16);
    let handle = peer::spawn_peer(9, addr, info_hash, our_peer_id, 4, events_tx);
    handle.ctrl_tx.send(peer::PeerCommand::Interested).unwrap();
    let mut saw_interested = false;
    let mut saw_request = None;
    for _ in 0..2 {
        let event = tokio::time::timeout(Duration::from_secs(5), events_rx.recv())
            .await
            .unwrap()
            .unwrap();
        match event {
            PeerEvent::Interested { peer } => {
                assert_eq!(peer, 9);
                saw_interested = true;
            }
            PeerEvent::Request {
                peer,
                index,
                begin,
                length,
            } => {
                assert_eq!(peer, 9);
                saw_request = Some((index, begin, length));
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }
    assert!(saw_interested);
    assert_eq!(saw_request, Some((1, 0, 16)));
    server.await.unwrap();
    handle.task.await.unwrap();
}

fn temp_dir(tag: &str) -> std::path::PathBuf {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let path = std::env::temp_dir().join(format!(
        "rust_torrent_session_test_{tag}_{}_{}",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&path).unwrap();
    path
}

fn sample_meta_named(name: &[u8], piece_hash_byte: u8) -> crate::metainfo::TorrentMeta {
    use std::collections::BTreeMap;

    use crate::bencode::{Value, encode};

    let mut info = BTreeMap::new();
    info.insert(b"length".to_vec(), Value::Int(4));
    info.insert(b"name".to_vec(), Value::Bytes(name.to_vec()));
    info.insert(b"piece length".to_vec(), Value::Int(16));
    info.insert(b"pieces".to_vec(), Value::Bytes(vec![piece_hash_byte; 20]));
    let mut root = BTreeMap::new();
    root.insert(b"info".to_vec(), Value::Dict(info));
    crate::metainfo::TorrentMeta::from_bytes(&encode(&Value::Dict(root))).unwrap()
}

fn sample_meta() -> crate::metainfo::TorrentMeta {
    sample_meta_named(b"a.bin", 0)
}

#[tokio::test]
async fn pause_resume_state_transitions() {
    let save_dir = temp_dir("pause_resume");
    let session = Session::new(SessionConfig::default());
    let id = session.add_torrent(sample_meta(), save_dir.clone()).unwrap();
    assert_eq!(session.status(id).unwrap().state, TorrentState::Queued);
    session.pause_torrent(id).unwrap();
    assert_eq!(session.status(id).unwrap().state, TorrentState::Paused);
    session.pause_torrent(id).unwrap();
    assert_eq!(session.status(id).unwrap().state, TorrentState::Paused);
    session.resume_torrent(id).unwrap();
    assert_eq!(session.status(id).unwrap().state, TorrentState::Queued);
    assert!(matches!(
        session.pause_torrent(TorrentId(999)),
        Err(SessionError::UnknownTorrent(TorrentId(999)))
    ));
    assert!(matches!(
        session.resume_torrent(TorrentId(999)),
        Err(SessionError::UnknownTorrent(TorrentId(999)))
    ));
    let _ = std::fs::remove_dir_all(&save_dir);
}

#[tokio::test]
async fn open_loads_persisted_config_and_torrent() {
    let data_dir = temp_dir("open_data");
    let save_dir = temp_dir("open_save");
    let persistence = store::Persistence::new(&data_dir).unwrap();
    let config = SessionConfig {
        listen_port: 7777,
        download_limit: Some(2048),
        upload_limit: Some(1024),
        max_active_downloads: 1,
        max_active_seeds: 2,
        ..SessionConfig::default()
    };
    persistence.save_config(&config).unwrap();
    let meta = sample_meta();
    persistence.save_torrent(&meta).unwrap();
    let resume = store::ResumeData {
        version: store::RESUME_VERSION,
        info_hash: meta.info_hash.to_hex(),
        save_path: save_dir.clone(),
        owned_bitfield: store::pack_bitfield(&[false]),
        files: Vec::new(),
        file_priorities: Vec::new(),
        paused: false,
        category: None,
        tags: Vec::new(),
        stats: super::stats::TaskStats::default(),
    };
    persistence.save_resume(&resume).unwrap();

    let session = Session::open(&data_dir).unwrap();
    assert_eq!(session.download_limit(), Some(2048));
    assert_eq!(session.upload_limit(), Some(1024));
    let snapshot = session.snapshot();
    assert_eq!(snapshot.torrents.len(), 1);
    assert_eq!(snapshot.torrents[0].name, "a.bin");
    let _ = std::fs::remove_dir_all(&data_dir);
    let _ = std::fs::remove_dir_all(&save_dir);
}

#[tokio::test]
async fn set_limits_updates_config_and_persists_to_disk() {
    let data_dir = temp_dir("limits_data");
    let session = Session::open(&data_dir).unwrap();
    session.set_download_limit(Some(1234)).unwrap();
    session.set_upload_limit(Some(5678)).unwrap();
    assert_eq!(session.download_limit(), Some(1234));
    assert_eq!(session.upload_limit(), Some(5678));
    session.set_download_limit(Some(0)).unwrap();
    assert_eq!(session.download_limit(), None);
    session.set_download_limit(Some(1234)).unwrap();
    drop(session);
    let reloaded = Session::open(&data_dir).unwrap();
    assert_eq!(reloaded.download_limit(), Some(1234));
    assert_eq!(reloaded.upload_limit(), Some(5678));
    let _ = std::fs::remove_dir_all(&data_dir);
}

#[tokio::test]
async fn open_skips_torrent_when_resume_is_missing() {
    let data_dir = temp_dir("missing_resume");
    let persistence = store::Persistence::new(&data_dir).unwrap();
    persistence.save_torrent(&sample_meta()).unwrap();
    let session = Session::open(&data_dir).unwrap();
    assert!(session.snapshot().torrents.is_empty());
    let errors = session.load_errors();
    assert_eq!(errors.len(), 1);
    assert!(errors[0].contains("missing resume data"), "{errors:?}");
    let _ = std::fs::remove_dir_all(&data_dir);
}

#[tokio::test]
async fn open_skips_corrupt_resume_and_loads_valid_torrent() {
    let data_dir = temp_dir("corrupt_resume");
    let valid_save = temp_dir("corrupt_resume_valid_save");
    let bad_save = temp_dir("corrupt_resume_bad_save");
    let persistence = store::Persistence::new(&data_dir).unwrap();
    let valid = sample_meta_named(b"valid.bin", 0);
    let bad = sample_meta_named(b"bad.bin", 1);
    persistence.save_torrent(&valid).unwrap();
    persistence.save_torrent(&bad).unwrap();
    persistence
        .save_resume(&store::ResumeData {
            version: store::RESUME_VERSION,
            info_hash: valid.info_hash.to_hex(),
            save_path: valid_save.clone(),
            owned_bitfield: store::pack_bitfield(&[false]),
            files: Vec::new(),
            file_priorities: Vec::new(),
            paused: false,
            category: None,
            tags: Vec::new(),
            stats: super::stats::TaskStats::default(),
        })
        .unwrap();
    std::fs::write(
        persistence.resume_path(&bad.info_hash),
        "{not valid json",
    )
    .unwrap();

    let session = Session::open(&data_dir).unwrap();
    let snapshot = session.snapshot();
    assert_eq!(snapshot.torrents.len(), 1);
    assert_eq!(snapshot.torrents[0].name, "valid.bin");
    let errors = session.load_errors();
    assert_eq!(errors.len(), 1);
    assert!(errors[0].contains(&bad.info_hash.to_hex()), "{errors:?}");
    drop(session);
    let _ = std::fs::remove_dir_all(&data_dir);
    let _ = std::fs::remove_dir_all(&valid_save);
    let _ = std::fs::remove_dir_all(&bad_save);
}

#[tokio::test]
async fn open_skips_corrupt_torrent_and_loads_valid_torrent() {
    let data_dir = temp_dir("corrupt_torrent");
    let valid_save = temp_dir("corrupt_torrent_valid_save");
    let persistence = store::Persistence::new(&data_dir).unwrap();
    let valid = sample_meta_named(b"valid.bin", 0);
    persistence.save_torrent(&valid).unwrap();
    persistence
        .save_resume(&store::ResumeData {
            version: store::RESUME_VERSION,
            info_hash: valid.info_hash.to_hex(),
            save_path: valid_save.clone(),
            owned_bitfield: store::pack_bitfield(&[false]),
            files: Vec::new(),
            file_priorities: Vec::new(),
            paused: false,
            category: None,
            tags: Vec::new(),
            stats: super::stats::TaskStats::default(),
        })
        .unwrap();
    std::fs::write(
        data_dir.join("torrents").join("broken.torrent"),
        b"this is not valid bencode",
    )
    .unwrap();

    let session = Session::open(&data_dir).unwrap();
    let snapshot = session.snapshot();
    assert_eq!(snapshot.torrents.len(), 1);
    assert_eq!(snapshot.torrents[0].name, "valid.bin");
    let errors = session.load_errors();
    assert_eq!(errors.len(), 1);
    assert!(errors[0].contains("broken.torrent"), "{errors:?}");
    drop(session);
    let _ = std::fs::remove_dir_all(&data_dir);
    let _ = std::fs::remove_dir_all(&valid_save);
}

#[tokio::test]
async fn pause_preserves_latest_progress_and_ignores_late_writes() {
    let save_dir = temp_dir("pause_latest");
    let session = Session::new(SessionConfig::default());
    let id = session.add_torrent(sample_meta(), save_dir.clone()).unwrap();
    let generation = *session.inner.generations.lock().unwrap().get(&id).unwrap();
    if let Some(task) = session.inner.tasks.lock().unwrap().remove(&id) {
        task.abort();
    }
    tokio::task::yield_now().await;
    tokio::task::yield_now().await;
    let mut latest = session.status(id).unwrap();
    latest.state = TorrentState::Downloading;
    latest.downloaded = 1234;
    latest.uploaded = 56;
    latest.completed_pieces = 2;
    latest.connected_peers = 3;
    session.inner.set_status_for(generation, latest.clone());
    session.pause_torrent(id).unwrap();
    let paused = session.status(id).unwrap();
    assert_eq!(paused.state, TorrentState::Paused);
    assert_eq!(paused.downloaded, latest.downloaded);
    assert_eq!(paused.uploaded, latest.uploaded);
    assert_eq!(paused.completed_pieces, latest.completed_pieces);
    assert_eq!(paused.connected_peers, latest.connected_peers);
    let mut late = paused.clone();
    late.state = TorrentState::Completed;
    late.downloaded = 9999;
    session.inner.set_status_for(generation, late);
    let after = session.status(id).unwrap();
    assert_eq!(after.state, TorrentState::Paused);
    assert_eq!(after.downloaded, latest.downloaded);
    let _ = std::fs::remove_dir_all(&save_dir);
}

#[tokio::test]
async fn set_limit_returns_error_when_config_persist_fails() {
    let data_dir = temp_dir("limits_fail");
    let session = Session::open(&data_dir).unwrap();
    let config_path = data_dir.join("config.toml");
    std::fs::remove_file(&config_path).unwrap();
    std::fs::create_dir(&config_path).unwrap();
    assert!(matches!(
        session.set_download_limit(Some(1)),
        Err(SessionError::Store(_))
    ));
    assert_eq!(session.download_limit(), Some(1));
    assert!(matches!(
        session.set_upload_limit(Some(2)),
        Err(SessionError::Store(_))
    ));
    drop(session);
    let _ = std::fs::remove_dir_all(&data_dir);
}

#[tokio::test]
async fn stale_generation_status_writes_are_ignored() {
    let save_dir = temp_dir("stale_generation");
    let session = Session::new(SessionConfig::default());
    let id = session.add_torrent(sample_meta(), save_dir.clone()).unwrap();
    let old_generation = *session.inner.generations.lock().unwrap().get(&id).unwrap();
    session.pause_torrent(id).unwrap();
    assert!(!session.inner.generations.lock().unwrap().contains_key(&id));
    let mut stale = session.status(id).unwrap();
    assert_eq!(stale.state, TorrentState::Paused);
    stale.state = TorrentState::Downloading;
    session.inner.set_status_for(old_generation, stale);
    assert_eq!(session.status(id).unwrap().state, TorrentState::Paused);

    session.resume_torrent(id).unwrap();
    let new_generation = *session.inner.generations.lock().unwrap().get(&id).unwrap();
    assert_ne!(new_generation, old_generation);
    assert_eq!(session.status(id).unwrap().state, TorrentState::Queued);
    let mut stale_after_resume = session.status(id).unwrap();
    stale_after_resume.state = TorrentState::Failed;
    session.inner.set_status_for(old_generation, stale_after_resume);
    assert_eq!(session.status(id).unwrap().state, TorrentState::Queued);
    let _ = std::fs::remove_dir_all(&save_dir);
}

#[test]
fn encode_bitfield_matches_wire_order() {
    assert_eq!(
        peer::encode_bitfield(&[
            true, false, true, false, false, false, false, false, false, true
        ]),
        vec![0b1010_0000, 0b0100_0000]
    );
}

#[tokio::test]
async fn peer_worker_exchanges_extended_messages() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let info_hash = [0x77u8; 20];
    let our_peer_id = [0x88u8; 20];
    let remote_peer_id = [0x99u8; 20];
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut hs = [0u8; 68];
        socket.read_exact(&mut hs).await.unwrap();
        socket
            .write_all(&Handshake::new(info_hash, remote_peer_id).encode())
            .await
            .unwrap();
        let mut interested = [0u8; 5];
        socket.read_exact(&mut interested).await.unwrap();
        socket
            .write_all(
                &Message::Extended {
                    id: 0,
                    payload: b"d1:md11:ut_metadatai3eee".to_vec(),
                }
                .encode(),
            )
            .await
            .unwrap();
        let mut len_buf = [0u8; 4];
        socket.read_exact(&mut len_buf).await.unwrap();
        let len = u32::from_be_bytes(len_buf) as usize;
        let mut body = vec![0u8; len];
        socket.read_exact(&mut body).await.unwrap();
        let message = Message::decode(&body).unwrap();
        assert_eq!(
            message,
            Message::Extended {
                id: 0,
                payload: vec![1, 2, 3],
            }
        );
    });

    let (events_tx, mut events_rx) = mpsc::channel(16);
    let handle = peer::spawn_peer(5, addr, info_hash, our_peer_id, 2, events_tx);
    handle.ctrl_tx.send(peer::PeerCommand::Interested).unwrap();
    handle
        .ctrl_tx
        .send(peer::PeerCommand::Extended {
            id: 0,
            payload: vec![1, 2, 3],
        })
        .unwrap();

    let mut got_extended = false;
    for _ in 0..4 {
        let event = tokio::time::timeout(Duration::from_secs(5), events_rx.recv())
            .await
            .unwrap()
            .unwrap();
        if let PeerEvent::Extended { peer, id, payload } = event {
            assert_eq!(peer, 5);
            assert_eq!(id, 0);
            assert_eq!(payload, b"d1:md11:ut_metadatai3eee");
            got_extended = true;
            break;
        }
    }
    assert!(got_extended);
    server.await.unwrap();
    handle.task.abort();
}

#[tokio::test]
async fn peer_worker_disconnects_on_oversized_extended_payload() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let info_hash = [0xAAu8; 20];
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut hs = [0u8; 68];
        socket.read_exact(&mut hs).await.unwrap();
        socket
            .write_all(&Handshake::new(info_hash, [0xBBu8; 20]).encode())
            .await
            .unwrap();
        let payload = vec![0u8; crate::wire::ext::MAX_EXTENDED_PAYLOAD + 1];
        socket
            .write_all(&Message::Extended { id: 1, payload }.encode())
            .await
            .unwrap();
        // 保持连接直到客户端读完该帧并因超限断开（EOF），避免提前关闭触发 RST。
        let mut sink = Vec::new();
        let _ = socket.read_to_end(&mut sink).await;
    });

    let (events_tx, mut events_rx) = mpsc::channel(16);
    let handle = peer::spawn_peer(11, addr, info_hash, [0xCCu8; 20], 1, events_tx);
    handle.ctrl_tx.send(peer::PeerCommand::Interested).unwrap();
    let mut disconnected = false;
    for _ in 0..4 {
        let event = tokio::time::timeout(Duration::from_secs(5), events_rx.recv())
            .await
            .unwrap()
            .unwrap();
        match event {
            PeerEvent::Extended { .. } => {
                panic!("oversized extended payload must not be emitted as event")
            }
            PeerEvent::Disconnected { peer, reason } => {
                assert_eq!(peer, 11);
                assert!(reason.contains("extended message too large"), "{reason}");
                disconnected = true;
                break;
            }
            _ => {}
        }
    }
    assert!(disconnected);
    server.await.unwrap();
    handle.task.await.unwrap();
}

#[test]
fn add_torrent_with_options_validates_and_honors_start_paused() {
    let save_dir = temp_dir("options_paused");
    let session = Session::new(SessionConfig::default());
    let meta = sample_meta();
    assert!(matches!(
        session.add_torrent_with_options(
            meta.clone(),
            AddTorrentOptions {
                save_path: save_dir.clone(),
                file_priorities: vec![crate::picker::FilePriority::Normal; 2],
                start_paused: false,
                ..Default::default()
            },
        ),
        Err(SessionError::InvalidOptions(_))
    ));

    let id = session
        .add_torrent_with_options(
            meta,
            AddTorrentOptions {
                save_path: save_dir.clone(),
                file_priorities: vec![crate::picker::FilePriority::Skip],
                start_paused: true,
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(session.status(id).unwrap().state, TorrentState::Paused);
    assert!(session.inner.generations.lock().unwrap().get(&id).is_none());
    assert!(session.inner.tasks.lock().unwrap().get(&id).is_none());
    // 全部文件为 Skip 时不创建数据文件。
    assert!(!save_dir.join("a.bin").exists());

    assert!(matches!(
        session.set_file_priorities(TorrentId(999), &[]),
        Err(SessionError::UnknownTorrent(TorrentId(999)))
    ));
    assert!(matches!(
        session.remove_torrent(TorrentId(999), false),
        Err(SessionError::UnknownTorrent(TorrentId(999)))
    ));
    let _ = std::fs::remove_dir_all(&save_dir);
}

#[tokio::test]
async fn set_file_priorities_requires_metadata_for_magnet() {
    let session = Session::new(SessionConfig::default());
    let save_dir = temp_dir("magnet_prio");
    let magnet = crate::metainfo::MagnetLink::parse(
        "magnet:?xt=urn:btih:0102030405060708090a0b0c0d0e0f1011121314&tr=http%3A%2F%2F127.0.0.1%3A1%2Fannounce",
    )
    .unwrap();
    let id = session.add_magnet(magnet, save_dir.clone()).unwrap();
    assert!(matches!(
        session.set_file_priorities(id, &[crate::picker::FilePriority::Normal]),
        Err(SessionError::MetadataUnavailable)
    ));
    let _ = std::fs::remove_dir_all(&save_dir);
}

#[test]
fn save_progress_if_current_skips_stale_or_removed_generation() {
    let data_dir = temp_dir("stale_save_data");
    let save_dir = temp_dir("stale_save_files");
    let session = Session::open(&data_dir).unwrap();
    let meta = sample_meta();
    let info_hash = meta.info_hash;
    let id = session
        .add_torrent_with_options(
            meta,
            AddTorrentOptions {
                save_path: save_dir.clone(),
                file_priorities: vec![crate::picker::FilePriority::Normal],
                start_paused: true,
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(session.status(id).unwrap().state, TorrentState::Paused);
    let (entry_meta, storage) = {
        let entries = session.inner.entries.lock().unwrap();
        let entry = entries.get(&id).unwrap();
        (entry.meta.clone().unwrap(), entry.storage.clone().unwrap())
    };
    let persistence = store::Persistence::new(&data_dir).unwrap();
    let resume_path = persistence.resume_path(&info_hash);
    assert!(resume_path.exists());
    std::fs::remove_file(&resume_path).unwrap();

    // 代际匹配时正常写入（位图与优先级均来自本次调用）。
    session.inner.generations.lock().unwrap().insert(id, 7);
    session
        .inner
        .save_progress_if_current(
            id,
            7,
            &entry_meta,
            &storage,
            &[true],
            &[crate::picker::FilePriority::High],
            false,
        )
        .unwrap();
    let saved = persistence.load_resume(&info_hash).unwrap().unwrap();
    assert_eq!(saved.owned_bitfield, store::pack_bitfield(&[true]));
    assert_eq!(
        saved.file_priorities,
        vec![crate::picker::FilePriority::High.as_u8()]
    );

    // 移除代际（模拟 set_file_priorities / remove_torrent）：旧代际的保存不得再写盘。
    session.inner.generations.lock().unwrap().remove(&id);
    std::fs::remove_file(&resume_path).unwrap();
    session
        .inner
        .save_progress_if_current(
            id,
            7,
            &entry_meta,
            &storage,
            &[true],
            &[crate::picker::FilePriority::Skip],
            false,
        )
        .unwrap();
    assert!(
        !resume_path.exists(),
        "removed generation must not write resume"
    );

    // 新代际已分配时，旧代际的滞后保存同样被跳过；当前代际仍可写。
    session.inner.generations.lock().unwrap().insert(id, 8);
    session
        .inner
        .save_progress_if_current(
            id,
            7,
            &entry_meta,
            &storage,
            &[true],
            &[crate::picker::FilePriority::Skip],
            false,
        )
        .unwrap();
    assert!(
        !resume_path.exists(),
        "stale generation must not write resume"
    );
    session
        .inner
        .save_progress_if_current(
            id,
            8,
            &entry_meta,
            &storage,
            &[false],
            &[crate::picker::FilePriority::Low],
            false,
        )
        .unwrap();
    let saved = persistence.load_resume(&info_hash).unwrap().unwrap();
    assert_eq!(saved.owned_bitfield, store::pack_bitfield(&[false]));
    assert_eq!(
        saved.file_priorities,
        vec![crate::picker::FilePriority::Low.as_u8()]
    );

    // remove_torrent 移除代际并删除 resume 后，旧代际保存不会重建文件。
    session.remove_torrent(id, false).unwrap();
    assert!(!resume_path.exists());
    session
        .inner
        .save_progress_if_current(
            id,
            8,
            &entry_meta,
            &storage,
            &[true],
            &[crate::picker::FilePriority::Normal],
            false,
        )
        .unwrap();
    assert!(
        !resume_path.exists(),
        "removed torrent must not be recreated by stale save"
    );

    let _ = std::fs::remove_dir_all(&data_dir);
    let _ = std::fs::remove_dir_all(&save_dir);
}

#[test]
fn apply_config_returns_internal_error_when_config_lock_poisoned() {
    let data_dir = temp_dir("apply_config_poison");
    let session = std::sync::Arc::new(Session::open(&data_dir).unwrap());
    let poisoned = std::sync::Arc::clone(&session);
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        let _guard = poisoned.inner.config.lock().unwrap();
        panic!("poison config lock");
    }));

    let result = session.apply_config(SessionConfig {
        download_limit: Some(1234),
        ..SessionConfig::default()
    });
    assert!(matches!(result, Err(SessionError::Internal(_))));
    // 锁中毒时不得静默保存默认配置，也不得部分更新限速器。
    assert_eq!(session.download_limit(), None);
    drop(session);
    let _ = std::fs::remove_dir_all(&data_dir);
}

#[test]
fn compute_rate_handles_zero_elapsed_and_delta() {
    assert_eq!(
        details::compute_rate(1000, 2000, Duration::from_secs(2)),
        500
    );
    assert_eq!(
        details::compute_rate(1000, 1000, Duration::from_secs(1)),
        0
    );
    assert_eq!(details::compute_rate(0, 100, Duration::ZERO), 0);
    assert_eq!(
        details::compute_rate(0, 600, Duration::from_secs(6)),
        0,
        "samples older than 5 seconds must reset the rate"
    );
    assert_eq!(details::compute_rate(5000, 1000, Duration::from_secs(1)), 0);
}

fn sample_multifile_meta() -> crate::metainfo::TorrentMeta {
    use std::collections::BTreeMap;

    use crate::bencode::{Value, encode};

    let file = |name: &[u8], length: i64| {
        let mut map = BTreeMap::new();
        map.insert(b"length".to_vec(), Value::Int(length));
        map.insert(
            b"path".to_vec(),
            Value::List(vec![Value::Bytes(name.to_vec())]),
        );
        Value::Dict(map)
    };
    let mut info = BTreeMap::new();
    info.insert(
        b"files".to_vec(),
        Value::List(vec![
            file(b"a.bin", 10),
            file(b"b.bin", 10),
            file(b"c.bin", 12),
        ]),
    );
    info.insert(b"name".to_vec(), Value::Bytes(b"bundle".to_vec()));
    info.insert(b"piece length".to_vec(), Value::Int(16));
    info.insert(b"pieces".to_vec(), Value::Bytes(vec![0u8; 40]));
    let mut root = BTreeMap::new();
    root.insert(b"info".to_vec(), Value::Dict(info));
    crate::metainfo::TorrentMeta::from_bytes(&encode(&Value::Dict(root))).unwrap()
}

#[test]
fn compute_file_downloaded_and_files_for_piece_handle_boundaries() {
    let meta = sample_multifile_meta();
    assert_eq!(meta.total_length, 32);
    assert_eq!(meta.pieces.len(), 2);
    assert_eq!(details::files_for_piece(&meta, 0), vec![(0, 10), (1, 6)]);
    assert_eq!(details::files_for_piece(&meta, 1), vec![(1, 4), (2, 12)]);
    assert!(details::files_for_piece(&meta, 2).is_empty());
    assert_eq!(
        details::compute_file_downloaded(&meta, &[false, false]),
        vec![0, 0, 0]
    );
    assert_eq!(
        details::compute_file_downloaded(&meta, &[true, false]),
        vec![10, 6, 0]
    );
    assert_eq!(
        details::compute_file_downloaded(&meta, &[false, true]),
        vec![0, 4, 12]
    );
    assert_eq!(
        details::compute_file_downloaded(&meta, &[true, true]),
        vec![10, 10, 12]
    );
    // 超出版面长度的位图尾部被忽略。
    assert_eq!(
        details::compute_file_downloaded(&meta, &[true, true, true]),
        vec![10, 10, 12]
    );
}

#[tokio::test]
async fn duplicate_failed_status_writes_emit_single_error_event() {
    let save_dir = temp_dir("failed_event_once");
    let session = Session::new(SessionConfig::default());
    let id = session
        .add_torrent_with_options(
            sample_meta(),
            AddTorrentOptions {
                save_path: save_dir.clone(),
                file_priorities: Vec::new(),
                start_paused: true,
                ..Default::default()
            },
        )
        .unwrap();
    let mut events = session.subscribe_events();
    let generation = 77;
    session.inner.generations.lock().unwrap().insert(id, generation);
    let mut failed = session.status(id).unwrap();
    failed.state = TorrentState::Failed;
    failed.error = Some("boom".to_owned());
    session.inner.set_status_for(generation, failed.clone());
    match events.try_recv() {
        Ok(SessionEvent::Error {
            id: event_id,
            message,
            ..
        }) => {
            assert_eq!(event_id, id);
            assert_eq!(message, "boom");
        }
        other => panic!("expected Error event, got {other:?}"),
    }
    // 相同 Failed 状态重复写入不产生新事件。
    session.inner.set_status_for(generation, failed.clone());
    // Failed 状态下即使其他进度字段变化也不再重复产生 Error。
    let mut failed_again = failed.clone();
    failed_again.uploaded = 99;
    session.inner.set_status_for(generation, failed_again);
    assert!(
        events.try_recv().is_err(),
        "duplicate Failed writes must not emit events"
    );
    // 旧代际写入被忽略且不产生事件。
    let mut stale = failed;
    stale.state = TorrentState::Downloading;
    session
        .inner
        .set_status_for(generation + 1, stale);
    assert!(events.try_recv().is_err());
    let _ = std::fs::remove_dir_all(&save_dir);
}

#[tokio::test]
async fn completed_event_only_emitted_on_downloading_to_completed() {
    let save_dir = temp_dir("completed_event_rule");
    let session = Session::new(SessionConfig::default());
    let id = session
        .add_torrent_with_options(
            sample_meta(),
            AddTorrentOptions {
                save_path: save_dir.clone(),
                file_priorities: Vec::new(),
                start_paused: true,
                ..Default::default()
            },
        )
        .unwrap();
    let mut events = session.subscribe_events();
    let generation = 31;
    session.inner.generations.lock().unwrap().insert(id, generation);

    let mut status = session.status(id).unwrap();
    status.state = TorrentState::Downloading;
    session.inner.set_status_for(generation, status.clone());
    status.state = TorrentState::Completed;
    session.inner.set_status_for(generation, status.clone());
    match events.try_recv() {
        Ok(SessionEvent::Completed { id: event_id, name }) => {
            assert_eq!(event_id, id);
            assert_eq!(name, "a.bin");
        }
        other => panic!("Downloading -> Completed must emit Completed, got {other:?}"),
    }

    // Completed -> Paused -> Queued -> Completed（seeding-only 恢复）不重复产生 Completed。
    session.pause_torrent(id).unwrap();
    assert_eq!(session.status(id).unwrap().state, TorrentState::Paused);
    let mut resumed = session.status(id).unwrap();
    resumed.state = TorrentState::Queued;
    session.inner.set_status(resumed.clone());
    resumed.state = TorrentState::Completed;
    session.inner.set_status(resumed);
    assert!(
        events.try_recv().is_err(),
        "resuming a seeding-only torrent must not emit Completed again"
    );

    // 优先级变更导致重新下载（Queued -> Downloading -> Completed）仍应产生新的 Completed。
    let mut redownload = session.status(id).unwrap();
    redownload.state = TorrentState::Queued;
    session.inner.set_status(redownload.clone());
    redownload.state = TorrentState::Downloading;
    session.inner.set_status(redownload);
    assert!(
        events.try_recv().is_err(),
        "Queued -> Downloading must not emit events"
    );
    let mut finished = session.status(id).unwrap();
    finished.state = TorrentState::Completed;
    session.inner.set_status(finished);
    assert!(
        matches!(
            events.try_recv(),
            Ok(SessionEvent::Completed { id: event_id, .. }) if event_id == id
        ),
        "a fresh download completing again must emit Completed"
    );
    let _ = std::fs::remove_dir_all(&save_dir);
}

#[test]
fn status_and_snapshot_overlay_latest_sampled_rates() {
    let save_dir = temp_dir("status_rates");
    let session = Session::new(SessionConfig::default());
    let id = session
        .add_torrent_with_options(
            sample_meta(),
            AddTorrentOptions {
                save_path: save_dir.clone(),
                file_priorities: Vec::new(),
                start_paused: true,
                ..Default::default()
            },
        )
        .unwrap();
    let _baseline = session.inner.sample_snapshot();
    assert_eq!(session.status(id).unwrap().download_rate, 0);

    let mut status = session.status(id).unwrap();
    status.downloaded = 4096;
    status.uploaded = 1024;
    session.inner.set_status(status);
    std::thread::sleep(Duration::from_millis(20));
    let sampled = session.inner.sample_snapshot();
    let sampled_status = sampled
        .torrents
        .iter()
        .find(|status| status.id == id)
        .expect("sampled status");
    assert!(sampled_status.download_rate > 0, "{sampled_status:?}");
    assert!(sampled_status.upload_rate > 0, "{sampled_status:?}");

    let status = session.status(id).unwrap();
    assert_eq!(status.download_rate, sampled_status.download_rate);
    assert_eq!(status.upload_rate, sampled_status.upload_rate);
    let snapshot = session.snapshot();
    assert_eq!(
        snapshot.torrents[0].download_rate,
        sampled_status.download_rate
    );
    assert_eq!(snapshot.torrents[0].upload_rate, sampled_status.upload_rate);

    // status()/snapshot() 不更新样本时间：无新增字节时下一次采样速率归零。
    let idle = session.inner.sample_snapshot();
    let idle_status = idle
        .torrents
        .iter()
        .find(|status| status.id == id)
        .expect("idle sampled status");
    assert_eq!(idle_status.download_rate, 0);
    assert_eq!(idle_status.upload_rate, 0);
    let _ = std::fs::remove_dir_all(&save_dir);
}

#[test]
fn is_current_generation_matches_only_current_generation() {
    let session = Session::new(SessionConfig::default());
    let id = TorrentId(5);
    assert!(!session.inner.is_current_generation(id, 1));
    session.inner.generations.lock().unwrap().insert(id, 7);
    assert!(session.inner.is_current_generation(id, 7));
    assert!(!session.inner.is_current_generation(id, 8));
    assert!(!session.inner.is_current_generation(TorrentId(6), 7));
    session.inner.generations.lock().unwrap().remove(&id);
    assert!(!session.inner.is_current_generation(id, 7));
}

#[test]
fn parse_add_source_handles_magnet_url_and_invalid_input() {
    let uri = "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=demo";
    let expected = MagnetLink::parse(uri).unwrap();
    assert_eq!(
        parse_add_source(uri).unwrap(),
        AddTorrentSource::Magnet(expected)
    );
    let upper = "MAGNET:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567";
    assert!(matches!(
        parse_add_source(&format!(" \t{upper}\n")).unwrap(),
        AddTorrentSource::Magnet(magnet)
            if magnet.info_hash.to_hex() == "0123456789abcdef0123456789abcdef01234567"
    ));
    assert_eq!(
        parse_add_source("  http://example.com/a.torrent  ").unwrap(),
        AddTorrentSource::Url("http://example.com/a.torrent".to_owned())
    );
    assert_eq!(
        parse_add_source("HtTpS://example.com/a.torrent").unwrap(),
        AddTorrentSource::Url("HtTpS://example.com/a.torrent".to_owned())
    );
    let generic = "source must be a magnet link or an http(s) URL";
    assert_eq!(parse_add_source("").unwrap_err(), generic);
    assert_eq!(parse_add_source("   ").unwrap_err(), generic);
    assert_eq!(parse_add_source("ftp://example.com/a.torrent").unwrap_err(), generic);
    assert_eq!(parse_add_source("C:\\files\\a.torrent").unwrap_err(), generic);
    let magnet_error = parse_add_source("magnet:broken").unwrap_err();
    assert!(!magnet_error.is_empty());
    assert_ne!(magnet_error, generic);
}

#[test]
fn inspect_torrent_bytes_parses_metadata_and_rejects_garbage() {
    use std::collections::BTreeMap;

    use sha1::{Digest, Sha1};

    use crate::bencode::{Value, encode};

    let data = b"hello world payload";
    let digest = Sha1::digest(data);
    let mut info = BTreeMap::new();
    info.insert(b"length".to_vec(), Value::Int(data.len() as i64));
    info.insert(b"name".to_vec(), Value::Bytes(b"sample.bin".to_vec()));
    info.insert(b"piece length".to_vec(), Value::Int(16_384));
    info.insert(b"pieces".to_vec(), Value::Bytes(digest.to_vec()));
    let mut root = BTreeMap::new();
    root.insert(
        b"announce".to_vec(),
        Value::Bytes(b"http://tracker.example/announce".to_vec()),
    );
    root.insert(b"info".to_vec(), Value::Dict(info));
    let bytes = encode(&Value::Dict(root));

    let inspection = inspect_torrent_bytes(&bytes).unwrap();
    assert_eq!(inspection.name, "sample.bin");
    assert_eq!(inspection.total_length, data.len() as u64);
    assert_eq!(inspection.piece_length, 16_384);
    assert_eq!(inspection.info_hash.len(), 40);
    assert_eq!(
        inspection.files,
        vec![FilePreview {
            path: "sample.bin".to_owned(),
            length: data.len() as u64,
        }]
    );
    assert_eq!(inspection.trackers, vec!["http://tracker.example/announce".to_owned()]);

    let err = inspect_torrent_bytes(b"garbage").unwrap_err();
    assert!(matches!(err, SessionError::InvalidTorrent(_)), "{err:?}");
}

#[test]
fn client_returns_channel_closed_after_runtime_shutdown() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let client = {
        let _guard = runtime.enter();
        let session = Session::new(SessionConfig::default());
        SessionClient::spawn(session)
    };
    drop(runtime);
    assert!(matches!(
        client.pause(TorrentId(1)),
        Err(SessionError::ChannelClosed)
    ));
    assert!(matches!(
        client.resume(TorrentId(1)),
        Err(SessionError::ChannelClosed)
    ));
    assert!(matches!(
        client.remove(TorrentId(1), false),
        Err(SessionError::ChannelClosed)
    ));
    assert!(matches!(
        client.details(TorrentId(1)),
        Err(SessionError::ChannelClosed)
    ));
    assert!(matches!(
        client.update_config(SessionConfig::default()),
        Err(SessionError::ChannelClosed)
    ));
    assert!(matches!(
        client.inspect_torrent(PathBuf::from("missing.torrent")),
        Err(SessionError::ChannelClosed)
    ));
    assert!(matches!(
        client.add_torrent_file(
            PathBuf::from("missing.torrent"),
            AddTorrentOptions::new(".")
        ),
        Err(SessionError::ChannelClosed)
    ));
    assert!(matches!(
        client.add_torrent_url(
            "http://example.com/x.torrent".to_owned(),
            AddTorrentOptions::new(".")
        ),
        Err(SessionError::ChannelClosed)
    ));
    assert!(matches!(
        client.set_file_priorities(TorrentId(1), vec![crate::picker::FilePriority::Normal]),
        Err(SessionError::ChannelClosed)
    ));
    assert!(matches!(
        client.add_magnet(
            MagnetLink::parse("magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567")
                .unwrap(),
            AddTorrentOptions::new(".")
        ),
        Err(SessionError::ChannelClosed)
    ));
}

#[test]
fn try_send_error_maps_full_to_busy_and_closed_to_channel_closed() {
    use tokio::sync::mpsc;

    let (tx, rx) = mpsc::channel::<u8>(1);
    tx.try_send(1).unwrap();
    let full = tx.try_send(2).unwrap_err();
    let busy = super::client::map_try_send_error(full);
    assert!(matches!(busy, SessionError::Busy), "{busy:?}");
    assert_eq!(busy.to_string(), "session command queue is full");
    drop(rx);
    let closed = tx.try_send(3).unwrap_err();
    assert!(matches!(
        super::client::map_try_send_error(closed),
        SessionError::ChannelClosed
    ));
}

#[tokio::test]
async fn client_add_magnet_honors_options_and_leaves_paused_task_idle() {
    let client = SessionClient::spawn(Session::new(SessionConfig::default()));
    let hash = "0123456789abcdef0123456789abcdef01234567";
    let magnet = MagnetLink::parse(&format!(
        "magnet:?xt=urn:btih:{hash}&tr=http%3A%2F%2F127.0.0.1%3A1%2Fannounce"
    ))
    .unwrap();
    let options = AddTorrentOptions {
        save_path: PathBuf::from("unused-save-dir"),
        file_priorities: Vec::new(),
        start_paused: true,
        ..Default::default()
    };

    // 磁力尚无元数据：非空文件优先级被拒绝且不创建任务。
    let rejected = client
        .add_magnet(
            magnet.clone(),
            AddTorrentOptions {
                file_priorities: vec![crate::picker::FilePriority::Normal],
                ..options.clone()
            },
        )
        .unwrap()
        .await
        .unwrap()
        .unwrap_err();
    assert!(
        matches!(rejected, SessionError::InvalidOptions(_)),
        "{rejected:?}"
    );

    let id = client
        .add_magnet(magnet, options)
        .unwrap()
        .await
        .unwrap()
        .unwrap();
    let mut snapshots = client.snapshot_receiver();
    let wait = async {
        loop {
            if let Some(status) = snapshots
                .borrow_and_update()
                .torrents
                .iter()
                .find(|status| status.id == id)
            {
                if status.state == TorrentState::Paused {
                    return;
                }
            }
            if snapshots.changed().await.is_err() {
                panic!("snapshot channel closed while waiting for paused magnet task");
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(5), wait)
        .await
        .expect("timed out waiting for paused magnet task");

    // 若错误地启动了任务，本地 tracker 连接被拒绝会很快进入 Failed；跨过一次快照发布后仍为 Paused。
    tokio::time::sleep(Duration::from_millis(100)).await;
    tokio::time::timeout(Duration::from_secs(2), snapshots.changed())
        .await
        .expect("timed out waiting for snapshot tick")
        .expect("snapshot channel closed");
    let snapshot = snapshots.borrow_and_update().clone();
    let status = snapshot
        .torrents
        .iter()
        .find(|status| status.id == id)
        .expect("paused magnet status");
    assert_eq!(status.state, TorrentState::Paused);
    assert!(
        status.error.is_none(),
        "paused magnet must not run: {:?}",
        status.error
    );
    assert_eq!(status.completed_pieces, 0);

    let details = client
        .details(id)
        .unwrap()
        .await
        .unwrap()
        .expect("magnet details should exist");
    assert_eq!(details.name, hash);
    assert_eq!(details.info_hash.as_deref(), Some(hash));
    assert!(details.files.is_empty());
}

#[tokio::test]
async fn client_actor_serves_commands_while_url_add_is_in_flight() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let client = SessionClient::spawn(Session::new(SessionConfig::default()));
    let _url_reply = client
        .add_torrent_url(
            format!("http://{addr}/slow.torrent"),
            AddTorrentOptions::new("."),
        )
        .unwrap();
    // 等抓取任务真正连上不回复的服务器，确保 URL 抓取处于进行中。
    let (held_socket, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept())
        .await
        .expect("url fetch task did not connect")
        .expect("accept failed");
    // 旧实现中 actor 会卡在 URL 抓取上；现在 details 必须立即得到处理。
    let details = tokio::time::timeout(
        Duration::from_secs(1),
        client.details(TorrentId(42)).unwrap(),
    )
    .await
    .expect("details timed out while url fetch was in flight")
    .expect("details reply channel dropped");
    assert!(details.is_none());
    drop(held_socket);
    // 不等待抓取结束：测试 runtime 丢弃时中止派生任务。
}

#[tokio::test]
async fn add_magnet_with_options_rejects_priorities_and_honors_start_paused() {
    let session = Session::new(SessionConfig::default());
    let hash_hex = "0123456789abcdef0123456789abcdef01234567";
    let magnet = MagnetLink::parse(&format!(
        "magnet:?xt=urn:btih:{hash_hex}&tr=http%3A%2F%2F127.0.0.1%3A1%2Fannounce"
    ))
    .unwrap();
    let save_dir = PathBuf::from("unused-magnet-save-dir");
    let err = session
        .add_magnet_with_options(
            magnet.clone(),
            AddTorrentOptions {
                save_path: save_dir.clone(),
                file_priorities: vec![crate::picker::FilePriority::Normal],
                start_paused: true,
                ..Default::default()
            },
        )
        .unwrap_err();
    assert!(matches!(err, SessionError::InvalidOptions(_)), "{err:?}");
    assert!(session.snapshot().torrents.is_empty());

    let id = session
        .add_magnet_with_options(
            magnet.clone(),
            AddTorrentOptions {
                save_path: save_dir.clone(),
                file_priorities: Vec::new(),
                start_paused: true,
                ..Default::default()
            },
        )
        .unwrap();
    let status = session.status(id).unwrap();
    assert_eq!(status.state, TorrentState::Paused);
    assert_eq!(status.save_path, save_dir);
    assert!(status.error.is_none());
    let details = session.torrent_details(id).unwrap();
    assert_eq!(details.save_path, save_dir);
    assert!(details.files.is_empty());
    tokio::time::sleep(Duration::from_millis(150)).await;
    let status = session.status(id).unwrap();
    assert_eq!(
        status.state,
        TorrentState::Paused,
        "start_paused magnet must not spawn a task"
    );
    assert!(status.error.is_none());
    assert_eq!(status.completed_pieces, 0);

    let err = session
        .add_magnet_with_options(magnet.clone(), AddTorrentOptions::new("unused"))
        .unwrap_err();
    assert!(matches!(err, SessionError::DuplicateTorrent(found) if found == hash_hex));

    // 旧接口 add_magnet 委托新方法，默认 Queued 并启动任务；末尾不再 await，任务随 runtime 丢弃。
    let other =
        MagnetLink::parse("magnet:?xt=urn:btih:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa").unwrap();
    let other_id = session
        .add_magnet(other, "unused-other-save-dir")
        .unwrap();
    assert_eq!(session.status(other_id).unwrap().state, TorrentState::Queued);
}

#[test]
fn set_metadata_is_gated_by_task_generation() {
    let data_dir = temp_dir("meta_gate_data");
    let save_dir = temp_dir("meta_gate_save");
    let session = Session::open(&data_dir).unwrap();
    let meta = sample_meta();
    let hash_hex = meta.info_hash.to_hex();
    let persistence = store::Persistence::new(&data_dir).unwrap();
    let torrent_path = persistence.torrent_path(&meta.info_hash);
    let resume_path = persistence.resume_path(&meta.info_hash);
    let magnet = MagnetLink::parse(&format!("magnet:?xt=urn:btih:{hash_hex}")).unwrap();
    let id = session
        .add_magnet_with_options(
            magnet,
            AddTorrentOptions {
                save_path: save_dir.clone(),
                file_priorities: Vec::new(),
                start_paused: true,
                ..Default::default()
            },
        )
        .unwrap();
    let mut events = session.subscribe_events();
    let storage = Arc::new(TorrentStorage::open(&meta, &save_dir).unwrap());

    // 1) 无代际（暂停磁力任务）：返回错误，不写 .torrent/.resume，不改条目/详情/状态，不广播事件。
    let err = session
        .inner
        .set_metadata(id, 1, meta.clone(), Arc::clone(&storage))
        .unwrap_err();
    assert!(err.contains("stale"), "{err}");
    assert!(!torrent_path.exists(), "stale set_metadata must not write .torrent");
    assert!(!resume_path.exists(), "stale set_metadata must not write resume");
    let status = session.status(id).unwrap();
    assert_eq!(status.name, hash_hex);
    assert_eq!(status.total_length, 0);
    assert_eq!(status.total_pieces, 0);
    let details = session.torrent_details(id).unwrap();
    assert_eq!(details.name, hash_hex);
    assert!(details.files.is_empty());
    assert!(
        events.try_recv().is_err(),
        "stale set_metadata must not emit MetadataLoaded"
    );

    // 2) 代际不匹配（旧任务滞后完成）：同样无任何副作用。
    session.inner.generations.lock().unwrap().insert(id, 7);
    let err = session
        .inner
        .set_metadata(id, 6, meta.clone(), Arc::clone(&storage))
        .unwrap_err();
    assert!(err.contains("stale"), "{err}");
    assert!(!torrent_path.exists());
    assert!(!resume_path.exists());
    assert_eq!(session.status(id).unwrap().total_length, 0);
    assert!(events.try_recv().is_err());

    // 3) 当前代际且条目/状态存在：正常写持久化、更新条目/详情/状态并广播 MetadataLoaded。
    session
        .inner
        .set_metadata(id, 7, meta.clone(), Arc::clone(&storage))
        .unwrap();
    assert!(torrent_path.exists());
    assert!(resume_path.exists());
    let status = session.status(id).unwrap();
    assert_eq!(status.name, "a.bin");
    assert_eq!(status.total_length, meta.total_length);
    assert_eq!(status.total_pieces, 1);
    assert_eq!(status.selected_length, meta.total_length);
    let details = session.torrent_details(id).unwrap();
    assert_eq!(details.name, "a.bin");
    assert_eq!(details.files.len(), 1);
    assert_eq!(details.files[0].path, "a.bin");
    assert_eq!(
        events.try_recv().unwrap(),
        SessionEvent::MetadataLoaded {
            id,
            name: "a.bin".to_owned()
        }
    );
    assert!(events.try_recv().is_err());

    // 4) 移除后（代际已删除）旧任务再调用 set_metadata：不得重建持久化/条目/状态或事件。
    session.remove_torrent(id, false).unwrap();
    assert!(!torrent_path.exists());
    assert!(!resume_path.exists());
    assert!(matches!(
        events.try_recv(),
        Ok(SessionEvent::Removed { id: removed, .. }) if removed == id
    ));
    let err = session
        .inner
        .set_metadata(id, 7, meta.clone(), Arc::clone(&storage))
        .unwrap_err();
    assert!(err.contains("stale"), "{err}");
    assert!(
        !torrent_path.exists(),
        "removed torrent must not be re-persisted"
    );
    assert!(
        !resume_path.exists(),
        "removed torrent must not recreate resume"
    );
    assert!(session.status(id).is_none());
    assert!(session.torrent_details(id).is_none());
    assert!(session.snapshot().torrents.is_empty());
    assert!(
        events.try_recv().is_err(),
        "removed torrent must not emit MetadataLoaded"
    );

    let _ = std::fs::remove_dir_all(&data_dir);
    let _ = std::fs::remove_dir_all(&save_dir);
}

#[test]
fn add_torrent_with_options_rejects_duplicates_and_keeps_single_entry() {
    let data_dir = temp_dir("dup_data");
    let save_dir = temp_dir("dup_save");
    let session = Session::open(&data_dir).unwrap();
    let meta = sample_meta();
    let options = AddTorrentOptions {
        save_path: save_dir.clone(),
        file_priorities: Vec::new(),
        start_paused: true,
        ..Default::default()
    };
    let first = session
        .add_torrent_with_options(meta.clone(), options.clone())
        .unwrap();
    let mut events = session.subscribe_events();

    // 顺序重复添加同一 .torrent：返回 DuplicateTorrent，不新增条目/状态/事件。
    let err = session
        .add_torrent_with_options(meta.clone(), options.clone())
        .unwrap_err();
    assert!(
        matches!(&err, SessionError::DuplicateTorrent(found) if found == &meta.info_hash.to_hex()),
        "{err:?}"
    );
    assert_eq!(session.snapshot().torrents.len(), 1);
    assert_eq!(session.status(first).unwrap().state, TorrentState::Paused);
    assert_eq!(session.inner.entries.lock().unwrap().len(), 1);
    assert!(
        events.try_recv().is_err(),
        "duplicate add must not emit TorrentAdded"
    );

    // 已有文件任务时添加同 info hash 磁力链接同样被拒绝。
    let magnet =
        MagnetLink::parse(&format!("magnet:?xt=urn:btih:{}", meta.info_hash.to_hex())).unwrap();
    let err = session
        .add_magnet_with_options(
            magnet,
            AddTorrentOptions {
                save_path: save_dir.clone(),
                file_priorities: Vec::new(),
                start_paused: true,
                ..Default::default()
            },
        )
        .unwrap_err();
    assert!(matches!(err, SessionError::DuplicateTorrent(_)), "{err:?}");

    // 先添加磁力任务、再添加同一 info hash 的 .torrent：同样被拒绝。
    let magnet_only = sample_meta_named(b"magnet-first.bin", 9);
    let magnet_only_hex = magnet_only.info_hash.to_hex();
    let magnet_link =
        MagnetLink::parse(&format!("magnet:?xt=urn:btih:{magnet_only_hex}")).unwrap();
    let magnet_id = session
        .add_magnet_with_options(
            magnet_link,
            AddTorrentOptions {
                save_path: save_dir.clone(),
                file_priorities: Vec::new(),
                start_paused: true,
                ..Default::default()
            },
        )
        .unwrap();
    let err = session
        .add_torrent_with_options(magnet_only.clone(), options.clone())
        .unwrap_err();
    assert!(
        matches!(&err, SessionError::DuplicateTorrent(found) if found == &magnet_only_hex),
        "{err:?}"
    );
    assert_eq!(session.snapshot().torrents.len(), 2);
    assert_eq!(session.inner.entries.lock().unwrap().len(), 2);
    assert!(
        session
            .torrent_details(magnet_id)
            .unwrap()
            .files
            .is_empty(),
        "magnet-only entry must be untouched by rejected duplicate"
    );

    // 持久化仍只有单个 .torrent 与 .resume.json，resume 可正常加载。
    let persistence = store::Persistence::new(&data_dir).unwrap();
    let names: Vec<String> = std::fs::read_dir(data_dir.join("torrents"))
        .unwrap()
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        names.iter().filter(|name| name.ends_with(".torrent")).count(),
        1,
        "{names:?}"
    );
    assert_eq!(
        names
            .iter()
            .filter(|name| name.ends_with(".resume.json"))
            .count(),
        1,
        "{names:?}"
    );
    assert!(persistence.load_resume(&meta.info_hash).unwrap().is_some());

    // 存储创建失败时不留下占位条目/状态，修正保存目录后重试成功。
    let blocked = temp_dir("dup_blocked");
    let blocked_file = blocked.join("not-a-dir");
    std::fs::write(&blocked_file, b"x").unwrap();
    let retry_meta = sample_meta_named(b"retry.bin", 5);
    let err = session
        .add_torrent_with_options(
            retry_meta.clone(),
            AddTorrentOptions {
                save_path: blocked_file,
                file_priorities: Vec::new(),
                start_paused: true,
                ..Default::default()
            },
        )
        .unwrap_err();
    assert!(matches!(err, SessionError::Storage(_)), "{err:?}");
    assert_eq!(session.snapshot().torrents.len(), 2);
    assert_eq!(session.inner.entries.lock().unwrap().len(), 2);
    let retry_id = session
        .add_torrent_with_options(retry_meta, options)
        .unwrap();
    assert_eq!(session.status(retry_id).unwrap().state, TorrentState::Paused);
    assert_eq!(session.snapshot().torrents.len(), 3);

    let _ = std::fs::remove_dir_all(&data_dir);
    let _ = std::fs::remove_dir_all(&save_dir);
    let _ = std::fs::remove_dir_all(&blocked);
}

#[test]
fn concurrent_add_torrent_with_options_yields_one_success_and_one_duplicate() {
    let data_dir = temp_dir("race_data");
    let save_dir = temp_dir("race_save");
    let session = Session::open(&data_dir).unwrap();
    for round in 0..4u8 {
        let meta = sample_meta_named(format!("race-{round}.bin").as_bytes(), round);
        let options = AddTorrentOptions {
            save_path: save_dir.clone(),
            file_priorities: Vec::new(),
            start_paused: true,
            ..Default::default()
        };
        let barrier = std::sync::Barrier::new(2);
        let results: Vec<Result<TorrentId, SessionError>> = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..2)
                .map(|_| {
                    scope.spawn(|| {
                        barrier.wait();
                        session.add_torrent_with_options(meta.clone(), options.clone())
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| handle.join().unwrap())
                .collect()
        });
        let ok_count = results.iter().filter(|result| result.is_ok()).count();
        let duplicate_count = results
            .iter()
            .filter(|result| {
                matches!(
                    result,
                    Err(SessionError::DuplicateTorrent(found)) if found == &meta.info_hash.to_hex()
                )
            })
            .count();
        assert_eq!(ok_count, 1, "round {round}: {results:?}");
        assert_eq!(duplicate_count, 1, "round {round}: {results:?}");
    }
    assert_eq!(session.snapshot().torrents.len(), 4);
    assert_eq!(session.inner.entries.lock().unwrap().len(), 4);
    let torrent_count = std::fs::read_dir(data_dir.join("torrents"))
        .unwrap()
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "torrent"))
        .count();
    assert_eq!(torrent_count, 4);

    let _ = std::fs::remove_dir_all(&data_dir);
    let _ = std::fs::remove_dir_all(&save_dir);
}

#[tokio::test]
async fn set_file_priorities_save_failure_restores_live_task() {
    let data_dir = temp_dir("prio_fail_data");
    let save_dir = temp_dir("prio_fail_save");
    let session = Session::open(&data_dir).unwrap();
    let meta = sample_meta();
    let info_hash = meta.info_hash;
    let id = session.add_torrent(meta, save_dir.clone()).unwrap();
    let before_generation = *session.inner.generations.lock().unwrap().get(&id).unwrap();

    // 强制 resume 落盘失败：把 .resume.json 替换为同名非空目录（文件重命名无法覆盖目录）。
    let persistence = store::Persistence::new(&data_dir).unwrap();
    let resume_path = persistence.resume_path(&info_hash);
    assert!(resume_path.exists());
    std::fs::remove_file(&resume_path).unwrap();
    std::fs::create_dir(&resume_path).unwrap();
    std::fs::write(resume_path.join("blocker"), b"x").unwrap();

    let err = session
        .set_file_priorities(id, &[crate::picker::FilePriority::Skip])
        .unwrap_err();
    assert!(matches!(err, SessionError::Store(_)), "{err:?}");

    // 落盘失败：优先级/选择统计保持旧值；状态为 Queued 且旧优先级任务已以新代际重新启动。
    let status = session.status(id).unwrap();
    assert_eq!(status.state, TorrentState::Queued);
    assert!(status.error.is_none());
    assert_eq!(status.selected_length, 4);
    let details = session.torrent_details(id).unwrap();
    assert_eq!(
        details.files[0].priority,
        crate::picker::FilePriority::Normal
    );
    let after_generation = *session.inner.generations.lock().unwrap().get(&id).unwrap();
    assert_ne!(after_generation, before_generation);
    assert!(session.inner.tasks.lock().unwrap().contains_key(&id));

    // 暂停中的任务落盘失败：保持 Paused，不凭空启动任务。
    let paused_dir = temp_dir("prio_fail_paused");
    let paused_meta = sample_meta_named(b"paused.bin", 3);
    let paused_hash = paused_meta.info_hash;
    let paused_id = session
        .add_torrent_with_options(
            paused_meta,
            AddTorrentOptions {
                save_path: paused_dir.clone(),
                file_priorities: Vec::new(),
                start_paused: true,
                ..Default::default()
            },
        )
        .unwrap();
    let paused_resume = persistence.resume_path(&paused_hash);
    assert!(paused_resume.exists());
    std::fs::remove_file(&paused_resume).unwrap();
    std::fs::create_dir(&paused_resume).unwrap();
    let err = session
        .set_file_priorities(paused_id, &[crate::picker::FilePriority::Skip])
        .unwrap_err();
    assert!(matches!(err, SessionError::Store(_)), "{err:?}");
    assert_eq!(
        session.status(paused_id).unwrap().state,
        TorrentState::Paused
    );
    assert!(session.inner.generations.lock().unwrap().get(&paused_id).is_none());
    assert!(session.inner.tasks.lock().unwrap().get(&paused_id).is_none());

    let _ = std::fs::remove_dir_all(&data_dir);
    let _ = std::fs::remove_dir_all(&save_dir);
    let _ = std::fs::remove_dir_all(&paused_dir);
}

#[test]
fn remove_torrent_deletes_files_even_when_persistence_removal_fails() {
    let data_dir = temp_dir("remove_fail_data");
    let save_dir = temp_dir("remove_fail_save");
    let session = Session::open(&data_dir).unwrap();
    let meta = sample_meta();
    let info_hash = meta.info_hash;
    let id = session
        .add_torrent_with_options(
            meta,
            AddTorrentOptions {
                save_path: save_dir.clone(),
                file_priorities: Vec::new(),
                start_paused: true,
                ..Default::default()
            },
        )
        .unwrap();
    let data_file = save_dir.join("a.bin");
    std::fs::write(&data_file, b"payload").unwrap();
    let persistence = store::Persistence::new(&data_dir).unwrap();
    let torrent_path = persistence.torrent_path(&info_hash);
    let resume_path = persistence.resume_path(&info_hash);
    assert!(torrent_path.exists());
    assert!(resume_path.exists());
    // 强制持久化删除失败：把 .torrent 替换为同名非空目录。
    std::fs::remove_file(&torrent_path).unwrap();
    std::fs::create_dir(&torrent_path).unwrap();
    std::fs::write(torrent_path.join("blocker"), b"x").unwrap();
    let mut events = session.subscribe_events();

    let err = session.remove_torrent(id, true).unwrap_err();
    assert!(matches!(err, SessionError::Store(_)), "{err:?}");

    // 内存状态已移除并广播 Removed；持久化删除失败不阻止数据文件删除。
    assert!(session.snapshot().torrents.is_empty());
    assert!(session.status(id).is_none());
    assert!(session.torrent_details(id).is_none());
    assert!(
        matches!(
            events.try_recv(),
            Ok(SessionEvent::Removed { id: removed, .. }) if removed == id
        ),
        "Removed event must still be emitted"
    );
    assert!(
        !data_file.exists(),
        "data files must be deleted even when persistence removal fails"
    );
    assert!(
        !resume_path.exists(),
        "resume file deletion is still attempted after torrent deletion failure"
    );

    let _ = std::fs::remove_dir_all(&data_dir);
    let _ = std::fs::remove_dir_all(&save_dir);
}

#[tokio::test]
async fn resume_torrent_restarts_failed_task_and_clears_error() {
    let save_dir = temp_dir("resume_failed");
    let session = Session::new(SessionConfig::default());
    let id = session.add_torrent(sample_meta(), save_dir.clone()).unwrap();

    // 无 tracker 的任务会很快进入 Failed。
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(status) = session.status(id) {
                if status.state == TorrentState::Failed {
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("torrent without trackers should fail quickly");
    assert!(session.status(id).unwrap().error.is_some());
    let before_generation = *session.inner.generations.lock().unwrap().get(&id).unwrap();

    // Failed 任务可被恢复：清空错误、置为 Queued 并启动新代际任务。
    session.resume_torrent(id).unwrap();
    let resumed = session.status(id).unwrap();
    assert_eq!(resumed.state, TorrentState::Queued);
    assert!(resumed.error.is_none());
    let after_generation = *session.inner.generations.lock().unwrap().get(&id).unwrap();
    assert_ne!(after_generation, before_generation);
    assert!(session.inner.tasks.lock().unwrap().contains_key(&id));

    // 新任务确实再次执行并失败（重试生效）。
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(status) = session.status(id) {
                if status.state == TorrentState::Failed && status.error.is_some() {
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("restarted task should fail again without trackers");

    // 其他状态（Completed）保持空操作：不产生新代际任务。
    {
        let mut statuses = session.inner.statuses.lock().unwrap();
        let status = statuses.get_mut(&id).unwrap();
        status.state = TorrentState::Completed;
        status.error = None;
    }
    let generation_before_noop = *session.inner.generations.lock().unwrap().get(&id).unwrap();
    session.resume_torrent(id).unwrap();
    assert_eq!(session.status(id).unwrap().state, TorrentState::Completed);
    assert_eq!(
        *session.inner.generations.lock().unwrap().get(&id).unwrap(),
        generation_before_noop
    );

    let _ = std::fs::remove_dir_all(&save_dir);
}

#[tokio::test]
async fn idle_peer_receives_periodic_keepalive() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let info_hash = [0x11u8; 20];
    let our_peer_id = [0x22u8; 20];
    let remote_peer_id = [0x33u8; 20];

    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut handshake_buf = [0u8; 68];
        socket.read_exact(&mut handshake_buf).await.unwrap();
        socket
            .write_all(&Handshake::new(info_hash, remote_peer_id).encode())
            .await
            .unwrap();
        // 统计客户端在空闲时主动发来的 keep-alive（4 字节长度前缀为 0）。
        let mut keepalives = 0u32;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(4);
        while keepalives < 2 && tokio::time::Instant::now() < deadline {
            let mut len_buf = [0u8; 4];
            if socket.read_exact(&mut len_buf).await.is_err() {
                break;
            }
            if u32::from_be_bytes(len_buf) == 0 {
                keepalives += 1;
            }
        }
        keepalives
    });

    let (events_tx, mut events_rx) = mpsc::channel(16);
    let timing = peer::PeerTiming {
        read_idle: Duration::from_secs(10),
        write_timeout: Duration::from_secs(2),
        keepalive_interval: Duration::from_millis(150),
    };
    let handle = peer::spawn_peer_with_timing(
        21,
        addr,
        info_hash,
        our_peer_id,
        1,
        events_tx,
        timing,
    );

    let keepalives = tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .expect("server should observe periodic keepalives")
        .unwrap();
    assert!(
        keepalives >= 2,
        "idle peer should receive periodic keepalives, got {keepalives}"
    );

    handle.task.abort();
    let _ = tokio::time::timeout(Duration::from_secs(2), events_rx.recv()).await;
}

#[tokio::test]
async fn peer_that_never_reads_but_sends_keepalive_is_reaped() {
    let info_hash = [0x44u8; 20];
    let our_peer_id = [0x55u8; 20];
    let remote_peer_id = [0x66u8; 20];

    // 64 字节内存管道：服务端握手后只写 keep-alive、从不读取，客户端的 Piece 写会在
    // 缓冲填满后确定性阻塞，从而触发写超时（不依赖真实 TCP 回环的内核缓冲/自动调优）。
    let (client_stream, mut server_stream) = tokio::io::duplex(64);

    let server = tokio::spawn(async move {
        let mut handshake_buf = [0u8; 68];
        server_stream
            .read_exact(&mut handshake_buf)
            .await
            .unwrap();
        server_stream
            .write_all(&Handshake::new(info_hash, remote_peer_id).encode())
            .await
            .unwrap();
        // 对端只发 keep-alive 但从不读取：持续发送 keep-alive 维持客户端读空闲，
        // 随后保持连接，直到客户端因写超时关闭连接。
        let mut ticker = tokio::time::interval(Duration::from_millis(50));
        loop {
            ticker.tick().await;
            if server_stream.write_all(&[0, 0, 0, 0]).await.is_err() {
                break;
            }
        }
    });

    let (events_tx, mut events_rx) = mpsc::channel(16);
    let timing = peer::PeerTiming {
        read_idle: Duration::from_secs(10),
        write_timeout: Duration::from_secs(1),
        keepalive_interval: Duration::from_secs(60),
    };
    let handle = peer::spawn_peer_on_stream_for_test(
        client_stream,
        22,
        info_hash,
        our_peer_id,
        1,
        events_tx,
        timing,
    );
    // 大于管道容量的 Piece 写：服务端不读，写在 64B 缓冲处阻塞直至写超时。
    let big = vec![0xABu8; 4096];
    handle
        .cmd_tx
        .send(peer::PeerCommand::Piece {
            index: 0,
            begin: 0,
            data: big,
        })
        .await
        .unwrap();

    let mut disconnected_reason = None;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_millis(200), events_rx.recv()).await {
            Ok(Some(PeerEvent::Disconnected { reason, .. })) => {
                disconnected_reason = Some(reason);
                break;
            }
            Ok(Some(_)) => {}
            Ok(None) => break,
            Err(_) => {}
        }
    }
    let reason = disconnected_reason
        .expect("peer that never reads must be reaped via write timeout");
    assert!(
        reason.contains("write timed out") || reason.contains("write failed"),
        "unexpected disconnect reason: {reason}"
    );

    handle.task.abort();
    server.abort();
}

// ===================== BF-STORE-02 / BF-STORE-03 持久化容错 =====================

#[tokio::test]
async fn open_with_corrupt_config_falls_back_and_still_loads_torrents() {
    let data_dir = temp_dir("corrupt_config_data");
    let save_dir = temp_dir("corrupt_config_save");
    let persistence = store::Persistence::new(&data_dir).unwrap();

    // 损坏/类型不匹配的 config.toml：TOML 语法错误。
    std::fs::write(persistence.config_path(), "listen_port = = = not valid toml [[[").unwrap();

    // 同时准备一个合法 torrent + resume，验证坏 config 不影响任务库恢复。
    let meta = sample_meta();
    persistence.save_torrent(&meta).unwrap();
    persistence
        .save_resume(&store::ResumeData {
            version: store::RESUME_VERSION,
            info_hash: meta.info_hash.to_hex(),
            save_path: save_dir.clone(),
            owned_bitfield: store::pack_bitfield(&[false]),
            files: Vec::new(),
            file_priorities: Vec::new(),
            paused: false,
            category: None,
            tags: Vec::new(),
            stats: super::stats::TaskStats::default(),
        })
        .unwrap();

    // BF-STORE-02：open 不再因坏 config 整体失败。
    let session = Session::open(&data_dir).expect("corrupt config must not fail open");

    let errors = session.load_errors();
    assert!(
        errors.iter().any(|e| e.contains("config.toml is corrupt")),
        "expected corrupt-config load_error, got {errors:?}"
    );
    assert!(
        errors.iter().any(|e| e.contains("backed up")),
        "expected backup path in load_error, got {errors:?}"
    );

    // 坏文件已备份为 config.toml.corrupt-<ts>。
    let mut backup_found = false;
    for entry in std::fs::read_dir(&data_dir).unwrap().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with("config.toml.corrupt-") {
            backup_found = true;
        }
    }
    assert!(backup_found, "corrupt config must be backed up");

    // 回退默认配置并写回合法 config.toml，仍使用原 data_dir 的 Persistence。
    let reloaded_config = persistence.load_config().unwrap();
    assert!(reloaded_config.is_some(), "default config must be written");

    // torrent/resume 仍被加载。
    assert_eq!(session.snapshot().torrents.len(), 1);
    assert_eq!(session.snapshot().torrents[0].name, "a.bin");

    drop(session);
    let _ = std::fs::remove_dir_all(&data_dir);
    let _ = std::fs::remove_dir_all(&save_dir);
}

#[tokio::test]
async fn corrupt_owned_bitfield_is_reported_not_silently_reset() {
    let data_dir = temp_dir("corrupt_bitfield_data");
    let save_dir = temp_dir("corrupt_bitfield_save");
    let persistence = store::Persistence::new(&data_dir).unwrap();
    let meta = sample_meta();
    persistence.save_torrent(&meta).unwrap();
    // 1 个分片只需要 1 字节（2 个 hex 字符），这里给 2 字节 → 长度不匹配。
    persistence
        .save_resume(&store::ResumeData {
            version: store::RESUME_VERSION,
            info_hash: meta.info_hash.to_hex(),
            save_path: save_dir.clone(),
            owned_bitfield: "0000".to_owned(),
            files: Vec::new(),
            file_priorities: Vec::new(),
            paused: false,
            category: None,
            tags: Vec::new(),
            stats: super::stats::TaskStats::default(),
        })
        .unwrap();

    let session = Session::open(&data_dir).expect("open should tolerate corrupt bitfield");
    let errors = session.load_errors();
    assert!(
        errors.iter().any(|e| e.contains("corrupt owned bitfield")),
        "expected corrupt-bitfield load_error, got {errors:?}"
    );

    // 坏 resume 已备份。
    let mut backup_found = false;
    for entry in std::fs::read_dir(data_dir.join("torrents")).unwrap().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.contains(".resume.json.corrupt-") {
            backup_found = true;
        }
    }
    assert!(backup_found, "corrupt resume must be backed up");

    // 仍按 save_path/优先级加载该 torrent（不整体跳过）。
    assert_eq!(session.snapshot().torrents.len(), 1);
    assert_eq!(session.snapshot().torrents[0].name, "a.bin");

    drop(session);
    let _ = std::fs::remove_dir_all(&data_dir);
    let _ = std::fs::remove_dir_all(&save_dir);
}

#[tokio::test]
async fn load_resume_owned_corrupt_bitfield_records_and_backs_up() {
    let data_dir = temp_dir("runtime_corrupt_bitfield");
    let session = Session::open(&data_dir).unwrap();
    let persistence = store::Persistence::new(&data_dir).unwrap();
    let meta = sample_meta();
    persistence.save_torrent(&meta).unwrap();
    std::fs::write(
        persistence.resume_path(&meta.info_hash),
        serde_json::json!({
            "version": store::RESUME_VERSION,
            "info_hash": meta.info_hash.to_hex(),
            "save_path": std::env::temp_dir(),
            "owned_bitfield": "zz",
            "files": [],
            "file_priorities": []
        })
        .to_string(),
    )
    .unwrap();

    // 运行期加载：损坏位图返回全 false，但必须记录错误并备份，而非静默重置。
    let bits = session
        .inner
        .load_resume_owned(&meta, meta.pieces.len());
    assert_eq!(bits, vec![false; meta.pieces.len()]);
    let errors = session.load_errors();
    assert!(
        errors.iter().any(|e| e.contains("corrupt owned bitfield")),
        "expected runtime load_error, got {errors:?}"
    );
    let mut backup_found = false;
    for entry in std::fs::read_dir(data_dir.join("torrents")).unwrap().flatten() {
        if entry
            .file_name()
            .to_string_lossy()
            .contains(".resume.json.corrupt-")
        {
            backup_found = true;
        }
    }
    assert!(backup_found);
    let _ = std::fs::remove_dir_all(&data_dir);
}

// ===================== BF-SC-01 resume/remove/pause 竞态 =====================

#[tokio::test]
async fn resume_after_remove_does_not_create_ghost_status() {
    let save_dir = temp_dir("resume_after_remove");
    let session = Session::new(SessionConfig::default());
    let id = session.add_torrent(sample_meta(), save_dir.clone()).unwrap();
    session.pause_torrent(id).unwrap();
    assert!(session.status(id).is_some());

    session.remove_torrent(id, false).unwrap();
    assert!(session.status(id).is_none());
    assert!(!session.inner.entries.lock().unwrap().contains_key(&id));

    // remove 之后再 resume：必须返回 UnknownTorrent，且不得重新插入 status（幽灵状态）。
    assert!(matches!(
        session.resume_torrent(id),
        Err(SessionError::UnknownTorrent(_))
    ));
    assert!(session.status(id).is_none());
    assert!(!session.inner.statuses.lock().unwrap().contains_key(&id));
    let _ = std::fs::remove_dir_all(&save_dir);
}

#[tokio::test]
async fn remove_cleans_ghost_status_when_entry_missing() {
    let session = Session::new(SessionConfig::default());
    let id = TorrentId(777);
    // 构造 entry 已缺失但 status 残留的幽灵状态（旧竞态产物）。
    session.inner.statuses.lock().unwrap().insert(
        id,
        TorrentStatus {
            id,
            state: TorrentState::Paused,
            name: "ghost".to_owned(),
            total_length: 0,
            downloaded: 0,
            uploaded: 0,
            total_pieces: 0,
            completed_pieces: 0,
            connected_peers: 0,
            error: None,
            download_rate: 0,
            upload_rate: 0,
            connected_seeds: 0,
            selected_length: 0,
            selected_downloaded: 0,
            save_path: std::path::PathBuf::new(),
            info_hash_v2: None,
            category: None,
            tags: Vec::new(),
            seeding_seconds: 0,
            completed_count: 0,
        },
    );
    assert!(session.inner.statuses.lock().unwrap().contains_key(&id));

    // BF-SC-01：entry 缺失时 remove 仍清理残留 status，返回 Ok 而非 UnknownTorrent。
    session.remove_torrent(id, false).unwrap();
    assert!(!session.inner.statuses.lock().unwrap().contains_key(&id));
    assert!(session.status(id).is_none());

    // 彻底不存在的 id 仍返回 UnknownTorrent。
    assert!(matches!(
        session.remove_torrent(TorrentId(888), false),
        Err(SessionError::UnknownTorrent(_))
    ));
}

#[tokio::test]
async fn resume_racing_remove_leaves_no_status() {
    use std::sync::Arc;
    for round in 0..8u32 {
        let save_dir = temp_dir(&format!("resume_race_remove_{round}"));
        let session = Arc::new(Session::new(SessionConfig::default()));
        let id = session.add_torrent(sample_meta(), save_dir.clone()).unwrap();
        session.pause_torrent(id).unwrap();

        let barrier = Arc::new(tokio::sync::Barrier::new(2));
        let s1 = Arc::clone(&session);
        let b1 = Arc::clone(&barrier);
        let resume_task = tokio::spawn(async move {
            b1.wait().await;
            for _ in 0..120 {
                let _ = s1.resume_torrent(id);
                tokio::task::yield_now().await;
            }
        });
        let s2 = Arc::clone(&session);
        let b2 = Arc::clone(&barrier);
        let remove_task = tokio::spawn(async move {
            b2.wait().await;
            tokio::task::yield_now().await;
            let _ = s2.remove_torrent(id, false);
        });

        tokio::time::timeout(Duration::from_secs(10), async {
            let _ = resume_task.await;
            let _ = remove_task.await;
        })
        .await
        .expect("resume/remove race must finish without deadlock");

        // 稳态不变量：entry 与 status 同时存在或同时缺失，绝不允许幽灵 status。
        let has_entry = session.inner.entries.lock().unwrap().contains_key(&id);
        let has_status = session.inner.statuses.lock().unwrap().contains_key(&id);
        assert_eq!(has_entry, has_status, "round {round}: entry/status mismatch");
        if !has_entry {
            assert!(session.status(id).is_none());
            assert!(matches!(
                session.remove_torrent(id, false),
                Err(SessionError::UnknownTorrent(_))
            ));
        }
        let _ = std::fs::remove_dir_all(&save_dir);
    }
}

#[tokio::test]
async fn resume_racing_pause_does_not_revive_task() {
    use std::sync::Arc;
    for round in 0..8u32 {
        let save_dir = temp_dir(&format!("resume_race_pause_{round}"));
        let session = Arc::new(Session::new(SessionConfig::default()));
        let id = session.add_torrent(sample_meta(), save_dir.clone()).unwrap();
        session.pause_torrent(id).unwrap();

        let barrier = Arc::new(tokio::sync::Barrier::new(2));
        let s1 = Arc::clone(&session);
        let b1 = Arc::clone(&barrier);
        let resume_task = tokio::spawn(async move {
            b1.wait().await;
            for _ in 0..120 {
                let _ = s1.resume_torrent(id);
                tokio::task::yield_now().await;
            }
        });
        let s2 = Arc::clone(&session);
        let b2 = Arc::clone(&barrier);
        let pause_task = tokio::spawn(async move {
            b2.wait().await;
            for _ in 0..60 {
                let _ = s2.pause_torrent(id);
                tokio::task::yield_now().await;
            }
        });

        tokio::time::timeout(Duration::from_secs(10), async {
            let _ = resume_task.await;
            let _ = pause_task.await;
        })
        .await
        .expect("resume/pause race must finish without deadlock");

        // 最终为 Paused 时，tasks 中不得残留该 id 的句柄（暂停不得被竞态复活）。
        if let Some(status) = session.status(id) {
            if status.state == TorrentState::Paused {
                assert!(
                    !session.inner.tasks.lock().unwrap().contains_key(&id),
                    "round {round}: paused torrent has a live task handle"
                );
            }
        }
        let _ = std::fs::remove_dir_all(&save_dir);
    }
}

// ===================== BF-SC-02 spawn 代际/句柄原子化 =====================

#[tokio::test]
async fn concurrent_spawn_task_generation_matches_handle() {
    use std::sync::Arc;
    let save_dir = temp_dir("spawn_generation");
    let session = Arc::new(Session::new(SessionConfig::default()));
    let id = session.add_torrent(sample_meta(), save_dir.clone()).unwrap();
    session.pause_torrent(id).unwrap();
    // 清空初始代际/句柄，从干净状态开始并发 spawn。
    session.inner.generations.lock().unwrap().remove(&id);
    session.inner.tasks.lock().unwrap().remove(&id);

    let threads = 6usize;
    let barrier = Arc::new(tokio::sync::Barrier::new(threads));
    let mut handles = Vec::new();
    for _ in 0..threads {
        let s = Arc::clone(&session);
        let b = Arc::clone(&barrier);
        handles.push(tokio::spawn(async move {
            b.wait().await;
            for _ in 0..20 {
                s.spawn_task(id);
                tokio::task::yield_now().await;
            }
        }));
    }
    tokio::time::timeout(Duration::from_secs(15), async {
        for handle in handles {
            let _ = handle.await;
        }
    })
    .await
    .expect("concurrent spawn must finish");

    // 稳态：恰好一个句柄、一个当前代际；旧句柄已被 abort 替换。
    let generation = *session
        .inner
        .generations
        .lock()
        .unwrap()
        .get(&id)
        .expect("generation must exist");
    assert!(generation >= 1);
    let tasks = session.inner.tasks.lock().unwrap();
    assert_eq!(tasks.len(), 1, "exactly one handle must remain");
    assert!(tasks.contains_key(&id));
    drop(tasks);

    // 暂停能干净中止唯一残留句柄。
    session.pause_torrent(id).unwrap();
    assert!(!session.inner.tasks.lock().unwrap().contains_key(&id));
    let _ = std::fs::remove_dir_all(&save_dir);
}

// ===================== BF-SC-10 失败清理 =====================

#[tokio::test]
async fn failed_persist_cleans_created_files() {
    let data_dir = temp_dir("failed_persist_data");
    let save_dir = temp_dir("failed_persist_save");
    let session = Session::open(&data_dir).unwrap();
    let meta = sample_meta();

    // 用一个目录占用 <hash>.torrent 目标路径，使 save_torrent 的 rename 必然失败。
    let persistence = store::Persistence::new(&data_dir).unwrap();
    let blocked_torrent_path = persistence.torrent_path(&meta.info_hash);
    std::fs::create_dir_all(&blocked_torrent_path).unwrap();

    let data_file = save_dir.join("a.bin");
    let result = session.add_torrent_with_options(
        meta,
        AddTorrentOptions::new(save_dir.clone()),
    );
    assert!(result.is_err(), "persist failure must propagate");
    assert!(
        !data_file.exists(),
        "created data file must be cleaned after persist failure"
    );

    // 失败的 write_atomic 不得残留 .tmp。
    let torrents_dir = data_dir.join("torrents");
    let leftovers: Vec<String> = std::fs::read_dir(&torrents_dir)
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.ends_with(".tmp"))
        .collect();
    assert!(leftovers.is_empty(), "leftover temp files: {leftovers:?}");

    let _ = std::fs::remove_dir_all(&data_dir);
    let _ = std::fs::remove_dir_all(&save_dir);
}

#[tokio::test]
async fn remove_during_metadata_storage_cleans_files() {
    let save_dir = temp_dir("metadata_cleanup_save");
    let session = Session::new(SessionConfig::default());
    let meta = sample_meta();
    let storage = std::sync::Arc::new(
        crate::storage::TorrentStorage::open_selected(&meta, &save_dir, &[true]).unwrap(),
    );
    let data_file = storage.file_paths()[0].clone();
    assert!(data_file.exists(), "open_selected creates the data file");

    // 模拟磁力任务已占代际、但条目已被 remove：代际存在而 entry 缺失。
    let id = TorrentId(4242);
    session.inner.generations.lock().unwrap().insert(id, 7);

    let result = session.inner.set_metadata(id, 7, meta, storage);
    assert!(result.is_err(), "missing entry must be reported");
    assert!(
        !data_file.exists(),
        "orphan metadata storage must be deleted on remove-during-metadata"
    );
    let _ = std::fs::remove_dir_all(&save_dir);
}

#[test]
fn search_plugin_dir_missing_returns_empty_and_logs_warning() {
    let dir = std::env::temp_dir().join(format!(
        "rust_torrent_missing_plugins_{}",
        std::process::id()
    ));
    let session = Session::new(SessionConfig {
        search_plugin_dir: Some(dir.clone()),
        ..SessionConfig::default()
    });
    assert!(
        session.search_plugins().is_empty(),
        "目录不存在时插件列表应为空"
    );
    let warnings: Vec<String> = session
        .logs(0, LogLevel::Warn)
        .into_iter()
        .map(|entry| entry.message)
        .collect();
    assert!(
        warnings
            .iter()
            .any(|message| message.contains("search plugin directory")),
        "目录不存在应记录警告: {warnings:?}"
    );
}

#[test]
fn log_settings_are_persisted_and_old_config_still_loads() {
    let dir = std::env::temp_dir().join(format!(
        "rust_torrent_log_config_{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("create temp dir");

    // 旧版 config.toml（缺少日志相关键）必须仍能加载，且按默认值回填。
    std::fs::write(dir.join("config.toml"), "listen_port = 6881\n").expect("write config");
    let session = Session::open(&dir).expect("open session");
    assert!(!session.config().log_to_file, "旧配置缺省不写日志文件");
    assert_eq!(
        session.config().log_level,
        LogLevel::Info,
        "旧配置缺省 info 级别"
    );

    // 设置后应写入 config.toml。
    session
        .set_log_level(LogLevel::Debug)
        .expect("set log level");
    let text = std::fs::read_to_string(dir.join("config.toml")).expect("read config");
    assert!(
        text.contains("log_level"),
        "config.toml 应记录日志级别: {text}"
    );
    assert!(
        text.contains("debug"),
        "config.toml 应记录 debug 级别: {text}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
