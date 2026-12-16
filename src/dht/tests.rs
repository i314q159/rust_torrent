//! `DhtNode` 扩展能力的本地回环测试（M5 Task 2 模块侧）。
//!
//! 所有用例只连接 `127.0.0.1`，异步等待一律带 ≤15 s 超时；不解析、不访问外网引导域名。

use std::net::SocketAddr;
use std::time::Duration;

use tokio::net::UdpSocket;
use tokio::time::timeout;

use super::*;

const TEST_TIMEOUT: Duration = Duration::from_secs(15);

fn localhost() -> SocketAddr {
    "127.0.0.1:0".parse().expect("valid loopback wildcard address")
}

/// 绑定一个临时 UDP socket 后立即释放，返回其刚占用的回环地址，
/// 作为「确定不可达」的引导目标（端口已关闭，仅用于本地失败路径测试）。
async fn closed_loopback_addr() -> SocketAddr {
    let socket = UdpSocket::bind(localhost())
        .await
        .expect("bind temporary udp socket");
    let addr = socket.local_addr().expect("local addr");
    drop(socket);
    addr
}

#[test]
fn bootstrap_nodes_const_contains_standard_routers() {
    let hosts: Vec<&str> = BOOTSTRAP_NODES.iter().map(|(host, _)| *host).collect();
    assert!(hosts.contains(&"router.bittorrent.com"));
    assert!(hosts.contains(&"dht.transmissionbt.com"));
    assert!(hosts.contains(&"router.utorrent.com"));
    for (_, port) in BOOTSTRAP_NODES {
        assert_eq!(*port, 6881);
    }
}

#[tokio::test]
async fn node_count_is_zero_then_reflects_bootstrap() {
    let target = DhtNode::bind(localhost()).await.expect("bind target");
    let peer = DhtNode::bind(localhost()).await.expect("bind peer");
    assert_eq!(target.node_count(), 0);

    timeout(TEST_TIMEOUT, target.bootstrap(peer.local_addr()))
        .await
        .expect("bootstrap timed out")
        .expect("bootstrap failed");

    // 全新 peer 的路由表为空，bootstrap 只会把响应者 peer 自身加入 target 路由表。
    assert_eq!(target.node_count(), 1);
}

#[tokio::test]
async fn bootstrap_many_concurrently_handles_unreachable_and_reachable() {
    let target = DhtNode::bind(localhost()).await.expect("bind target");
    let good = DhtNode::bind(localhost()).await.expect("bind good node");
    let dead_a = closed_loopback_addr().await;
    let dead_b = closed_loopback_addr().await;

    let addrs = vec![good.local_addr(), dead_a, dead_b];
    let failures = timeout(TEST_TIMEOUT, target.bootstrap_many(&addrs))
        .await
        .expect("bootstrap_many timed out");

    // 两个已关闭端口的地址必须各自记录失败，且不影响可达节点。
    assert_eq!(failures.len(), 2, "expected two failures: {failures:?}");
    for failure in &failures {
        assert!(
            failure.addr == dead_a || failure.addr == dead_b,
            "unexpected failure addr: {}",
            failure.addr
        );
        assert!(!failure.error.is_empty());
    }
    assert!(
        !failures.iter().any(|f| f.addr == good.local_addr()),
        "reachable node must not be reported as failure"
    );
    assert!(target.node_count() >= 1);
}

#[tokio::test]
async fn bootstrap_many_empty_slice_returns_empty() {
    let target = DhtNode::bind(localhost()).await.expect("bind target");
    let failures = target.bootstrap_many(&[]).await;
    assert!(failures.is_empty());
}

#[tokio::test]
async fn publish_peer_is_served_to_remote_get_peers() {
    let publisher = DhtNode::bind(localhost()).await.expect("bind publisher");
    let querier = DhtNode::bind(localhost()).await.expect("bind querier");
    timeout(TEST_TIMEOUT, querier.bootstrap(publisher.local_addr()))
        .await
        .expect("bootstrap timed out")
        .expect("bootstrap failed");

    let info_hash = [0x51u8; 20];
    let advertised: SocketAddr = "127.0.0.1:51001".parse().expect("valid addr");
    publisher.publish_peer(info_hash, advertised);

    let peers = timeout(TEST_TIMEOUT, querier.get_peers(info_hash))
        .await
        .expect("get_peers timed out")
        .expect("get_peers failed");
    assert!(
        peers.contains(&advertised),
        "published peer {advertised} missing from {peers:?}"
    );
}

#[tokio::test]
async fn refresh_buckets_on_empty_table_is_noop() {
    let node = DhtNode::bind(localhost()).await.expect("bind node");
    timeout(TEST_TIMEOUT, node.refresh_buckets())
        .await
        .expect("refresh_buckets timed out");
    assert_eq!(node.node_count(), 0);
}

#[tokio::test]
async fn refresh_buckets_with_many_local_nodes_does_not_panic() {
    let target = DhtNode::bind(localhost()).await.expect("bind target");
    let mut peers = Vec::new();
    for _ in 0..6 {
        peers.push(DhtNode::bind(localhost()).await.expect("bind peer"));
    }
    let addrs: Vec<SocketAddr> = peers.iter().map(DhtNode::local_addr).collect();
    let failures = timeout(TEST_TIMEOUT, target.bootstrap_many(&addrs))
        .await
        .expect("bootstrap_many timed out");
    assert!(failures.is_empty(), "local bootstrap failures: {failures:?}");
    assert!(target.node_count() >= 6);

    // 多个桶/节点存在时，刷新必须在超时内完成且不 panic（并发由 Semaphore(8) 限制）。
    timeout(TEST_TIMEOUT, target.refresh_buckets())
        .await
        .expect("refresh_buckets timed out");
}
