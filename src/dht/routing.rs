use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use sha1::{Digest, Sha1};

/// 节点超过该时长未被直接确认即视为过期，可在满桶时淘汰（BF-DHT-01）。
const STALE_NODE_TIMEOUT: Duration = Duration::from_secs(15 * 60);

/// 从操作系统熵源派生随机字节。
///
/// std 未公开 CSPRNG 接口；`RandomState` 的每个实例密钥由 OS 随机源初始化，
/// 这里用其 SipHash 输出逐块派生，得到的熵来自 OS。M5 引入 `rand` 后可直接
/// 替换为 `rand::rngs::OsRng`（见 backlog BF-DHT-02 备注）。
pub(crate) fn os_random_bytes<const N: usize>() -> [u8; N] {
    let mut out = [0u8; N];
    let mut offset = 0;
    while offset < N {
        let state = RandomState::new();
        let mut hasher = state.build_hasher();
        // 写入偏移量，保证同一轮内不同块的哈希输入不同。
        hasher.write_usize(offset);
        let word = hasher.finish().to_le_bytes();
        let take = (N - offset).min(word.len());
        out[offset..offset + take].copy_from_slice(&word[..take]);
        offset += take;
    }
    out
}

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
#[derive(Debug, Clone)]
pub struct Node {
    pub id: NodeId,
    pub addr: SocketAddr,
    /// 最近一次直接确认该节点存活（成功 RPC / 直接插入）的时间。
    /// 仅用于满桶淘汰与过期清理，不参与线上编码与节点相等性比较（BF-DHT-01）。
    pub last_seen: Instant,
}

impl Node {
    pub fn new(id: NodeId, addr: SocketAddr) -> Self {
        Self {
            id,
            addr,
            last_seen: Instant::now(),
        }
    }
}

/// 线上身份只由 id + 地址决定；`last_seen` 是本地淘汰元数据，不参与相等性。
impl PartialEq for Node {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id && self.addr == other.addr
    }
}

