# M3 磁力与去中心化 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 完成设计 spec 中 M3 里程碑：实现扩展协议（BEP 10）、ut_metadata（BEP 9）、ut_pex（BEP 11）与 Mainline DHT（BEP 5）基础节点/遍历查询；支持通过 `magnet:?` 添加任务，经 tracker 发现 peer 并用 ut_metadata 拉取、校验并组装 info 字典后进入正常下载与做种；集成测试验证 DHT 模拟网络、回环 ut_metadata 磁力下载与 PEX 发现新 peer。

**Architecture:** 保持单 Cargo package 与模块边界。`wire` 增加扩展消息变体与 `wire::ext` 编解码（扩展握手/ut_metadata/ut_pex）；`bencode` 增加 `decode_prefix` 以解析带尾部原始数据的 ut_metadata 消息；`peer.rs` 传递扩展消息事件与发送命令；`dht` 从零实现 NodeId、k-bucket 路由表、token 管理、KRPC 编解码与基于 UDP 的节点服务/迭代 get_peers/announce_peer；`session` 增加 `add_magnet` 与元数据获取任务（`torrent::run_magnet`），并在 `Downloader` 中接入扩展握手、ut_metadata 响应与 ut_pex peer 发现。

**Tech Stack:** Rust edition 2024（rustc 1.99.1），继续使用已有依赖（tokio 1.54.2、reqwest 0.13.5、bencode、sha1 0.10、hex 0.4.3、serde/serde_json/toml 等），不新增任何依赖。

## Global Constraints

- 单 git 仓库、单 Cargo package：不得创建 Cargo workspace 或第二份 `Cargo.toml`；不引入新依赖（M3 不新增 crate）。
- 从零实现 BitTorrent/DHT 协议逻辑；解析不可信输入不 panic、不使用 `unwrap` / `expect`（测试代码除外）；peer 单条消息上限 4 MiB；metadata 总大小上限 4 MiB（`MAX_METADATA_SIZE`）、单块上限 16 KiB；bencode 深度上限 64；DHT UDP 包上限 4096 字节；RPC 必须有超时。
- 许可证 MIT；Windows 优先，命令按 PowerShell（pwsh）语法执行；每个任务结束都要 git commit；全部测试必须通过且编译/测试输出无警告。
- `bencode`、`metainfo`、`picker`、`wire`（含 `wire::ext`）保持同步、不依赖 tokio；`dht` 的 KRPC/路由/token 同步可单测，UDP 服务异步（tokio）；异步网络 I/O 位于 tracker、dht 服务与 session。
- 不破坏 M0/M1/M2 既有行为与测试（当前 98 个单元测试 + 9 个集成测试全部通过）。

## M3 Scope Boundaries

- 扩展协议：实现 BEP 10 握手（交换 `ut_metadata` / `ut_pex` 映射与监听端口）、ID 0 握手与后续扩展消息的分发；元数据消息按本地固定 ID（`UT_METADATA_ID = 1` / `UT_PEX_ID = 2`）对外通告，发送时使用对端通告的 ID。扩展握手在连接建立后由编排器通过可靠控制通道发送。
- ut_metadata：客户端请求（`msg_type 0`）、数据（`1`，bencode 头 + 尾部原始分片）、拒绝（`2`）；客户端下载单个/多分片 info 字典并校验 SHA-1 等于磁力 info_hash；服务端（Downloader）对已拥有元数据的 torrent 响应请求并分片返回，越界分片返回 Reject。
- ut_pex：消息编解码（added / dropped 的 IPv4 compact 6 字节列表、added.f 填充 0）；接收对端 PEX 的 added peers 并动态建立新连接（受 `MAX_PEERS` 限制）；向已通告 ut_pex 的已有 peer 广播新 peer 的 added。不处理 IPv6 PEX（后续里程碑）。
- DHT：Mainline DHT（BEP 5）IPv4 UDP；NodeId 160-bit XOR 距离；k-bucket（k=8，含自节点所在桶分裂）；token 为 secret 与 IP 的 SHA-1 前缀，校验恒定时间比较；KRPC ping / find_node / get_peers / announce_peer 与响应/错误编解码；节点服务响应入站查询并把 announce_peer 的 peer 存入内存 peer store（10 分钟过期）；迭代 get_peers 与 announce_peer（逐个查询最接近节点、最多 32 次 RPC，单次 RPC 超时 2 s）；bootstrap 从给定节点执行 find_node。
- 磁力：`Session::add_magnet(magnet: MagnetLink, save_path) -> Result<TorrentId, SessionError>`；元数据阶段仅通过磁力中的 trackers 发现 peer（不把 DHT 接入 Session 自动发现，留到后续里程碑）；元数据获取后构造 `.torrent` 字节（announce=首个 tracker 非空时写入，info 为原始 info 字典字节）交给 `TorrentMeta::from_bytes` 解析（info hash 与磁力一致），创建存储、写入持久化并进入正常下载/做种流程。磁力任务在元数据获取前不被持久化保存；元数据获取失败/超时（20 s）状态置 `Failed`。
- 不做：DHT 与 Session 的自动 peer 发现集成、DHT 持久化节点表、BEP 42 安全节点 ID、IPv6 DHT、PEX IPv6、扩展协议更多扩展（ut_holepunch 等）、真实网络 DHT 冒烟（需外网，不自动执行，列为未验证项）。

## File Structure

- `src/bencode/mod.rs`、`src/bencode/decode.rs`、`src/bencode/tests.rs`（修改）：新增 `decode_prefix` 与测试
- `src/wire/mod.rs`、`src/wire/tests.rs`（修改）：`Message::Extended { id, payload }`、id 20 编解码与测试更新
- `src/wire/ext.rs`（新建）：`ExtendedHandshake`、`MetadataMessage`、`PexMessage`、常量与内联测试
- `src/session/peer.rs`（修改）：`PeerCommand::Extended`、`PeerEvent::Extended` 与 writer/reader 路由
- `src/session/torrent.rs`、`src/session/mod.rs`、`src/session/tests.rs`（修改）：扩展消息分发、ut_metadata 服务、PEX peer 发现、磁力任务与 `add_magnet`
- `src/dht/mod.rs`、`src/dht/krpc.rs`、`src/dht/routing.rs`、`src/dht/node.rs`（新建/修改）：DHT
- `tests/common/mod.rs`（修改）：`spawn_metadata_peer`、`spawn_pex_announcer`
- `tests/m3_magnet.rs`、`tests/m3_pex.rs`（新建）：磁力 ut_metadata 端到端与 PEX 发现集成测试

---

### Task 1: bencode 前缀解码与 wire 扩展消息/扩展协议编解码

**Files:**
- Modify: `src/bencode/mod.rs`、`src/bencode/decode.rs`、`src/bencode/tests.rs`
- Modify: `src/wire/mod.rs`、`src/wire/tests.rs`
- Create: `src/wire/ext.rs`

**Interfaces:**
- Consumes: `bencode::{decode, encode, Value, BencodeError}`
- Produces:
  - `bencode::decode_prefix(input: &[u8]) -> Result<(Value, usize), BencodeError>`
  - `wire::Message::Extended { id: u8, payload: Vec<u8> }`（wire id 20：`[20, id, payload...]`）
  - `wire::ext`：常量 `EXT_HANDSHAKE_ID = 0`、`UT_METADATA_ID = 1`、`UT_PEX_ID = 2`、`METADATA_PIECE_SIZE = 16 * 1024`、`MAX_METADATA_SIZE = 4 * 1024 * 1024`
  - `wire::ext::ExtError { Bencode(BencodeError), Invalid(&'static str) }`
  - `wire::ext::ExtendedHandshake { ut_metadata: Option<u8>, ut_pex: Option<u8>, listen_port: Option<u16> }`：`encode(&self) -> Vec<u8>`、`decode(&[u8]) -> Result<Self, ExtError>`
  - `wire::ext::MetadataMessage { Request { piece: u32 }, Data { piece: u32, total_size: u32, metadata: Vec<u8> }, Reject { piece: u32 } }`：`encode(&self) -> Vec<u8>`、`decode(&[u8]) -> Result<Self, ExtError>`
  - `wire::ext::PexMessage { added: Vec<SocketAddr>, dropped: Vec<SocketAddr> }`：`encode(&self) -> Vec<u8>`、`decode(&[u8]) -> Result<Self, ExtError>`

- [ ] **Step 1: 写失败测试**

在 `src/bencode/tests.rs` 末尾追加：

```rust
#[test]
fn decode_prefix_stops_before_trailing_data() {
    let (value, consumed) = super::decode_prefix(b"d1:ai1eetrailing").unwrap();
    let mut map = BTreeMap::new();
    map.insert(b"a".to_vec(), Value::Int(1));
    assert_eq!(value, Value::Dict(map));
    assert_eq!(consumed, 8);
    assert!(super::decode_prefix(b"i1").is_err());
}
```

在 `src/wire/tests.rs` 的 `messages_roundtrip_through_length_prefixed_frames` 消息列表中加入 `Message::Extended { id: 1, payload: vec![0xde, 0xad, 0xbe, 0xef] }`，并把原有的 `Message::Unknown { id: 20, payload: vec![9, 8, 7] }` 的 id 改为 `21`。在 `rejects_malformed_message_lengths` 末尾追加：

