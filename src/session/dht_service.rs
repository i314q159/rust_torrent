//! Session 侧 DHT 服务循环（M5 Task 2 模块侧）。
//!
//! 本文件只负责「[`DhtNode`] 已绑定、`bootstrap_many` 已完成之后」的周期循环：
//!
//! 1. 每个 tick（默认 30 s）：收集需要 peer 的任务 → `get_peers` → IP 过滤/去重 →
//!    经 [`DhtHooks::on_peers`] 交给任务；同时把各任务当前已连接 peer `publish_peer` 回 DHT。
//! 2. 每个 announce 周期（默认 15 min）：对需要 announce 的任务用 [`DhtHooks::listen_port`]
//!    返回的实际监听端口执行 `announce_peer`；端口为 `None`（尚未监听）时跳过。
//! 3. 每个 bucket 刷新周期（默认 5 min）：`refresh_buckets`。
//!
//! 绑定端口、`bootstrap_many`、`dht_status` 状态字符串由后续集成波在
//! `SessionInner::ensure_dht` / `stop_dht` 中完成，本文件不依赖 `SessionInner`，
//! 与 Session 的全部耦合收敛到 [`DhtHooks`] trait，便于在 `src/session/mod.rs` 接线。
//!
//! 循环使用 `tokio::select!` + `tokio::time::interval`；单次 `get_peers`/`announce_peer`
//! 调用由 [`DhtServiceConfig::rpc_timeout`]（默认 5 s）兜底，单轮最多处理
//! [`DhtServiceConfig::max_torrents_per_round`]（默认 20）个任务，每任务最多 publish
//! [`DhtServiceConfig::max_publish_per_torrent`]（默认 50）个已连接地址。
//!
//! 本模块是 M5 Task 2 的「模块侧」交付：`SessionInner::ensure_dht`/`stop_dht` 接线属于
//! 后续集成波，因此在非测试构建中这些 `pub(super)` 项暂时没有调用方；测试模块会实际使用。
//! 接线完成后可移除下面的 `allow(dead_code)`。
#![allow(dead_code)]

use std::collections::HashSet;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tokio::time::{interval, timeout, MissedTickBehavior};

use crate::dht::DhtNode;

/// 单个 torrent 任务在一轮 DHT 处理中的需求快照（由 Session 侧 hooks 构造并按值返回，
/// 保证服务循环在 await RPC 期间不持有任何 Session 锁）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DhtTorrentNeed {
    /// 任务的 info hash（v1 为 20 字节；v2 任务的 DHT 接入在后续任务处理）。
    pub info_hash: [u8; 20],
    /// 是否需要发现新 peer：非 Paused/Failed 且 `connected_peers * 2 < max_connections`。
    pub want_peers: bool,
    /// 是否需要周期性 `announce_peer`：下载中/做种中任务为 true。
    pub announce: bool,
    /// 当前已连接 peer 地址；服务会把它们 `publish_peer` 回 DHT（每任务上限 50）。
    pub connected: Vec<SocketAddr>,
}

