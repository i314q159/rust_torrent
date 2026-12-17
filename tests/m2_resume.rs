mod common;

use std::time::{Duration, Instant};

use rust_torrent::session::store::{Persistence, unpack_bitfield};
use rust_torrent::session::{Session, SessionConfig, TorrentId, TorrentState};

async fn wait_until_completed_pieces(
    session: &Session,
    id: TorrentId,
    minimum: u32,
    timeout: Duration,
) {
    let deadline = Instant::now() + timeout;
    loop {
        let status = session.status(id).unwrap();
        if status.completed_pieces >= minimum {
            assert_eq!(
                status.connected_peers, 1,
                "expected the single seeder connection to be counted: {status:?}"
            );
            return;
        }
        if status.state == TorrentState::Failed {
            panic!("download failed: {:?}", status.error);
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {minimum} completed pieces: {status:?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn download_limit_bounds_speed() {
    let content: Vec<u8> = (0..70_000u32).map(|i| (i % 251) as u8).collect();
    let placeholder = common::single_file_torrent(
        "data.bin",
        &content,
        32_768,
        "http://127.0.0.1:1/announce",
    );
    let (seeder_addr, seeder_task) =
        common::spawn_seeder(placeholder, content.clone()).await;
    let (tracker_addr, _requests, tracker_task) =
        common::spawn_http_tracker(vec![seeder_addr]).await;
    let tracker_url = format!("http://{tracker_addr}/announce");
    let meta = common::single_file_torrent("data.bin", &content, 32_768, &tracker_url);

    let dir = common::TempDir::new();
    let config = SessionConfig {
        download_limit: Some(32_768),
        ..SessionConfig::default()
    };
    let session = Session::new(config);
    let start = Instant::now();
    let id = session.add_torrent(meta, dir.path.clone()).unwrap();
    session
        .wait_for_completion(id, Duration::from_secs(15))
        .await
        .unwrap();
    let elapsed = start.elapsed();
    assert!(
        elapsed >= Duration::from_millis(1_500),
        "download was not rate limited enough: {elapsed:?}"
    );
    assert_eq!(session.status(id).unwrap().downloaded, content.len() as u64);
    assert_eq!(std::fs::read(dir.path.join("data.bin")).unwrap(), content);

    seeder_task.abort();
    tracker_task.abort();
}

#[tokio::test]
async fn pause_stops_download_traffic_and_resume_completes() {
    let content: Vec<u8> = (0..70_000u32).map(|i| (i % 241) as u8).collect();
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

    let dir = common::TempDir::new();
    let config = SessionConfig {
        download_limit: Some(32_768),
        ..SessionConfig::default()
    };
    let session = Session::new(config);
    let id = session.add_torrent(meta, dir.path.clone()).unwrap();
    wait_until_completed_pieces(&session, id, 1, Duration::from_secs(10)).await;

    session.pause_torrent(id).unwrap();
    tokio::time::sleep(Duration::from_millis(150)).await;
    let paused = session.status(id).unwrap();
    assert_eq!(paused.state, TorrentState::Paused);
    let downloaded_at_pause = paused.downloaded;
    let requests_at_pause = requests.lock().unwrap().len();

    tokio::time::sleep(Duration::from_millis(400)).await;
    let paused_later = session.status(id).unwrap();
    assert_eq!(paused_later.state, TorrentState::Paused);
    assert_eq!(paused_later.downloaded, downloaded_at_pause);
    assert_eq!(requests.lock().unwrap().len(), requests_at_pause);

    session.resume_torrent(id).unwrap();
    session
        .wait_for_completion(id, Duration::from_secs(15))
        .await
        .unwrap();
    assert_eq!(std::fs::read(dir.path.join("data.bin")).unwrap(), content);

    seeder_task.abort();
    tracker_task.abort();
}

#[tokio::test]
async fn queue_limits_active_downloads() {
    let content_a: Vec<u8> = (0..20_000u32).map(|i| (i % 211) as u8).collect();
    let content_b: Vec<u8> = (0..20_000u32).map(|i| (i % 223) as u8).collect();

    let placeholder_a = common::single_file_torrent(
        "a.bin",
        &content_a,
        16_384,
        "http://127.0.0.1:1/announce",
    );
    let placeholder_b = common::single_file_torrent(
        "b.bin",
        &content_b,
        16_384,
        "http://127.0.0.1:1/announce",
    );
    let (seeder_a, task_a) =
        common::spawn_seeder(placeholder_a, content_a.clone()).await;
    let (seeder_b, task_b) =
        common::spawn_seeder(placeholder_b, content_b.clone()).await;
    let (tracker_a, _ra, tracker_task_a) =
        common::spawn_http_tracker(vec![seeder_a]).await;
    let (tracker_b, _rb, tracker_task_b) =
        common::spawn_http_tracker(vec![seeder_b]).await;
    let meta_a = common::single_file_torrent(
        "a.bin",
        &content_a,
        16_384,
        &format!("http://{tracker_a}/announce"),
    );
    let meta_b = common::single_file_torrent(
        "b.bin",
        &content_b,
        16_384,
        &format!("http://{tracker_b}/announce"),
    );

    let dir_a = common::TempDir::new();
    let dir_b = common::TempDir::new();
    let config = SessionConfig {
        download_limit: Some(32_768),
        max_active_downloads: 1,
        ..SessionConfig::default()
    };
    let session = Session::new(config);
    let id_a = session.add_torrent(meta_a, dir_a.path.clone()).unwrap();
    let id_b = session.add_torrent(meta_b, dir_b.path.clone()).unwrap();

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let snapshot = session.snapshot();
        let states: Vec<TorrentState> = snapshot.torrents.iter().map(|s| s.state).collect();
        if states.contains(&TorrentState::Downloading) {
            assert!(
                states.contains(&TorrentState::Queued),
                "expected one queued torrent, got {states:?}"
            );
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for queue state: {states:?}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    session
        .wait_for_completion(id_a, Duration::from_secs(15))
        .await
        .unwrap();
    session
        .wait_for_completion(id_b, Duration::from_secs(15))
        .await
        .unwrap();
    assert_eq!(std::fs::read(dir_a.path.join("a.bin")).unwrap(), content_a);
    assert_eq!(std::fs::read(dir_b.path.join("b.bin")).unwrap(), content_b);

    task_a.abort();
    task_b.abort();
    tracker_task_a.abort();
    tracker_task_b.abort();
}

#[tokio::test]
async fn restart_restores_resume_progress() {
    let content: Vec<u8> = (0..70_000u32).map(|i| (i % 239) as u8).collect();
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
    let data_dir = common::TempDir::new();
    let save_dir = common::TempDir::new();
    let meta = common::single_file_torrent("data.bin", &content, 32_768, &tracker_url);
    let info_hash = meta.info_hash;

    {
        let session = Session::open(&data_dir.path).unwrap();
        session.set_download_limit(Some(32_768)).unwrap();
        let id = session.add_torrent(meta, save_dir.path.clone()).unwrap();
        wait_until_completed_pieces(&session, id, 1, Duration::from_secs(10)).await;
        session.pause_torrent(id).unwrap();
    }

    let persistence = Persistence::new(&data_dir.path).unwrap();
    let resume = persistence.load_resume(&info_hash).unwrap().unwrap();
    let owned = unpack_bitfield(&resume.owned_bitfield, 3).unwrap();
    assert!(owned.iter().any(|bit| *bit));
    let owned_piece_bytes: u64 = owned
        .iter()
        .enumerate()
        .filter(|(_, bit)| **bit)
        .map(|(index, _)| {
            let start = index as u64 * 32_768;
            (content.len() as u64 - start).min(32_768)
        })
        .sum();
    let requests_before_restart = requests.lock().unwrap().len();

    let session = Session::open(&data_dir.path).unwrap();
    assert_eq!(session.download_limit(), Some(32_768));
    let id = session
        .snapshot()
        .torrents
        .first()
        .expect("restored torrent")
        .id;
    // 暂停状态已持久化：重启后保持 Paused，需显式恢复才继续下载。
    assert_eq!(
        session.status(id).unwrap().state,
        TorrentState::Paused
    );
    session.resume_torrent(id).unwrap();
    session
        .wait_for_completion(id, Duration::from_secs(15))
        .await
        .unwrap();
    assert_eq!(std::fs::read(save_dir.path.join("data.bin")).unwrap(), content);

    let log = requests.lock().unwrap();
    let post_restart_bytes: u64 = log[requests_before_restart..]
        .iter()
        .map(|(_, _, length)| u64::from(*length))
        .sum();
    assert_eq!(
        post_restart_bytes,
        content.len() as u64 - owned_piece_bytes,
        "already-owned pieces should not be downloaded again"
    );
    drop(log);

    seeder_task.abort();
    tracker_task.abort();
}

#[tokio::test]
async fn startup_verification_discards_corrupt_owned_pieces() {
    let content: Vec<u8> = (0..70_000u32).map(|i| (i % 233) as u8).collect();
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
    let data_dir = common::TempDir::new();
    let save_dir = common::TempDir::new();
    let meta = common::single_file_torrent("data.bin", &content, 32_768, &tracker_url);
    let info_hash = meta.info_hash;

    {
        let session = Session::open(&data_dir.path).unwrap();
        session.set_download_limit(Some(32_768)).unwrap();
        let id = session.add_torrent(meta, save_dir.path.clone()).unwrap();
        wait_until_completed_pieces(&session, id, 1, Duration::from_secs(10)).await;
        session.pause_torrent(id).unwrap();
    }

    let persistence = Persistence::new(&data_dir.path).unwrap();
    let resume = persistence.load_resume(&info_hash).unwrap().unwrap();
    let owned = unpack_bitfield(&resume.owned_bitfield, 3).unwrap();
    assert!(owned.iter().any(|bit| *bit));

    // 破坏已写出的文件内容，重启后启动校验应清除受影响的已拥有位并重新下载
    std::fs::write(save_dir.path.join("data.bin"), vec![0u8; content.len()]).unwrap();
    let requests_before_restart = requests.lock().unwrap().len();

    let session = Session::open(&data_dir.path).unwrap();
    let id = session
        .snapshot()
        .torrents
        .first()
        .expect("restored torrent")
        .id;
    assert_eq!(
        session.status(id).unwrap().state,
        TorrentState::Paused
    );
    session.resume_torrent(id).unwrap();
    session
        .wait_for_completion(id, Duration::from_secs(20))
        .await
        .unwrap();
    assert_eq!(std::fs::read(save_dir.path.join("data.bin")).unwrap(), content);

    let log = requests.lock().unwrap();
    let post_restart_bytes: u64 = log[requests_before_restart..]
        .iter()
        .map(|(_, _, length)| u64::from(*length))
        .sum();
    assert_eq!(post_restart_bytes, content.len() as u64);
    drop(log);

    seeder_task.abort();
    tracker_task.abort();
}

/// 把任意短标签填充为 20 字节 peer id（测试用，避免手写定长字面量出错）。
fn test_peer_id(tag: &[u8]) -> [u8; 20] {
    let mut id = [0u8; 20];
    id[..tag.len().min(20)].copy_from_slice(&tag[..tag.len().min(20)]);
    id
}

/// 读取一帧 BT 消息（4 字节长度前缀 + body）；长度 0 视为 KeepAlive。
/// 同时适用于 `TcpStream` 与 `OwnedReadHalf`。
async fn read_test_frame<R>(reader: &mut R) -> Option<rust_torrent::wire::Message>
where
    R: tokio::io::AsyncRead + Unpin,
{
    use tokio::io::AsyncReadExt;
    let mut len_buf = [0u8; 4];
    reader.read_exact(&mut len_buf).await.ok()?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len == 0 {
        return Some(rust_torrent::wire::Message::KeepAlive);
    }
    let mut body = vec![0u8; len];
    reader.read_exact(&mut body).await.ok()?;
    rust_torrent::wire::Message::decode(&body).ok()
}

/// 上传请求假 peer：握手并通告空位图（不向客户端提供分片），主动 Interested 请求上传；
/// 收到客户端 Have(index) 且被 Unchoke 后，在 `start` 通知放行时发送一个块请求，
/// 收到对应 Piece 后把“发出请求→收到 Piece”的耗时写入共享槽。
async fn spawn_upload_requester(
    info_hash: [u8; 20],
    peer_id: [u8; 20],
    index: u32,
    begin: u32,
    length: u32,
    start: Option<std::sync::Arc<tokio::sync::Notify>>,
) -> (
    std::net::SocketAddr,
    std::sync::Arc<std::sync::Mutex<Option<Duration>>>,
    tokio::task::JoinHandle<()>,
) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use rust_torrent::wire::{Handshake, Message};

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let latency = std::sync::Arc::new(std::sync::Mutex::new(None));
    let latency_task = std::sync::Arc::clone(&latency);
    let task = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut hs = [0u8; 68];
        socket.read_exact(&mut hs).await.unwrap();
        socket
            .write_all(&Handshake::new(info_hash, peer_id).encode())
            .await
            .unwrap();
        // 空位图：不提供任何分片，仅作为上传请求方。
        socket
            .write_all(&Message::Bitfield(vec![0u8; 1]).encode())
            .await
            .unwrap();
        // 主动 Interested，请求客户端向我方上传。
        socket
            .write_all(&Message::Interested.encode())
            .await
            .unwrap();

        let mut client_unchoked = false;
        let mut owned = false;
        let mut requested = false;
        let mut request_sent_at: Option<Instant> = None;

        loop {
            let Some(message) = read_test_frame(&mut socket).await else {
                break;
            };
            match message {
                Message::Interested => {
                    // 客户端对我方分片感兴趣（下载方向）：回 Unchoke。
                    let _ = socket.write_all(&Message::Unchoke.encode()).await;
                }
                Message::Unchoke => client_unchoked = true,
                Message::Have(piece) if piece == index => owned = true,
                Message::Piece {
                    index: got_index,
                    begin: got_begin,
                    ..
                } if got_index == index && got_begin == begin => {
                    if let Some(sent_at) = request_sent_at {
                        *latency_task.lock().unwrap() = Some(sent_at.elapsed());
                    }
                    return;
                }
                _ => {}
            }
            if !requested && owned && client_unchoked {
                if let Some(notify) = &start {
                    notify.notified().await;
                }
                requested = true;
                request_sent_at = Some(Instant::now());
                let request = Message::Request {
                    index,
                    begin,
                    length,
                };
                if socket.write_all(&request.encode()).await.is_err() {
                    return;
                }
            }
        }
    });
    (addr, latency, task)
}

/// BF-RATE-01：A 的大上传请求被慢速令牌限速时，事件循环不得被队头阻塞——
/// B 的小请求仍应被快速处理并收到 Piece。
#[tokio::test]
async fn slow_upload_limit_does_not_block_other_peer_events() {
    let content: Vec<u8> = (0..16_384u32).map(|i| (i % 251) as u8).collect();
    let placeholder = common::single_file_torrent(
        "data.bin",
        &content,
        16_384,
        "http://127.0.0.1:1/announce",
    );
    let (seeder_addr, seeder_task) =
        common::spawn_seeder(placeholder.clone(), content.clone()).await;
    let info_hash = placeholder.info_hash.0;

    // A：8192 字节大请求，先进入慢速令牌队列。
    let (a_addr, _a_latency, a_task) = spawn_upload_requester(
        info_hash,
        test_peer_id(b"RT9100-A"),
        0,
        0,
        8192,
        None,
    )
    .await;
    // B：100 字节小请求，由测试在 A 排队后放行。
    let b_go = std::sync::Arc::new(tokio::sync::Notify::new());
    let (b_addr, b_latency, b_task) = spawn_upload_requester(
        info_hash,
        test_peer_id(b"RT9101-B"),
        0,
        0,
        100,
        Some(std::sync::Arc::clone(&b_go)),
    )
    .await;

    let (tracker_addr, _tracker_requests, tracker_task) =
        common::spawn_http_tracker(vec![seeder_addr, a_addr, b_addr]).await;
    let tracker_url = format!("http://{tracker_addr}/announce");
    let meta = common::single_file_torrent("data.bin", &content, 16_384, &tracker_url);

    let dir = common::TempDir::new();
    let config = SessionConfig {
        upload_limit: Some(2_000),
        ..SessionConfig::default()
    };
    let session = Session::new(config);
    let id = session.add_torrent(meta, dir.path.clone()).unwrap();
    session
        .wait_for_completion(id, Duration::from_secs(15))
        .await
        .unwrap();

    // 等待 A 的大请求进入令牌等待，再放行 B。
    tokio::time::sleep(Duration::from_millis(400)).await;
    b_go.notify_one();

    let deadline = Instant::now() + Duration::from_secs(8);
    while b_latency.lock().unwrap().is_none() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let latency = b_latency
        .lock()
        .unwrap()
        .expect("B should receive its Piece despite A's slow upload");
    assert!(
        latency < Duration::from_secs(2),
        "B's small upload must not be blocked behind A's slow request: {latency:?}"
    );

    drop(session);
    seeder_task.abort();
    a_task.abort();
    b_task.abort();
    tracker_task.abort();
}

/// BF-PS-02：上传路径 read_block 失败只跳过该请求，不终止 run_loop；
/// 恢复文件后另一个 peer 的请求仍能成功，证明事件循环存活。
#[tokio::test]
async fn upload_read_failure_is_skipped_without_terminating_loop() {
    let content: Vec<u8> = (0..16_384u32).map(|i| (i % 251) as u8).collect();
    let placeholder = common::single_file_torrent(
        "data.bin",
        &content,
        16_384,
        "http://127.0.0.1:1/announce",
    );
    let (seeder_addr, seeder_task) =
        common::spawn_seeder(placeholder.clone(), content.clone()).await;
    let info_hash = placeholder.info_hash.0;

    let u_go = std::sync::Arc::new(tokio::sync::Notify::new());
    let v_go = std::sync::Arc::new(tokio::sync::Notify::new());
    let (u_addr, _u_latency, u_task) = spawn_upload_requester(
        info_hash,
        test_peer_id(b"RT9102-U"),
        0,
        0,
        100,
        Some(std::sync::Arc::clone(&u_go)),
    )
    .await;
    let (v_addr, v_latency, v_task) = spawn_upload_requester(
        info_hash,
        test_peer_id(b"RT9103-V"),
        0,
        0,
        100,
        Some(std::sync::Arc::clone(&v_go)),
    )
    .await;

    let (tracker_addr, _tracker_requests, tracker_task) =
        common::spawn_http_tracker(vec![seeder_addr, u_addr, v_addr]).await;
    let tracker_url = format!("http://{tracker_addr}/announce");
    let meta = common::single_file_torrent("data.bin", &content, 16_384, &tracker_url);

    let dir = common::TempDir::new();
    let session = Session::new(SessionConfig::default());
    let id = session.add_torrent(meta, dir.path.clone()).unwrap();
    session
        .wait_for_completion(id, Duration::from_secs(15))
        .await
        .unwrap();

    // 用同名目录替换数据文件，使上传 read_block 确定性失败（懒创建存储将缺失文件视为全 0）。
    let data_path = dir.path.join("data.bin");
    std::fs::remove_file(&data_path).unwrap();
    std::fs::create_dir(&data_path).unwrap();

    // U 发起请求：read 失败应被 worker 跳过，事件循环不终止。
    u_go.notify_one();
    tokio::time::sleep(Duration::from_millis(800)).await;

    // 恢复文件；V 随后请求应成功收到 Piece。
    std::fs::remove_dir(&data_path).unwrap();
    std::fs::write(&data_path, &content).unwrap();
    v_go.notify_one();

    let deadline = Instant::now() + Duration::from_secs(8);
    while v_latency.lock().unwrap().is_none() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        v_latency.lock().unwrap().is_some(),
        "V should receive Piece after the earlier upload read failure was skipped"
    );
    let status = session.status(id).unwrap();
    assert_eq!(status.state, TorrentState::Completed);
    assert!(
        status.connected_peers >= 2,
        "run_loop must stay alive and keep peers connected: {status:?}"
    );

    drop(session);
    seeder_task.abort();
    u_task.abort();
    v_task.abort();
    tracker_task.abort();
}

/// BF-PS-01：只发 KeepAlive、不交付 Piece 的 peer 会让在途请求陈旧；周期 tick 驱逐后
/// 该块可被重新请求，下载不被永久阻塞。单 peer 场景下 endgame 不会让该 peer 重复请求
/// 自己在途的块，因此“重新收到 Request”直接证明陈旧请求已被清理。
#[tokio::test]
async fn keepalive_only_peer_stale_request_is_expired_and_redelivered() {
    use std::sync::atomic::{AtomicU32, Ordering};
    use tokio::io::AsyncWriteExt;
    use tokio::net::TcpListener;
    use rust_torrent::wire::{Handshake, Message};

    // 测试 seam：缩短陈旧请求驱逐周期/TTL（进程级环境变量，结束即清理）。
    struct EnvGuard(&'static str);
    impl Drop for EnvGuard {
        fn drop(&mut self) {
            unsafe {
                std::env::remove_var(self.0);
            }
        }
    }
    let _tick_guard = EnvGuard("RUST_TORRENT_STALE_TICK_MS");
    let _ttl_guard = EnvGuard("RUST_TORRENT_STALE_TTL_MS");
    unsafe {
        std::env::set_var("RUST_TORRENT_STALE_TICK_MS", "100");
        std::env::set_var("RUST_TORRENT_STALE_TTL_MS", "500");
    }

    let content: Vec<u8> = (0..16_384u32).map(|i| (i % 251) as u8).collect();
    let placeholder = common::single_file_torrent(
        "data.bin",
        &content,
        16_384,
        "http://127.0.0.1:1/announce",
    );
    let info_hash = placeholder.info_hash.0;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let peer_addr = listener.local_addr().unwrap();
    let request_count = std::sync::Arc::new(AtomicU32::new(0));
    let request_count_server = std::sync::Arc::clone(&request_count);
    let content_server = content.clone();
    let peer_task = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        use tokio::io::AsyncReadExt;
        let mut hs = [0u8; 68];
        socket.read_exact(&mut hs).await.unwrap();
        socket
            .write_all(&Handshake::new(info_hash, test_peer_id(b"RT9104-S")).encode())
            .await
            .unwrap();
        // 初始全量位图（1 片）。
        socket
            .write_all(&Message::Bitfield(vec![0x80]).encode())
            .await
            .unwrap();

        let (mut reader, mut writer) = socket.into_split();
        // 所有写出都经此通道，由唯一 writer 任务串行执行，避免读写 half 借用冲突。
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();
        let writer_task = tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_millis(50));
            loop {
                tokio::select! {
                    maybe = rx.recv() => {
                        match maybe {
                            Some(bytes) => {
                                if writer.write_all(&bytes).await.is_err() {
                                    break;
                                }
                            }
                            None => break,
                        }
                    }
                    _ = ticker.tick() => {
                        // 只发 keepalive，永不主动交付 Piece。
                        if writer.write_all(&[0u8, 0, 0, 0]).await.is_err() {
                            break;
                        }
                    }
                }
            }
        });

        let mut cleared = false;
        let mut redelivered = false;
        loop {
            let Some(message) = read_test_frame(&mut reader).await else {
                break;
            };
            match message {
                Message::Interested => {
                    let _ = tx.send(Message::Unchoke.encode());
                }
                Message::Request {
                    index,
                    begin,
                    length,
                } => {
                    let count = request_count_server.fetch_add(1, Ordering::SeqCst) + 1;
                    if count == 1 && !cleared {
                        cleared = true;
                        // 首个请求后立即发清位位图，使该 peer 不再被选中；
                        // 随后仅靠 keepalive 维持连接。
                        let _ = tx.send(Message::Bitfield(vec![0x00]).encode());
                        // 1.2s 后重新通告全量位图：此时陈旧在途请求应已被周期 tick 驱逐，
                        // 客户端会重新发起 Request。
                        let tx_timer = tx.clone();
                        tokio::spawn(async move {
                            tokio::time::sleep(Duration::from_millis(1_200)).await;
                            let _ = tx_timer.send(Message::Bitfield(vec![0x80]).encode());
                        });
                    } else if count >= 2 && !redelivered {
                        redelivered = true;
                        // 第二个请求（陈旧请求被驱逐后重新发出）：正常交付 Piece。
                        let start = index as usize * 16_384 + begin as usize;
                        let data = content_server[start..start + length as usize].to_vec();
                        let _ = tx.send(
                            Message::Piece {
                                index,
                                begin,
                                data,
                            }
                            .encode(),
                        );
                    }
                }
                _ => {}
            }
        }
        drop(tx);
        writer_task.abort();
    });

    let (tracker_addr, _tracker_requests, tracker_task) =
        common::spawn_http_tracker(vec![peer_addr]).await;
    let tracker_url = format!("http://{tracker_addr}/announce");
    let meta = common::single_file_torrent("data.bin", &content, 16_384, &tracker_url);

    let dir = common::TempDir::new();
    let session = Session::new(SessionConfig::default());
    let id = session.add_torrent(meta, dir.path.clone()).unwrap();

    // 等待首个请求（证明 peer 被选中）。
    let deadline = Instant::now() + Duration::from_secs(5);
    while request_count.load(Ordering::SeqCst) < 1 && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        request_count.load(Ordering::SeqCst) >= 1,
        "stall peer should receive the first request"
    );

    // 等待陈旧请求被驱逐、peer 重新通告位图并交付，最终下载完成。
    session
        .wait_for_completion(id, Duration::from_secs(15))
        .await
        .unwrap();
    assert_eq!(std::fs::read(dir.path.join("data.bin")).unwrap(), content);
    assert!(
        request_count.load(Ordering::SeqCst) >= 2,
        "stale in-flight request must be expired so the block is re-requested"
    );

    drop(session);
    peer_task.abort();
    tracker_task.abort();
}