```rust
    assert!(matches!(
        Message::decode(&[20]),
        Err(WireError::InvalidMessageLength { id: 20, len: 0 })
    ));
```

在 `src/wire/mod.rs` 模块声明区追加 `pub mod ext;`，创建 `src/wire/ext.rs`（本步骤先只写测试模块）：

```rust
//! 扩展协议（BEP 10）、ut_metadata（BEP 9）与 ut_pex（BEP 11）编解码。

#[cfg(test)]
mod tests {
    use super::*;

    fn is_invalid_metadata(result: Result<MetadataMessage, ExtError>) -> bool {
        matches!(result, Err(ExtError::Invalid(_)) | Err(ExtError::Bencode(_)))
    }

    #[test]
    fn extended_handshake_roundtrip() {
        let handshake = ExtendedHandshake {
            ut_metadata: Some(3),
            ut_pex: Some(4),
            listen_port: Some(6881),
        };
        let encoded = handshake.encode();
        assert_eq!(ExtendedHandshake::decode(&encoded).unwrap(), handshake);
        let decoded = ExtendedHandshake::decode(b"d1:md11:ut_metadatai7ee1:pi1234ee").unwrap();
        assert_eq!(decoded.ut_metadata, Some(7));
        assert_eq!(decoded.ut_pex, None);
        assert_eq!(decoded.listen_port, Some(1234));
        assert!(ExtendedHandshake::decode(b"i1e").is_err());
    }

    #[test]
    fn metadata_messages_roundtrip_with_trailing_bytes() {
        let request = MetadataMessage::Request { piece: 2 };
        assert_eq!(MetadataMessage::decode(&request.encode()).unwrap(), request);
        let reject = MetadataMessage::Reject { piece: 5 };
        assert_eq!(MetadataMessage::decode(&reject.encode()).unwrap(), reject);

        let data = MetadataMessage::Data {
            piece: 0,
            total_size: 2048,
            metadata: vec![0xAB; 1024],
        };
        assert_eq!(MetadataMessage::decode(&data.encode()).unwrap(), data);

        let over_limit = MetadataMessage::Data {
            piece: 0,
            total_size: 4 * 1024 * 1024 + 1,
            metadata: vec![1],
        };
        assert!(is_invalid_metadata(MetadataMessage::decode(&over_limit.encode())));
        let oversized_piece = MetadataMessage::Data {
            piece: 0,
            total_size: 10,
            metadata: vec![1; 16 * 1024 + 1],
        };
        assert!(is_invalid_metadata(MetadataMessage::decode(
            &oversized_piece.encode()
        )));
        let empty_piece = MetadataMessage::Data {
            piece: 0,
            total_size: 10,
            metadata: Vec::new(),
        };
        assert!(is_invalid_metadata(MetadataMessage::decode(&empty_piece.encode())));
        assert!(is_invalid_metadata(MetadataMessage::decode(b"d1:ai1ee")));
    }

    #[test]
    fn pex_messages_roundtrip_and_validate() {
        let message = PexMessage {
            added: vec![
                "127.0.0.1:6881".parse().unwrap(),
                "10.0.0.2:80".parse().unwrap(),
            ],
            dropped: vec!["192.168.1.9:51413".parse().unwrap()],
        };
        let encoded = message.encode();
        assert_eq!(PexMessage::decode(&encoded).unwrap(), message);
        let decoded = PexMessage::decode(b"d5:added6:\x7f\x00\x00\x01\x1a\xe1e").unwrap();
        assert_eq!(decoded.added, vec!["127.0.0.1:6881".parse().unwrap()]);
        assert!(decoded.dropped.is_empty());
        assert!(matches!(
            PexMessage::decode(b"d5:added5:abcdee"),
            Err(ExtError::Invalid(_))
        ));
        assert!(matches!(PexMessage::decode(b"i1e"), Err(ExtError::Invalid(_))));
    }
}
```

- [ ] **Step 2: 运行测试确认失败**

Run: `cargo test --lib bencode::tests`、`cargo test --lib wire::tests`、`cargo test --lib wire::ext::tests`
Expected: FAIL，编译错误提示 `decode_prefix` / `Message::Extended` / `ExtendedHandshake` 等缺失（预期的失败测试状态）。

- [ ] **Step 3: 实现**

在 `src/bencode/decode.rs` 中（`decode` 之后）追加：

```rust
/// 解码输入前缀中的一个 bencode 值，返回该值与消耗的字节数（允许尾部剩余数据）。
pub fn decode_prefix(input: &[u8]) -> Result<(Value, usize), BencodeError> {
    let mut parser = Parser { input, pos: 0 };
    let value = parser.value(0)?;
    Ok((value, parser.pos))
}
```

在 `src/bencode/mod.rs` 中把 `pub use decode::{decode, raw_dict_value};` 替换为 `pub use decode::{decode, decode_prefix, raw_dict_value};`。

在 `src/wire/mod.rs` 中：
- 增加常量 `pub const MSG_EXTENDED: u8 = 20;`；
- 在 `Message` 枚举 `Cancel { ... },` 之后、`Port(u16),` 之前插入 `Extended { id: u8, payload: Vec<u8> },`；
- 在 `Message::encode` 的 `match self` 中 `Cancel` 分支之后加入：

```rust
            Message::Extended { id, payload } => {
                let mut body = Vec::with_capacity(2 + payload.len());
                body.push(MSG_EXTENDED);
                body.push(*id);
                body.extend_from_slice(payload);
                body
            }
```

- 在 `Message::decode` 的 `match id` 中 `MSG_PORT` 分支之后加入：

```rust
            MSG_EXTENDED => {
                if payload.is_empty() {
                    return Err(WireError::InvalidMessageLength { id, len: 0 });
                }
                Ok(Message::Extended {
                    id: payload[0],
                    payload: payload[1..].to_vec(),
                })
            }
```

创建 `src/wire/ext.rs`（实现 + Step 1 测试模块放在末尾）：

