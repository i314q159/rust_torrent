//! M5 Task 1 集成测试：入站 TCP 监听、握手路由、连接上限与端口回退。
//!
//! 全部连接仅指向 127.0.0.1，所有等待均有界（≤20s），临时目录由 [`common::TempDir`] 自动清理。

mod common;

use std::net::SocketAddr;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::task::JoinHandle;

use rust_torrent::session::{Session, SessionConfig, TorrentId, TorrentState};
use rust_torrent::wire::Handshake;

const WAIT_TIMEOUT: Duration = Duration::from_secs(20);

/// 从操作系统获取一个当前空闲的回环端口（仅用于测试，存在极小的重用竞态）。
fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().port()
}

fn config_on(port: u16) -> SessionConfig {
    SessionConfig {
        listen_port: port,
        ..SessionConfig::default()
    }
}

/// 一个已通过 fake seeder 引导下载完成、持续做种的真实 [`Session`]。
struct SeedEnv {
    session: Session,
    /// 仅用于把临时目录的生命周期绑定到 Session：字段本身不读取，
    /// 但必须随结构体存活到 Session drop，避免做种期间目录被提前删除。
    #[allow(dead_code)]
    dir: common::TempDir,
    id: TorrentId,
    /// 监听器实际绑定的端口（可能因回退与请求端口不同）。
    port: u16,
    info_hash: [u8; 20],
    tasks: Vec<JoinHandle<()>>,
}

/// 用 `Session::open` 启动 seeder：预置 `config.toml` 指定端口，再由本地 fake seeder
/// 引导其下载完整内容，使其进入做种状态并保持入站通道存活。
async fn bootstrap_seed(
    content: &[u8],
    piece_len: u32,
    name: &str,
    max_connections: Option<usize>,
) -> SeedEnv {
    let requested_port = free_port();
    let dir = common::TempDir::new();

    let mut config_toml = format!("listen_port = {requested_port}\n");
    if let Some(max) = max_connections {
        config_toml.push_str(&format!("max_connections = {max}\n"));
    }
    std::fs::write(dir.path.join("config.toml"), config_toml).unwrap();

    // 引导用 fake seeder：tracker 只返回它，seeder Session 出站下载完整内容。
    let placeholder =
        common::single_file_torrent(name, content, piece_len, "http://127.0.0.1:1/announce");
    let (fake_addr, fake_task) = common::spawn_seeder(placeholder, content.to_vec()).await;
    let (tracker_addr, _requests, tracker_task) =
        common::spawn_http_tracker(vec![fake_addr]).await;
    let tracker_url = format!("http://{tracker_addr}/announce");
    let meta = common::single_file_torrent(name, content, piece_len, &tracker_url);
    let info_hash = meta.info_hash.0;

    let session = Session::open(&dir.path).expect("Session::open should succeed");
    let port = session.listen_port().expect("seeder listener should be bound");
    assert!(
        (requested_port..=requested_port + 20).contains(&port),
        "seeder bound port {port} outside fallback range from {requested_port}"
    );

    let id = session.add_torrent(meta, dir.path.clone()).unwrap();
    session
        .wait_for_completion(id, WAIT_TIMEOUT)
        .await
        .expect("seeder bootstrap download should complete");
    // 等待出站 fake peer 与状态同步稳定。
    tokio::time::sleep(Duration::from_millis(300)).await;

    SeedEnv {
        session,
        dir,
        id,
        port,
        info_hash,
        tasks: vec![fake_task, tracker_task],
    }
}

