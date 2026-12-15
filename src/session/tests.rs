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

    let (events_tx, mut events_rx) = mpsc::unbounded_channel();
    let handle = peer::spawn_peer(7, addr, info_hash, our_peer_id, 3, events_tx);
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
    session.inner.tasks.lock().unwrap().push(task);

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

    let (events_tx, mut events_rx) = mpsc::unbounded_channel();
    let handle = peer::spawn_peer(9, addr, info_hash, our_peer_id, 4, events_tx);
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