```rust
//! 扩展协议（BEP 10）、ut_metadata（BEP 9）与 ut_pex（BEP 11）编解码。

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use crate::bencode::{BencodeError, Value, decode, decode_prefix, encode};

pub const EXT_HANDSHAKE_ID: u8 = 0;
pub const UT_METADATA_ID: u8 = 1;
pub const UT_PEX_ID: u8 = 2;
pub const METADATA_PIECE_SIZE: usize = 16 * 1024;
pub const MAX_METADATA_SIZE: usize = 4 * 1024 * 1024;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ExtError {
    #[error("bencode error: {0}")]
    Bencode(#[from] BencodeError),
    #[error("invalid extended message: {0}")]
    Invalid(&'static str),
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ExtendedHandshake {
    pub ut_metadata: Option<u8>,
    pub ut_pex: Option<u8>,
    pub listen_port: Option<u16>,
}

impl ExtendedHandshake {
    pub fn encode(&self) -> Vec<u8> {
        let mut root = BTreeMap::new();
        let mut m = BTreeMap::new();
        if let Some(id) = self.ut_metadata {
            m.insert(b"ut_metadata".to_vec(), Value::Int(i64::from(id)));
        }
        if let Some(id) = self.ut_pex {
            m.insert(b"ut_pex".to_vec(), Value::Int(i64::from(id)));
        }
        root.insert(b"m".to_vec(), Value::Dict(m));
        if let Some(port) = self.listen_port {
            root.insert(b"p".to_vec(), Value::Int(i64::from(port)));
        }
        root.insert(b"v".to_vec(), Value::Bytes(b"rust_torrent/0.1".to_vec()));
        encode(&Value::Dict(root))
    }

    pub fn decode(payload: &[u8]) -> Result<Self, ExtError> {
        let value = decode(payload)?;
        let dict = value
            .as_dict()
            .ok_or(ExtError::Invalid("handshake is not a dictionary"))?;
        let m = dict.get(b"m".as_slice()).and_then(Value::as_dict);
        let get_id = |key: &[u8]| -> Option<u8> {
            m.and_then(|m| m.get(key))
                .and_then(Value::as_int)
                .and_then(|value| u8::try_from(value).ok())
        };
        let listen_port = dict
            .get(b"p".as_slice())
            .and_then(Value::as_int)
            .and_then(|value| u16::try_from(value).ok());
        Ok(Self {
            ut_metadata: get_id(b"ut_metadata"),
            ut_pex: get_id(b"ut_pex"),
            listen_port,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MetadataMessage {
    Request { piece: u32 },
    Data {
        piece: u32,
        total_size: u32,
        metadata: Vec<u8>,
    },
    Reject { piece: u32 },
}

impl MetadataMessage {
    pub fn encode(&self) -> Vec<u8> {
        let mut dict = BTreeMap::new();
        match self {
            MetadataMessage::Request { piece } => {
                dict.insert(b"msg_type".to_vec(), Value::Int(0));
                dict.insert(b"piece".to_vec(), Value::Int(i64::from(*piece)));
                encode(&Value::Dict(dict))
            }
            MetadataMessage::Reject { piece } => {
                dict.insert(b"msg_type".to_vec(), Value::Int(2));
                dict.insert(b"piece".to_vec(), Value::Int(i64::from(*piece)));
                encode(&Value::Dict(dict))
            }
            MetadataMessage::Data {
                piece,
                total_size,
                metadata,
            } => {
                dict.insert(b"msg_type".to_vec(), Value::Int(1));
                dict.insert(b"piece".to_vec(), Value::Int(i64::from(*piece)));
                dict.insert(b"total_size".to_vec(), Value::Int(i64::from(*total_size)));
                let mut out = encode(&Value::Dict(dict));
                out.extend_from_slice(metadata);
                out
            }
        }
    }

    pub fn decode(payload: &[u8]) -> Result<Self, ExtError> {
        let (value, consumed) = decode_prefix(payload)?;
        let dict = value
            .as_dict()
            .ok_or(ExtError::Invalid("metadata message is not a dictionary"))?;
        let msg_type = dict
            .get(b"msg_type".as_slice())
            .and_then(Value::as_int)
            .ok_or(ExtError::Invalid("missing msg_type"))?;
        let piece = dict
            .get(b"piece".as_slice())
            .and_then(Value::as_int)
            .and_then(|value| u32::try_from(value).ok())
            .ok_or(ExtError::Invalid("missing piece"))?;
        match msg_type {
            0 => Ok(MetadataMessage::Request { piece }),
            2 => Ok(MetadataMessage::Reject { piece }),
            1 => {
                let total_size = dict
                    .get(b"total_size".as_slice())
                    .and_then(Value::as_int)
                    .and_then(|value| u32::try_from(value).ok())
                    .ok_or(ExtError::Invalid("missing total_size"))?;
                if total_size as usize > MAX_METADATA_SIZE {
                    return Err(ExtError::Invalid("metadata too large"));
                }
                let metadata = payload[consumed..].to_vec();
                if metadata.is_empty() || metadata.len() > METADATA_PIECE_SIZE {
                    return Err(ExtError::Invalid("invalid metadata piece length"));
                }
                Ok(MetadataMessage::Data {
                    piece,
                    total_size,
                    metadata,
                })
            }
            _ => Err(ExtError::Invalid("unknown metadata message type")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PexMessage {
    pub added: Vec<SocketAddr>,
    pub dropped: Vec<SocketAddr>,
}

impl PexMessage {
    pub fn encode(&self) -> Vec<u8> {
        let mut dict = BTreeMap::new();
        dict.insert(b"added".to_vec(), Value::Bytes(compact_peers(&self.added)));
        dict.insert(b"dropped".to_vec(), Value::Bytes(compact_peers(&self.dropped)));
        dict.insert(
            b"added.f".to_vec(),
            Value::Bytes(vec![0u8; self.added.len()]),
        );
        encode(&Value::Dict(dict))
    }

    pub fn decode(payload: &[u8]) -> Result<Self, ExtError> {
        let value = decode(payload)?;
        let dict = value
            .as_dict()
            .ok_or(ExtError::Invalid("pex message is not a dictionary"))?;
        let added = match dict.get(b"added".as_slice()).and_then(Value::as_bytes) {
            Some(bytes) => parse_compact(bytes)?,
            None => Vec::new(),
        };
        let dropped = match dict.get(b"dropped".as_slice()).and_then(Value::as_bytes) {
            Some(bytes) => parse_compact(bytes)?,
            None => Vec::new(),
        };
        Ok(Self { added, dropped })
    }
}

fn compact_peers(peers: &[SocketAddr]) -> Vec<u8> {
    let mut out = Vec::new();
    for peer in peers {
        if let SocketAddr::V4(v4) = peer {
            out.extend_from_slice(&v4.ip().octets());
            out.extend_from_slice(&v4.port().to_be_bytes());
        }
    }
    out
}

fn parse_compact(bytes: &[u8]) -> Result<Vec<SocketAddr>, ExtError> {
    if bytes.len() % 6 != 0 {
        return Err(ExtError::Invalid("compact peers length is not a multiple of 6"));
    }
    let mut peers = Vec::with_capacity(bytes.len() / 6);
    for chunk in bytes.chunks_exact(6) {
        let ip = Ipv4Addr::new(chunk[0], chunk[1], chunk[2], chunk[3]);
        let port = u16::from_be_bytes([chunk[4], chunk[5]]);
        peers.push(SocketAddr::new(IpAddr::V4(ip), port));
    }
    Ok(peers)
}
```

把 Step 1 的测试模块保留在文件末尾。

- [ ] **Step 4: 运行测试确认通过**

Run: `cargo test --lib bencode::tests`、`cargo test --lib wire::tests`、`cargo test --lib wire::ext::tests` 然后 `cargo test`
Expected: PASS（新增与既有测试全部通过，零警告）。

- [ ] **Step 5: 提交**

```powershell
git add src/bencode src/wire
git commit -m "feat: 添加扩展消息、ut_metadata/ut_pex 编解码与前缀 bencode 解码"
```

---

### Task 2: peer 扩展消息发送命令与事件

**Files:**
- Modify: `src/session/peer.rs`
- Modify: `src/session/torrent.rs`
- Modify: `src/session/tests.rs`

**Interfaces:**
- Consumes: `wire::Message::Extended`
- Produces:
  - `peer::PeerCommand::Extended { id: u8, payload: Vec<u8> }`（经可靠控制通道 `ctrl_tx` 发送）
  - `peer::PeerEvent::Extended { peer: u64, id: u8, payload: Vec<u8> }`
  - writer 将 `PeerCommand::Extended` 映射为 `Message::Extended` 并写入帧；reader 将收到的 `Message::Extended` 作为 `PeerEvent::Extended` 上报

- [ ] **Step 1: 写失败测试**

在 `src/session/tests.rs` 末尾追加：

```rust
#[tokio::test]
async fn peer_worker_exchanges_extended_messages() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let info_hash = [0x77u8; 20];
    let our_peer_id = [0x88u8; 20];
    let remote_peer_id = [0x99u8; 20];
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut hs = [0u8; 68];
        socket.read_exact(&mut hs).await.unwrap();
        socket
            .write_all(&Handshake::new(info_hash, remote_peer_id).encode())
            .await
            .unwrap();
        let mut interested = [0u8; 5];
        socket.read_exact(&mut interested).await.unwrap();
        socket
            .write_all(
                &Message::Extended {
                    id: 0,
                    payload: b"d1:md11:ut_metadatai3eee".to_vec(),
                }
                .encode(),
            )
            .await
            .unwrap();
        let mut len_buf = [0u8; 4];
        socket.read_exact(&mut len_buf).await.unwrap();
        let len = u32::from_be_bytes(len_buf) as usize;
        let mut body = vec![0u8; len];
        socket.read_exact(&mut body).await.unwrap();
        let message = Message::decode(&body).unwrap();
        assert_eq!(
            message,
            Message::Extended {
                id: 0,
                payload: vec![1, 2, 3],
            }
        );
    });

    let (events_tx, mut events_rx) = mpsc::channel(16);
    let handle = peer::spawn_peer(5, addr, info_hash, our_peer_id, 2, events_tx);
    handle
        .ctrl_tx
        .send(peer::PeerCommand::Extended {
            id: 0,
            payload: vec![1, 2, 3],
        })
        .unwrap();

    let mut got_extended = false;
    for _ in 0..4 {
        let event = tokio::time::timeout(Duration::from_secs(5), events_rx.recv())
            .await
            .unwrap()
            .unwrap();
        if let PeerEvent::Extended { peer, id, payload } = event {
            assert_eq!(peer, 5);
            assert_eq!(id, 0);
            assert_eq!(payload, b"d1:md11:ut_metadatai3eee");
            got_extended = true;
            break;
        }
    }
    assert!(got_extended);
    server.await.unwrap();
    handle.task.abort();
}
```

- [ ] **Step 2: 运行测试确认失败**

Run: `cargo test --lib session::tests`
Expected: FAIL，编译错误提示 PeerCommand/PeerEvent 缺少 Extended 变体（预期的失败测试状态）。

- [ ] **Step 3: 实现**

对 `src/session/peer.rs`：
- `PeerCommand` 追加 `Extended { id: u8, payload: Vec<u8> },`；
- `PeerEvent` 追加 `Extended { peer: u64, id: u8, payload: Vec<u8> },`；
- 由于 `Extended` 的变体/字段要到 Task 5–6 才被非测试代码使用，为避免零警告约束被破坏，在这两个变体上各加一个窄 `#[allow(dead_code)]` 并附注释（例如 `// wired in M3 Tasks 5-6: extended handshake/ut_metadata/ut_pex`），在 Task 5/6 接线后移除；
- writer 的 `match command` 追加：

```rust
                PeerCommand::Extended { id, payload } => Message::Extended { id, payload },
```

- `handle_message` 的 `match message` 中加入：

```rust
        Message::Extended { id, payload } => {
            send_event(events_tx, PeerEvent::Extended { peer, id, payload }).await?;
        }
```

（若当前文件中事件发送未封装为 `send_event` 函数，按当前文件实际写法改为 `await` 发送并在失败时返回 `Err("event channel closed".to_owned())`。）

对 `src/session/torrent.rs` 做最小适配：在 `run_loop` 的 `match event` 的忽略分支中加入 `PeerEvent::Extended { .. }`，其余逻辑不变。

- [ ] **Step 4: 运行测试确认通过**

Run: `cargo test --lib session::tests` 然后 `cargo test`
Expected: PASS（全部测试通过，零警告）。

- [ ] **Step 5: 提交**

```powershell
git add src/session
git commit -m "feat: peer 支持扩展消息命令与事件"
```

---