/// Session 与 DHT 服务之间的最小耦合面。
///
/// 后续在 `src/session/mod.rs` 为 `SessionInner` 实现该 trait：
/// - [`DhtHooks::list_needs`] 从 `statuses`/`entries` 短暂加锁克隆出需求快照；
/// - [`DhtHooks::on_peers`] 把地址投递到对应 torrent 任务的统一 peer 提示入口；
/// - [`DhtHooks::peer_allowed`] 委托 `SessionInner::peer_allowed`（Task 11 接入真实过滤）；
/// - [`DhtHooks::listen_port`] 返回 `bound_port`（实际监听端口）。
pub(super) trait DhtHooks: Send + Sync + 'static {
    /// 列出当前需要 DHT 处理的任务；服务单轮最多取前
    /// [`DhtServiceConfig::max_torrents_per_round`] 个（按返回顺序）。
    fn list_needs(&self) -> Vec<DhtTorrentNeed>;

    /// 把 DHT 发现到的、已在服务侧去重的地址交给对应任务；实现方负责投递到任务。
    fn on_peers(&self, info_hash: [u8; 20], addrs: Vec<SocketAddr>);

    /// IP 过滤钩子（Task 11 接入 `ipfilter`）；默认放行全部地址。
    fn peer_allowed(&self, ip: IpAddr) -> bool {
        let _ = ip;
        true
    }

    /// 实际监听端口；`None` 表示当前未监听，announce 周期跳过该轮并由集成层记录状态。
    fn listen_port(&self) -> Option<u16>;

    /// 可选诊断回调：announce 因端口未就绪等原因被跳过时调用。
    ///
    /// 默认空实现；集成层可覆盖以写入 `load_errors` / `dht_status`，从而满足
    /// 「跳过并记录」。该方法不影响循环正确性，也不要求实现方提供。
    fn note_skip(&self, reason: &str) {
        let _ = reason;
    }
}

/// DHT 服务循环的可注入时序与上限；测试可把周期缩短到毫秒级。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DhtServiceConfig {
    /// 发现/发布轮询周期，默认 30 s。
    pub tick: Duration,
    /// `announce_peer` 周期，默认 15 min。
    pub announce_interval: Duration,
    /// `refresh_buckets` 周期，默认 5 min。
    pub refresh_interval: Duration,
    /// 单次 `get_peers`/`announce_peer` 调用的整体超时，默认 5 s。
    pub rpc_timeout: Duration,
    /// 单轮最多处理的 torrent 数，默认 20。
    pub max_torrents_per_round: usize,
    /// 每任务 `publish_peer` 的已连接地址上限，默认 50。
    pub max_publish_per_torrent: usize,
}

impl Default for DhtServiceConfig {
    fn default() -> Self {
        Self {
            tick: Duration::from_secs(30),
            announce_interval: Duration::from_secs(15 * 60),
            refresh_interval: Duration::from_secs(5 * 60),
            rpc_timeout: Duration::from_secs(5),
            max_torrents_per_round: 20,
            max_publish_per_torrent: 50,
        }
    }
}

/// 后台 DHT 服务句柄；`shutdown`/`Drop` 都会中止循环任务并释放任务句柄。
pub(super) struct DhtService {
    node: Arc<DhtNode>,
    task: JoinHandle<()>,
    wake: Arc<Notify>,
}

impl DhtService {
    /// 底层 DHT 节点句柄，供集成层读取 `node_count` 等状态（节点本身由 `SessionInner` 持有）。
    pub(super) fn node(&self) -> &Arc<DhtNode> {
        &self.node
    }

    /// 请求服务立即执行一轮发现/announce（任务新增或配置变化时调用）。
    pub(super) fn wake(&self) {
        self.wake.notify_one();
    }

    /// 启动 DHT 服务循环。
    ///
    /// 调用方负责先完成 `DhtNode::bind` 与 `bootstrap_many`（见后续 `ensure_dht`）。
    /// 三个 interval 的首次 tick 都会立即触发一次，因此启动后会尽快执行一轮
    /// 发现/发布、announce 与 bucket 刷新。
    pub(super) fn spawn(
        node: Arc<DhtNode>,
        hooks: Arc<dyn DhtHooks>,
        config: DhtServiceConfig,
    ) -> Self {
        let wake = Arc::new(Notify::new());
        let task = tokio::spawn(run_loop(
            Arc::clone(&node),
            hooks,
            config,
            Arc::clone(&wake),
        ));
        Self { node, task, wake }
    }

    /// 停止后台循环（立即 abort，与 `SessionInner::stop_publisher`/`shutdown_listener`
    /// 的既有约定一致）；幂等，重复调用安全。
    pub(super) fn shutdown(&self) {
        self.task.abort();
    }
}

impl Drop for DhtService {
    fn drop(&mut self) {
        // 兜底：即使调用方未显式 shutdown，也确保循环任务被中止、不泄漏。
        self.task.abort();
    }
}