impl Eq for Node {}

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
                existing.last_seen = Instant::now();
                return;
            }
            if self.buckets[index].nodes.len() < K {
                self.buckets[index].nodes.push(node);
                return;
            }
            // 满桶：先淘汰过期死节点（BF-DHT-01），腾出位置后再插入。
            self.evict_expired_in_bucket(index, Instant::now());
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
            // 非本地桶且全部节点仍然新鲜：按 Kademlia 语义丢弃新节点。
            return;
        }
    }

    /// 淘汰所有桶中超过 [`STALE_NODE_TIMEOUT`] 未被确认的节点，返回淘汰数量。
    /// 最小实现：仅做时间过期清理，不主动 ping 刷新（完整 refresh_buckets 留待后续）。
    pub fn refresh_buckets(&mut self, now: Instant) -> usize {
        let mut removed = 0;
        for bucket in &mut self.buckets {
            let before = bucket.nodes.len();
            bucket
                .nodes
                .retain(|node| now.saturating_duration_since(node.last_seen) < STALE_NODE_TIMEOUT);
            removed += before - bucket.nodes.len();
        }
        removed
    }

    fn evict_expired_in_bucket(&mut self, index: usize, now: Instant) {
        let bucket = &mut self.buckets[index];
        bucket
            .nodes
            .retain(|node| now.saturating_duration_since(node.last_seen) < STALE_NODE_TIMEOUT);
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
        // BF-DHT-02：secret 改用 OS 熵源派生的 128-bit 随机值，
        // 不再使用“时间纳秒 + pid + 计数器”的弱派生。
        Self {
            secret: os_random_bytes::<16>(),
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn make_node(id_byte: u8, port: u16, last_seen: Instant) -> Node {
        let mut id = [0u8; 20];
        id[0] = 0x80;
        id[1] = id_byte;
        Node {
            id: NodeId(id),
            addr: format!("127.0.0.1:{port}").parse().unwrap(),
            last_seen,
        }
    }

    /// 构造一个只含单个“远程桶”（prefix_len=1, prefix[0]=0x80）的路由表，
    /// 该桶不包含 local_id（local 全 0，bit0=0）。
    fn table_with_one_remote_bucket() -> RoutingTable {
        let local = NodeId([0u8; 20]);
        let mut table = RoutingTable::new(local);
        let mut prefix = [0u8; 20];
        prefix[0] = 0x80;
        table.buckets = vec![KBucket::new(1, prefix)];
        table
    }

    #[test]
    fn bucket_evicts_dead_nodes_when_full() {
        let mut table = table_with_one_remote_bucket();
        let now = Instant::now();

        // 填满 K 个新鲜节点。
        for index in 0..K {
            table.buckets[0]
                .nodes
                .push(make_node(index as u8, 2000 + index as u16, now));
        }
        assert_eq!(table.len(), K);

        // 最老的节点（id_byte=0）过期。
        let stale_at = now - STALE_NODE_TIMEOUT - Duration::from_secs(1);
        table.buckets[0].nodes[0].last_seen = stale_at;

        // 新节点插入：过期节点被淘汰，桶仍保持 K 个。
        table.insert(make_node(99, 3000, now));
        assert_eq!(table.len(), K);
        assert!(
            !table
                .buckets[0]
                .nodes
                .iter()
                .any(|node| node.id.0[1] == 0),
            "stale node must be evicted"
        );
        assert!(
            table
                .buckets[0]
                .nodes
                .iter()
                .any(|node| node.id.0[1] == 99),
            "new node must occupy the freed slot"
        );
    }

    #[test]
    fn full_bucket_with_all_fresh_nodes_keeps_dropping_new_nodes() {
        let mut table = table_with_one_remote_bucket();
        let now = Instant::now();
        for index in 0..K {
            table.buckets[0]
                .nodes
                .push(make_node(index as u8, 2000 + index as u16, now));
        }
        table.insert(make_node(99, 3000, now));
        assert_eq!(table.len(), K);
        assert!(!table.buckets[0].nodes.iter().any(|node| node.id.0[1] == 99));
    }

    #[test]
    fn refresh_buckets_does_not_panic_and_bounded() {
        let local = NodeId([0u8; 20]);
        let mut table = RoutingTable::new(local);
        let now = Instant::now();
        for index in 0..200u16 {
            let mut id = [0u8; 20];
            id[0] = (index >> 8) as u8;
            id[1] = index as u8;
            table.insert(Node {
                id: NodeId(id),
                addr: format!("127.0.0.1:{}", 10000 + index).parse().unwrap(),
                last_seen: now,
            });
        }
        let before = table.len();
        assert!(before <= 200, "routing table must stay bounded by inserts");

        // 新鲜节点不被淘汰，重复刷新不 panic。
        assert_eq!(table.refresh_buckets(now), 0);
        assert_eq!(table.len(), before);
        assert_eq!(table.refresh_buckets(now), 0);

        // 远期刷新：全部过期淘汰。
        let later = now + STALE_NODE_TIMEOUT + Duration::from_secs(1);
        assert_eq!(table.refresh_buckets(later), before);
        assert_eq!(table.len(), 0);
        assert_eq!(table.refresh_buckets(later), 0);
    }

    #[test]
    fn random_token_secret_is_distinct_and_verifies() {
        let first = TokenManager::random();
        let second = TokenManager::random();
        assert_ne!(first.secret, second.secret);

        let addr: SocketAddr = "127.0.0.1:6881".parse().unwrap();
        let token = first.token_for(&addr);
        assert_eq!(token.len(), 8);
        assert!(first.verify(&addr, &token));
        // 不同 secret 派生的 token 不互通。
        assert!(!second.verify(&addr, &token));

        // OS 熵源辅助函数输出不重复。
        let a = os_random_bytes::<16>();
        let b = os_random_bytes::<16>();
        assert_ne!(a, b);
    }
}
