use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use sha1::{Digest, Sha1};

/// 160-bit DHT 节点 ID。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeId(pub [u8; 20]);

impl NodeId {
    pub fn random() -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos() as u64)
            .unwrap_or(0);
        let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
        let seed = format!("{nanos}-{}-{seq}", std::process::id());
        let digest = Sha1::digest(seed.as_bytes());
        let mut id = [0u8; 20];
        id.copy_from_slice(&digest);
        Self(id)
    }

    pub fn from_bytes(bytes: [u8; 20]) -> Self {
        Self(bytes)
    }

    pub fn as_bytes(&self) -> &[u8; 20] {
        &self.0
    }

    /// 两个节点 ID 的 XOR 距离。
    pub fn distance(&self, other: &NodeId) -> [u8; 20] {
        let mut out = [0u8; 20];
        for (index, slot) in out.iter_mut().enumerate() {
            *slot = self.0[index] ^ other.0[index];
        }
        out
    }

    /// XOR 距离最高有效不同位的下标（0..=159）；两个 ID 相同时返回 None。
    pub fn bucket_index(&self, other: &NodeId) -> Option<usize> {
        let dist = self.distance(other);
        for (byte_index, byte) in dist.iter().enumerate() {
            if *byte != 0 {
                return Some(byte_index * 8 + byte.leading_zeros() as usize);
            }
        }
        None
    }
}

/// 路由表中的节点信息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    pub id: NodeId,
    pub addr: SocketAddr,
}

/// k-bucket 容量。
pub const K: usize = 8;

#[derive(Debug, Clone)]
struct KBucket {
    prefix_len: usize,
    prefix: [u8; 20],
    nodes: Vec<Node>,
}

impl KBucket {
    fn new(prefix_len: usize, prefix: [u8; 20]) -> Self {
        Self {
            prefix_len,
            prefix,
            nodes: Vec::new(),
        }
    }

    fn matches(&self, id: &NodeId) -> bool {
        if self.prefix_len == 0 {
            return true;
        }
        let full_bytes = self.prefix_len / 8;
        let rem = self.prefix_len % 8;
        if id.0[..full_bytes] != self.prefix[..full_bytes] {
            return false;
        }
        if rem == 0 {
            return true;
        }
        let mask = 0xFFu8 << (8 - rem);
        (id.0[full_bytes] & mask) == (self.prefix[full_bytes] & mask)
    }
}

fn get_bit(bytes: &[u8; 20], position: usize) -> bool {
    (bytes[position / 8] & (0x80u8 >> (position % 8))) != 0
}

fn set_bit(bytes: &mut [u8; 20], position: usize, value: bool) {
    let mask = 0x80u8 >> (position % 8);
    if value {
        bytes[position / 8] |= mask;
    } else {
        bytes[position / 8] &= !mask;
    }
}

fn split_bucket(bucket: KBucket) -> (KBucket, KBucket) {
    let child_len = bucket.prefix_len + 1;
    let mut left_prefix = bucket.prefix;
    let mut right_prefix = bucket.prefix;
    set_bit(&mut left_prefix, bucket.prefix_len, false);
    set_bit(&mut right_prefix, bucket.prefix_len, true);
    let mut left = KBucket::new(child_len, left_prefix);
    let mut right = KBucket::new(child_len, right_prefix);
    for node in bucket.nodes {
        if get_bit(&node.id.0, bucket.prefix_len) {
            right.nodes.push(node);
        } else {
            left.nodes.push(node);
        }
    }
    (left, right)
}

/// Kademlia 路由表（k = 8，自节点所在桶满时分裂，其它满桶丢弃新节点）。
pub struct RoutingTable {
    local_id: NodeId,
    buckets: Vec<KBucket>,
}

impl RoutingTable {
    pub fn new(local_id: NodeId) -> Self {
        Self {
            local_id,
            buckets: vec![KBucket::new(0, [0u8; 20])],
        }
    }

    pub fn local_id(&self) -> NodeId {
        self.local_id
    }

