//! DHT UDP 节点服务与迭代查询。

use std::collections::{HashMap, HashSet, VecDeque};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::net::UdpSocket;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio::time::timeout;

use super::krpc::{self, KrpcMessage, Query, QueryMessage, ResponseData};
use super::routing::{K, Node, NodeId, RoutingTable, TokenManager, os_random_bytes};

const RPC_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_UDP_PACKET: usize = 4096;
const PEER_TTL: Duration = Duration::from_secs(600);
const MAX_LOOKUP_RPCS: usize = 32;
const MAX_PEERS_PER_HASH: usize = 100;
const MAX_HASHES: usize = 1024;
const MAX_QUEUE_LEN: usize = K * 4;
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(10);
/// `bootstrap_many` 单个引导地址的整体超时（含其内部至多 3 个跟进查询）。
const BOOTSTRAP_TIMEOUT: Duration = Duration::from_secs(5);
/// `refresh_buckets` 单次 `find_node` RPC 的超时。
const REFRESH_RPC_TIMEOUT: Duration = Duration::from_secs(5);
/// `refresh_buckets` 同时在途的 RPC 上限。
const REFRESH_CONCURRENCY: usize = 8;
const _: () = assert!(REFRESH_CONCURRENCY <= 8, "refresh concurrency must be <= 8");

#[derive(Debug, thiserror::Error)]
pub enum DhtError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("rpc timed out")]
    Timeout,
    #[error("dht error: {0}")]
    Other(String),
}

/// [`DhtNode::bootstrap_many`] 中单个引导地址的失败记录；调用方可据此填充 `dht_status`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BootstrapFailure {
    pub addr: SocketAddr,
    pub error: String,
}

struct Pending {
    tx: oneshot::Sender<KrpcMessage>,
    addr: SocketAddr,
    /// 期望响应节点的 id；`None` 表示调用方事先不知道（如 ping/find_node 首跳），
    /// 此时仅校验源地址。Some 时响应 `id` 必须匹配，否则按迟到/伪造包忽略（BF-DHT-05）。
    expected_id: Option<NodeId>,
}

struct PendingGuard<'a> {
    shared: &'a DhtShared,
    transaction: Vec<u8>,
}

impl Drop for PendingGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut pending) = self.shared.pending.lock() {
            pending.remove(&self.transaction);
        }
    }
}

struct StoredPeer {
    addr: SocketAddr,
    expires: Instant,
}

struct DhtShared {
    local_id: NodeId,
    socket: Arc<UdpSocket>,
    routing: Mutex<RoutingTable>,
    tokens: Mutex<TokenManager>,
    peers: Mutex<HashMap<[u8; 20], Vec<StoredPeer>>>,
    pending: Mutex<HashMap<Vec<u8>, Pending>>,
}

impl DhtShared {
    /// BF-DHT-05：事务 ID 改用 OS 熵源随机生成，不再使用可预测的单调计数器。
    fn next_transaction(&self) -> Vec<u8> {
        os_random_bytes::<4>().to_vec()
    }

    fn note_node(&self, node: Node) {
        if let Ok(mut routing) = self.routing.lock() {
            routing.insert(node);
        }
    }

    /// 记录来自第三方响应 `nodes` 的推荐节点：绝不覆盖已有条目（尤其是已直接验证的地址）。
    fn note_referral(&self, node: Node) {
        if let Ok(mut routing) = self.routing.lock() {
            routing.insert_if_absent(node);
        }
    }
}

enum QueryReply {
    Response(Vec<u8>, ResponseData),
    Error(Vec<u8>, i64, String),
}

pub struct DhtNode {
    shared: Arc<DhtShared>,
    local_addr: SocketAddr,
    receiver: JoinHandle<()>,
}

impl Drop for DhtNode {
    fn drop(&mut self) {
        self.receiver.abort();
    }
}

