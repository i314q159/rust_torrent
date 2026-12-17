use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Instant;

use crate::bencode::{BencodeError, Value, decode as bencode_decode, encode as bencode_encode};

use super::routing::{Node, NodeId};

const MAX_TRANSACTION_LEN: usize = 32;
const MAX_TOKEN_LEN: usize = 64;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum KrpcError {
    #[error("bencode error: {0}")]
    Bencode(#[from] BencodeError),
    #[error("invalid krpc message: {0}")]
    Invalid(&'static str),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueryMessage {
    pub transaction: Vec<u8>,
    pub sender: NodeId,
    pub query: Query,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Query {
    Ping,
    FindNode { target: NodeId },
    GetPeers { info_hash: [u8; 20] },
    AnnouncePeer {
        info_hash: [u8; 20],
        port: u16,
        token: Vec<u8>,
        implied_port: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResponseData {
    pub id: NodeId,
    pub nodes: Vec<Node>,
    pub values: Vec<SocketAddr>,
    pub token: Option<Vec<u8>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KrpcMessage {
    Query(QueryMessage),
    Response {
        transaction: Vec<u8>,
        data: ResponseData,
    },
    Error {
        transaction: Vec<u8>,
        code: i64,
        message: String,
    },
}

pub fn encode_query(transaction: &[u8], sender: NodeId, query: &Query) -> Vec<u8> {
    let mut args = BTreeMap::new();
    args.insert(b"id".to_vec(), Value::Bytes(sender.0.to_vec()));
    let query_name = match query {
        Query::Ping => "ping",
        Query::FindNode { target } => {
            args.insert(b"target".to_vec(), Value::Bytes(target.0.to_vec()));
            "find_node"
        }
        Query::GetPeers { info_hash } => {
            args.insert(b"info_hash".to_vec(), Value::Bytes(info_hash.to_vec()));
            "get_peers"
        }
        Query::AnnouncePeer {
            info_hash,
            port,
            token,
            implied_port,
        } => {
            args.insert(b"info_hash".to_vec(), Value::Bytes(info_hash.to_vec()));
            args.insert(b"port".to_vec(), Value::Int(i64::from(*port)));
            args.insert(b"token".to_vec(), Value::Bytes(token.clone()));
            if *implied_port {
                args.insert(b"implied_port".to_vec(), Value::Int(1));
            }
            "announce_peer"
        }
    };
    let mut root = BTreeMap::new();
    root.insert(b"t".to_vec(), Value::Bytes(transaction.to_vec()));
    root.insert(b"y".to_vec(), Value::Bytes(b"q".to_vec()));
    root.insert(b"q".to_vec(), Value::Bytes(query_name.as_bytes().to_vec()));
    root.insert(b"a".to_vec(), Value::Dict(args));
    bencode_encode(&Value::Dict(root))
}

pub fn encode_response(transaction: &[u8], data: &ResponseData) -> Vec<u8> {
    let mut r = BTreeMap::new();
    r.insert(b"id".to_vec(), Value::Bytes(data.id.0.to_vec()));
    // BF-DHT-04：IPv4/IPv6 节点分别编码到 nodes / nodes6（BEP 32），不再静默丢弃 v6。
    let compact_nodes = encode_compact_nodes(&data.nodes);
    if !compact_nodes.is_empty() {
        r.insert(b"nodes".to_vec(), Value::Bytes(compact_nodes));
    }
    let compact_nodes6 = encode_compact_nodes6(&data.nodes);
    if !compact_nodes6.is_empty() {
        r.insert(b"nodes6".to_vec(), Value::Bytes(compact_nodes6));
    }
    let mut values_v4 = Vec::new();
    let mut values_v6 = Vec::new();
    for addr in &data.values {
        match addr {
            SocketAddr::V4(v4) => {
                let mut entry = Vec::with_capacity(6);
                entry.extend_from_slice(&v4.ip().octets());
                entry.extend_from_slice(&v4.port().to_be_bytes());
                values_v4.push(Value::Bytes(entry));
            }
            SocketAddr::V6(v6) => {
                let mut entry = Vec::with_capacity(18);
                entry.extend_from_slice(&v6.ip().octets());
                entry.extend_from_slice(&v6.port().to_be_bytes());
                values_v6.push(Value::Bytes(entry));
            }
        }
    }
    if !values_v4.is_empty() {
        r.insert(b"values".to_vec(), Value::List(values_v4));
    }
    if !values_v6.is_empty() {
        r.insert(b"values6".to_vec(), Value::List(values_v6));
    }
    if let Some(token) = &data.token {
        r.insert(b"token".to_vec(), Value::Bytes(token.clone()));
    }
    let mut root = BTreeMap::new();
    root.insert(b"t".to_vec(), Value::Bytes(transaction.to_vec()));
    root.insert(b"y".to_vec(), Value::Bytes(b"r".to_vec()));
    root.insert(b"r".to_vec(), Value::Dict(r));
    bencode_encode(&Value::Dict(root))
}

pub fn encode_error(transaction: &[u8], code: i64, message: &str) -> Vec<u8> {
    let mut root = BTreeMap::new();
    root.insert(b"t".to_vec(), Value::Bytes(transaction.to_vec()));
    root.insert(b"y".to_vec(), Value::Bytes(b"e".to_vec()));
    root.insert(
        b"e".to_vec(),
        Value::List(vec![
            Value::Int(code),
            Value::Bytes(message.as_bytes().to_vec()),
        ]),
    );
    bencode_encode(&Value::Dict(root))
}

pub fn decode(data: &[u8]) -> Result<KrpcMessage, KrpcError> {
    let value = bencode_decode(data)?;
    let root = value
        .as_dict()
        .ok_or(KrpcError::Invalid("message is not a dictionary"))?;
    let transaction = get_bytes(root, b"t")?.to_vec();
    if transaction.is_empty() || transaction.len() > MAX_TRANSACTION_LEN {
        return Err(KrpcError::Invalid("invalid transaction id length"));
    }
    let kind = get_bytes(root, b"y")?;
    match kind {
        b"q" => parse_query(transaction, root),
        b"r" => parse_response(transaction, root),
        b"e" => parse_error(transaction, root),
        _ => Err(KrpcError::Invalid("unknown message type")),
    }
}

fn parse_query(
    transaction: Vec<u8>,
    root: &BTreeMap<Vec<u8>, Value>,
) -> Result<KrpcMessage, KrpcError> {
    let q_name = get_bytes(root, b"q")?;
    let args = root
        .get(b"a".as_slice())
        .and_then(Value::as_dict)
        .ok_or(KrpcError::Invalid("missing arguments dictionary"))?;
    let sender = node_id_from(args, b"id")?;
    let query = match q_name {
        b"ping" => Query::Ping,
        b"find_node" => Query::FindNode {
            target: node_id_from(args, b"target")?,
        },
        b"get_peers" => Query::GetPeers {
            info_hash: hash_from(args, b"info_hash")?,
        },
        b"announce_peer" => {
            let info_hash = hash_from(args, b"info_hash")?;
            let implied_port = args
                .get(b"implied_port".as_slice())
                .and_then(Value::as_int)
                .map(|value| value != 0)
                .unwrap_or(false);
            let port = match args.get(b"port".as_slice()).and_then(Value::as_int) {
                Some(value) if (0..=65535).contains(&value) => value as u16,
                _ if implied_port => 0,
                _ => return Err(KrpcError::Invalid("missing or invalid port")),
            };
            let token = args
                .get(b"token".as_slice())
                .and_then(Value::as_bytes)
                .filter(|token| !token.is_empty() && token.len() <= MAX_TOKEN_LEN)
                .ok_or(KrpcError::Invalid("missing or invalid token"))?
                .to_vec();
            Query::AnnouncePeer {
                info_hash,
                port,
                token,
                implied_port,
            }
        }
        _ => return Err(KrpcError::Invalid("unknown query name")),
    };
    Ok(KrpcMessage::Query(QueryMessage {
        transaction,
        sender,
        query,
    }))
}

fn parse_response(
    transaction: Vec<u8>,
    root: &BTreeMap<Vec<u8>, Value>,
) -> Result<KrpcMessage, KrpcError> {
    let r = root
        .get(b"r".as_slice())
        .and_then(Value::as_dict)
        .ok_or(KrpcError::Invalid("missing response dictionary"))?;
    let id = node_id_from(r, b"id")?;
    let mut nodes = match r.get(b"nodes".as_slice()) {
        Some(value) => {
            let bytes = value
                .as_bytes()
                .ok_or(KrpcError::Invalid("nodes is not a byte string"))?;
            decode_compact_nodes(bytes)?
        }
        None => Vec::new(),
    };
    // BF-DHT-04：显式解析 BEP 32 nodes6（38 字节/条），不再静默忽略 IPv6 节点。
    if let Some(value) = r.get(b"nodes6".as_slice()) {
        let bytes = value
            .as_bytes()
            .ok_or(KrpcError::Invalid("nodes6 is not a byte string"))?;
        nodes.extend(decode_compact_nodes6(bytes)?);
    }
    let mut values = Vec::new();
    if let Some(value) = r.get(b"values".as_slice()) {
        let list = value
            .as_list()
            .ok_or(KrpcError::Invalid("values is not a list"))?;
        for item in list {
            // BF-DHT-03：逐条解析，单个坏条目跳过，不丢弃整条 get_peers 响应。
            let Some(bytes) = item.as_bytes() else {
                continue;
            };
            if let Ok(addr) = parse_compact_peer(bytes) {
                values.push(addr);
            }
        }
    }
    // BF-DHT-04：values6（18 字节/条）同样逐条容错解析。
    if let Some(value) = r.get(b"values6".as_slice()) {
        let list = value
            .as_list()
            .ok_or(KrpcError::Invalid("values6 is not a list"))?;
        for item in list {
            let Some(bytes) = item.as_bytes() else {
                continue;
            };
            if let Ok(addr) = parse_compact_peer6(bytes) {
                values.push(addr);
            }
        }
    }
    let token = match r.get(b"token".as_slice()) {
        Some(value) => {
            let bytes = value
                .as_bytes()
                .ok_or(KrpcError::Invalid("invalid token"))?;
            if bytes.is_empty() || bytes.len() > MAX_TOKEN_LEN {
                return Err(KrpcError::Invalid("invalid token length"));
            }
            Some(bytes.to_vec())
        }
        None => None,
    };
    Ok(KrpcMessage::Response {
        transaction,
        data: ResponseData {
            id,
            nodes,
            values,
            token,
        },
    })
}

fn parse_error(
    transaction: Vec<u8>,
    root: &BTreeMap<Vec<u8>, Value>,
) -> Result<KrpcMessage, KrpcError> {
    let list = root
        .get(b"e".as_slice())
        .and_then(Value::as_list)
        .ok_or(KrpcError::Invalid("missing error list"))?;
    if list.len() != 2 {
        return Err(KrpcError::Invalid("invalid error list"));
    }
    let code = list[0]
        .as_int()
        .ok_or(KrpcError::Invalid("invalid error code"))?;
    let message = list[1]
        .as_bytes()
        .map(|bytes| String::from_utf8_lossy(bytes).into_owned())
        .ok_or(KrpcError::Invalid("invalid error message"))?;
    Ok(KrpcMessage::Error {
        transaction,
        code,
        message,
    })
}

fn get_bytes<'a>(
    dict: &'a BTreeMap<Vec<u8>, Value>,
    key: &[u8],
) -> Result<&'a [u8], KrpcError> {
    dict.get(key)
        .and_then(Value::as_bytes)
        .ok_or(KrpcError::Invalid("missing byte field"))
}

fn node_id_from(
    dict: &BTreeMap<Vec<u8>, Value>,
    key: &[u8],
) -> Result<NodeId, KrpcError> {
    let bytes = get_bytes(dict, key)?;
    let array: [u8; 20] = bytes
        .try_into()
        .map_err(|_| KrpcError::Invalid("node id must be 20 bytes"))?;
    Ok(NodeId(array))
}

fn hash_from(
    dict: &BTreeMap<Vec<u8>, Value>,
    key: &[u8],
) -> Result<[u8; 20], KrpcError> {
    let bytes = get_bytes(dict, key)?;
    bytes
        .try_into()
        .map_err(|_| KrpcError::Invalid("info hash must be 20 bytes"))
}

fn encode_compact_nodes(nodes: &[Node]) -> Vec<u8> {
    let mut out = Vec::new();
    for node in nodes {
        if let SocketAddr::V4(v4) = node.addr {
            out.extend_from_slice(&node.id.0);
            out.extend_from_slice(&v4.ip().octets());
            out.extend_from_slice(&v4.port().to_be_bytes());
        }
    }
    out
}

/// BEP 32 `nodes6` 编码：每条 38 字节（20 节点 ID + 16 IPv6 + 2 端口）。
fn encode_compact_nodes6(nodes: &[Node]) -> Vec<u8> {
    let mut out = Vec::new();
    for node in nodes {
        if let SocketAddr::V6(v6) = node.addr {
            out.extend_from_slice(&node.id.0);
            out.extend_from_slice(&v6.ip().octets());
            out.extend_from_slice(&v6.port().to_be_bytes());
        }
    }
    out
}

fn decode_compact_nodes(bytes: &[u8]) -> Result<Vec<Node>, KrpcError> {
    if bytes.len() % 26 != 0 {
        return Err(KrpcError::Invalid("compact nodes length is not a multiple of 26"));
    }
    let mut nodes = Vec::with_capacity(bytes.len() / 26);
    for chunk in bytes.chunks_exact(26) {
        let mut id = [0u8; 20];
        id.copy_from_slice(&chunk[..20]);
        let ip = Ipv4Addr::new(chunk[20], chunk[21], chunk[22], chunk[23]);
        let port = u16::from_be_bytes([chunk[24], chunk[25]]);
        nodes.push(Node {
            id: NodeId(id),
            addr: SocketAddr::new(IpAddr::V4(ip), port),
            last_seen: Instant::now(),
        });
    }
    Ok(nodes)
}

/// BEP 32 `nodes6` 解码：每条 38 字节。
fn decode_compact_nodes6(bytes: &[u8]) -> Result<Vec<Node>, KrpcError> {
    if bytes.len() % 38 != 0 {
        return Err(KrpcError::Invalid(
            "compact nodes6 length is not a multiple of 38",
        ));
    }
    let mut nodes = Vec::with_capacity(bytes.len() / 38);
    for chunk in bytes.chunks_exact(38) {
        let mut id = [0u8; 20];
        id.copy_from_slice(&chunk[..20]);
        let mut ip = [0u8; 16];
        ip.copy_from_slice(&chunk[20..36]);
        let port = u16::from_be_bytes([chunk[36], chunk[37]]);
        nodes.push(Node {
            id: NodeId(id),
            addr: SocketAddr::new(IpAddr::V6(Ipv6Addr::from(ip)), port),
            last_seen: Instant::now(),
        });
    }
    Ok(nodes)
}

fn parse_compact_peer(bytes: &[u8]) -> Result<SocketAddr, KrpcError> {
    if bytes.len() != 6 {
        return Err(KrpcError::Invalid("compact peer must be 6 bytes"));
    }
    let ip = Ipv4Addr::new(bytes[0], bytes[1], bytes[2], bytes[3]);
    let port = u16::from_be_bytes([bytes[4], bytes[5]]);
    Ok(SocketAddr::new(IpAddr::V4(ip), port))
}

/// BEP 32 `values6` 条目解析：18 字节（16 IPv6 + 2 端口）。
fn parse_compact_peer6(bytes: &[u8]) -> Result<SocketAddr, KrpcError> {
    if bytes.len() != 18 {
        return Err(KrpcError::Invalid("compact IPv6 peer must be 18 bytes"));
    }
    let mut ip = [0u8; 16];
    ip.copy_from_slice(&bytes[..16]);
    let port = u16::from_be_bytes([bytes[16], bytes[17]]);
    Ok(SocketAddr::new(IpAddr::V6(Ipv6Addr::from(ip)), port))
}