async fn wait_for_peer_count_min(
    session: &Session,
    id: TorrentId,
    min: usize,
    timeout: Duration,
) -> usize {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let count = session
            .status(id)
            .map(|status| status.connected_peers)
            .unwrap_or(0);
        if count >= min {
            return count;
        }
        if tokio::time::Instant::now() >= deadline {
            panic!("timed out waiting for connected_peers >= {min}, last={count}");
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn wait_for_peer_count_exact(
    session: &Session,
    id: TorrentId,
    expected: usize,
    timeout: Duration,
) -> usize {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let count = session
            .status(id)
            .map(|status| status.connected_peers)
            .unwrap_or(0);
        if count == expected {
            return count;
        }
        if tokio::time::Instant::now() >= deadline {
            panic!("expected connected_peers={expected}, got {count}");
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// 发送 68 字节握手并保持连接打开，返回已建立的 TCP 流。
async fn connect_with_handshake(
    port: u16,
    info_hash: [u8; 20],
    peer_id: [u8; 20],
) -> TcpStream {
    let mut stream = TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("connect to listener");
    stream
        .write_all(&Handshake::new(info_hash, peer_id).encode())
        .await
        .expect("write handshake");
    stream
}

/// 判定一条裸连接的结局：
/// - `accepted`：服务端回了至少 68 字节本端握手（连接被接受并进入 peer 状态机）；
/// - `closed`：服务端在不回握手的情况下关闭（EOF）；
/// - `timeout`：既无数据也未关闭（异常）。
async fn classify_connection(mut stream: TcpStream) -> &'static str {
    let mut buf = [0u8; 256];
    let mut total = 0usize;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return if total >= 68 { "accepted" } else { "timeout" };
        }
        match tokio::time::timeout(remaining, stream.read(&mut buf)).await {
            Ok(Ok(0)) => return if total >= 68 { "accepted" } else { "closed" },
            Ok(Ok(n)) => {
                total += n;
                if total >= 68 {
                    return "accepted";
                }
            }
            Ok(Err(_)) => return "closed",
            Err(_) => return if total >= 68 { "accepted" } else { "timeout" },
        }
    }
}

/// ① 真实 seeder Session 仅通过入站监听向 leecher 提供分片，leecher 下载完成。
#[tokio::test]
async fn inbound_tcp_peer_completes_download() {
    let content: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();
    let name = "inbound.bin";
    let seed = bootstrap_seed(&content, 32_768, name, None).await;

    // leecher 的 tracker 只返回 seeder 的入站监听端口：所有分片只能经入站连接获得。
    let leecher_port = free_port();
    let leecher_dir = common::TempDir::new();
    let leecher = Session::new(config_on(leecher_port));
    let (tracker_addr, _requests, tracker_task) = common::spawn_http_tracker(vec![
        SocketAddr::from(([127, 0, 0, 1], seed.port)),
    ])
    .await;
    let meta = common::single_file_torrent(
        name,
        &content,
        32_768,
        &format!("http://{tracker_addr}/announce"),
    );
    let leecher_id = leecher.add_torrent(meta, leecher_dir.path.clone()).unwrap();
    leecher
        .wait_for_completion(leecher_id, WAIT_TIMEOUT)
        .await
        .expect("leecher should complete via inbound seeder");

    assert_eq!(
        std::fs::read(leecher_dir.path.join(name)).unwrap(),
        content,
        "downloaded content must match seeder content"
    );
    assert_eq!(seed.session.listen_port(), Some(seed.port));

    // seeder 侧：引导用出站 fake peer 占 1 个，leecher 入站连接应再计 1 个。
    let peers = wait_for_peer_count_min(&seed.session, seed.id, 2, Duration::from_secs(10)).await;
    assert!(peers >= 2, "seeder should count the inbound leecher peer");

    tracker_task.abort();
    for task in seed.tasks {
        task.abort();
    }
    drop(leecher);
    drop(leecher_dir);
}

/// ② 未知 info_hash 的握手连接必须被直接关闭，且不改变任何任务状态。
#[tokio::test]
async fn inbound_connection_with_unknown_info_hash_is_closed() {
    let content = vec![0x5Au8; 64_000];
    let seed = bootstrap_seed(&content, 32_768, "unknown.bin", None).await;
    let before = seed.session.status(seed.id).unwrap().connected_peers;

    let mut stream = connect_with_handshake(
        seed.port,
        [0xDE; 20],
        *b"-RT9009-unknown00001",
    )
    .await;

    // 服务端不写本端握手，直接关闭：客户端读到 EOF（0 字节）。
    let mut buf = [0u8; 64];
    let n = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut buf))
        .await
        .expect("read should not time out")
        .expect("read should not error");
    assert_eq!(n, 0, "unknown info hash must be closed without a handshake reply");

    // 给监听任务一点时间完成关闭与状态同步。
    tokio::time::sleep(Duration::from_millis(200)).await;
    let status = seed.session.status(seed.id).unwrap();
    assert_eq!(status.state, TorrentState::Completed);
    assert_eq!(
        status.connected_peers, before,
        "unknown-hash connection must not register a peer"
    );

    for task in seed.tasks {
        task.abort();
    }
}