    pub fn insert(&mut self, node: Node) {
        if node.id == self.local_id {
            return;
        }
        loop {
            let Some(index) = self
                .buckets
                .iter()
                .position(|bucket| bucket.matches(&node.id))
            else {
                return;
            };
            if let Some(existing) = self.buckets[index]
                .nodes
                .iter_mut()
                .find(|existing| existing.id == node.id)
            {
                existing.addr = node.addr;
                return;
            }
            if self.buckets[index].nodes.len() < K {
                self.buckets[index].nodes.push(node);
                return;
            }
            let contains_local = self.buckets[index].matches(&self.local_id);
            if contains_local && self.buckets[index].prefix_len < 160 {
                let old = self.buckets.remove(index);
                let (left, right) = split_bucket(old);
                self.buckets.insert(index, right);
                self.buckets.insert(index, left);
                continue;
            }
            return;
        }
    }

    /// 仅当路由表中不存在该节点 ID 时插入；已存在时保留原有地址，
    /// 用于处理第三方响应中未经直接验证的节点推荐。
    pub fn insert_if_absent(&mut self, node: Node) {
        if self.contains(&node.id) {
            return;
        }
        self.insert(node);
    }

    pub fn contains(&self, id: &NodeId) -> bool {
        self.buckets
            .iter()
            .any(|bucket| bucket.nodes.iter().any(|node| &node.id == id))
    }

    pub fn closest(&self, target: &NodeId, count: usize) -> Vec<Node> {
        let mut nodes: Vec<Node> = self
            .buckets
            .iter()
            .flat_map(|bucket| bucket.nodes.iter().cloned())
            .collect();
        nodes.sort_by(|a, b| target.distance(&a.id).cmp(&target.distance(&b.id)));
        nodes.truncate(count);
        nodes
    }

    /// 每个非空 k-bucket 中随机选取一个节点，供周期性 bucket 刷新（BEP 5 维护）。
    ///
    /// 调用方对返回的每个节点发送一次 `find_node`；随机选择避免总刷新同一个节点。
    /// 空桶跳过；返回顺序与桶顺序一致，调用方需自行限制并发与单次超时。
    pub fn refresh_nodes(&self) -> Vec<Node> {
        let mut picked = Vec::new();
        for bucket in &self.buckets {
            if bucket.nodes.is_empty() {
                continue;
            }
            let index = rand::random_range(0..bucket.nodes.len());
            picked.push(bucket.nodes[index].clone());
        }
        picked
    }

    pub fn len(&self) -> usize {
        self.buckets.iter().map(|bucket| bucket.nodes.len()).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// announce_peer 的 token 生成与校验：sha1(secret || ip)[..8]，按 IP 绑定。
pub struct TokenManager {
    secret: [u8; 16],
}

impl TokenManager {
    pub fn new(secret: [u8; 16]) -> Self {
        Self { secret }
    }

    pub fn random() -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos() as u64)
            .unwrap_or(0);
        let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
        let seed = format!("token-{nanos}-{}-{seq}", std::process::id());
        let digest = Sha1::digest(seed.as_bytes());
        let mut secret = [0u8; 16];
        secret.copy_from_slice(&digest[..16]);
        Self { secret }
    }

    pub fn token_for(&self, addr: &SocketAddr) -> Vec<u8> {
        let mut input = Vec::with_capacity(32);
        input.extend_from_slice(&self.secret);
        match addr.ip() {
            IpAddr::V4(v4) => input.extend_from_slice(&v4.octets()),
            IpAddr::V6(v6) => input.extend_from_slice(&v6.octets()),
        }
        let digest = Sha1::digest(&input);
        digest[..8].to_vec()
    }

    pub fn verify(&self, addr: &SocketAddr, token: &[u8]) -> bool {
        let expected = self.token_for(addr);
        if token.len() != expected.len() {
            return false;
        }
        let mut diff = 0u8;
        for (a, b) in expected.iter().zip(token.iter()) {
            diff |= a ^ b;
        }
        diff == 0
    }
}
