mod common;

use std::sync::Arc;
use std::time::Duration;

use rust_torrent::dht::DhtNode;
use rust_torrent::metainfo::MagnetLink;
use rust_torrent::session::{Session, SessionConfig, TorrentState};

fn dht_config(port: u16, bootstrap: std::net::SocketAddr) -> SessionConfig {
    SessionConfig {
        listen_port: port,
        dht_bootstrap: vec![bootstrap],
        ..Default::default()
    }
}

#[tokio::test]
async fn magnet_without_trackers_uses_dht_to_discover_seeder() {
    Session::force_discovery_for_tests();
    Session::set_test_dht_timing(100, 200, 500);

    let bootstrap = Arc::new(DhtNode::bind("127.0.0.1:0".parse().unwrap()).await.unwrap());
    let bootstrap_addr = bootstrap.local_addr();

    let content: Vec<u8> = (0..70_000u32).map(|i| (i % 227) as u8).collect();
    let meta = common::single_file_torrent(
        "data.bin",
        &content,
        32_768,
        "http://127.0.0.1:1/announce",
    );
    let info_hash = meta.info_hash;

    // 种子会话：数据文件已存在，加入后直接做种并通过 DHT announce。
    let seeder_dir = common::TempDir::new();
    std::fs::write(seeder_dir.path.join("data.bin"), &content).unwrap();
    let seeder = Session::new(dht_config(6881, bootstrap_addr));
    let seeder_id = seeder.add_torrent(meta, seeder_dir.path.clone()).unwrap();
    seeder
        .wait_for_completion(seeder_id, Duration::from_secs(10))
        .await
        .unwrap();
    assert_eq!(seeder.status(seeder_id).unwrap().state, TorrentState::Completed);

    // 给 DHT 服务留出 announce 时间（测试时序已缩短为 200 ms）。
    tokio::time::sleep(Duration::from_millis(700)).await;

    let leecher_dir = common::TempDir::new();
    let leecher = Session::new(dht_config(6882, bootstrap_addr));
    let magnet = MagnetLink::parse(&format!("magnet:?xt=urn:btih:{}", info_hash.to_hex())).unwrap();
    let id = leecher.add_magnet(magnet, leecher_dir.path.clone()).unwrap();
    leecher
        .wait_for_completion(id, Duration::from_secs(20))
        .await
        .unwrap();
    assert_eq!(leecher.status(id).unwrap().state, TorrentState::Completed);
    assert_eq!(
        std::fs::read(leecher_dir.path.join("data.bin")).unwrap(),
        content
    );
}

#[tokio::test]
async fn dht_disabled_session_never_queries_dht() {
    Session::force_discovery_for_tests();
    let observer = Arc::new(DhtNode::bind("127.0.0.1:0".parse().unwrap()).await.unwrap());
    let mut config = dht_config(6883, observer.local_addr());
    config.dht_enabled = false;

    let content: Vec<u8> = (0..1024u32).map(|i| (i % 251) as u8).collect();
    let placeholder =
        common::single_file_torrent("data.bin", &content, 16_384, "http://127.0.0.1:1/announce");
    let magnet = MagnetLink::parse(&format!(
        "magnet:?xt=urn:btih:{}",
        placeholder.info_hash.to_hex()
    ))
    .unwrap();

    let dir = common::TempDir::new();
    let session = Session::new(config);
    let id = session.add_magnet(magnet, dir.path.clone()).unwrap();
    let err = session
        .wait_for_completion(id, Duration::from_secs(5))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("no trackers"));
    let snapshot = session.snapshot();
    assert_eq!(snapshot.dht_nodes, 0);
    assert!(snapshot.dht_status.is_some());
}

#[tokio::test]
async fn dht_bootstrap_failure_is_reported_without_failing_task() {
    Session::force_discovery_for_tests();
    Session::set_test_dht_timing(100, 200, 500);
    // 不可达地址（保留 TEST-NET，本地 UDP 无监听）。
    let unreachable: std::net::SocketAddr = "127.0.0.1:1".parse().unwrap();
    let session = Session::new(SessionConfig {
        listen_port: 6884,
        dht_bootstrap: vec![unreachable],
        ..Default::default()
    });
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let snapshot = session.snapshot();
        if snapshot
            .dht_status
            .as_deref()
            .is_some_and(|status| status.contains("引导失败") || status.contains("timed out"))
        {
            break;
        }
        if tokio::time::Instant::now() >= deadline {
            panic!("dht status did not report failure: {:?}", snapshot.dht_status);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}
