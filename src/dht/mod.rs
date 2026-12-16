//! Mainline DHT（BEP 5）。

mod krpc;
mod node;
mod routing;

pub use krpc::{KrpcError, KrpcMessage, Query, QueryMessage, ResponseData, decode, encode_error, encode_query, encode_response};
pub use node::{BootstrapFailure, DhtError, DhtNode};
pub use routing::{K, Node, NodeId, RoutingTable, TokenManager};

/// 公共 DHT 引导节点（BEP 5 公共路由器）。
///
/// 来源：各主流实现公开的默认引导地址——BitTorrent 的 `router.bittorrent.com`、
/// Transmission 的 `dht.transmissionbt.com`、uTorrent 的 `router.utorrent.com`，
/// 均为 UDP 6881 端口。当前环境未联网复核域名解析与可达性；集成层应先把主机名解析为
/// [`std::net::SocketAddr`]，再调用 [`DhtNode::bootstrap_many`]。
/// 测试必须注入 `127.0.0.1` 本地节点覆盖，不得在测试中解析或访问这些域名。
pub const BOOTSTRAP_NODES: &[(&str, u16)] = &[
    ("router.bittorrent.com", 6881),
    ("dht.transmissionbt.com", 6881),
    ("router.utorrent.com", 6881),
];

#[cfg(test)]
#[path = "tests.rs"]
mod tests;

#[cfg(test)]
mod unit_tests {
    use std::net::SocketAddr;

    use super::*;

    #[test]
    fn node_id_distance_and_bucket_index() {
        let a = NodeId([0u8; 20]);
        let mut b_bytes = [0u8; 20];
        b_bytes[0] = 0x80;
        let b = NodeId(b_bytes);
        assert_eq!(a.bucket_index(&b), Some(0));
        assert_eq!(a.distance(&a), [0u8; 20]);
        assert_eq!(a.bucket_index(&a), None);
        let mut c_bytes = [0u8; 20];
        c_bytes[1] = 0xFF;
        assert_eq!(a.bucket_index(&NodeId(c_bytes)), Some(8));
    }

    #[test]
    fn routing_table_splits_local_bucket_and_updates_addresses() {
        let local = NodeId([0u8; 20]);
        let mut table = RoutingTable::new(local);
        for index in 1..=10u8 {
            let mut id = [0u8; 20];
            id[1] = index;
            table.insert(Node {
                id: NodeId(id),
                addr: format!("127.0.0.1:{}", 1000 + u16::from(index)).parse().unwrap(),
            });
        }
        assert_eq!(table.len(), 10);
        let mut updated_id = [0u8; 20];
        updated_id[1] = 5;
        table.insert(Node {
            id: NodeId(updated_id),
            addr: "127.0.0.1:9999".parse().unwrap(),
        });
        assert_eq!(table.len(), 10);
        let mut target_bytes = [0u8; 20];
        target_bytes[1] = 5;
        let closest = table.closest(&NodeId(target_bytes), 3);
        assert_eq!(closest[0].id.0[1], 5);
        assert_eq!(closest[0].addr.port(), 9999);
    }

    #[test]
    fn full_remote_bucket_drops_new_nodes() {
        let local = NodeId([0u8; 20]);
        let mut table = RoutingTable::new(local);
        for index in 0..9u8 {
            let mut id = [0u8; 20];
            id[0] = 0x80;
            id[1] = index;
            table.insert(Node {
                id: NodeId(id),
                addr: format!("127.0.0.1:{}", 2000 + u16::from(index)).parse().unwrap(),
            });
        }
        assert_eq!(table.len(), 8);
        table.insert(Node {
            id: local,
            addr: "127.0.0.1:1".parse().unwrap(),
        });
        assert_eq!(table.len(), 8);
    }

    #[test]
    fn insert_if_absent_keeps_existing_address_and_adds_new_nodes() {
        let local = NodeId([0u8; 20]);
        let mut table = RoutingTable::new(local);
        let mut id_bytes = [0u8; 20];
        id_bytes[1] = 7;
        let node_id = NodeId(id_bytes);
        let known: SocketAddr = "127.0.0.1:4000".parse().unwrap();
        let spoofed: SocketAddr = "127.0.0.1:5000".parse().unwrap();
        table.insert(Node { id: node_id, addr: known });
        table.insert_if_absent(Node { id: node_id, addr: spoofed });
        assert_eq!(table.len(), 1);
        let closest = table.closest(&node_id, 1);
        assert_eq!(closest[0].id, node_id);
        assert_eq!(closest[0].addr, known);

        let mut other_bytes = [0u8; 20];
        other_bytes[1] = 8;
        let other_id = NodeId(other_bytes);
        table.insert_if_absent(Node { id: other_id, addr: spoofed });
        assert_eq!(table.len(), 2);
        let closest = table.closest(&other_id, 1);
        assert_eq!(closest[0].id, other_id);
        assert_eq!(closest[0].addr, spoofed);
    }

    #[test]
    fn token_is_ip_bound_and_verifies_constant_time() {
        let manager = TokenManager::new([7u8; 16]);
        let addr_a: SocketAddr = "127.0.0.1:1000".parse().unwrap();
        let addr_b: SocketAddr = "127.0.0.2:1000".parse().unwrap();
        let token = manager.token_for(&addr_a);
        assert_eq!(token.len(), 8);
        assert!(manager.verify(&addr_a, &token));
        assert!(!manager.verify(&addr_b, &token));
        assert!(!manager.verify(&addr_a, b"short"));
        assert_ne!(manager.token_for(&addr_a), manager.token_for(&addr_b));
    }