### Task 3: DHT 基础：NodeId、k-bucket 路由表、TokenManager 与 KRPC 编解码

**Files:**
- Modify: `src/dht/mod.rs`（替换 M0 骨架）
- Create: `src/dht/routing.rs`
- Create: `src/dht/krpc.rs`

**Interfaces:**
- Consumes: `bencode::{BencodeError, Value, decode, encode}`、`sha1`
- Produces（`pub` 导出）：
  - `routing::NodeId(pub [u8; 20])`：`random() -> Self`、`from_bytes([u8; 20]) -> Self`、`as_bytes(&self) -> &[u8; 20]`、`distance(&self, &NodeId) -> [u8; 20]`、`bucket_index(&self, &NodeId) -> Option<usize>`（0..=159）
  - `routing::Node { id: NodeId, addr: SocketAddr }`、`routing::K = 8`
  - `routing::RoutingTable`：`new(local_id: NodeId) -> Self`、`insert(&mut self, Node)`、`contains(&self, &NodeId) -> bool`、`closest(&self, target: &NodeId, count: usize) -> Vec<Node>`、`len(&self) -> usize`、`is_empty(&self) -> bool`、`local_id(&self) -> NodeId`
  - `routing::TokenManager`：`new(secret: [u8; 16]) -> Self`、`random() -> Self`、`token_for(&self, addr: &SocketAddr) -> Vec<u8>`（8 字节 SHA-1 前缀）、`verify(&self, addr: &SocketAddr, token: &[u8]) -> bool`（恒定时间比较）
  - `krpc::KrpcError { Bencode(BencodeError), Invalid(&'static str) }`
  - `krpc::QueryMessage { transaction: Vec<u8>, sender: NodeId, query: Query }`
  - `krpc::Query { Ping, FindNode { target: NodeId }, GetPeers { info_hash: [u8; 20] }, AnnouncePeer { info_hash: [u8; 20], port: u16, token: Vec<u8>, implied_port: bool } }`
  - `krpc::ResponseData { id: NodeId, nodes: Vec<Node>, values: Vec<SocketAddr>, token: Option<Vec<u8>> }`
  - `krpc::KrpcMessage { Query(QueryMessage), Response { transaction: Vec<u8>, data: ResponseData }, Error { transaction: Vec<u8>, code: i64, message: String } }`（Clone）
  - `krpc::{encode_query, encode_response, encode_error, decode}`

- [ ] **Step 1: 写失败测试**

创建 `src/dht/mod.rs` 临时占位（导出未定义类型会编译失败，作为 RED）：

```rust
//! Mainline DHT（BEP 5）。

mod krpc;
mod routing;

pub use krpc::{KrpcError, KrpcMessage, Query, QueryMessage, ResponseData, decode, encode_error, encode_query, encode_response};
pub use routing::{K, Node, NodeId, RoutingTable, TokenManager};

#[cfg(test)]
mod tests {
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
        for index in 0..10u8 {
            let mut id = [0u8; 20];
            id[1] = index;
            table.insert(Node {
                id: NodeId(id),
                addr: format!("127.0.0.1:{}", 1000 + u16::from(index)).parse().unwrap(),
            });
        }
        assert_eq!(table.len(), 10);
        let mut updated_id = [0u8; 20];
        updated_id[1] = 1;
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
}
```

- [ ] **Step 2: 运行测试确认失败**

Run: `cargo test --lib dht::tests`
Expected: FAIL，编译错误提示找不到 `dht::krpc` / `dht::routing` 等模块（预期的失败测试状态）。

- [ ] **Step 3: 实现 routing 与 krpc**

创建 `src/dht/routing.rs`：

```rust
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

fn split_bucket(bucket: KBucket, local_id: &NodeId) -> (KBucket, KBucket) {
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
    let _ = local_id;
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
                let (left, right) = split_bucket(old, &self.local_id);
                self.buckets.insert(index, right);
                self.buckets.insert(index, left);
                continue;
            }
            return;
        }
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
```

创建 `src/dht/krpc.rs`：

```rust
use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};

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
    if !data.nodes.is_empty() {
        r.insert(b"nodes".to_vec(), Value::Bytes(encode_compact_nodes(&data.nodes)));
    }
    if !data.values.is_empty() {
        let values = data
            .values
            .iter()
            .filter_map(|addr| match addr {
                SocketAddr::V4(v4) => {
                    let mut entry = Vec::with_capacity(6);
                    entry.extend_from_slice(&v4.ip().octets());
                    entry.extend_from_slice(&v4.port().to_be_bytes());
                    Some(Value::Bytes(entry))
                }
                SocketAddr::V6(_) => None,
            })
            .collect();
        r.insert(b"values".to_vec(), Value::List(values));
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
    let nodes = match r.get(b"nodes".as_slice()).and_then(Value::as_bytes) {
        Some(bytes) => decode_compact_nodes(bytes)?,
        None => Vec::new(),
    };
    let values = match r.get(b"values".as_slice()).and_then(Value::as_list) {
        Some(list) => {
            let mut peers = Vec::new();
            for item in list {
                let bytes = item
                    .as_bytes()
                    .ok_or(KrpcError::Invalid("invalid peer entry"))?;
                peers.push(parse_compact_peer(bytes)?);
            }
            peers
        }
        None => Vec::new(),
    };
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
```

- [ ] **Step 4: 运行测试确认通过**

Run: `cargo test --lib dht::tests` 然后 `cargo test`
Expected: PASS（dht 的 7 个测试通过，既有全部测试通过，零警告）。

- [ ] **Step 5: 提交**

```powershell
git add src/dht
git commit -m "feat: 实现 DHT 基础（NodeId、k-bucket 路由表、token 与 KRPC 编解码）"
```

---

### Task 4: DHT UDP 节点服务、迭代 get_peers 与 announce_peer

**Files:**
- Modify: `src/dht/mod.rs`
- Create: `src/dht/node.rs`

**Interfaces:**
- Consumes: `krpc`、`routing::{K, Node, NodeId, RoutingTable, TokenManager}`、`tokio::net::UdpSocket`、`tokio::sync::oneshot`
- Produces（`pub` 导出）：
  - `DhtError { Io(std::io::Error), Timeout, Other(String) }`
  - `DhtNode`：`bind(bind_addr: SocketAddr) -> Result<Self, DhtError>`（async；绑定 UDP 并启动接收任务；Drop 时 abort 接收任务）、`local_addr(&self) -> SocketAddr`、`node_id(&self) -> NodeId`、`ping(&self, addr) -> Result<NodeId, DhtError>`、`find_node(&self, addr, target) -> Result<Vec<Node>, DhtError>`、`bootstrap(&self, addr) -> Result<(), DhtError>`、`get_peers(&self, info_hash: [u8; 20]) -> Result<Vec<SocketAddr>, DhtError>`、`announce_peer(&self, info_hash: [u8; 20], port: u16) -> Result<(), DhtError>`

- [ ] **Step 1: 写失败测试与模块声明**

在 `src/dht/mod.rs` 的模块声明区追加 `mod node;` 与 `pub use node::{DhtError, DhtNode};`，创建 `src/dht/node.rs`（本步骤先只写测试模块，实现留到 Step 3）：

```rust
//! DHT UDP 节点服务与迭代查询。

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
```

- [ ] **Step 2: 运行测试确认失败**

Run: `cargo test --lib dht::node::tests`
Expected: FAIL，编译错误提示 `DhtNode` 未定义等（预期的失败测试状态）。

- [ ] **Step 3: 实现 DHT 节点服务**

在 `src/dht/mod.rs` 中追加 `mod node;` 与 `pub use node::{DhtError, DhtNode};`（若 Step 1 已添加则保持不变）。

创建 `src/dht/node.rs`（替换 Step 1 的占位文件，保留测试模块于文件末尾）：

```rust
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
```

文件末尾保留 Step 1 的测试模块。

- [ ] **Step 4: 运行测试确认通过**

Run: `cargo test --lib dht::node::tests` 然后 `cargo test`
Expected: PASS（DHT 节点 3 个异步测试通过，既有全部测试通过，零警告）。

- [ ] **Step 5: 提交**

```powershell
git add src/dht
git commit -m "feat: 实现 DHT UDP 节点服务与 get_peers/announce_peer 迭代查询"
```

---

### Task 5: Session 磁力任务与 ut_metadata 元数据获取（端到端磁力下载）

**Files:**
- Modify: `src/session/mod.rs`、`src/session/torrent.rs`
- Modify: `tests/common/mod.rs`
- Create: `tests/m3_magnet.rs`

**Interfaces:**
- Consumes: `metainfo::{MagnetLink, TorrentMeta}`、`wire::ext::{ExtendedHandshake, MetadataMessage, EXT_HANDSHAKE_ID, UT_METADATA_ID, METADATA_PIECE_SIZE, MAX_METADATA_SIZE}`、`bencode::raw_dict_value`、`peer::{PeerCommand, PeerEvent, spawn_peer}`
- Produces:
  - `Session::add_magnet(&self, magnet: MagnetLink, save_path: impl Into<PathBuf>) -> Result<TorrentId, SessionError>`
  - `SessionError::DuplicateTorrent(String)` 变体
  - `SessionInner`：`TorrentEntry { meta: Option<TorrentMeta>, storage: Option<Arc<TorrentStorage>>, magnet: Option<MagnetLink>, save_path: PathBuf }`；`set_metadata(&self, id, meta, storage) -> Result<(), String>`；`fail_torrent(&self, generation: u64, id, message: String)`
  - `torrent::run_magnet(id: TorrentId, magnet: MagnetLink, save_path: PathBuf, shared: Arc<SessionInner>, generation: u64)`（async）；内部完成 tracker 发现 → ut_metadata 拉取/校验（SHA-1 == info_hash，20 s 超时）→ 构造 .torrent 解析为 `TorrentMeta` → 打开存储/注册元数据与持久化 → 调用 `run_torrent_inner` 进入正常下载/做种；失败通过 `shared.fail_torrent` 置 Failed
  - `tests/common::spawn_metadata_peer(meta, content) -> (SocketAddr, JoinHandle<()>)`