async fn run_loop(
    node: Arc<DhtNode>,
    hooks: Arc<dyn DhtHooks>,
    config: DhtServiceConfig,
    wake: Arc<Notify>,
) {
    let mut ticker = interval(config.tick);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut announce_ticker = interval(config.announce_interval);
    announce_ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut refresh_ticker = interval(config.refresh_interval);
    refresh_ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);

    loop {
        tokio::select! {
            _ = ticker.tick() => {
                run_discovery_round(&node, &hooks, &config).await;
            }
            _ = announce_ticker.tick() => {
                run_announce_round(&node, &hooks, &config).await;
            }
            _ = refresh_ticker.tick() => {
                // refresh_buckets 内部已限制并发 ≤8、单次 RPC 5 s，这里不再套整体超时，
                // 避免桶较多时被外层误杀；shutdown 时 abort 可随时取消。
                node.refresh_buckets().await;
            }
            _ = wake.notified() => {
                // 任务增删/配置变化：立即发现一次并通告，缩短新任务可见延迟。
                run_discovery_round(&node, &hooks, &config).await;
                run_announce_round(&node, &hooks, &config).await;
            }
        }
    }
}

/// 发现轮：对需要 peer 的任务执行 `get_peers`，过滤/去重后回调；并把已连接 peer 回 DHT。
async fn run_discovery_round(
    node: &Arc<DhtNode>,
    hooks: &Arc<dyn DhtHooks>,
    config: &DhtServiceConfig,
) {
    let needs = hooks.list_needs();
    for need in needs.into_iter().take(config.max_torrents_per_round) {
        if need.want_peers {
            let lookup = timeout(config.rpc_timeout, node.get_peers(need.info_hash)).await;
            match lookup {
                Ok(Ok(addrs)) => {
                    let allowed: Vec<SocketAddr> = addrs
                        .into_iter()
                        .filter(|addr| hooks.peer_allowed(addr.ip()))
                        .collect();
                    let deduped = dedup_addrs(allowed);
                    if !deduped.is_empty() {
                        hooks.on_peers(need.info_hash, deduped);
                    }
                }
                // 单次查询失败或超时都不影响其他任务，下一轮重试。
                Ok(Err(_)) | Err(_) => {}
            }
        }

        // 把当前已连接 peer 发布回 DHT，供第三方 get_peers 发现；每任务上限 50。
        for addr in need.connected.iter().take(config.max_publish_per_torrent) {
            node.publish_peer(need.info_hash, *addr);
        }
    }
}

/// announce 轮：用实际监听端口对需要 announce 的任务执行 `announce_peer`。
async fn run_announce_round(
    node: &Arc<DhtNode>,
    hooks: &Arc<dyn DhtHooks>,
    config: &DhtServiceConfig,
) {
    // 尚未监听（bound_port == 0）时跳过本轮，并通过 hooks 记录原因；
    // 集成层可在 note_skip 中写入 load_errors / dht_status。
    let Some(port) = hooks.listen_port() else {
        hooks.note_skip("announce_peer skipped: listen port unavailable");
        return;
    };
    let needs = hooks.list_needs();
    for need in needs.into_iter().take(config.max_torrents_per_round) {
        if !need.announce {
            continue;
        }
        let _ = timeout(
            config.rpc_timeout,
            node.announce_peer(need.info_hash, port),
        )
        .await;
    }
}