    #[test]
    fn krpc_queries_roundtrip() {
        let sender = NodeId([0x11; 20]);
        let target = NodeId([0x22; 20]);
        let info_hash = [0x33u8; 20];
        let queries = vec![
            Query::Ping,
            Query::FindNode { target },
            Query::GetPeers { info_hash },
            Query::AnnouncePeer {
                info_hash,
                port: 6881,
                token: vec![1, 2, 3, 4],
                implied_port: false,
            },
        ];
        for query in queries {
            let encoded = encode_query(b"aa", sender, &query);
            let decoded = decode(&encoded).unwrap();
            assert_eq!(
                decoded,
                KrpcMessage::Query(QueryMessage {
                    transaction: b"aa".to_vec(),
                    sender,
                    query,
                })
            );
        }
    }

    #[test]
    fn krpc_responses_and_errors_roundtrip() {
        let id = NodeId([0x44; 20]);
        let node = Node {
            id: NodeId([0x55; 20]),
            addr: "127.0.0.1:6881".parse().unwrap(),
        };
        let response = KrpcMessage::Response {
            transaction: b"t1".to_vec(),
            data: ResponseData {
                id,
                nodes: vec![node],
                values: vec!["10.0.0.2:80".parse().unwrap()],
                token: Some(vec![9, 8, 7]),
            },
        };
        // encode_response 需要原始 ResponseData；用 match 取出后编码
        let KrpcMessage::Response { transaction, data } = &response else {
            panic!("expected response");
        };
        let encoded = encode_response(transaction, data);
        assert_eq!(decode(&encoded).unwrap(), response);

        let error = KrpcMessage::Error {
            transaction: b"e1".to_vec(),
            code: 203,
            message: "bad token".to_owned(),
        };
        assert_eq!(decode(&encode_error(b"e1", 203, "bad token")).unwrap(), error);
    }

    #[test]
    fn krpc_rejects_malformed_messages() {
        use crate::bencode::{Value, encode};
        use std::collections::BTreeMap;

        let mut root = BTreeMap::new();
        root.insert(b"t".to_vec(), Value::Bytes(b"aa".to_vec()));
        root.insert(b"y".to_vec(), Value::Bytes(b"q".to_vec()));
        root.insert(b"q".to_vec(), Value::Bytes(b"bogus".to_vec()));
        root.insert(b"a".to_vec(), Value::Dict(BTreeMap::new()));
        let bad = encode(&Value::Dict(root));
        assert!(matches!(decode(&bad), Err(KrpcError::Invalid(_))));

        assert!(decode(b"i1e").is_err());
        assert!(decode(b"not bencode").is_err());

        // nodes 字段长度错误
        let mut r = BTreeMap::new();
        r.insert(b"id".to_vec(), Value::Bytes(vec![1u8; 20]));
        r.insert(b"nodes".to_vec(), Value::Bytes(vec![0u8; 25]));
        let mut root = BTreeMap::new();
        root.insert(b"t".to_vec(), Value::Bytes(b"t1".to_vec()));
        root.insert(b"y".to_vec(), Value::Bytes(b"r".to_vec()));
        root.insert(b"r".to_vec(), Value::Dict(r));
        let bad_nodes = encode(&Value::Dict(root));
        assert!(matches!(decode(&bad_nodes), Err(KrpcError::Invalid(_))));
    }

    #[test]
    fn krpc_rejects_wrong_typed_response_fields() {
        use crate::bencode::{Value, decode as bencode_decode, encode};
        use std::collections::BTreeMap;

        let build = |key: &[u8], value: Value| {
            let mut r = BTreeMap::new();
            r.insert(b"id".to_vec(), Value::Bytes(vec![1u8; 20]));
            r.insert(key.to_vec(), value);
            let mut root = BTreeMap::new();
            root.insert(b"t".to_vec(), Value::Bytes(b"t1".to_vec()));
            root.insert(b"y".to_vec(), Value::Bytes(b"r".to_vec()));
            root.insert(b"r".to_vec(), Value::Dict(r));
            encode(&Value::Dict(root))
        };

        let bad_nodes = build(b"nodes", Value::Int(1));
        assert!(matches!(decode(&bad_nodes), Err(KrpcError::Invalid(_))));
        let bad_values = build(b"values", Value::Bytes(b"abc".to_vec()));
        assert!(matches!(decode(&bad_values), Err(KrpcError::Invalid(_))));
        let ok = build(b"unused", Value::Int(0));
        assert!(matches!(
            decode(&ok),
            Ok(KrpcMessage::Response { data, .. })
                if data.nodes.is_empty() && data.values.is_empty() && data.token.is_none()
        ));

        // 仅含 IPv6 节点时 nodes 字段不写入，且解码回空列表
        let ipv6_data = ResponseData {
            id: NodeId([0x44; 20]),
            nodes: vec![Node {
                id: NodeId([0x55; 20]),
                addr: "[::1]:6881".parse().unwrap(),
            }],
            values: Vec::new(),
            token: None,
        };
        let encoded = encode_response(b"v6", &ipv6_data);
        let raw = bencode_decode(&encoded).unwrap();
        let r = raw
            .as_dict()
            .unwrap()
            .get(b"r".as_slice())
            .unwrap()
            .as_dict()
            .unwrap();
        assert!(!r.contains_key(b"nodes".as_slice()));
        assert_eq!(
            decode(&encoded).unwrap(),
            KrpcMessage::Response {
                transaction: b"v6".to_vec(),
                data: ResponseData {
                    id: NodeId([0x44; 20]),
                    nodes: Vec::new(),
                    values: Vec::new(),
                    token: None,
                },
            }
        );
    }
}