- [ ] **Step 1: 写失败测试**

在 `tests/common/mod.rs` 顶部导入区追加（保持既有导入不变）：

```rust
use rust_torrent::bencode::raw_dict_value;
use rust_torrent::wire::ext::{
    EXT_HANDSHAKE_ID, ExtendedHandshake, METADATA_PIECE_SIZE, MetadataMessage, UT_METADATA_ID,
};
```

在 `tests/common/mod.rs` 末尾追加：

```rust
/// 同时支持 ut_metadata 与普通下载的假 peer（每个连接独立处理，接受多次连接）。
pub async fn spawn_metadata_peer(
    meta: TorrentMeta,
    content: Vec<u8>,
) -> (SocketAddr, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        loop {
            let Ok((socket, _)) = listener.accept().await else {
                break;
            };
            let meta = meta.clone();
            let content = content.clone();
            tokio::spawn(async move {
                serve_metadata_peer(socket, meta, content).await;
            });
        }
    });
    (addr, task)
}

async fn serve_metadata_peer(mut socket: TcpStream, meta: TorrentMeta, content: Vec<u8>) {
    let mut handshake_buf = [0u8; 68];
    if socket.read_exact(&mut handshake_buf).await.is_err() {
        return;
    }
    let Ok(handshake) = Handshake::decode(&handshake_buf) else {
        return;
    };
    if handshake.info_hash != meta.info_hash.0 {
        return;
    }
    let peer_id = *b"-RT9002-metapeer0001";
    if socket
        .write_all(&Handshake::new(meta.info_hash.0, peer_id).encode())
        .await
        .is_err()
    {
        return;
    }
    let Some(info_bytes) = raw_dict_value(&meta.raw_bytes, b"info")
        .ok()
        .flatten()
        .map(|bytes| bytes.to_vec())
    else {
        return;
    };
    let ext_handshake = ExtendedHandshake {
        ut_metadata: Some(UT_METADATA_ID),
        ut_pex: None,
        listen_port: None,
    }
    .encode();
    if socket
        .write_all(
            &Message::Extended {
                id: EXT_HANDSHAKE_ID,
                payload: ext_handshake,
            }
            .encode(),
        )
        .await
        .is_err()
    {
        return;
    }
    let piece_count = meta.pieces.len();
    let mut bitfield = vec![0u8; piece_count.div_ceil(8)];
    for index in 0..piece_count {
        bitfield[index / 8] |= 1 << (7 - (index % 8));
    }
    if socket.write_all(&Message::Bitfield(bitfield).encode()).await.is_err() {
        return;
    }
    loop {
        let Some(message) = read_test_message(&mut socket).await else {
            return;
        };
        match message {
            Message::Interested => {
                if socket.write_all(&Message::Unchoke.encode()).await.is_err() {
                    return;
                }
            }
            Message::Request {
                index,
                begin,
                length,
            } => {
                let piece_index = index as usize;
                if piece_index >= piece_count {
                    return;
                }
                let piece_start = piece_index as u64 * u64::from(meta.piece_length);
                let piece_len = meta
                    .total_length
                    .saturating_sub(piece_start)
                    .min(u64::from(meta.piece_length)) as u32;
                if begin.checked_add(length).is_none_or(|end| end > piece_len) {
                    return;
                }
                let start = piece_start + u64::from(begin);
                let end = start + u64::from(length);
                if end as usize > content.len() {
                    return;
                }
                let data = content[start as usize..end as usize].to_vec();
                if socket
                    .write_all(&Message::Piece { index, begin, data }.encode())
                    .await
                    .is_err()
                {
                    return;
                }
            }
            Message::Extended { id, payload } => {
                if id == UT_METADATA_ID {
                    if let Ok(MetadataMessage::Request { piece }) =
                        MetadataMessage::decode(&payload)
                    {
                        let total = info_bytes.len();
                        let start = piece as usize * METADATA_PIECE_SIZE;
                        let response = if start >= total {
                            MetadataMessage::Reject { piece }
                        } else {
                            let end = (start + METADATA_PIECE_SIZE).min(total);
                            MetadataMessage::Data {
                                piece,
                                total_size: total as u32,
                                metadata: info_bytes[start..end].to_vec(),
                            }
                        };
                        let frame = Message::Extended {
                            id: UT_METADATA_ID,
                            payload: response.encode(),
                        }
                        .encode();
                        if socket.write_all(&frame).await.is_err() {
                            return;
                        }
                    }
                }
            }
            _ => {}
        }
    }
}
```

创建 `tests/m3_magnet.rs`：

```rust
mod common;

use std::time::Duration;

use rust_torrent::metainfo::MagnetLink;
use rust_torrent::session::{Session, SessionConfig, TorrentState};

#[tokio::test]
async fn magnet_fetches_metadata_and_downloads() {
    let content: Vec<u8> = (0..70_000u32).map(|i| (i % 227) as u8).collect();
    let placeholder = common::single_file_torrent(
        "data.bin",
        &content,
        32_768,
        "http://127.0.0.1:1/announce",
    );
    let (peer_addr, peer_task) =
        common::spawn_metadata_peer(placeholder, content.clone()).await;
    let (tracker_addr, requests, tracker_task) =
        common::spawn_http_tracker(vec![peer_addr]).await;
    let tracker_url = format!("http://{tracker_addr}/announce");
    let meta = common::single_file_torrent("data.bin", &content, 32_768, &tracker_url);
    let encoded_tracker =
        percent_encoding::utf8_percent_encode(&tracker_url, percent_encoding::NON_ALPHANUMERIC)
            .to_string();
    let magnet_uri = format!(
        "magnet:?xt=urn:btih:{}&dn=data.bin&tr={}",
        meta.info_hash.to_hex(),
        encoded_tracker
    );
    let magnet = MagnetLink::parse(&magnet_uri).unwrap();

    let dir = common::TempDir::new();
    let session = Session::new(SessionConfig::default());
    let id = session.add_magnet(magnet, dir.path.clone()).unwrap();
    assert_eq!(session.status(id).unwrap().state, TorrentState::Queued);
    session
        .wait_for_completion(id, Duration::from_secs(20))
        .await
        .unwrap();

    let status = session.status(id).unwrap();
    assert_eq!(status.state, TorrentState::Completed);
    assert_eq!(status.name, "data.bin");
    assert_eq!(status.total_length, content.len() as u64);
    assert_eq!(status.total_pieces, 3);
    assert_eq!(std::fs::read(dir.path.join("data.bin")).unwrap(), content);
    assert!(requests
        .lock()
        .unwrap()
        .iter()
        .any(|request| request.contains("event=started")));

    peer_task.abort();
    tracker_task.abort();
}
```

- [ ] **Step 2: 运行测试确认失败**

Run: `cargo test --test m3_magnet`
Expected: FAIL，编译错误提示 `Session::add_magnet` 不存在（预期的失败测试状态）。

- [ ] **Step 3: 实现**

对 `src/session/mod.rs` 做以下修改（先读取当前文件确认精确文本）：
1. 导入 `MagnetLink`：`use crate::metainfo::{MagnetLink, TorrentMeta};`；
2. `SessionError` 增加变体 `#[error("torrent already added: {0}")] DuplicateTorrent(String),`；
3. `TorrentEntry` 改为：

```rust
struct TorrentEntry {
    meta: Option<TorrentMeta>,
    storage: Option<Arc<TorrentStorage>>,
    magnet: Option<MagnetLink>,
    save_path: PathBuf,
}
```

4. `add_torrent` 插入条目处改为：

```rust
            entries.insert(
                id,
                TorrentEntry {
                    meta: Some(meta.clone()),
                    storage: Some(Arc::clone(&storage)),
                    magnet: None,
                    save_path,
                },
            );
```

（注意 `add_torrent` 中 `save_path` 先 clone 给 entry 再用于 `TorrentStorage::open` 或调整顺序以避免 move 冲突。）
5. `spawn_task` 改为根据条目类型选择任务：

```rust
    fn spawn_task(&self, id: TorrentId) {
        let task_data = self.inner.entries.lock().ok().and_then(|entries| {
            entries.get(&id).map(|entry| {
                (
                    entry.meta.clone(),
                    entry.storage.clone(),
                    entry.magnet.clone(),
                    entry.save_path.clone(),
                )
            })
        });
        let Some((meta, storage, magnet, save_path)) = task_data else {
            return;
        };
        let generation = self
            .inner
            .next_generation
            .fetch_add(1, Ordering::Relaxed);
        {
            let Ok(mut generations) = self.inner.generations.lock() else {
                return;
            };
            generations.insert(id, generation);
        }
        let inner = Arc::clone(&self.inner);
        let handle = match (meta, storage, magnet) {
            (Some(meta), Some(storage), _) => tokio::spawn(async move {
                torrent::run_torrent(id, meta, storage, inner, generation).await;
            }),
            (None, _, Some(magnet)) => tokio::spawn(async move {
                torrent::run_magnet(id, magnet, save_path, inner, generation).await;
            }),
            _ => return,
        };
        if let Ok(mut tasks) = self.inner.tasks.lock() {
            if let Some(old) = tasks.insert(id, handle) {
                old.abort();
            }
        }
    }
```