/// 保序去重：保留每个地址第一次出现的位置（DHT 响应通常已去重，这里做防御性兜底）。
fn dedup_addrs(addrs: Vec<SocketAddr>) -> Vec<SocketAddr> {
    let mut seen = HashSet::with_capacity(addrs.len());
    addrs.into_iter().filter(|addr| seen.insert(*addr)).collect()
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicU16, AtomicU64, Ordering};
    use std::sync::Mutex as StdMutex;

    use tokio::time::sleep;

    use super::*;

    const TEST_TIMEOUT: Duration = Duration::from_secs(15);

    fn localhost() -> SocketAddr {
        "127.0.0.1:0".parse().expect("valid loopback wildcard address")
    }

    /// 轮询直到异步断言成立或超时；所有用例只访问 127.0.0.1。
    async fn wait_until<F, Fut>(timeout_dur: Duration, mut pred: F) -> bool
    where
        F: FnMut() -> Fut,
        Fut: std::future::Future<Output = bool>,
    {
        let deadline = tokio::time::Instant::now() + timeout_dur;
        loop {
            if pred().await {
                return true;
            }
            if tokio::time::Instant::now() >= deadline {
                return false;
            }
            sleep(Duration::from_millis(50)).await;
        }
    }

    #[derive(Default)]
    struct TestHooks {
        needs: StdMutex<Vec<DhtTorrentNeed>>,
        /// 每个 hash 最近一次 on_peers 收到的批次（覆盖写）。
        last_peers: StdMutex<HashMap<[u8; 20], Vec<SocketAddr>>>,
        port: AtomicU16,
        list_calls: AtomicU64,
        skip_calls: AtomicU64,
    }

    impl TestHooks {
        fn new(needs: Vec<DhtTorrentNeed>, port: Option<u16>) -> Arc<Self> {
            Arc::new(Self {
                needs: StdMutex::new(needs),
                last_peers: StdMutex::new(HashMap::new()),
                port: AtomicU16::new(port.unwrap_or(0)),
                list_calls: AtomicU64::new(0),
                skip_calls: AtomicU64::new(0),
            })
        }

        fn skip_calls(&self) -> u64 {
            self.skip_calls.load(Ordering::Relaxed)
        }

        fn last_batch(&self, hash: [u8; 20]) -> Vec<SocketAddr> {
            self.last_peers
                .lock()
                .expect("hooks lock")
                .get(&hash)
                .cloned()
                .unwrap_or_default()
        }

        fn received_hashes(&self) -> Vec<[u8; 20]> {
            self.last_peers
                .lock()
                .expect("hooks lock")
                .keys()
                .copied()
                .collect()
        }

        fn list_calls(&self) -> u64 {
            self.list_calls.load(Ordering::Relaxed)
        }
    }

    impl DhtHooks for TestHooks {
        fn list_needs(&self) -> Vec<DhtTorrentNeed> {
            self.list_calls.fetch_add(1, Ordering::Relaxed);
            self.needs.lock().expect("hooks lock").clone()
        }

        fn on_peers(&self, info_hash: [u8; 20], addrs: Vec<SocketAddr>) {
            self.last_peers
                .lock()
                .expect("hooks lock")
                .insert(info_hash, addrs);
        }

        fn listen_port(&self) -> Option<u16> {
            match self.port.load(Ordering::Relaxed) {
                0 => None,
                port => Some(port),
            }
        }

        fn note_skip(&self, _reason: &str) {
            self.skip_calls.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn fast_config() -> DhtServiceConfig {
        DhtServiceConfig {
            tick: Duration::from_millis(50),
            announce_interval: Duration::from_secs(3600),
            refresh_interval: Duration::from_secs(3600),
            ..DhtServiceConfig::default()
        }
    }

    #[test]
    fn dedup_addrs_keeps_first_occurrence() {
        let a: SocketAddr = "127.0.0.1:1".parse().unwrap();
        let b: SocketAddr = "127.0.0.1:2".parse().unwrap();
        assert_eq!(dedup_addrs(vec![a, b, a, b, a]), vec![a, b]);
        assert!(dedup_addrs(Vec::new()).is_empty());
    }

    #[tokio::test]
    async fn discovery_round_delivers_deduped_peers_to_hooks() {
        let bootstrap = Arc::new(DhtNode::bind(localhost()).await.unwrap());
        let service_node = Arc::new(DhtNode::bind(localhost()).await.unwrap());
        service_node
            .bootstrap(bootstrap.local_addr())
            .await
            .unwrap();

        let hash = [0x61u8; 20];
        let peer_a: SocketAddr = "127.0.0.1:56001".parse().unwrap();
        let peer_b: SocketAddr = "127.0.0.1:56002".parse().unwrap();
        bootstrap.publish_peer(hash, peer_a);
        bootstrap.publish_peer(hash, peer_b);

        let needs = vec![DhtTorrentNeed {
            info_hash: hash,
            want_peers: true,
            announce: false,
            connected: Vec::new(),
        }];
        let hooks = TestHooks::new(needs, None);
        let service = DhtService::spawn(service_node, hooks.clone(), fast_config());

        let delivered = wait_until(TEST_TIMEOUT, || async {
            let batch = hooks.last_batch(hash);
            batch.contains(&peer_a) && batch.contains(&peer_b)
        })
        .await;
        assert!(delivered, "on_peers did not deliver both peers");

        let batch = hooks.last_batch(hash);
        let mut sorted = batch.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted, batch, "on_peers batch must be deduped: {batch:?}");
        service.shutdown();
    }

    #[tokio::test]
    async fn announce_round_emits_announce_peer_on_short_interval() {
        let bootstrap = Arc::new(DhtNode::bind(localhost()).await.unwrap());
        let service_node = Arc::new(DhtNode::bind(localhost()).await.unwrap());
        service_node
            .bootstrap(bootstrap.local_addr())
            .await
            .unwrap();
        // 独立观测节点：bootstrap 到引导节点后经 get_peers 观察 announce 落库。
        let observer = Arc::new(DhtNode::bind(localhost()).await.unwrap());
        observer
            .bootstrap(bootstrap.local_addr())
            .await
            .unwrap();

        let hash = [0x62u8; 20];
        let listen_port = 56101u16;
        let announced: SocketAddr = "127.0.0.1:56101".parse().unwrap();
        let needs = vec![DhtTorrentNeed {
            info_hash: hash,
            want_peers: false,
            announce: true,
            connected: Vec::new(),
        }];
        let hooks = TestHooks::new(needs, Some(listen_port));
        let config = DhtServiceConfig {
            tick: Duration::from_secs(3600),
            announce_interval: Duration::from_millis(100),
            refresh_interval: Duration::from_secs(3600),
            ..DhtServiceConfig::default()
        };
        let service = DhtService::spawn(service_node, hooks, config);

        let observed = wait_until(TEST_TIMEOUT, || async {
            match observer.get_peers(hash).await {
                Ok(peers) => peers.contains(&announced),
                Err(_) => false,
            }
        })
        .await;
        assert!(
            observed,
            "shortened announce interval did not reach bootstrap node"
        );
        service.shutdown();
    }

    #[tokio::test]
    async fn announce_without_listen_port_is_skipped_and_recorded() {
        let node = Arc::new(DhtNode::bind(localhost()).await.unwrap());
        let hash = [0x64u8; 20];
        let needs = vec![DhtTorrentNeed {
            info_hash: hash,
            want_peers: false,
            announce: true,
            connected: Vec::new(),
        }];
        // listen_port 返回 None（AtomicU16 初值 0）。
        let hooks = TestHooks::new(needs, None);
        let config = DhtServiceConfig {
            tick: Duration::from_secs(3600),
            announce_interval: Duration::from_millis(50),
            refresh_interval: Duration::from_secs(3600),
            ..DhtServiceConfig::default()
        };
        let service = DhtService::spawn(node, hooks.clone(), config);

        let recorded = wait_until(TEST_TIMEOUT, || async { hooks.skip_calls() >= 1 }).await;
        assert!(recorded, "announce skip should be recorded via note_skip");
        service.shutdown();
    }

    #[tokio::test]
    async fn connected_peers_are_published_back_to_dht() {
        let service_node = Arc::new(DhtNode::bind(localhost()).await.unwrap());
        let observer = Arc::new(DhtNode::bind(localhost()).await.unwrap());
        observer
            .bootstrap(service_node.local_addr())
            .await
            .unwrap();

        let hash = [0x63u8; 20];
        let peer_a: SocketAddr = "127.0.0.1:56201".parse().unwrap();
        let peer_b: SocketAddr = "127.0.0.1:56202".parse().unwrap();
        let needs = vec![DhtTorrentNeed {
            info_hash: hash,
            want_peers: false,
            announce: false,
            connected: vec![peer_a, peer_b],
        }];
        let hooks = TestHooks::new(needs, None);
        let service = DhtService::spawn(service_node, hooks, fast_config());

        let published = wait_until(TEST_TIMEOUT, || async {
            match observer.get_peers(hash).await {
                Ok(peers) => peers.contains(&peer_a) && peers.contains(&peer_b),
                Err(_) => false,
            }
        })
        .await;
        assert!(published, "connected peers were not published back to DHT");
        service.shutdown();
    }

    #[tokio::test]
    async fn each_round_processes_at_most_20_torrents() {
        let bootstrap = Arc::new(DhtNode::bind(localhost()).await.unwrap());
        let service_node = Arc::new(DhtNode::bind(localhost()).await.unwrap());
        service_node
            .bootstrap(bootstrap.local_addr())
            .await
            .unwrap();

        let advertised: SocketAddr = "127.0.0.1:56300".parse().unwrap();
        let mut needs = Vec::new();
        let mut hashes = Vec::new();
        for index in 0..30u8 {
            let mut hash = [0u8; 20];
            hash[0] = index;
            hashes.push(hash);
            bootstrap.publish_peer(hash, advertised);
            needs.push(DhtTorrentNeed {
                info_hash: hash,
                want_peers: true,
                announce: false,
                connected: Vec::new(),
            });
        }
        let hooks = TestHooks::new(needs, None);
        let config = DhtServiceConfig {
            tick: Duration::from_millis(50),
            announce_interval: Duration::from_secs(3600),
            refresh_interval: Duration::from_secs(3600),
            max_torrents_per_round: 20,
            ..DhtServiceConfig::default()
        };
        let service = DhtService::spawn(service_node, hooks.clone(), config);

        let reached_cap = wait_until(TEST_TIMEOUT, || async {
            hooks.received_hashes().len() == 20
        })
        .await;
        assert!(
            reached_cap,
            "expected exactly 20 processed hashes, got {}",
            hooks.received_hashes().len()
        );

        let received = hooks.received_hashes();
        for hash in &hashes[..20] {
            assert!(received.contains(hash), "first 20 should be processed");
        }
        for hash in &hashes[20..] {
            assert!(
                !received.contains(hash),
                "beyond-cap torrent must not be processed in a round"
            );
        }
        service.shutdown();
    }

    #[tokio::test]
    async fn shutdown_stops_the_loop() {
        let node = Arc::new(DhtNode::bind(localhost()).await.unwrap());
        let hooks = TestHooks::new(Vec::new(), None);
        let config = DhtServiceConfig {
            tick: Duration::from_millis(20),
            announce_interval: Duration::from_secs(3600),
            refresh_interval: Duration::from_secs(3600),
            ..DhtServiceConfig::default()
        };
        let service = DhtService::spawn(node, hooks.clone(), config);

        let running = wait_until(TEST_TIMEOUT, || async { hooks.list_calls() >= 3 }).await;
        assert!(running, "service loop did not start");

        service.shutdown();
        let finished = wait_until(Duration::from_secs(2), || async {
            service.task.is_finished()
        })
        .await;
        assert!(finished, "service task did not finish after shutdown");

        let calls_after_stop = hooks.list_calls();
        sleep(Duration::from_millis(300)).await;
        assert_eq!(
            hooks.list_calls(),
            calls_after_stop,
            "loop must not run after shutdown"
        );
    }
}