impl DhtNode {
    pub async fn bind(bind_addr: SocketAddr) -> Result<Self, DhtError> {
        let socket = Arc::new(UdpSocket::bind(bind_addr).await?);
        let local_addr = socket.local_addr()?;
        let local_id = NodeId::random();
        let shared = Arc::new(DhtShared {
            local_id,
            socket,
            routing: Mutex::new(RoutingTable::new(local_id)),
            tokens: Mutex::new(TokenManager::random()),
            peers: Mutex::new(HashMap::new()),
            pending: Mutex::new(HashMap::new()),
        });
        let receiver_shared = Arc::clone(&shared);
        let receiver = tokio::spawn(async move {
            run_receiver(receiver_shared).await;
        });
        Ok(Self {
            shared,
            local_addr,
            receiver,
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub fn node_id(&self) -> NodeId {
        self.shared.local_id
    }

    async fn rpc(
        &self,
        addr: SocketAddr,
        expected_id: Option<NodeId>,
        query: Query,
    ) -> Result<ResponseData, DhtError> {
        rpc(&self.shared, addr, expected_id, query, RPC_TIMEOUT).await
    }

    pub async fn ping(&self, addr: SocketAddr) -> Result<NodeId, DhtError> {
        let data = self.rpc(addr, None, Query::Ping).await?;
        self.shared.note_node(Node::new(data.id, addr));
        Ok(data.id)
    }

    pub async fn find_node(
        &self,
        addr: SocketAddr,
        target: NodeId,
    ) -> Result<Vec<Node>, DhtError> {
        find_node_on_shared(&self.shared, addr, target, RPC_TIMEOUT).await
    }

    /// 向引导节点执行 find_node(local_id)，并继续查询返回节点中的至多 3 个。
    pub async fn bootstrap(&self, addr: SocketAddr) -> Result<(), DhtError> {
        bootstrap_on_shared(&self.shared, addr).await
    }

    /// 并发引导多个候选节点。
    ///
    /// 每个地址独立整体超时 [`BOOTSTRAP_TIMEOUT`]（5 s）；单个地址不可达、超时或协议错误
    /// 都不会 panic，也不影响其他地址，失败原因收集到返回值中供调用方记录到 `dht_status`。
    /// 空切片直接返回空 Vec。测试应注入 `127.0.0.1` 本地节点，不得依赖外网域名。
    pub async fn bootstrap_many(&self, addrs: &[SocketAddr]) -> Vec<BootstrapFailure> {
        if addrs.is_empty() {
            return Vec::new();
        }
        let mut handles = Vec::with_capacity(addrs.len());
        for addr in addrs.iter().copied() {
            let shared = Arc::clone(&self.shared);
            handles.push((
                addr,
                tokio::spawn(async move {
                    let outcome =
                        timeout(BOOTSTRAP_TIMEOUT, bootstrap_on_shared(&shared, addr)).await;
                    (addr, outcome)
                }),
            ));
        }
        let mut failures = Vec::new();
        for (addr, handle) in handles {
            match handle.await {
                Ok((_, Ok(Ok(())))) => {}
                Ok((_, Ok(Err(err)))) => failures.push(BootstrapFailure {
                    addr,
                    error: err.to_string(),
                }),
                Ok((_, Err(_elapsed))) => failures.push(BootstrapFailure {
                    addr,
                    error: "bootstrap timed out after 5s".to_owned(),
                }),
                Err(join_error) => failures.push(BootstrapFailure {
                    addr,
                    error: format!("bootstrap task ended unexpectedly: {join_error}"),
                }),
            }
        }
        failures
    }

    /// 把本机已连接的 peer 地址写入本地 peers 表（带 [`PEER_TTL`] 过期时间），
    /// 用于响应第三方的 `get_peers` 查询（BEP 5 中本机作为 peer 被他人发现）。
    ///
    /// 写入复用入站 `announce_peer` 的同一套上限与清理：单 hash 至多
    /// [`MAX_PEERS_PER_HASH`] 个地址、hash 总数至多 [`MAX_HASHES`] 个，写入时清理过期条目。
    pub fn publish_peer(&self, info_hash: [u8; 20], addr: SocketAddr) {
        insert_peer(&self.shared, &info_hash, addr, Instant::now());
    }

    /// 路由表中当前已知的节点总数（不含本地节点自身）。
    pub fn node_count(&self) -> usize {
        self.shared
            .routing
            .lock()
            .map(|routing| routing.len())
            .unwrap_or(0)
    }

    /// 对每个非空 k-bucket 随机选取一个节点发送 `find_node` 以刷新路由表。
    ///
    /// 并发上限 [`REFRESH_CONCURRENCY`]（8），单次 RPC 超时 [`REFRESH_RPC_TIMEOUT`]（5 s）；
    /// 任何节点失败或超时都被忽略，绝不 panic。
    pub async fn refresh_buckets(&self) {
        let targets = self
            .shared
            .routing
            .lock()
            .map(|routing| routing.refresh_nodes())
            .unwrap_or_default();
        if targets.is_empty() {
            return;
        }
        let semaphore = Arc::new(tokio::sync::Semaphore::new(REFRESH_CONCURRENCY));
        let mut handles = Vec::with_capacity(targets.len());
        for node in targets {
            let shared = Arc::clone(&self.shared);
            let semaphore = Arc::clone(&semaphore);
            handles.push(tokio::spawn(async move {
                // 信号量不会关闭；获取失败仅意味着运行时关闭，直接结束该任务。
                let Ok(permit) = semaphore.acquire().await else {
                    return;
                };
                let _ = find_node_on_shared(
                    &shared,
                    node.addr,
                    shared.local_id,
                    REFRESH_RPC_TIMEOUT,
                )
                .await;
                drop(permit);
            }));
        }
        for handle in handles {
            let _ = handle.await;
        }
    }

    /// 迭代查询最接近 info_hash 的节点以收集 peer。
    pub async fn get_peers(&self, info_hash: [u8; 20]) -> Result<Vec<SocketAddr>, DhtError> {
        let (peers, _tokens) = self.lookup_peers(info_hash).await;
        Ok(peers)
    }

    /// 迭代查询收集 token，并向最接近的节点发送 announce_peer。
    pub async fn announce_peer(&self, info_hash: [u8; 20], port: u16) -> Result<(), DhtError> {
        let (_, tokens) = self.lookup_peers(info_hash).await;
        if tokens.is_empty() {
            return Err(DhtError::Other("no nodes with token for announce".into()));
        }
        let mut any_ok = false;
        for (id, addr, token) in tokens.into_iter().take(K) {
            let query = Query::AnnouncePeer {
                info_hash,
                port,
                token,
                implied_port: false,
            };
            if self.rpc(addr, Some(id), query).await.is_ok() {
                any_ok = true;
            }
        }
        if any_ok {
            Ok(())
        } else {
            Err(DhtError::Other("announce_peer rejected by all nodes".into()))
        }
    }

    async fn lookup_peers(
        &self,
        info_hash: [u8; 20],
    ) -> (Vec<SocketAddr>, Vec<(NodeId, SocketAddr, Vec<u8>)>) {
        let target = NodeId(info_hash);
        let initial = self
            .shared
            .routing
            .lock()
            .map(|routing| routing.closest(&target, K))
            .unwrap_or_default();
        let mut queue: VecDeque<Node> = initial.into_iter().collect();
        let mut queried: HashSet<SocketAddr> = HashSet::new();
        let mut peers: Vec<SocketAddr> = Vec::new();
        let mut tokens: Vec<(NodeId, SocketAddr, Vec<u8>)> = Vec::new();
        let mut rpc_count = 0usize;
        let started = Instant::now();

        while let Some(node) = queue.pop_front() {
            if rpc_count >= MAX_LOOKUP_RPCS || started.elapsed() >= LOOKUP_TIMEOUT {
                break;
            }
            if !queried.insert(node.addr) {
                continue;
            }
            rpc_count += 1;
            let Ok(response) = self
                .rpc(node.addr, Some(node.id), Query::GetPeers { info_hash })
                .await
            else {
                continue;
            };
            self.shared
                .note_node(Node::new(response.id, node.addr));
            if let Some(token) = response.token {
                tokens.push((response.id, node.addr, token));
            }
            for peer in response.values {
                if !peers.contains(&peer) {
                    peers.push(peer);
                }
            }
            for new_node in response.nodes {
                if new_node.id == self.shared.local_id || new_node.addr == self.local_addr {
                    continue;
                }
                let known = self
                    .shared
                    .routing
                    .lock()
                    .map(|routing| routing.contains(&new_node.id))
                    .unwrap_or(true);
                self.shared.note_referral(new_node.clone());
                if !known && !queried.contains(&new_node.addr) {
                    queue.push_back(new_node);
                }
            }
            if queue.len() > MAX_QUEUE_LEN {
                let mut all: Vec<Node> = queue.drain(..).collect();
                all.sort_by(|a, b| target.distance(&a.id).cmp(&target.distance(&b.id)));
                all.truncate(K * 2);
                queue = all.into();
            }
        }
        tokens.sort_by(|a, b| target.distance(&a.0).cmp(&target.distance(&b.0)));
        (peers, tokens)
    }
}

/// 发送一次 KRPC 请求并等待响应；`wait` 可由调用方按场景覆盖（默认 [`RPC_TIMEOUT`]）。
async fn rpc(
    shared: &DhtShared,
    addr: SocketAddr,
    expected_id: Option<NodeId>,
    query: Query,
    wait: Duration,
) -> Result<ResponseData, DhtError> {
    let transaction = shared.next_transaction();
    let packet = krpc::encode_query(&transaction, shared.local_id, &query);
    let (tx, rx) = oneshot::channel();
    {
        let Ok(mut pending) = shared.pending.lock() else {
            return Err(DhtError::Other("pending map poisoned".into()));
        };
        pending.insert(
            transaction.clone(),
            Pending {
                tx,
                addr,
                expected_id,
            },
        );
    }
    let _guard = PendingGuard {
        shared,
        transaction: transaction.clone(),
    };
    if let Err(err) = shared.socket.send_to(&packet, addr).await {
        if let Ok(mut pending) = shared.pending.lock() {
            pending.remove(&transaction);
        }
        return Err(DhtError::Io(err));
    }
    match timeout(wait, rx).await {
        Ok(Ok(KrpcMessage::Response { data, .. })) => Ok(data),
        Ok(Ok(KrpcMessage::Error { code, message, .. })) => {
            Err(DhtError::Other(format!("krpc error {code}: {message}")))
        }
        Ok(Ok(KrpcMessage::Query(_))) => Err(DhtError::Other("unexpected query reply".into())),
        Ok(Err(_)) => Err(DhtError::Other("rpc channel closed".into())),
        Err(_) => {
            if let Ok(mut pending) = shared.pending.lock() {
                pending.remove(&transaction);
            }
            Err(DhtError::Timeout)
        }
    }
}

/// `find_node` 的共享实现：记录响应节点并把响应中的推荐节点以「不覆盖已验证地址」方式入表。
async fn find_node_on_shared(
    shared: &DhtShared,
    addr: SocketAddr,
    target: NodeId,
    wait: Duration,
) -> Result<Vec<Node>, DhtError> {
    let data = rpc(shared, addr, None, Query::FindNode { target }, wait).await?;
    shared.note_node(Node::new(data.id, addr));
    for node in &data.nodes {
        shared.note_referral(node.clone());
    }
    Ok(data.nodes)
}

/// 单个引导地址的完整 bootstrap：`find_node(local_id)` 后继续查询至多 3 个返回节点。
async fn bootstrap_on_shared(
    shared: &DhtShared,
    addr: SocketAddr,
) -> Result<(), DhtError> {
    let nodes = find_node_on_shared(shared, addr, shared.local_id, RPC_TIMEOUT).await?;
    let local_addr = shared.socket.local_addr().ok();
    for node in nodes
        .into_iter()
        .filter(|node| node.id != shared.local_id && local_addr != Some(node.addr))
        .take(3)
    {
        if let Ok(data) = rpc(
            shared,
            node.addr,
            Some(node.id),
            Query::FindNode {
                target: shared.local_id,
            },
            RPC_TIMEOUT,
        )
        .await
        {
            shared.note_node(Node::new(data.id, node.addr));
            for returned in data.nodes {
                shared.note_referral(returned);
            }
        }
    }
    Ok(())
}

async fn run_receiver(shared: Arc<DhtShared>) {
    let mut buf = [0u8; MAX_UDP_PACKET];
    loop {
        let Ok((size, from)) = shared.socket.recv_from(&mut buf).await else {
            continue;
        };
        if size == 0 {
            continue;
        }
        let Ok(message) = krpc::decode(&buf[..size]) else {
            continue;
        };
        match &message {
            KrpcMessage::Query(query) => {
                if let Some(reply) = handle_query(&shared, from, query) {
                    let packet = match reply {
                        QueryReply::Response(transaction, data) => {
                            krpc::encode_response(&transaction, &data)
                        }
                        QueryReply::Error(transaction, code, message) => {
                            krpc::encode_error(&transaction, code, &message)
                        }
                    };
                    let _ = shared.socket.send_to(&packet, from).await;
                }
            }
            KrpcMessage::Response {
                transaction,
                data,
            } => {
                let deliver = {
                    let Ok(mut pending) = shared.pending.lock() else {
                        continue;
                    };
                    let Some(entry) = pending.get(transaction) else {
                        continue;
                    };
                    // 既有安全校验：源地址必须与请求目标一致，否则忽略并保留 pending。
                    if entry.addr != from {
                        continue;
                    }
                    // BF-DHT-05：响应节点 id 必须与期望一致；不符则视为迟到/伪造包，
                    // 忽略但保留 pending，继续等待真正的响应。
                    if let Some(expected_id) = entry.expected_id {
                        if expected_id != data.id {
                            continue;
                        }
                    }
                    pending.remove(transaction)
                };
                if let Some(pending) = deliver {
                    let _ = pending.tx.send(message.clone());
                }
            }
            KrpcMessage::Error { transaction, .. } => {
                let deliver = {
                    let Ok(mut pending) = shared.pending.lock() else {
                        continue;
                    };
                    let Some(entry) = pending.get(transaction) else {
                        continue;
                    };
                    if entry.addr != from {
                        continue;
                    }
                    pending.remove(transaction)
                };
                if let Some(pending) = deliver {
                    let _ = pending.tx.send(message.clone());
                }
            }
        }
    }
}

fn handle_query(shared: &DhtShared, from: SocketAddr, query: &QueryMessage) -> Option<QueryReply> {
    shared.note_node(Node::new(query.sender, from));
    let sender_id = shared.local_id;
    match &query.query {
        Query::Ping => Some(QueryReply::Response(
            query.transaction.clone(),
            ResponseData {
                id: sender_id,
                nodes: Vec::new(),
                values: Vec::new(),
                token: None,
            },
        )),
        Query::FindNode { target } => {
            let nodes = shared
                .routing
                .lock()
                .map(|routing| routing.closest(target, K))
                .unwrap_or_default();
            Some(QueryReply::Response(
                query.transaction.clone(),
                ResponseData {
                    id: sender_id,
                    nodes,
                    values: Vec::new(),
                    token: None,
                },
            ))
        }
        Query::GetPeers { info_hash } => {
            let token = shared
                .tokens
                .lock()
                .map(|tokens| tokens.token_for(&from))
                .unwrap_or_default();
            let values = peers_for(shared, info_hash, Instant::now());
            let nodes = shared
                .routing
                .lock()
                .map(|routing| routing.closest(&NodeId(*info_hash), K))
                .unwrap_or_default();
            Some(QueryReply::Response(
                query.transaction.clone(),
                ResponseData {
                    id: sender_id,
                    nodes,
                    values,
                    token: Some(token),
                },
            ))
        }
        Query::AnnouncePeer {
            info_hash,
            port,
            token,
            implied_port,
        } => {
            let valid = shared
                .tokens
                .lock()
                .map(|tokens| tokens.verify(&from, token))
                .unwrap_or(false);
            if !valid {
                return Some(QueryReply::Error(
                    query.transaction.clone(),
                    203,
                    "bad token".to_owned(),
                ));
            }
            if !*implied_port && *port == 0 {
                return Some(QueryReply::Error(
                    query.transaction.clone(),
                    203,
                    "invalid port".to_owned(),
                ));
            }
            let peer_addr = if *implied_port {
                from
            } else {
                SocketAddr::new(from.ip(), *port)
            };
            insert_peer(shared, info_hash, peer_addr, Instant::now());
            Some(QueryReply::Response(
                query.transaction.clone(),
                ResponseData {
                    id: sender_id,
                    nodes: Vec::new(),
                    values: Vec::new(),
                    token: None,
                },
            ))
        }
    }
}

fn peers_for(shared: &DhtShared, info_hash: &[u8; 20], now: Instant) -> Vec<SocketAddr> {
    let Ok(mut peers) = shared.peers.lock() else {
        return Vec::new();
    };
    let Some(entries) = peers.get_mut(info_hash) else {
        return Vec::new();
    };
    entries.retain(|peer| peer.expires > now);
    entries.iter().map(|peer| peer.addr).collect()
}

fn insert_peer(shared: &DhtShared, info_hash: &[u8; 20], addr: SocketAddr, now: Instant) {
    let Ok(mut peers) = shared.peers.lock() else {
        return;
    };
    if !peers.contains_key(info_hash) && peers.len() >= MAX_HASHES {
        peers.retain(|_, entries| {
            entries.retain(|peer| peer.expires > now);
            !entries.is_empty()
        });
        if peers.len() >= MAX_HASHES {
            if let Some(key) = peers.keys().next().copied() {
                peers.remove(&key);
            }
        }
    }
    let entries = peers.entry(*info_hash).or_default();
    entries.retain(|peer| peer.expires > now && peer.addr != addr);
    entries.push(StoredPeer {
        addr,
        expires: now + PEER_TTL,
    });
    if entries.len() > MAX_PEERS_PER_HASH {
        let excess = entries.len() - MAX_PEERS_PER_HASH;
        entries.drain(0..excess);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dht::krpc::Query;

    fn localhost() -> SocketAddr {
        "127.0.0.1:0".parse().unwrap()
    }

    #[tokio::test]
    async fn simulated_network_supports_bootstrap_get_peers_and_announce_peer() {
        let a = DhtNode::bind(localhost()).await.unwrap();
        let b = DhtNode::bind(localhost()).await.unwrap();
        let c = DhtNode::bind(localhost()).await.unwrap();
        b.bootstrap(a.local_addr()).await.unwrap();
        c.bootstrap(b.local_addr()).await.unwrap();
        assert_eq!(b.ping(a.local_addr()).await.unwrap(), a.node_id());
        let nodes = b.find_node(a.local_addr(), c.node_id()).await.unwrap();
        assert!(!nodes.is_empty());

        let info_hash = [0x42u8; 20];
        c.announce_peer(info_hash, 6881).await.unwrap();
        let peers = b.get_peers(info_hash).await.unwrap();
        assert!(
            peers.contains(&"127.0.0.1:6881".parse().unwrap()),
            "expected announced peer in {peers:?}"
        );
    }

    #[tokio::test]
    async fn announce_peer_with_bad_token_is_rejected() {
        let a = DhtNode::bind(localhost()).await.unwrap();
        let b = DhtNode::bind(localhost()).await.unwrap();
        b.bootstrap(a.local_addr()).await.unwrap();
        let info_hash = [0x33u8; 20];
        let result = b
            .rpc(
                a.local_addr(),
                Some(a.node_id()),
                Query::AnnouncePeer {
                    info_hash,
                    port: 1234,
                    token: b"bad-token".to_vec(),
                    implied_port: false,
                },
            )
            .await;
        assert!(result.is_err());
        assert!(b.get_peers(info_hash).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn incoming_queries_are_answered_and_routed() {
        let a = DhtNode::bind(localhost()).await.unwrap();
        let b = DhtNode::bind(localhost()).await.unwrap();
        b.bootstrap(a.local_addr()).await.unwrap();
        let data = a
            .rpc(b.local_addr(), Some(b.node_id()), Query::Ping)
            .await
            .unwrap();
        assert_eq!(data.id, b.node_id());
        let data = a
            .rpc(
                b.local_addr(),
                Some(b.node_id()),
                Query::FindNode {
                    target: a.node_id(),
                },
            )
            .await
            .unwrap();
        assert_eq!(data.id, b.node_id());
    }

    #[tokio::test]
    async fn rpc_ignores_response_from_wrong_source_address() {
        let node = DhtNode::bind(localhost()).await.unwrap();
        let legit = UdpSocket::bind(localhost()).await.unwrap();
        let spoof = UdpSocket::bind(localhost()).await.unwrap();
        let legit_addr = legit.local_addr().unwrap();
        let node_addr = node.local_addr();

        let tx = node.shared.next_transaction();
        let (sender, mut rx) = oneshot::channel();
        node.shared.pending.lock().unwrap().insert(
            tx.clone(),
            Pending {
                tx: sender,
                addr: legit_addr,
                expected_id: None,
            },
        );

        let forged = krpc::encode_response(
            &tx,
            &ResponseData {
                id: NodeId([0x99; 20]),
                nodes: Vec::new(),
                values: Vec::new(),
                token: None,
            },
        );
        spoof.send_to(&forged, node_addr).await.unwrap();

        // A ping from the spoofed socket flushes the receiver loop: the forged
        // reply must have been ignored without consuming the pending entry.
        let ping = krpc::encode_query(b"flush", NodeId([0x55; 20]), &Query::Ping);
        spoof.send_to(&ping, node_addr).await.unwrap();
        let mut buf = [0u8; 512];
        let (size, _) = timeout(Duration::from_secs(1), spoof.recv_from(&mut buf))
            .await
            .unwrap()
            .unwrap();
        assert!(krpc::decode(&buf[..size]).is_ok());

        assert!(matches!(
            rx.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
        assert!(node.shared.pending.lock().unwrap().contains_key(&tx));

        let legit_reply = krpc::encode_response(
            &tx,
            &ResponseData {
                id: NodeId([0x77; 20]),
                nodes: Vec::new(),
                values: Vec::new(),
                token: None,
            },
        );
        legit.send_to(&legit_reply, node_addr).await.unwrap();
        let message = timeout(Duration::from_secs(1), &mut rx)
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(
            message,
            KrpcMessage::Response { data, .. } if data.id == NodeId([0x77; 20])
        ));
        assert!(!node.shared.pending.lock().unwrap().contains_key(&tx));
    }

    #[tokio::test]
    async fn cancelled_rpc_removes_pending_entry() {
        let node = DhtNode::bind(localhost()).await.unwrap();
        let silent = UdpSocket::bind(localhost()).await.unwrap();
        let result = timeout(
            Duration::from_millis(50),
            node.rpc(silent.local_addr().unwrap(), None, Query::Ping),
        )
        .await;
        assert!(result.is_err());
        assert!(node.shared.pending.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn announce_peer_with_zero_port_is_rejected() {
        let a = DhtNode::bind(localhost()).await.unwrap();
        let b = DhtNode::bind(localhost()).await.unwrap();
        b.bootstrap(a.local_addr()).await.unwrap();
        let info_hash = [0x24u8; 20];
        let response = b
            .rpc(
                a.local_addr(),
                Some(a.node_id()),
                Query::GetPeers { info_hash },
            )
            .await
            .unwrap();
        let token = response.token.unwrap();
        let announce = b
            .rpc(
                a.local_addr(),
                Some(a.node_id()),
                Query::AnnouncePeer {
                    info_hash,
                    port: 0,
                    token,
                    implied_port: false,
                },
            )
            .await;
        assert!(announce.is_err());
        assert!(b.get_peers(info_hash).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn peer_store_bounds_distinct_hashes_and_prunes_expired() {
        let node = DhtNode::bind(localhost()).await.unwrap();
        let now = Instant::now();
        let addr: SocketAddr = "127.0.0.1:6881".parse().unwrap();
        for index in 0..MAX_HASHES {
            let mut hash = [0u8; 20];
            hash[..8].copy_from_slice(&(index as u64).to_be_bytes());
            insert_peer(&node.shared, &hash, addr, now);
        }
        assert_eq!(node.shared.peers.lock().unwrap().len(), MAX_HASHES);

        let mut extra = [0u8; 20];
        extra[0] = 0xFF;
        insert_peer(&node.shared, &extra, addr, now);
        {
            let peers = node.shared.peers.lock().unwrap();
            assert_eq!(peers.len(), MAX_HASHES);
            assert!(peers.contains_key(&extra));
        }

        let later = now + PEER_TTL + Duration::from_secs(1);
        let mut fresh = [0u8; 20];
        fresh[0] = 0xEE;
        insert_peer(&node.shared, &fresh, addr, later);
        {
            let peers = node.shared.peers.lock().unwrap();
            assert_eq!(peers.len(), 1);
            assert!(peers.contains_key(&fresh));
        }
    }

    #[tokio::test]
    async fn referral_does_not_overwrite_directly_verified_node_address() {
        let node = DhtNode::bind(localhost()).await.unwrap();
        let verified_id = NodeId([0x71; 20]);
        let verified_addr: SocketAddr = "127.0.0.1:7000".parse().unwrap();
        let referred_addr: SocketAddr = "127.0.0.1:7001".parse().unwrap();
        node.shared
            .note_node(Node::new(verified_id, verified_addr));
        node.shared
            .note_referral(Node::new(verified_id, referred_addr));
        let closest = node
            .shared
            .routing
            .lock()
            .unwrap()
            .closest(&verified_id, 1);
        assert_eq!(closest[0].addr, verified_addr);

        let fresh_id = NodeId([0x72; 20]);
        node.shared
            .note_referral(Node::new(fresh_id, referred_addr));
        let closest = node.shared.routing.lock().unwrap().closest(&fresh_id, 1);
        assert_eq!(closest[0].id, fresh_id);
        assert_eq!(closest[0].addr, referred_addr);
    }

    #[tokio::test]
    async fn rpc_rejects_response_with_mismatched_node_id() {
        use tokio::net::UdpSocket;

        let node = DhtNode::bind(localhost()).await.unwrap();
        let legit = UdpSocket::bind(localhost()).await.unwrap();
        let legit_addr = legit.local_addr().unwrap();
        let expected_id = NodeId([0x77; 20]);

        let tx = node.shared.next_transaction();
        let (sender, mut rx) = oneshot::channel();
        node.shared.pending.lock().unwrap().insert(
            tx.clone(),
            Pending {
                tx: sender,
                addr: legit_addr,
                expected_id: Some(expected_id),
            },
        );

        // 源地址正确但响应节点 id 不符：必须忽略且保留 pending。
        let forged = krpc::encode_response(
            &tx,
            &ResponseData {
                id: NodeId([0x99; 20]),
                nodes: Vec::new(),
                values: Vec::new(),
                token: None,
            },
        );
        legit.send_to(&forged, node.local_addr()).await.unwrap();

        // 用一个 ping 查询的应答刷新接收循环，确保上面的响应已被处理。
        let ping = krpc::encode_query(b"flush2", NodeId([0x55; 20]), &Query::Ping);
        legit.send_to(&ping, node.local_addr()).await.unwrap();
        let mut buf = [0u8; 512];
        let (size, _) = timeout(Duration::from_secs(1), legit.recv_from(&mut buf))
            .await
            .unwrap()
            .unwrap();
        assert!(krpc::decode(&buf[..size]).is_ok());

        assert!(matches!(
            rx.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
        assert!(node.shared.pending.lock().unwrap().contains_key(&tx));

        // id 匹配的响应正常投递并清理 pending。
        let reply = krpc::encode_response(
            &tx,
            &ResponseData {
                id: expected_id,
                nodes: Vec::new(),
                values: Vec::new(),
                token: None,
            },
        );
        legit.send_to(&reply, node.local_addr()).await.unwrap();
        let message = timeout(Duration::from_secs(1), &mut rx)
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(
            message,
            KrpcMessage::Response { data, .. } if data.id == expected_id
        ));
        assert!(!node.shared.pending.lock().unwrap().contains_key(&tx));
    }

    #[tokio::test]
    async fn transaction_ids_are_not_monotonic() {
        let node = DhtNode::bind(localhost()).await.unwrap();
        let mut ids = Vec::new();
        for _ in 0..64 {
            ids.push(node.shared.next_transaction());
        }
        let unique: std::collections::HashSet<&Vec<u8>> = ids.iter().collect();
        assert_eq!(unique.len(), ids.len(), "transaction ids must be unique");

        let values: Vec<u32> = ids
            .iter()
            .map(|id| u32::from_be_bytes(id.as_slice().try_into().unwrap()))
            .collect();
        let non_monotonic = values.windows(2).any(|pair| pair[1] <= pair[0]);
        assert!(
            non_monotonic,
            "OS-random transaction ids must not form a monotonic counter"
        );
    }
}