（若当前 `spawn_task` 的结构/锁顺序略有不同，保持“先写入 generation 再 spawn”的语义等价改写。）

6. 新增 `add_magnet`（放在 `add_torrent` 之后）：

```rust
    pub fn add_magnet(
        &self,
        magnet: MagnetLink,
        save_path: impl Into<PathBuf>,
    ) -> Result<TorrentId, SessionError> {
        let save_path = save_path.into();
        let info_hash = magnet.info_hash;
        if let Ok(entries) = self.inner.entries.lock() {
            let duplicate = entries.values().any(|entry| {
                entry
                    .meta
                    .as_ref()
                    .is_some_and(|meta| meta.info_hash == info_hash)
                    || entry
                        .magnet
                        .as_ref()
                        .is_some_and(|m| m.info_hash == info_hash)
            });
            if duplicate {
                return Err(SessionError::DuplicateTorrent(info_hash.to_hex()));
            }
        }
        let id = TorrentId(self.next_id.fetch_add(1, Ordering::Relaxed));
        let name = magnet
            .display_name
            .clone()
            .unwrap_or_else(|| info_hash.to_hex());
        self.inner.set_status(TorrentStatus {
            id,
            state: TorrentState::Queued,
            name,
            total_length: 0,
            downloaded: 0,
            uploaded: 0,
            total_pieces: 0,
            completed_pieces: 0,
            connected_peers: 0,
            error: None,
        });
        if let Ok(mut entries) = self.inner.entries.lock() {
            entries.insert(
                id,
                TorrentEntry {
                    meta: None,
                    storage: None,
                    magnet: Some(magnet),
                    save_path,
                },
            );
        }
        self.spawn_task(id);
        Ok(id)
    }
```

7. 在 `impl SessionInner` 中追加：

```rust
    /// 磁力任务获取并校验元数据后，写入条目与持久化，并更新状态中的名称/总长/分片数。
    pub(super) fn set_metadata(
        &self,
        id: TorrentId,
        meta: TorrentMeta,
        storage: Arc<TorrentStorage>,
    ) -> Result<(), String> {
        self.persist_torrent(&meta, &storage)
            .map_err(|err| format!("persist torrent failed: {err}"))?;
        {
            let Ok(mut entries) = self.entries.lock() else {
                return Err("entries lock poisoned".to_owned());
            };
            let Some(entry) = entries.get_mut(&id) else {
                return Err("torrent entry missing".to_owned());
            };
            entry.meta = Some(meta.clone());
            entry.storage = Some(Arc::clone(&storage));
            entry.magnet = None;
        }
        if let Ok(mut statuses) = self.statuses.lock() {
            if let Some(status) = statuses.get_mut(&id) {
                status.name = meta.name.clone();
                status.total_length = meta.total_length;
                status.total_pieces = storage.piece_count();
            }
        }
        Ok(())
    }

    /// 以代际门控把当前 torrent 状态置为 Failed（用于磁力元数据阶段失败）。
    pub(super) fn fail_torrent(&self, generation: u64, id: TorrentId, message: String) {
        let Ok(generations) = self.generations.lock() else {
            return;
        };
        if generations.get(&id).copied() != Some(generation) {
            return;
        }
        if let Ok(mut statuses) = self.statuses.lock() {
            if let Some(status) = statuses.get_mut(&id) {
                status.state = TorrentState::Failed;
                status.error = Some(message);
            }
        }
    }
```

（注意 `persist_torrent` 为 `SessionInner` 私有方法，此处同模块可调用；若其签名不同请按当前文件适配。）

对 `src/session/torrent.rs` 追加（导入区补充 `use std::path::PathBuf;`、`use crate::metainfo::MagnetLink;`、`use crate::wire::ext::{EXT_HANDSHAKE_ID, ExtendedHandshake, MAX_METADATA_SIZE, METADATA_PIECE_SIZE, MetadataMessage, UT_METADATA_ID};`，以及所需的 `std::collections::HashMap/HashSet`、`tokio::time::timeout` 等若不在此前导入）：

```rust
pub(super) async fn run_magnet(
    id: TorrentId,
    magnet: MagnetLink,
    save_path: PathBuf,
    shared: Arc<SessionInner>,
    generation: u64,
) {
    if let Err(message) = run_magnet_inner(id, &magnet, &save_path, &shared, generation).await {
        shared.fail_torrent(generation, id, message);
    }
}

async fn run_magnet_inner(
    id: TorrentId,
    magnet: &MagnetLink,
    save_path: &PathBuf,
    shared: &Arc<SessionInner>,
    generation: u64,
) -> Result<(), String> {
    let peer_addresses = discover_magnet_peers(magnet, shared).await?;
    let info_bytes = fetch_metadata(
        magnet.info_hash.0,
        shared.peer_id(),
        shared.config().listen_port,
        &peer_addresses,
    )
    .await?;
    let raw_torrent = build_torrent_bytes(magnet, &info_bytes);
    let meta = TorrentMeta::from_bytes(&raw_torrent)
        .map_err(|err| format!("invalid fetched metadata: {err}"))?;
    if meta.info_hash != magnet.info_hash {
        return Err("metadata info hash mismatch".to_owned());
    }
    let storage = Arc::new(
        TorrentStorage::open(&meta, save_path)
            .map_err(|err| format!("storage open failed: {err}"))?,
    );
    shared.set_metadata(id, meta.clone(), Arc::clone(&storage))?;
    run_torrent_inner(id, &meta, &storage, shared, generation).await
}

async fn discover_magnet_peers(
    magnet: &MagnetLink,
    shared: &SessionInner,
) -> Result<Vec<SocketAddr>, String> {
    if magnet.trackers.is_empty() {
        return Err("magnet has no trackers (DHT peer discovery is not wired into Session yet)".to_owned());
    }
    let request = AnnounceRequest {
        info_hash: magnet.info_hash.0,
        peer_id: shared.peer_id(),
        port: shared.config().listen_port,
        uploaded: 0,
        downloaded: 0,
        left: 0,
        event: AnnounceEvent::Started,
    };
    let mut last_error = None;
    for url in &magnet.trackers {
        match tracker::announce(url, &request).await {
            Ok(response) => {
                if !response.peers.is_empty() {
                    return Ok(response.peers);
                }
                last_error = Some(format!("{url}: tracker returned no peers"));
            }
            Err(err) => last_error = Some(format!("{url}: {err}")),
        }
    }
    Err(match last_error {
        Some(message) => format!("tracker announce failed: {message}"),
        None => "tracker returned no peers".to_owned(),
    })
}

/// 用首个 tracker 作为 announce、原始 info 字典字节作为 info 构造 .torrent 字节。
fn build_torrent_bytes(magnet: &MagnetLink, info_bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.push(b'd');
    if let Some(tracker) = magnet.trackers.first() {
        let key = b"announce";
        out.extend_from_slice(key.len().to_string().as_bytes());
        out.push(b':');
        out.extend_from_slice(key);
        let value = tracker.as_bytes();
        out.extend_from_slice(value.len().to_string().as_bytes());
        out.push(b':');
        out.extend_from_slice(value);
    }
    let key = b"info";
    out.extend_from_slice(key.len().to_string().as_bytes());
    out.push(b':');
    out.extend_from_slice(key);
    out.extend_from_slice(info_bytes);
    out.push(b'e');
    out
}

struct MetadataPeer {
    ctrl_tx: mpsc::UnboundedSender<PeerCommand>,
    remote_metadata_id: Option<u8>,
}

async fn fetch_metadata(
    info_hash: [u8; 20],
    our_peer_id: [u8; 20],
    listen_port: u16,
    peers: &[SocketAddr],
) -> Result<Vec<u8>, String> {
    const METADATA_TIMEOUT: Duration = Duration::from_secs(20);
    let (events_tx, mut events_rx) = mpsc::channel::<PeerEvent>(256);
    let mut handles = Vec::new();
    let mut peer_links: HashMap<u64, MetadataPeer> = HashMap::new();
    let mut seen = HashSet::new();
    let handshake_payload = ExtendedHandshake {
        ut_metadata: Some(UT_METADATA_ID),
        ut_pex: None,
        listen_port: Some(listen_port),
    }
    .encode();
    let mut next_peer = 1u64;
    for addr in peers
        .iter()
        .copied()
        .filter(|addr| seen.insert(*addr))
        .take(MAX_PEERS)
    {
        let peer = next_peer;
        next_peer += 1;
        let handle = spawn_peer(
            peer,
            addr,
            info_hash,
            our_peer_id,
            0,
            events_tx.clone(),
        );
        let ctrl_tx = handle.ctrl_tx.clone();
        let _ = ctrl_tx.send(PeerCommand::Extended {
            id: EXT_HANDSHAKE_ID,
            payload: handshake_payload.clone(),
        });
        peer_links.insert(
            peer,
            MetadataPeer {
                ctrl_tx,
                remote_metadata_id: None,
            },
        );
        handles.push(handle.task);
    }
    drop(events_tx);
    if peer_links.is_empty() {
        for handle in handles {
            handle.abort();
        }
        return Err("no peers available for metadata".to_owned());
    }

    let exchange = timeout(METADATA_TIMEOUT, async move {
        let mut total_size: Option<usize> = None;
        let mut chunks: HashMap<u32, Vec<u8>> = HashMap::new();
        loop {
            let Some(event) = events_rx.recv().await else {
                return Err("all peers disconnected before metadata".to_owned());
            };
            match event {
                PeerEvent::Extended { peer, id, payload } => {
                    if id == EXT_HANDSHAKE_ID {
                        let Ok(handshake) = ExtendedHandshake::decode(&payload) else {
                            continue;
                        };
                        if let Some(link) = peer_links.get_mut(&peer) {
                            link.remote_metadata_id = handshake.ut_metadata;
                            if let Some(remote_id) = handshake.ut_metadata {
                                let _ = link.ctrl_tx.send(PeerCommand::Extended {
                                    id: remote_id,
                                    payload: MetadataMessage::Request { piece: 0 }.encode(),
                                });
                            }
                        }
                    } else if id == UT_METADATA_ID {
                        let Ok(message) = MetadataMessage::decode(&payload) else {
                            continue;
                        };
                        match message {
                            MetadataMessage::Data {
                                piece,
                                total_size: declared,
                                metadata,
                            } => {
                                let total = declared as usize;
                                if total == 0 || total > MAX_METADATA_SIZE {
                                    continue;
                                }
                                if let Some(existing) = total_size {
                                    if existing != total {
                                        continue;
                                    }
                                } else {
                                    total_size = Some(total);
                                }
                                let chunk_count = total.div_ceil(METADATA_PIECE_SIZE);
                                if piece as usize >= chunk_count {
                                    continue;
                                }
                                let expected_len = (total
                                    - piece as usize * METADATA_PIECE_SIZE)
                                    .min(METADATA_PIECE_SIZE);
                                if metadata.len() != expected_len {
                                    continue;
                                }
                                chunks.entry(piece).or_insert(metadata);
                                if chunks.len() == chunk_count {
                                    let mut info_bytes = Vec::with_capacity(total);
                                    let mut complete = true;
                                    for index in 0..chunk_count {
                                        if let Some(chunk) = chunks.get(&(index as u32)) {
                                            info_bytes.extend_from_slice(chunk);
                                        } else {
                                            complete = false;
                                            break;
                                        }
                                    }
                                    if !complete {
                                        continue;
                                    }
                                    use sha1::{Digest, Sha1};
                                    let digest = Sha1::digest(&info_bytes);
                                    let mut hash = [0u8; 20];
                                    hash.copy_from_slice(digest.as_slice());
                                    if hash == info_hash {
                                        return Ok(info_bytes);
                                    }
                                    return Err("metadata hash mismatch".to_owned());
                                }
                                if let Some(link) = peer_links.get(&peer) {
                                    if let Some(remote_id) = link.remote_metadata_id {
                                        if let Some(next) = (0..chunk_count as u32)
                                            .find(|index| !chunks.contains_key(index))
                                        {
                                            let _ = link.ctrl_tx.send(PeerCommand::Extended {
                                                id: remote_id,
                                                payload: MetadataMessage::Request { piece: next }
                                                    .encode(),
                                            });
                                        }
                                    }
                                }
                            }
                            MetadataMessage::Reject { piece } => {
                                let _ = piece;
                            }
                            MetadataMessage::Request { .. } => {}
                        }
                    }
                }
                PeerEvent::Disconnected { peer, .. } => {
                    peer_links.remove(&peer);
                    if peer_links.is_empty() {
                        return Err("all peers disconnected before metadata".to_owned());
                    }
                }
                _ => {}
            }
        }
    })
    .await;
    for handle in handles {
        handle.abort();
    }
    match exchange {
        Ok(result) => result,
        Err(_) => Err("metadata fetch timed out".to_owned()),
    }
}
```

