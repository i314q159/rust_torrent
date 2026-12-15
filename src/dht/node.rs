//! DHT UDP 节点服务与迭代查询。

use std::collections::{HashMap, HashSet, VecDeque};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::net::UdpSocket;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio::time::timeout;

use super::krpc::{self, KrpcMessage, Query, QueryMessage, ResponseData};
use super::routing::{K, Node, NodeId, RoutingTable, TokenManager};

const RPC_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_UDP_PACKET: usize = 4096;
const PEER_TTL: Duration = Duration::from_secs(600);
const MAX_LOOKUP_RPCS: usize = 32;
const MAX_PEERS_PER_HASH: usize = 100;
const MAX_QUEUE_LEN: usize = K * 4;

#[derive(Debug, thiserror::Error)]
pub enum DhtError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("rpc timed out")]
    Timeout,
    #[error("dht error: {0}")]
    Other(String),
}

struct Pending {
    tx: oneshot::Sender<KrpcMessage>,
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
    next_tx: AtomicU32,
}

impl DhtShared {
    fn next_transaction(&self) -> Vec<u8> {
        let id = self.next_tx.fetch_add(1, Ordering::Relaxed);
        id.to_be_bytes().to_vec()
    }

    fn note_node(&self, node: Node) {
        if let Ok(mut routing) = self.routing.lock() {
            routing.insert(node);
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
            next_tx: AtomicU32::new(1),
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

    async fn rpc(&self, addr: SocketAddr, query: Query) -> Result<ResponseData, DhtError> {
        let transaction = self.shared.next_transaction();
        let packet = krpc::encode_query(&transaction, self.shared.local_id, &query);
        let (tx, rx) = oneshot::channel();
        {
            let Ok(mut pending) = self.shared.pending.lock() else {
                return Err(DhtError::Other("pending map poisoned".into()));
            };
            pending.insert(transaction.clone(), Pending { tx });
        }
        if let Err(err) = self.shared.socket.send_to(&packet, addr).await {
            if let Ok(mut pending) = self.shared.pending.lock() {
                pending.remove(&transaction);
            }
            return Err(DhtError::Io(err));
        }
        match timeout(RPC_TIMEOUT, rx).await {
            Ok(Ok(KrpcMessage::Response { data, .. })) => Ok(data),
            Ok(Ok(KrpcMessage::Error { code, message, .. })) => {
                Err(DhtError::Other(format!("krpc error {code}: {message}")))
            }
            Ok(Ok(KrpcMessage::Query(_))) => Err(DhtError::Other("unexpected query reply".into())),
            Ok(Err(_)) => Err(DhtError::Other("rpc channel closed".into())),
            Err(_) => {
                if let Ok(mut pending) = self.shared.pending.lock() {
                    pending.remove(&transaction);
                }
                Err(DhtError::Timeout)
            }
        }
    }

    pub async fn ping(&self, addr: SocketAddr) -> Result<NodeId, DhtError> {
        let data = self.rpc(addr, Query::Ping).await?;
        self.shared.note_node(Node {
            id: data.id,
            addr,
        });
        Ok(data.id)
    }

    pub async fn find_node(
        &self,
        addr: SocketAddr,
        target: NodeId,
    ) -> Result<Vec<Node>, DhtError> {
        let data = self.rpc(addr, Query::FindNode { target }).await?;
        self.shared.note_node(Node {
            id: data.id,
            addr,
        });
        for node in &data.nodes {
            self.shared.note_node(node.clone());
        }
        Ok(data.nodes)
    }

    /// 向引导节点执行 find_node(local_id)，并继续查询返回节点中的至多 3 个。
    pub async fn bootstrap(&self, addr: SocketAddr) -> Result<(), DhtError> {
        let nodes = self.find_node(addr, self.shared.local_id).await?;
        for node in nodes
            .into_iter()
            .filter(|node| node.id != self.shared.local_id && node.addr != self.local_addr)
            .take(3)
        {
            if let Ok(data) = self
                .rpc(
                    node.addr,
                    Query::FindNode {
                        target: self.shared.local_id,
                    },
                )
                .await
            {
                self.shared.note_node(Node {
                    id: data.id,
                    addr: node.addr,
                });
                for returned in data.nodes {
                    self.shared.note_node(returned);
                }
            }
        }
        Ok(())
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
        for (_, addr, token) in tokens.into_iter().take(K) {
            let query = Query::AnnouncePeer {
                info_hash,
                port,
                token,
                implied_port: false,
            };
            if self.rpc(addr, query).await.is_ok() {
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

        while let Some(node) = queue.pop_front() {
            if rpc_count >= MAX_LOOKUP_RPCS {
                break;
            }
            if !queried.insert(node.addr) {
                continue;
            }
            rpc_count += 1;
            let Ok(response) = self
                .rpc(node.addr, Query::GetPeers { info_hash })
                .await
            else {
                continue;
            };
            self.shared.note_node(Node {
                id: response.id,
                addr: node.addr,
            });
            if let Some(token) = response.token {
                tokens.push((response.id, node.addr, token));
            }
            for peer in response.values {
                if !peers.contains(&peer) {
                    peers.push(peer);
                }
            }
            for new_node in response.nodes {
                let known = self
                    .shared
                    .routing
                    .lock()
                    .map(|routing| routing.contains(&new_node.id))
                    .unwrap_or(true);
                self.shared.note_node(new_node.clone());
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

async fn run_receiver(shared: Arc<DhtShared>) {
    let mut buf = [0u8; MAX_UDP_PACKET];
    loop {
        let Ok((size, from)) = shared.socket.recv_from(&mut buf).await else {
            continue;
        };
        if size == 0 || size > MAX_UDP_PACKET {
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
            KrpcMessage::Response { transaction, .. } | KrpcMessage::Error { transaction, .. } => {
                let pending = shared
                    .pending
                    .lock()
                    .ok()
                    .and_then(|mut pending| pending.remove(transaction));
                if let Some(pending) = pending {
                    let _ = pending.tx.send(message.clone());
                }
            }
        }
    }
}

fn handle_query(shared: &DhtShared, from: SocketAddr, query: &QueryMessage) -> Option<QueryReply> {
    shared.note_node(Node {
        id: query.sender,
        addr: from,
    });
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
        let data = a.rpc(b.local_addr(), Query::Ping).await.unwrap();
        assert_eq!(data.id, b.node_id());
        let data = a
            .rpc(b.local_addr(), Query::FindNode { target: a.node_id() })
            .await
            .unwrap();
        assert_eq!(data.id, b.node_id());
    }
}