/// BF-PS-04：慢速下载期间反复 pause/resume，制造代际切换与在途 write/verify
/// spawn_blocking 闭包过期；旧代际闭包必须被门控放弃，新代际最终仍能完成下载。
#[tokio::test]
async fn rapid_pause_resume_during_slow_download_completes() {
    let content: Vec<u8> = (0..98_304u32).map(|i| (i % 241) as u8).collect(); // 3 片 × 32768
    let placeholder = common::single_file_torrent(
        "data.bin",
        &content,
        32_768,
        "http://127.0.0.1:1/announce",
    );
    let (seeder_addr, seeder_task) =
        common::spawn_seeder(placeholder.clone(), content.clone()).await;
    let (tracker_addr, _tracker_requests, tracker_task) =
        common::spawn_http_tracker(vec![seeder_addr]).await;
    let tracker_url = format!("http://{tracker_addr}/announce");
    let meta = common::single_file_torrent("data.bin", &content, 32_768, &tracker_url);

    let dir = common::TempDir::new();
    let config = SessionConfig {
        download_limit: Some(32_768),
        ..SessionConfig::default()
    };
    let session = Session::new(config);
    let id = session.add_torrent(meta, dir.path.clone()).unwrap();

    // 多轮暂停/恢复，覆盖在途写/校验闭包跨越代际的窗口。
    for _ in 0..5 {
        tokio::time::sleep(Duration::from_millis(180)).await;
        session.pause_torrent(id).unwrap();
        tokio::time::sleep(Duration::from_millis(180)).await;
        session.resume_torrent(id).unwrap();
    }

    session
        .wait_for_completion(id, Duration::from_secs(15))
        .await
        .unwrap();
    assert_eq!(std::fs::read(dir.path.join("data.bin")).unwrap(), content);

    drop(session);
    seeder_task.abort();
    tracker_task.abort();
}