- [ ] **Step 4: 运行测试确认通过**

Run: `cargo test --test m3_magnet`
Expected: PASS（1 passed；磁力拉取元数据后完成下载）。

Run: `cargo test`
Expected: PASS（全部既有测试与 m3_magnet 通过，零警告）。

- [ ] **Step 5: 提交**

```powershell
git add src/session tests/common tests/m3_magnet.rs
git commit -m "feat: 支持磁力添加任务与 ut_metadata 元数据获取"
```

---

### Task 6: ut_pex 发现新 peer、扩展消息分发与 ut_metadata 服务

**Files:**
- Modify: `src/session/torrent.rs`
- Modify: `tests/common/mod.rs`
- Create: `tests/m3_pex.rs`

**Interfaces:**
- Consumes: `wire::ext::{ExtendedHandshake, MetadataMessage, PexMessage, EXT_HANDSHAKE_ID, UT_METADATA_ID, UT_PEX_ID, METADATA_PIECE_SIZE}`、`bencode::raw_dict_value`、`peer::{PeerCommand, PeerEvent, encode_bitfield, spawn_peer}`
- Produces:
  - `Downloader` 对每个 peer 发送扩展握手（`ut_metadata = 1`、`ut_pex = 2`、监听端口），记录对端通告的 `remote_ut_metadata` / `remote_ut_pex`
  - 收到 `Extended { id: EXT_HANDSHAKE_ID }`：解析并记录对端 ID；收到 `Extended { id: UT_METADATA_ID }` 的 `Request`：在拥有元数据时按分片响应 `Data`（使用对端通告的 `remote_ut_metadata` id），越界返回 `Reject`；收到 `Extended { id: UT_PEX_ID }`：解析 `PexMessage`，对 `added` 中的新 peer 建立连接（≤ `MAX_PEERS`），并向其它已通告 `ut_pex` 的 peer 广播该新 peer（`added`，使用各自通告的 id）
  - `tests/common::spawn_pex_announcer(info_hash: [u8; 20], added: Vec<SocketAddr>) -> (SocketAddr, JoinHandle<()>)`
  - `tests/m3_pex.rs`：`pex_added_peer_is_used_for_download`

- [ ] **Step 1: 写失败测试**

在 `tests/common/mod.rs` 中把来自 `rust_torrent::wire::ext` 的导入更新为包含 `PexMessage`：

```rust
use rust_torrent::wire::ext::{
    EXT_HANDSHAKE_ID, ExtendedHandshake, METADATA_PIECE_SIZE, MetadataMessage, PexMessage,
    UT_METADATA_ID,
};
```

在 `tests/common/mod.rs` 末尾追加：

```rust
/// 仅用于 PEX 发现的假 peer：完成握手并通告 ut_pex，收到客户端扩展握手的 ut_pex id 后
/// 发送一条 PEX added 消息，然后保持连接。
pub async fn spawn_pex_announcer(
    info_hash: [u8; 20],
    added: Vec<SocketAddr>,
) -> (SocketAddr, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let added = added.clone();
            tokio::spawn(async move {
                let mut hs = [0u8; 68];
                if socket.read_exact(&mut hs).await.is_err() {
                    return;
                }
                let Ok(handshake) = Handshake::decode(&hs) else {
                    return;
                };
                if handshake.info_hash != info_hash {
                    return;
                }
                let peer_id = *b"-RT9003-pexpeer00001";
                if socket
                    .write_all(&Handshake::new(info_hash, peer_id).encode())
                    .await
                    .is_err()
                {
                    return;
                }
                let exth = ExtendedHandshake {
                    ut_metadata: None,
                    ut_pex: Some(1),
                    listen_port: None,
                }
                .encode();
                if socket
                    .write_all(
                        &Message::Extended {
                            id: EXT_HANDSHAKE_ID,
                            payload: exth,
                        }
                        .encode(),
                    )
                    .await
                    .is_err()
                {
                    return;
                }
                let mut sent_pex = false;
                loop {
                    let Some(message) = read_test_message(&mut socket).await else {
                        return;
                    };
                    match message {
                        Message::Interested => {
                            let _ = socket.write_all(&Message::Unchoke.encode()).await;
                        }
                        Message::Extended { id: 0, payload } if !sent_pex => {
                            if let Ok(remote) = ExtendedHandshake::decode(&payload) {
                                if let Some(remote_id) = remote.ut_pex {
                                    let pex = PexMessage {
                                        added: added.clone(),
                                        dropped: Vec::new(),
                                    }
                                    .encode();
                                    let _ = socket
                                        .write_all(
                                            &Message::Extended {
                                                id: remote_id,
                                                payload: pex,
                                            }
                                            .encode(),
                                        )
                                        .await;
                                    sent_pex = true;
                                }
                            }
                        }
                        _ => {}
                    }
                }
            });
        }
    });
    (addr, task)
}
```

创建 `tests/m3_pex.rs`：

