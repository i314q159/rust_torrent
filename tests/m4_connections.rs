mod common;

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use tokio::net::TcpListener;

use rust_torrent::session::{AddTorrentOptions, Session, SessionConfig, TorrentState};

fn make_bytes(len: usize, salt: u8) -> Vec<u8> {
    (0..len)
        .map(|index| ((index as u32 % 251) as u8).wrapping_add(salt))
        .collect()
}

/// 启动只统计入站连接数、不实现 BitTorrent 协议的本地监听器：若客户端连接了它，
/// 它会接受连接并保持打开（绝不会提供任何分片），用于检测超出连接上限的 peer 是否被拨号。
async fn spawn_connection_counter() -> (SocketAddr, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let accepted = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&accepted);
    let task = tokio::spawn(async move {
        loop {
            let Ok((socket, _)) = listener.accept().await else {
                break;
            };
            counter.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(async move {
                let _socket = socket;
                tokio::time::sleep(Duration::from_secs(60)).await;
            });
        }
    });
    (addr, accepted, task)
}

/// max_connections = 1 时：即使 tracker 同时返回可用 seeder 与第二个 peer 地址，
/// 客户端也只拨号/连接 1 个 peer（超出上限的地址被截断且从未连接），
/// 并仍能通过这一个 seeder 完成全部下载。
#[tokio::test]
async fn max_connections_one_caps_peers_and_still_completes_download() {
    let data = make_bytes(65_536, 7);
    let placeholder = common::single_file_torrent(
        "capped.bin",
        &data,
        16_384,
        "http://127.0.0.1:1/announce",
    );
    let (seeder_addr, requests, seeder_task) =
        common::spawn_seeder_with_log(placeholder, data.clone()).await;
    let (second_addr, second_accepts, second_task) = spawn_connection_counter().await;
    // peer 列表顺序：[可完成下载的 seeder, 超出上限的第二个地址]。
    let (tracker_addr, _tracker_requests, tracker_task) =
        common::spawn_http_tracker(vec![seeder_addr, second_addr]).await;
    let tracker_url = format!("http://{tracker_addr}/announce");
    let meta = common::single_file_torrent("capped.bin", &data, 16_384, &tracker_url);

    let dir = common::TempDir::new();
    let config = SessionConfig {
        max_connections: 1,
        ..SessionConfig::default()
    };
    let session = Session::new(config);
    let id = session
        .add_torrent_with_options(
            meta,
            AddTorrentOptions {
                save_path: dir.path.clone(),
                file_priorities: Vec::new(),
                start_paused: false,
                ..Default::default()
            },
        )
        .unwrap();

    let mut max_observed_peers = 0usize;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    loop {
        let Some(status) = session.status(id) else {
            panic!("torrent status disappeared");
        };
        max_observed_peers = max_observed_peers.max(status.connected_peers);
        assert!(
            status.connected_peers <= 1,
            "max_connections=1 must cap connected peers, observed {}",
            status.connected_peers
        );
        if status.state == TorrentState::Completed {
            assert_eq!(status.completed_pieces, 4);
            assert!(status.error.is_none(), "{:?}", status.error);
            break;
        }
        if status.state == TorrentState::Failed {
            panic!("download failed under max_connections=1: {:?}", status.error);
        }
        if tokio::time::Instant::now() >= deadline {
            panic!("timed out waiting for completion under max_connections=1");
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    assert!(
        max_observed_peers <= 1,
        "connected peers exceeded max_connections=1: {max_observed_peers}"
    );
    assert_eq!(
        second_accepts.load(Ordering::SeqCst),
        0,
        "peer address beyond max_connections=1 must never be dialed"
    );
    // 仅由唯一被连接的 seeder 提供全部 4 个分片并写出完整文件。
    assert_eq!(
        std::fs::read(dir.path.join("capped.bin")).unwrap(),
        data,
        "downloaded file must match source content"
    );
    let log = requests.lock().unwrap();
    assert!(
        !log.is_empty(),
        "single connected seeder must have served block requests"
    );
    drop(log);

    drop(session);
    seeder_task.abort();
    tracker_task.abort();
    second_task.abort();
}