/// ③ 入站连接数受 max_connections 截断：上限 3（1 个出站 fake + 2 个入站），
/// 多余连接被关闭。
#[tokio::test]
async fn inbound_respects_max_connections() {
    let content = vec![0x7Au8; 64_000];
    let seed = bootstrap_seed(&content, 32_768, "cap.bin", Some(3)).await;

    // 引导用出站 fake peer 稳定占用 1 个连接槽，使入站可用名额为 max-1=2。
    wait_for_peer_count_exact(&seed.session, seed.id, 1, Duration::from_secs(10)).await;

    // 打开 5 条携带正确 info_hash 的裸连接（源端口各不相同）。
    let mut clients = Vec::new();
    for i in 0..5u32 {
        let mut peer_id = [b'0'; 20];
        peer_id[..15].copy_from_slice(b"-RT900A-inbound");
        peer_id[15..19].copy_from_slice(&i.to_be_bytes());
        peer_id[19] = b'!';
        clients.push(connect_with_handshake(seed.port, seed.info_hash, peer_id).await);
    }

    // 1 个出站 fake peer + 2 个被接受的入站 = 3，达到上限。
    wait_for_peer_count_exact(&seed.session, seed.id, 3, Duration::from_secs(10)).await;
    // 等待通道内剩余连接被处理（超限丢弃）并让被接受连接写出握手。
    tokio::time::sleep(Duration::from_millis(800)).await;

    let mut handles = Vec::new();
    for stream in clients {
        handles.push(tokio::spawn(classify_connection(stream)));
    }
    let mut accepted = 0usize;
    let mut closed = 0usize;
    for handle in handles {
        match handle.await.expect("classify task panicked") {
            "accepted" => accepted += 1,
            "closed" => closed += 1,
            other => panic!("unexpected connection classification: {other}"),
        }
    }
    assert_eq!(accepted, 2, "exactly 2 inbound peers should be accepted");
    assert_eq!(closed, 3, "excess inbound connections should be closed");

    for task in seed.tasks {
        task.abort();
    }
}

/// ④ 配置端口被占用时，监听器回退到下一个可用端口并通过 listen_port() 暴露。
#[tokio::test]
async fn listen_port_falls_back_when_busy() {
    // 占用一个通配端口（与 bind_listener 的 0.0.0.0 绑定一致；std 不设 SO_REUSEADDR，
    // 因此第二次绑定同一端口会失败）。
    let occupier = std::net::TcpListener::bind("0.0.0.0:0").unwrap();
    let occupied_port = occupier.local_addr().unwrap().port();

    // Session::new 不持久化，无需数据目录；仅验证监听端口回退。
    let session = Session::new(SessionConfig {
        listen_port: occupied_port,
        ..SessionConfig::default()
    });

    let actual = session
        .listen_port()
        .expect("listener should bind a fallback port");
    assert_eq!(
        actual, occupied_port + 1,
        "expected fallback to {occupied_port}+1, got {actual}"
    );

    drop(session);
    drop(occupier);
}