```rust
mod common;

use std::time::Duration;

use rust_torrent::session::{Session, SessionConfig, TorrentState};

#[tokio::test]
async fn pex_added_peer_is_used_for_download() {
    let content: Vec<u8> = (0..40_000u32).map(|i| (i % 219) as u8).collect();
    let placeholder = common::single_file_torrent(
        "data.bin",
        &content,
        16_384,
        "http://127.0.0.1:1/announce",
    );
    let info_hash = placeholder.info_hash.0;
    let (seeder_addr, seeder_task) =
        common::spawn_seeder(placeholder, content.clone()).await;
    let (announcer_addr, announcer_task) =
        common::spawn_pex_announcer(info_hash, vec![seeder_addr]).await;
    let (tracker_addr, _tracker_requests, tracker_task) =
        common::spawn_http_tracker(vec![announcer_addr]).await;
    let tracker_url = format!("http://{tracker_addr}/announce");
    let meta = common::single_file_torrent("data.bin", &content, 16_384, &tracker_url);

    let dir = common::TempDir::new();
    let session = Session::new(SessionConfig::default());
    let id = session.add_torrent(meta, dir.path.clone()).unwrap();
    session
        .wait_for_completion(id, Duration::from_secs(15))
        .await
        .unwrap();
    assert_eq!(session.status(id).unwrap().state, TorrentState::Completed);
    assert_eq!(std::fs::read(dir.path.join("data.bin")).unwrap(), content);

    seeder_task.abort();
    announcer_task.abort();
    tracker_task.abort();
}
```

- [ ] **Step 2: 运行测试确认失败**

Run: `cargo test --test m3_pex`
Expected: FAIL（超时，因为 Downloader 尚未处理扩展握手与 PEX added 消息；预期的失败测试状态）。

- [ ] **Step 3: 实现**

对 `src/session/torrent.rs` 做以下修改（基于当前 Task 5 之后的文件，保持代际门控与既有逻辑不变）：

1. 导入区增加：

```rust
use crate::bencode::raw_dict_value;
use crate::wire::ext::{
    EXT_HANDSHAKE_ID, ExtendedHandshake, METADATA_PIECE_SIZE, MetadataMessage, PexMessage,
    UT_METADATA_ID, UT_PEX_ID,
};
```

2. `PeerState` 增加字段：

```rust
    remote_ut_metadata: Option<u8>,
    remote_ut_pex: Option<u8>,
```

3. `Downloader` 增加字段：

```rust
    events_tx: mpsc::Sender<PeerEvent>,
    next_peer: u64,
    seen_peers: HashSet<SocketAddr>,
    ext_handshake: Vec<u8>,
    metadata_bytes: Option<Vec<u8>>,
```

4. `download()` 中：
   - 构造 `ext_handshake` 与 `metadata_bytes`：

```rust
    let ext_handshake = ExtendedHandshake {
        ut_metadata: Some(UT_METADATA_ID),
        ut_pex: Some(UT_PEX_ID),
        listen_port: Some(shared.config().listen_port),
    }
    .encode();
    let metadata_bytes = raw_dict_value(&meta.raw_bytes, b"info")
        .ok()
        .flatten()
        .map(|bytes| bytes.to_vec());
```

   - 初始 peer 循环中，在 `spawn_peer(...)` 之后通过控制通道发送初始 Bitfield（若 Task 9 代码已发送则保留）与扩展握手：

```rust
        let _ = handle.ctrl_tx.send(PeerCommand::Extended {
            id: EXT_HANDSHAKE_ID,
            payload: ext_handshake.clone(),
        });
```

   - `PeerState { ... }` 初始化增加 `remote_ut_metadata: None, remote_ut_pex: None,`；
   - 不再 `drop(events_tx)`；构造 `Downloader` 时传入 `events_tx, next_peer, seen_peers: seen, ext_handshake, metadata_bytes`（若下载循环先 drop 了 events_tx，改为移入 Downloader）。

5. `run_loop` 中把 `PeerEvent::Extended { .. }` 从忽略分支移出，改为：

```rust
                PeerEvent::Extended { peer, id, payload } => {
                    self.handle_extended(peer, id, payload).await?;
                }
```

6. 在 `impl Downloader<'_>` 中增加：

```rust
    async fn handle_extended(&mut self, peer: u64, id: u8, payload: Vec<u8>) -> Result<(), String> {
        if id == EXT_HANDSHAKE_ID {
            let Ok(handshake) = ExtendedHandshake::decode(&payload) else {
                return Ok(());
            };
            if let Some(state) = self.peers.get_mut(&peer) {
                state.remote_ut_metadata = handshake.ut_metadata;
                state.remote_ut_pex = handshake.ut_pex;
            }
            return Ok(());
        }
        if id == UT_METADATA_ID {
            let Ok(message) = MetadataMessage::decode(&payload) else {
                return Ok(());
            };
            if let MetadataMessage::Request { piece } = message {
                let Some((remote_id, ctrl_tx)) = self.peers.get(&peer).and_then(|state| {
                    state
                        .remote_ut_metadata
                        .map(|remote_id| (remote_id, state.ctrl_tx.clone()))
                }) else {
                    return Ok(());
                };
                let Some(info_bytes) = &self.metadata_bytes else {
                    return Ok(());
                };
                let total = info_bytes.len();
                let start = piece as usize * METADATA_PIECE_SIZE;
                let response = if start >= total {
                    MetadataMessage::Reject { piece }
                } else {
                    let end = (start + METADATA_PIECE_SIZE).min(total);
                    MetadataMessage::Data {
                        piece,
                        total_size: total as u32,
                        metadata: info_bytes[start..end].to_vec(),
                    }
                };
                let _ = ctrl_tx.send(PeerCommand::Extended {
                    id: remote_id,
                    payload: response.encode(),
                });
            }
            return Ok(());
        }
        if id == UT_PEX_ID {
            let Ok(pex) = PexMessage::decode(&payload) else {
                return Ok(());
            };
            for addr in pex.added {
                self.add_discovered_peer(addr).await;
            }
        }
        Ok(())
    }

    async fn add_discovered_peer(&mut self, addr: SocketAddr) {
        if self.peers.len() >= MAX_PEERS || !self.seen_peers.insert(addr) {
            return;
        }
        let peer = self.next_peer;
        self.next_peer += 1;
        let handle = spawn_peer(
            peer,
            addr,
            self.meta.info_hash.0,
            self.shared.peer_id(),
            self.storage.piece_count(),
            self.events_tx.clone(),
        );
        self.choke.add_peer(peer);
        let _ = handle
            .ctrl_tx
            .send(PeerCommand::Bitfield(encode_bitfield(&self.picker.owned_bits())));
        let _ = handle.ctrl_tx.send(PeerCommand::Extended {
            id: EXT_HANDSHAKE_ID,
            payload: self.ext_handshake.clone(),
        });
        self.peers.insert(
            peer,
            PeerState {
                cmd_tx: handle.cmd_tx,
                ctrl_tx: handle.ctrl_tx,
                task: handle.task,
                choked: true,
                am_choking: true,
                remote_ut_metadata: None,
                remote_ut_pex: None,
            },
        );
        self.progress.connected_peers = self.peers.len();
        self.publish_state(
            if self.picker.is_complete() {
                TorrentState::Completed
            } else {
                TorrentState::Downloading
            },
            None,
        );
        let pex_payload = PexMessage {
            added: vec![addr],
            dropped: Vec::new(),
        }
        .encode();
        for (other, state) in self.peers.iter() {
            if *other == peer {
                continue;
            }
            if let Some(remote_id) = state.remote_ut_pex {
                let _ = state.ctrl_tx.send(PeerCommand::Extended {
                    id: remote_id,
                    payload: pex_payload.clone(),
                });
            }
        }
    }
```

注意：若当前 `Downloader` 的 `PeerState` 字段名/顺序与上述略有差异（例如已有 `ctrl_tx` 字段），以当前文件为准插入缺失字段。若 `download()` 之前已主动 `drop(events_tx)`，务必改为把 `events_tx` 移入 `Downloader`，否则无法为 PEX 新 peer 创建任务。

- [ ] **Step 4: 运行测试确认通过**

Run: `cargo test --test m3_pex`
Expected: PASS（1 passed；仅通过 PEX 发现 seeder 并完成下载）。

Run: `cargo test`
Expected: PASS（M0/M1/M2/M3 全部单元测试与集成测试通过，零警告）。

- [ ] **Step 5: 提交**

```powershell
git add src/session tests/common tests/m3_pex.rs
git commit -m "feat: 实现 ut_pex peer 发现与扩展握手/ut_metadata 服务"
```

---

## 后续计划

- 本计划覆盖 M3（磁力与去中心化）核心内容。未纳入自动执行/验证的项：Session 自动使用 DHT get_peers 做 peer 发现、DHT 路由表持久化与节点刷新、BEP 42 安全节点 ID、IPv6 DHT/PEX、真实网络 DHT 手动冒烟（需外网；M3 验收文档中记录为未验证）。
- M3 完成后的验收口径：`cargo test` 全绿（含 `dht::node::tests` 模拟网络 3 个测试、`tests/m3_magnet.rs` 1 个、`tests/m3_pex.rs` 1 个，M0/M1/M2 不回归）；DHT 模拟网络完成 bootstrap/find_node/get_peers/announce_peer 与 token 校验；磁力经 tracker + ut_metadata 拉取并下载成功；PEX added peer 被发现并用于下载。
- 后续里程碑（M4 桌面端 MVP / M5 协议补齐 / M6 高级功能 / M7 WebUI+API）在 M3 验收通过后另出实施计划。

