# M5 协议补齐 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 在 M0–M4 已闭环的内核与桌面端之上完成设计 spec 的 M5 里程碑。先收尾 M4 明确延后的引擎遗留项（DHT 自动发现接入 `Session` 并让 `dht_enabled` 真正生效、`recheck_torrent` 全量校验、暂停状态跨重启持久化、磁力任务持久化、按文件懒创建存储），再补齐协议面：入站连接与握手保留位/BEP 6 fast extension、MSE/PE 协议加密、uTP（BEP 29）、LSD（BEP 14）、web seed（BEP 19/17）、BitTorrent v2/hybrid（BEP 52）、super seeding（BEP 16）、IP 过滤、代理（SOCKS5/HTTP CONNECT）、UPnP/NAT-PMP 端口映射。每一项都必须有可复现的自动化测试（回环）或互操作冒烟记录，不以"已实现"代替"已验证"。

**Architecture:** 维持单 Cargo package 与单向依赖 `ui → session → {metainfo, tracker, wire, dht, picker, storage} → bencode`。协议层新增三处结构性改动，其余都是增量：
1. **peer 传输抽象**：把 `session::peer` 中写死 `TcpStream` 的连接/握手/读写循环拆成"流 + 握手角色"（`spawn_peer_stream(peer, remote, stream, role, …)`），使 TCP、MSE 包装流、uTP 流、SOCKS5/HTTP 代理流共用同一套 peer wire 逻辑；入站连接由 `session::inbound` 监听器读握手、按 info hash 路由到对应 torrent 任务。
2. **来源统一**：tracker / DHT / PEX / LSD / web seed / 入站 都通过同一个"peer 提示"入口（地址或已建立的流）交给 torrent 编排器，IP 过滤与 `max_connections` 在该入口统一生效。
3. **元数据与校验分层**：v2/hybrid 在 `metainfo` 增加独立的 v2 字段与 `piece_layers`，在 `storage` 增加"按文件独立分片"的映射层；v1 路径保持不变，hybrid 任务同时维护两套位图。

**Tech Stack:** Rust edition 2024（与 M0–M4 一致）。已有依赖：tokio 1.54、reqwest 0.13（native-tls）、serde/serde_json/toml、sha1、hex、percent-encoding、thiserror、proptest、eframe/egui 0.38、tray-icon、single-instance、dirs、anyhow、winreg（Windows）。M5 新增依赖（Task 1 一次性加入 `Cargo.toml`，全部为 MIT/Apache-2.0 基础库，不引入任何 BT 引擎）：
- `rand = "0.9"`（CSPRNG。现有随机源是"时间 + pid + 计数器"的 SHA-1 派生，见 `dht::routing::NodeId::random` / `TokenManager::random`，**不满足** MSE 的 DH 私钥/填充/RC4 密钥、uTP 连接 ID 的安全要求；加密相关随机数必须用 `rand::rngs::OsRng`）
- `sha2 = "0.10"`（SHA-256，BEP 52）
- `num-bigint = "0.4"` + `num-traits = "0.2"`（MSE 的 768-bit DH 模幂）
- `rc4 = "0.1"`（MSE 的 RC4 流；若评审认为可自实现约 40 行 KSA/PRGA，可去掉此依赖并在 PR 中说明）
- `socket2 = "0.5"`（UDP 组播加入/端口复用：LSD、uTP 监听）
- `quick-xml = "0.37"`（UPnP 设备描述与 SOAP 响应解析；M6 的 RSS 复用）
- `[target.'cfg(windows)'.dependencies] windows-sys = { version = "0.61", features = ["Win32_NetworkManagement_IpHelper", "Win32_Networking_WinSock"] }`（NAT-PMP 需要默认网关地址；非 Windows 平台读 `/proc/net/route`，都失败则跳过 NAT-PMP 并记录原因）

## Global Constraints

- 单 git 仓库、单 Cargo package：不得创建 Cargo workspace 或第二份 `Cargo.toml`；保持 `ui → session → 内核模块` 单向依赖；`ui` 只使用 `session` 公开类型/命令/快照/详情/事件，不直接依赖 `metainfo/tracker/wire/dht/picker/storage/utp/lsd`（新增模块同理）。
- 从零实现 BitTorrent 协议逻辑；不使用 librqbit、libtorrent-rasterbar 等 BT 引擎，也不做 C++ FFI。新增依赖仅限上列基础库。
- 解析不可信输入不 panic；非测试代码不使用 `unwrap`/`expect`。所有长度先校验再读取，硬上限：bencode 深度 64；peer 消息 4 MiB；metadata 4 MiB；扩展负载 64 KiB；`.torrent` 10 MiB；uTP 单包 payload ≤ 1400 字节、扩展链总长 ≤ 256 字节；MSE DH 公钥 96 字节、各段填充 ≤ 512 字节、`len` 字段声明长度必须 ≤ 剩余可读上限；DHT 报文 ≤ 4 KiB；ipfilter 文件 ≤ 32 MiB。
- 加密相关随机数只用 CSPRNG；不得复用现有时间派生随机源。
- 许可证 MIT；Windows 优先、代码保持可移植（平台相关代码用 `#[cfg(windows)]` / `#[cfg(unix)]` 隔离）；命令用 PowerShell（pwsh）语法；每个任务结束 `git commit`；全部测试通过且编译/测试零警告。
- 不写注册表（沿用 M4 约束）；自动化测试不得访问外网、不得改动真实用户数据目录（用临时目录 / `RUST_TORRENT_DATA_DIR`）；所有网络测试只连 `127.0.0.1` 回环并带 15 s 有界超时。
- 不破坏 M0–M4 既有行为与测试（当前基线：`cargo test --all-targets` 全绿，lib 单元 292 + 集成 32，零警告）。新增结构字段（如 `SessionConfig`/`SessionSnapshot`/`ResumeData`/`TorrentStatus`/`TorrentState`）必须同步更新所有字面量构造点与 `match`，并优先用 `..Default::default()` 降低破坏面。
- 实现前核对规范原文：涉及位常量、报文布局、算法常量（DH 素数、LEDBAT 参数、v2 块大小等）时，以 BEP 原文与至少一个主流实现（libtorrent / qBittorrent）为准，并在代码注释中标注来源。
- 真实公网行为（DHT bootstrap、qBittorrent 互操作、路由器 UPnP、Windows 防火墙/组播）只能作为手动验收项，如实记录"未验证/已验证"，不得在自动化记录中宣称。

## M5 Scope Boundaries

- 引擎遗留项（M4 延后）：`recheck_torrent(id)` 全量校验（含新状态 `TorrentState::Checking`）；暂停状态跨重启持久化；磁力任务跨重启持久化（当前只持久化 `.torrent`，未取到元数据的磁力任务重启即丢失）；按文件懒创建存储；DHT 自动发现接入 `Session` 并让 `dht_enabled` 开关真正生效（当前仅保存设置）。
- 协议补齐：入站连接（当前引擎**完全没有监听器**，只出不进）与握手保留位（当前出站握手 `reserved` 全 0，**从不宣告 BEP 10 扩展位**，却仍在发送扩展握手）；BEP 6 fast extension（have all / have none / suggest / allowed fast / reject）；MSE/PE（策略：禁用/允许/强制）；uTP（BEP 29，含 LEDBAT）；LSD（BEP 14）；web seed（BEP 19 + BEP 17，含 SSRF 防护）；BitTorrent v2 与 hybrid（BEP 52）；super seeding（BEP 16）；IP 过滤（eMule/P2P `ipfilter.dat`）；代理（SOCKS5、HTTP CONNECT；tracker HTTP 经 reqwest 代理）；UPnP IGD 与 NAT-PMP 端口映射。
- 设置与 UI：设置对话框新增"连接/发现/隐私/代理"分区；详情页 Peers 页签显示传输（TCP/uTP）与加密状态、来源；状态栏显示 DHT 节点数与端口映射结果；全部文案集中在 `src/ui/strings.rs`。M4 的 `SETTINGS_DHT_NOTE`（"当前版本仅保存设置…"）在本里程碑改为真实状态文案。
- 明确不做（延后）：IPv6 peer/DHT 完整支持（仅保留解析入口，行为为"不支持"）；SOCKS5 UDP ASSOCIATE 下的 uTP/DHT 代理（不可用时回退直连并在 UI 标注）；路由表持久化与 DHT 安全加固（可选，优先级低于接入）；代理链、多代理；M6 的 RSS/分类/搜索/带宽调度/种子制作/多语言；M7 的 WebUI/API/CLI。

## File Structure

- `Cargo.toml`（修改）：新增上列依赖
- `src/wire/mod.rs`、`src/wire/tests.rs`（修改）：保留位常量与 `Handshake` 特性位、BEP 6 消息变体
- `src/wire/mse.rs`、`src/wire/mse_tests.rs`（新建）：MSE/PE 握手与 RC4 流（纯逻辑、可单测）
- `src/utp/mod.rs`、`src/utp/packet.rs`、`src/utp/socket.rs`、`src/utp/congestion.rs`、`src/utp/tests.rs`（新建）：uTP 报文、连接状态机、LEDBAT
- `src/lsd/mod.rs`、`src/lsd/tests.rs`（新建）：本地 peer 发现
- `src/session/peer.rs`（修改）：流抽象、握手角色、fast extension 命令/事件
- `src/session/inbound.rs`（新建）：TCP/UDP 监听与握手路由
- `src/session/dht_service.rs`（新建）：DHT 服务任务（bootstrap、get_peers、announce、publish）
- `src/session/webseed.rs`（新建）：web seed 分片下载
- `src/session/ipfilter.rs`（新建）：IP 过滤表
- `src/session/proxy.rs`（新建）：SOCKS5 / HTTP CONNECT 客户端
- `src/session/portmap.rs`（新建）：NAT-PMP / UPnP IGD
- `src/session/mod.rs`、`src/session/torrent.rs`、`src/session/details.rs`、`src/session/client.rs`、`src/session/store.rs`（修改）：配置扩展、`recheck_torrent`、暂停/磁力持久化、来源与传输标记、命令通道
- `src/metainfo/mod.rs`、`src/metainfo/torrent.rs`、`src/metainfo/magnet.rs`、`src/metainfo/tests.rs`（修改）：`url-list`/`httpseeds`、v2 字段与 `piece_layers`
- `src/storage/mod.rs`、`src/storage/tests.rs`（修改）：懒创建、v2 分片映射与 SHA-256 Merkle 校验
- `src/dht/node.rs`、`src/dht/mod.rs`（修改）：`publish_peer`、多 bootstrap、桶刷新
- `src/ui/dialogs.rs`、`src/ui/details.rs`、`src/ui/state.rs`、`src/ui/strings.rs`、`src/ui/app.rs`、`src/ui/format.rs`（修改）：新设置项、Peers 列、状态栏、文案
- `tests/common/mod.rs`（修改）：假代理、假 NAT-PMP/UPnP、Range HTTP 服务器、v2 种子构造辅助
- `tests/m5_inbound.rs`、`tests/m5_dht.rs`、`tests/m5_recheck.rs`、`tests/m5_persist.rs`、`tests/m5_mse.rs`、`tests/m5_utp.rs`、`tests/m5_lsd.rs`、`tests/m5_webseed.rs`、`tests/m5_v2.rs`、`tests/m5_super_seeding.rs`、`tests/m5_ipfilter.rs`、`tests/m5_proxy.rs`、`tests/m5_portmap.rs`、`tests/m5_acceptance.rs`（新建）
- `docs/acceptance/m5-manual-checklist.md`（新建）

---

### Task 1: 协议地基——握手保留位、BEP 6 fast extension、peer 流抽象与入站监听

**Files:**
- Modify: `Cargo.toml`（新增依赖）
- Modify: `src/wire/mod.rs`、`src/wire/tests.rs`
- Modify: `src/session/peer.rs`、`src/session/torrent.rs`、`src/session/mod.rs`
- Create: `src/session/inbound.rs`
- Create: `tests/m5_inbound.rs`

**Interfaces:**
- Consumes: 现有 `wire::Handshake`/`Message`、`session::peer::spawn_peer`、`Downloader` 编排器、`SessionInner` 锁与条目表
- Produces:
  - `wire` 保留位常量：`pub const RESERVED_EXTENDED_INDEX: usize = 5; pub const RESERVED_EXTENDED_BIT: u8 = 0x10;`（BEP 10）、`pub const RESERVED_FAST_INDEX: usize = 7; pub const RESERVED_FAST_BIT: u8 = 0x04;`（BEP 6）、`pub const RESERVED_DHT_INDEX: usize = 7; pub const RESERVED_DHT_BIT: u8 = 0x01;`（BEP 5）。
  - `wire::HandshakeFlags { pub extended: bool, pub fast: bool, pub dht: bool }`（`Default` 全 false；`HandshakeFlags::all()`）；`Handshake::with_flags(info_hash, peer_id, flags) -> Self`；`Handshake::supports_extended(&self) -> bool` / `supports_fast` / `supports_dht`。`Handshake::new` 保持"全 0 保留位"以兼容既有测试，但**所有出站连接必须改用 `with_flags`**（修复现状：从不宣告扩展位却发送扩展握手）。
  - `wire::Message` 新增 BEP 6 变体：`HaveAll`（op 0x0E）、`HaveNone`（0x0F）、`Suggest(u32)`（0x0D）、`AllowedFast(u32)`（0x11）、`Reject { index, begin, length }`（0x10）；编码/解码带长度校验（`Reject` 必须 13 字节；`Suggest`/`AllowedFast` 必须 5 字节），未知 id 仍为 `Unknown`。
  - `session::peer`：
    - `pub(super) enum HandshakeRole { Initiator, Acceptor }`
    - `pub(super) fn spawn_peer_stream<S>(peer: u64, remote: SocketAddr, stream: S, role: HandshakeRole, expected_info_hash: [u8; 20], our_peer_id: [u8; 20], our_flags: HandshakeFlags, piece_count: u32, events_tx: mpsc::Sender<PeerEvent>) -> PeerHandle`，其中 `S: AsyncRead + AsyncWrite + Send + Unpin + 'static`；`spawn_peer(peer, addr, …)` 保留为"TCP 拨号 + Initiator"的薄封装。
    - Acceptor：先在 `HANDSHAKE_TIMEOUT` 内读 68 字节 → `Handshake::decode` → 校验 `info_hash == expected_info_hash`（不匹配关闭）→ 写本端握手 → 进入与 Initiator 共用的帧循环。
    - `PeerCommand` 新增 `AllowedFast(u32)`、`Suggest(u32)`、`Reject { index, begin, length }`、`HaveAll`、`HaveNone`；`PeerEvent` 新增 `HaveAll { peer }`、`HaveNone { peer }`、`Suggest { peer, piece }`、`AllowedFast { peer, piece }`、`Rejected { peer, index, begin, length }`；`PeerEvent::peer()` 覆盖新变体。
    - fast extension 协商：仅当双方都置位时才接受 BEP 6 消息；未协商却收到 `HaveAll/HaveNone/Suggest/Reject` → 按 BEP 6 断开连接；`HaveAll/HaveNone/Bitfield` 必须恰好出现一次且紧跟握手，重复或混用 → 断开。
  - `session::inbound`：
    - `pub(super) struct InboundPeer { pub id: TorrentId, pub addr: SocketAddr, pub stream: TcpStream, pub remote: Handshake }`
    - `pub(super) fn spawn_tcp_listener(inner: Arc<SessionInner>, listener: TcpListener) -> JoinHandle<()>`：循环 `accept`；`set_nodelay(true)`；`HANDSHAKE_TIMEOUT` 内读 68 字节并解码；用 `entries`（`meta.info_hash` 或 `magnet.info_hash`）反查 `TorrentId`，找不到则关闭；命中则把 `InboundPeer` 投递给该任务的入站通道。
    - 投递通道：`SessionInner::inbound: Mutex<HashMap<TorrentId, mpsc::Sender<InboundPeer>>>`；`spawn_task` 时注册、任务结束/移除时注销；通道满（容量 32）直接关闭连接（背压）。
    - 端口绑定：`listen_port` 被占用时依次尝试 `port+1 … port+20`；全部失败则记入 `load_errors` 并在快照中标记未监听；实际端口写回 `SessionInner::bound_port: AtomicU16`。
  - `Session` 新增 `pub fn listen_port(&self) -> Option<u16>`（实际绑定端口，未监听为 `None`）；`apply_config` 在 `listen_port` 变化时"先绑定新监听成功、再关闭旧监听"；`Session::open`/`new` 在 tokio 上下文中启动监听；`Drop` 关闭监听。
  - `Downloader` 新增 `add_inbound_peer(&mut self, inbound: InboundPeer)`：按 `max_connections` 截断（超出直接丢弃连接）、生成 peer id、`spawn_peer_stream(..., Acceptor, ...)`、把 `remote` 的能力位（extended/fast/dht）记入 `PeerState`。
  - tracker/DHT/扩展握手通告端口改用 `listen_port()` 的实际值（未监听时退回配置值）。

- [ ] **Step 1: 写失败测试**

`src/wire/tests.rs` 追加：
1. `handshake_flags_set_expected_reserved_bits`：`with_flags(.., HandshakeFlags { extended: true, fast: true, dht: true })` 编码后 `reserved[5] & 0x10 != 0`、`reserved[7] & 0x04 != 0`、`reserved[7] & 0x01 != 0`；`Handshake::new` 保持全 0；`decode(encode(h)) == h`；`supports_*` 与 flags 一致。
2. `fast_extension_messages_roundtrip_and_reject_bad_length`：`HaveAll/HaveNone/Suggest(7)/AllowedFast(9)/Reject{1,2,3}` 往返一致；`Reject` 长度非 13、`Suggest` 长度非 5 时返回 `WireError`；未知 op（如 0x1F）仍解码为 `Unknown`。

`tests/m5_inbound.rs`（新）：
1. `inbound_tcp_peer_completes_download`：本地 seeder 用 `Session::open` 启动并**仅靠入站**提供分片；leecher 侧 seeder 不主动拨号（通过测试钩子禁用其出站拨号，或让 leecher 的 tracker 只返回 seeder 地址且 seeder 端口来自 `listen_port()`），断言下载完成、文件逐字节一致、`listen_port()` 为 `Some` 且等于实际绑定端口。
2. `inbound_connection_with_unknown_info_hash_is_closed`：向监听端口发送合法握手但 info hash 不存在，断言连接被关闭且无任务状态变化。
3. `inbound_respects_max_connections`：同一任务发起 `max_connections + 2` 个入站连接，断言 `connected_peers <= max_connections`。
4. `listen_port_falls_back_when_busy`：先占用配置端口，再 `Session::open`，断言 `listen_port()` 返回 `port+1`。

- [ ] **Step 2: 实现 wire 保留位与 BEP 6 消息**

按 Interfaces 修改 `src/wire/mod.rs`。BEP 6 消息 op 码以 BEP 6 原文为准（Have All 0x0E、Have None 0x0F、Suggest 0x0D、Reject 0x10、Allowed Fast 0x11），在注释中标注来源。

- [ ] **Step 3: 实现 peer 流抽象与入站监听**

把 `run_peer` 拆为 `connect_and_handshake`（Initiator）与 `accept_handshake`（Acceptor）两条入口，汇合到共用 `run_frame_loop`。`session/inbound.rs` 按 Interfaces 实现监听与路由；`spawn_task` 注册入站通道，`remove_torrent`/任务退出注销。注意：入站连接不得在持有 `entries` 锁时做 I/O；反查 info hash 只短暂持锁。

- [ ] **Step 4: 运行测试并修复**

```powershell
cargo test --lib
cargo test --test m5_inbound
cargo test --all-targets
```
确认 M0–M4 全部回归通过、零警告。

- [ ] **Step 5: 提交**

```powershell
git add Cargo.toml Cargo.lock src/wire src/session tests/m5_inbound.rs
git commit -m "feat(wire,session): 握手保留位、BEP 6 fast extension、peer 流抽象与入站监听"
```

---

### Task 2: DHT 自动发现接入 Session（`dht_enabled` 真正生效）

**Files:**
- Modify: `src/dht/node.rs`、`src/dht/mod.rs`
- Modify: `src/session/mod.rs`、`src/session/torrent.rs`、`src/session/details.rs`
- Create: `src/session/dht_service.rs`
- Modify: `src/ui/strings.rs`、`src/ui/dialogs.rs`、`src/ui/app.rs`
- Create: `tests/m5_dht.rs`

**Interfaces:**
- Consumes: `dht::DhtNode`（`bind`/`bootstrap`/`get_peers`/`announce_peer`，已具备入站 query 响应与 token 校验）、`SessionInner`、torrent 任务的 peer 提示入口（Task 1）
- Produces:
  - `dht` 新增：`pub const BOOTSTRAP_NODES: &[(&str, u16)]`（`router.bittorrent.com:6881`、`dht.transmissionbt.com:6881`、`router.utorrent.com:6881` 等；测试可注入覆盖）、`DhtNode::bootstrap_many(&self, addrs: &[SocketAddr])`、`DhtNode::publish_peer(&self, info_hash: [u8; 20], addr: SocketAddr)`（写入 `peers` 表并带 TTL，用于响应第三方 `get_peers`）、`DhtNode::node_count(&self) -> usize`、`DhtNode::refresh_buckets(&self)`（对每个桶随机节点 `find_node`，带并发与超时上限）。
  - `SessionConfig` 新增 `pub dht_bootstrap: Vec<SocketAddr>`（默认空 = 使用 `dht::BOOTSTRAP_NODES`；测试注入本地节点）。`StoredConfig` 对应字段带默认值，保证旧 `config.toml` 可加载。
  - `SessionSnapshot` 新增 `pub dht_nodes: usize` 与 `pub dht_status: Option<String>`（未启用/启动失败原因）；所有 `SessionSnapshot { torrents: … }` 字面量改为 `SessionSnapshot { torrents, ..Default::default() }`。
  - `session::dht_service`：
    - `pub(super) struct DhtService { node: Arc<DhtNode>, task: JoinHandle<()> }`
    - `SessionInner::ensure_dht(&self)` / `stop_dht(&self)`：`dht_enabled` 且已监听时 `DhtNode::bind((Ipv4Addr::UNSPECIFIED, listen_port))`（绑定失败则改用端口 0 并记录原因），随后 `bootstrap_many` 并启动循环；`apply_config` 关闭开关或端口变化时重建。
    - 循环（30 s tick，全部带超时与上限）：
      1. 收集"需要 peer"的 torrent（非 Paused/Failed，且 `connected_peers * 2 < max_connections`）：`get_peers(info_hash)` → 地址去重、IP 过滤（Task 11 接入前为空实现）→ 经统一 peer 提示入口交给任务。
      2. 每 15 min 对做种/下载中任务 `announce_peer(info_hash, listen_port)`。
      3. 把各任务当前已连接 peer `publish_peer` 回 DHT（供他人 `get_peers`），单任务上限 50 个。
      4. 每 5 min `refresh_buckets()`。
  - 磁力任务：`discover_magnet_peers` 在 tracker 之外同样消费 DHT 提示（无 tracker 的磁力任务不再直接失败）。
  - UI：`SETTINGS_DHT_NOTE` 改为按真实状态显示（"已启用（节点 N）" / "未启用" / "启动失败：<原因>"）；删除"仅保存设置"文案及对应断言，改为新文案测试；状态栏显示 DHT 节点数。

- [ ] **Step 1: 写失败测试**

`tests/m5_dht.rs`：
1. `magnet_without_trackers_uses_dht_to_discover_seeder`：启动本地 DHT 引导节点 A（`DhtNode::bind(127.0.0.1:0)`），seeder 会话 `dht_bootstrap = [A 地址]` 并 `announce_peer`（通过会话自身 DHT 服务），leecher 磁力任务无 tracker、`dht_bootstrap = [A 地址]`；断言元数据获取并下载完成。
2. `dht_disabled_session_never_queries_dht`：`dht_enabled = false` 时，断言本地 DHT 节点收到 0 个 `get_peers`。
3. `dht_status_reports_nodes_and_failure_reason`：`dht_bootstrap` 指向不可达地址时，`snapshot.dht_status` 含失败原因且任务不被置为 Failed。
4. `dht_announces_and_publishes_peers_for_seeding_task`：做种任务在 15 min 周期被缩短的测试配置下（`dht_announce_interval` 测试可注入），断言引导节点收到 `announce_peer` 且 `get_peers` 能返回本机 peer。

`src/dht/node.rs` 单元测试追加：`publish_peer` 后 `get_peers` 响应包含该地址；`refresh_buckets` 不 panic 且并发受限。

- [ ] **Step 2: 实现 DHT 服务与配置扩展**

按 Interfaces 实现；DHT 循环必须使用 `tokio::select!` + `tokio::time::interval`，单次 RPC 超时 5 s，单轮最多处理 20 个 torrent，避免阻塞。`SessionConfig` 新字段同步 `store.rs` 与所有测试构造点。

- [ ] **Step 3: 更新 UI 文案与状态栏**

替换 `SETTINGS_DHT_NOTE` 与相关测试（`ui::dialogs::tests::dht_note_explains_save_only_behavior` 改为 `dht_note_reflects_real_status`）。

- [ ] **Step 4: 运行测试并修复**

```powershell
cargo test --lib
cargo test --test m5_dht
cargo test --all-targets
```

- [ ] **Step 5: 提交**

```powershell
git add src/dht src/session src/ui tests/m5_dht.rs
git commit -m "feat(dht,session): DHT 自动发现接入 Session 并让 dht_enabled 生效"
```

---

### Task 3: M4 遗留引擎项——recheck、暂停/磁力持久化、存储懒创建

**Files:**
- Modify: `src/session/mod.rs`、`src/session/torrent.rs`、`src/session/store.rs`、`src/session/client.rs`、`src/session/details.rs`
- Modify: `src/storage/mod.rs`、`src/storage/tests.rs`
- Modify: `src/ui/state.rs`、`src/ui/format.rs`、`src/ui/strings.rs`、`src/ui/app.rs`、`src/ui/table.rs`、`src/ui/dialogs.rs`
- Create: `tests/m5_recheck.rs`、`tests/m5_persist.rs`

**Interfaces:**
- Produces:
  - `TorrentState::Checking` 新变体（设计 spec 已列出）；`FilterState`/`state_label`/文案/详情/表格全部同步；`Checking` 任务不接受 pause/resume 之外的命令（pause 允许：中止校验并置 Paused）。
  - `Session::recheck_torrent(&self, id) -> Result<(), SessionError>`：中止任务并移除代际 → 置 `Checking` → 在 `spawn_blocking` 中逐分片 `storage.verify_piece`（进度写回状态）→ 用新位图 `save_progress` → 重启任务（Paused 则保持暂停）。校验期间不产生网络流量。`SessionClient::recheck(id)` 命令；UI 工具栏/右键菜单"重新校验"。
  - 暂停状态持久化：`ResumeData` 新增 `pub paused: bool`（`#[serde(default)]`），`RESUME_VERSION` 升为 2（读到 v1 时按缺省处理）；`pause_torrent`/`resume_torrent`/`set_file_priorities`/`recheck_torrent` 在状态变更后立即落盘该标志（复用 `save_progress`，写盘失败记事件不阻断）；`Session::open` 用 `start_paused: resume.paused`。
  - 磁力任务持久化：`Persistence::save_magnet(&MagnetLink)` / `load_magnets() -> Vec<MagnetLink>`（`torrents/<infohash>.magnet.json`）/ `remove_magnet(&InfoHash)`；`add_magnet_with_options` 插入条目后落盘；`Session::open` 对磁力条目调用 `add_magnet_with_options(..., start_paused)`；`remove_torrent` 删除对应文件；磁力任务取到元数据后删除 `.magnet.json`（由 `set_metadata` 在同一临界区内完成）。
  - 存储懒创建：`TorrentStorage::open_lazy(meta, save_path, selected)`：不在打开时创建目录/文件，仅记录布局；首次 `write_block` 触及某文件时创建（含父目录）并 `set_len`；`read_block`/`verify_piece` 对未创建文件按全 0 处理；`file_stats` 对未创建文件返回 `(path, 0, None)`；启动校验跳过"未创建且 resume 未拥有"的分片。`open`/`open_selected` 保持原语义（供测试与显式预创建场景）。
- [ ] **Step 1: 写失败测试**

`tests/m5_recheck.rs`：
1. `recheck_discards_corrupt_piece_and_redownloads`：下载完成后破坏某分片所在字节 → `recheck` → 断言状态经 `Checking` 回到下载并重新补齐该分片、文件恢复一致。
2. `recheck_paused_task_stays_paused`。
3. `recheck_reports_progress_and_completes_without_network`：校验期间 tracker/seeder 请求数不增加。

`tests/m5_persist.rs`：
1. `paused_state_survives_restart`：暂停后关闭会话 → 重新 `Session::open` → 断言状态为 Paused 且无任务运行；恢复后继续下载。
2. `magnet_task_survives_restart_before_metadata`：添加磁力（`start_paused` 或仍在元数据阶段）→ 重启 → 断言任务存在且 info hash 一致；取到元数据后 `.magnet.json` 被删除。
3. `resume_v1_without_paused_field_loads`：手写 v1 格式 resume（无 `paused`）→ 正常加载为非暂停。

`src/storage/tests.rs`：`open_lazy` 不创建任何文件；写入后按需创建；未创建文件读取为 0；`verify_piece` 对全 0 未创建区域给出确定结果。

- [ ] **Step 2: 实现引擎改动**

按 Interfaces 实现。注意 `recheck` 的落盘与代际：校验任务使用新代际，旧任务的滞后写入由 `save_progress_if_current` 拦截。

- [ ] **Step 3: UI 接入**

工具栏与右键菜单新增"重新校验"；`Checking` 状态文案与过滤项；快照裁剪与动作分发逻辑按新状态复核（`resume_selected` 只对 Paused/Failed 生效的既有约束保持）。

- [ ] **Step 4: 运行测试并修复**

```powershell
cargo test --lib
cargo test --test m5_recheck --test m5_persist
cargo test --all-targets
```

- [ ] **Step 5: 提交**

```powershell
git add src tests/m5_recheck.rs tests/m5_persist.rs
git commit -m "feat(session,storage): recheck 全量校验、暂停与磁力任务持久化、存储懒创建"
```

---

### Task 4: MSE/PE 协议加密

**Files:**
- Create: `src/wire/mse.rs`、`src/wire/mse_tests.rs`
- Modify: `src/wire/mod.rs`（模块声明）
- Modify: `src/session/peer.rs`、`src/session/torrent.rs`、`src/session/mod.rs`、`src/session/details.rs`
- Create: `tests/m5_mse.rs`

**Interfaces:**
- Produces:
  - `wire::mse`（纯逻辑、无 I/O）：
    - 常量：`DH_KEY_LEN = 96`、`MAX_PAD = 512`、`VC_PLAINTEXT = [0u8; 8]`、`VC_RC4 = [1,0,0,0,0,0,0,0]`、`MAX_HANDSHAKE_LEN`（96+512+8+512+2+512 的上界，实现时按规范逐段校验）。
    - `pub struct PrivateKey`（768-bit，CSPRNG 生成）、`pub fn public_key(&self) -> [u8; 96]`、`pub fn shared_secret(&self, remote: &[u8; 96]) -> Result<[u8; 96], MseError>`；DH 参数（素数 p、生成元 g）以 MSE 规范为准，实现前核对并在注释中标注。
    - `pub struct Rc4Stream`：`new(key: &[u8])`、`apply(&mut self, data: &mut [u8])`；密钥派生 `SHA1("keyA" || secret)` / `SHA1("keyB" || secret)`，握手完成后各丢弃前 1024 字节输出。
    - `pub enum CryptoMethod { Plaintext = 0x01, Rc4 = 0x02 }`、`pub struct CryptoProvide(pub u32)` 位掩码（`contains(CryptoMethod)`）。
    - 握手消息的解析/生成：`pub fn encode_a(public_key, pad_a, vc, crypto_provide, pad_c_payload) -> Vec<u8>`、`pub struct ParsedB { pad_b, vc, crypto_select, pad_c: Vec<u8> }`、`pub fn decode_b(bytes) -> Result<ParsedB, MseError>`，以及"先读 96 字节公钥 → 找 VC（需在 0..=512 字节填充中定位）"的流式解析器 `pub struct HandshakeReader`（每次 `feed(&[u8])`，避免一次性缓冲超限）。所有长度字段先校验再读取，超限返回 `MseError`。
    - `pub fn detect_prefix(prefix: &[u8; 20]) -> HandshakeKind`（`BitTorrent` / `Encrypted` / `Unknown`）。
  - `session::peer`：
    - `pub(super) enum EncryptionPolicy { Disabled, Allowed, Forced }`（`SessionConfig.encryption_policy`，默认 `Allowed`）。
    - 出站：`Allowed` 先发 MSE A 消息，对端不支持（收到明文握手或连接被拒）则回退明文重连（单次回退，避免循环）；`Forced` 只用 MSE 且 `crypto_select` 必须为 RC4；`Disabled` 只明文。
    - 入站：读前 20 字节 → `detect_prefix` → MSE responder（B 消息：公钥 + pad_b + VC + crypto_select + len + pad_c）或明文路径。
    - `pub(super) struct MseStream<S>`：包装 `AsyncRead + AsyncWrite`，读写分别过 RC4（`Rc4Stream` 两路独立），实现 `AsyncRead`/`AsyncWrite`，供 `spawn_peer_stream` 复用。
  - `PeerDetails` 新增 `pub encrypted: bool`（与 `transport` 字段在 Task 5 一并加入）。
- [ ] **Step 1: 写失败测试**

`src/wire/mse_tests.rs`：
1. `dh_shared_secret_matches_both_sides`；`public_key` 长度 96；非法公钥（全 0、长度不符）返回错误。
2. `rc4_stream_roundtrip_and_resync`：同密钥两路流互解一致；不同密钥不互通；丢弃 1024 字节规则生效。
3. `handshake_b_roundtrip_and_bounds`：合法 B 消息往返；`len` 声明超限、VC 缺失、填充 > 512、总长超限均返回 `MseError` 且不 panic；随机字节输入（proptest，64 例）不 panic。
4. `detect_prefix_classifies_plain_and_encrypted`。

`tests/m5_mse.rs`：
1. `forced_encryption_completes_download`：seeder 仅接受 RC4，leecher `Forced` 完成下载。
2. `allowed_falls_back_to_plaintext`：seeder 仅明文，leecher `Allowed` 回退成功。
3. `disabled_policy_never_sends_mse`：断言 seeder 收到的首 20 字节是明文协议头。
4. `malicious_mse_peer_is_rejected_without_panic`：伪造超长 `len`/随机填充，断言连接关闭且任务不崩溃。

- [ ] **Step 2: 实现 `wire::mse` 与 peer 集成**

随机数一律用 `rand::rngs::OsRng`。RC4 流与读写的组合必须保证"写侧 flush 后读侧可见"，避免半包状态。回退路径要复用同一 `peer` id，避免编排器计数错乱。

- [ ] **Step 3: 运行测试并修复**

```powershell
cargo test --lib wire::mse
cargo test --test m5_mse
cargo test --all-targets
```

- [ ] **Step 4: 提交**

```powershell
git add src/wire src/session tests/m5_mse.rs
git commit -m "feat(wire,session): MSE/PE 协议加密（DH+RC4，策略：禁用/允许/强制）"
```

---

### Task 5: uTP（BEP 29）

**Files:**
- Create: `src/utp/mod.rs`、`src/utp/packet.rs`、`src/utp/socket.rs`、`src/utp/congestion.rs`、`src/utp/tests.rs`
- Modify: `src/lib.rs`（模块声明）、`src/session/peer.rs`、`src/session/inbound.rs`、`src/session/torrent.rs`、`src/session/mod.rs`、`src/session/details.rs`
- Create: `tests/m5_utp.rs`

**Interfaces:**
- Produces:
  - `utp::packet`：`UtpHeader { type_, version, extension, connection_id, timestamp_microseconds, timestamp_difference_microseconds, wnd_size, seq_nr, ack_nr }`、`UtpPacket { header, extensions: Vec<Extension>, payload: Vec<u8> }`；`encode`/`decode`（大端；版本必须为 1；类型 0..=4；扩展链按 `extension/len` 逐个解析，未知扩展按 `len` 跳过，选择性 ACK 扩展解析为位掩码；单包 payload ≤ 1400 字节、扩展链 ≤ 256 字节，超限返回 `UtpError`）。
  - `utp::socket`：`UtpStream`（实现 `AsyncRead + AsyncWrite + Send + Unpin`）与 `UtpSocket`（绑定 UDP、收发循环、连接表）；连接状态机 `CS_SYN_SENT / CS_SYN_RECV / CS_CONNECTED`；连接 ID 规则（发起方 `recv_id = rand`，`send_id = recv_id + 1`；SYN 之后一律用 `send_id`）；`seq_nr`/`ack_nr` 以包为单位；重传判定（最老未确认包后有 ≥3 个包被选择性 ACK，或收到 3 个重复 ACK）；RTO = `max(rtt + rtt_var * 4, 500 ms)`，初始 1000 ms，连续超时翻倍；`ST_FIN`（记录 `eof_pkt` 并等待缺失包）、`ST_STATE`（纯 ACK）、`ST_RESET`（立即终止）。
  - `utp::congestion`：LEDBAT——`base_delay`（最近 2 分钟最小值滑动窗口）、`our_delay = timestamp_difference - base_delay`、`off_target = CCONTROL_TARGET(100 ms) - our_delay`、`delay_factor = off_target / CCONTROL_TARGET`、`window_factor = outstanding_packet / max_window`、`scaled_gain = MAX_CWND_INCREASE_PACKETS_PER_RTT * delay_factor * window_factor`、`max_window += scaled_gain`（下限 0）；丢包 `max_window *= 0.5`；超时把 `packet_size` 与 `max_window` 降到最小（150 字节）；包大小在 150..=1400 之间自适应。
  - Session 集成：`SessionConfig` 新增 `utp_enabled: bool`（默认 true）、`utp_only: bool`（默认 false）；出站拨号在 `utp_enabled` 且非 `utp_only` 时"先 uTP（3 s 无响应回退 TCP）"；`utp_only` 时只用 uTP；入站 UDP 监听同一端口并把 `ST_SYN` 交给 `UtpSocket`；握手保留位 `reserved[7] |= 0x04`（与 BEP 6 fast extension 同一位，实现前核对 BEP 29 与 libtorrent/uTP 源码的约定并在注释标注）。
  - `PeerDetails` 新增 `pub transport: Transport`（`Tcp` / `Utp`）。
- [ ] **Step 1: 写失败测试**

`src/utp/tests.rs`：
1. `packet_roundtrip_including_selective_ack`：头部字段与选择性 ACK 位序（首字节表示 `ack_nr+2 … ack_nr+9`，位序反转）往返一致；未知扩展被跳过；超限包返回错误。
2. `state_machine_handles_syn_state_data_fin_reset`：模拟收发序列驱动状态迁移。
3. `retransmit_after_three_duplicate_acks_and_after_sack`：注入丢包，断言重传且不重复交付。
4. `congestion_window_grows_on_low_delay_and_halves_on_loss`：延迟样本低于目标时 `max_window` 增长，超过目标时回落，丢包时减半，下限为 0。
5. `out_of_order_packets_are_delivered_in_order`。

`tests/m5_utp.rs`：
1. `utp_only_client_downloads_from_utp_seeder`（seeder 关闭 TCP 监听）。
2. `utp_falls_back_to_tcp_when_udp_unreachable`。
3. `large_payload_survives_packet_loss`：通过测试钩子注入 5% 丢包，断言最终文件一致。

- [ ] **Step 2: 实现 uTP 模块**

UDP 收发循环用单个 `tokio::select!` 驱动（socket recv + 定时器 + 应用写通道），所有时间戳用单调时钟微秒。实现必须避免"读循环饥饿"：写侧有数据且窗口允许时优先发送。

- [ ] **Step 3: 接入 Session 与 peer 抽象**

`spawn_peer_stream` 接收 `UtpStream`；入站 UDP 监听与 TCP 监听共享端口号与握手路由逻辑（抽出 `route_handshake(inner, handshake, stream)`）。

- [ ] **Step 4: 运行测试并修复**

```powershell
cargo test --lib utp
cargo test --test m5_utp
cargo test --all-targets
```

- [ ] **Step 5: 提交**

```powershell
git add src/utp src/session src/lib.rs tests/m5_utp.rs
git commit -m "feat(utp,session): uTP 传输（BEP 29）与 LEDBAT 拥塞控制、TCP 回退"
```

---

### Task 6: LSD 本地发现（BEP 14）

**Files:**
- Create: `src/lsd/mod.rs`、`src/lsd/tests.rs`
- Modify: `src/lib.rs`、`src/session/mod.rs`、`src/session/torrent.rs`
- Create: `tests/m5_lsd.rs`

**Interfaces:**
- Produces:
  - `lsd::LsdConfig { pub group: Ipv4Addr /* 239.192.152.143 */, pub port: u16 /* 6771 */, pub interval: Duration /* 5 min ± 抖动 */, pub cookie: String }`
  - `lsd::build_announce(host: &str, port: u16, info_hash: &InfoHash, cookie: &str) -> Vec<u8>`（`BT-SEARCH * HTTP/1.1\r\nHost: …\r\nPort: …\r\nInfohash: …\r\ncookie: …\r\n\r\n\r\n`）
  - `lsd::parse_announce(bytes: &[u8]) -> Result<LsdAnnounce, LsdError>`（字段名大小写不敏感；允许多个 `Infohash`；单包 ≤ 4 KiB；非法报文返回错误不 panic）
  - `lsd::LsdService`：`bind`（`socket2` 设 `reuse_address`/`reuse_port` + `join_multicast_v4`）、`run`（周期发送 + 接收去重，冷却 60 s）、`shutdown`。
  - `SessionConfig.lsd_enabled: bool`（默认 true）；发现的对端经统一 peer 提示入口交给任务；只通告"非 Paused/Failed 且未完成或做种中"的任务。
- [ ] **Step 1: 写失败测试**
  1. 单元测试：报文构造/解析往返；多 `Infohash`；超长/截断/随机字节不 panic（proptest）；冷却去重。
  2. `tests/m5_lsd.rs`：`lsd_announce_is_received_by_peer_on_loopback`（组播地址可注入；若运行环境不支持组播则 `#[ignore]` 并在验收清单记录）、`lsd_disabled_sends_nothing`。
- [ ] **Step 2: 实现并接入**
- [ ] **Step 3: 运行测试并修复**（`cargo test --lib lsd`、`cargo test --test m5_lsd`、`cargo test --all-targets`）
- [ ] **Step 4: 提交**（`git commit -m "feat(lsd,session): 本地 peer 发现（BEP 14）"`）

---

### Task 7: Web seed（BEP 19 / BEP 17）

**Files:**
- Modify: `src/metainfo/torrent.rs`、`src/metainfo/mod.rs`、`src/metainfo/tests.rs`
- Create: `src/session/webseed.rs`
- Modify: `src/session/mod.rs`、`src/session/torrent.rs`
- Create: `tests/m5_webseed.rs`、`tests/common/mod.rs`（Range 服务器）

**Interfaces:**
- Produces:
  - `TorrentMeta` 新增 `pub web_seeds: Vec<String>`（BEP 19 `url-list`，字符串或列表）与 `pub http_seeds: Vec<String>`（BEP 17 `httpseeds`）；解析时校验：仅 `http`/`https`、单条 ≤ 2048 字节、数量 ≤ 64。
  - `session::webseed`：
    - `pub(super) struct WebSeedConfig { pub allow_private: bool /* 默认 false */, pub timeout: Duration /* 30 s */, pub max_concurrent: usize /* 2 */ }`
    - URL 构造：BEP 19 单文件直接用 URL；多文件用 base URL + 相对路径（逐段百分号编码）。BEP 17 按规范附加 `info_hash` / `file` 参数（实现前核对 BEP 17 原文）。
    - SSRF 防护：`is_private_host(host) -> bool`（`127.0.0.0/8`、`::1`、`10/8`、`172.16/12`、`192.168/16`、`169.254/16`、`fc00::/7`、`localhost`）；默认拒绝，除非 `web_seed_allow_private`（测试用本地服务器时开启）。
    - 分片下载：`GET` + `Range: bytes=start-end`；仅接受 206（200 全量响应则按范围截取并记警告，长度超限直接丢弃）；单次响应上限 = 分片长度；写入 `storage.write_block` 后 `verify_piece`；失败换源/重试（每分片最多 3 次），全部失败标记该分片回退给 peer。
    - 与 picker 集成：web seed 以"虚拟 peer"身份参与挑选（位图按已探测到的文件置位），优先级低于真实 peer（仅当无 peer 可提供该分片或任务处于无 peer 状态时启用）；速率受全局下载限速约束。
  - `SessionConfig` 新增 `web_seeds_enabled: bool`（默认 true）、`web_seed_allow_private: bool`（默认 false）。
- [ ] **Step 1: 写失败测试**
  1. `src/metainfo/tests.rs`：`url-list` 字符串/列表两种形态、`httpseeds`、非 http 协议被拒、超长被拒。
  2. `src/session/webseed.rs` 单元测试：URL 构造（多文件编码）、`is_private_host` 覆盖、Range 头与 206/200/416 处理。
  3. `tests/m5_webseed.rs`：`web_seed_alone_completes_download`（无任何 peer，仅本地 Range 服务器）、`web_seed_416_and_404_are_tolerated`、`private_address_rejected_by_default`、`web_seed_respects_download_limit`。
- [ ] **Step 2: 实现解析与下载器**
- [ ] **Step 3: 运行测试并修复**（`cargo test --lib`、`cargo test --test m5_webseed`、`cargo test --all-targets`）
- [ ] **Step 4: 提交**（`git commit -m "feat(metainfo,session): web seed（BEP 19/17）分片下载与 SSRF 防护"`）

---

### Task 8: BitTorrent v2 / hybrid 元数据与存储（BEP 52，上）

**Files:**
- Modify: `src/metainfo/mod.rs`、`src/metainfo/torrent.rs`、`src/metainfo/tests.rs`
- Modify: `src/storage/mod.rs`、`src/storage/tests.rs`
- Create: `tests/m5_v2.rs`

**Interfaces:**
- Produces:
  - `metainfo`：
    - 新增 `pub struct InfoHashV2(pub [u8; 32])`（`from_hex`/`to_hex`）、`TorrentMeta.meta_version: u8`（1 或 2）、`TorrentMeta.info_hash_v2: Option<InfoHashV2>`、`TorrentMeta.piece_layers: BTreeMap<[u8; 32], Vec<[u8; 32]>>`（键为文件 `pieces root`）、`TorrentMeta.is_hybrid() -> bool`、`TorrentMeta.is_v2_only() -> bool`。**`InfoHash`（v1）类型保持不变**以控制破坏面。
    - 解析 `info.meta version == 2`、`info.file tree`（嵌套字典，叶子 `{ "": { length, pieces root? } }`）、padding 文件（`attr` 含 `p`，路径 `.pad/<len>`）跳过但计入 v1 偏移；v2 分片长度由 `piece_layers` 推导（块大小 16 KiB，piece = 2^n 个块）；v2-only 缺少 `piece_layers` 的文件：单块文件用 `pieces root` 直接作为块哈希。
    - 拒绝：v2-only 且任一多块文件缺 `piece_layers`；hybrid 必须同时具备 v1（`pieces` + `files`/`length`）与 v2（`file tree` + `meta version`）；未知 `meta version` 报错。
  - `storage`：
    - `PieceMap` 抽象：`V1 { piece_length }` 与 `V2 { files: Vec<(file_index, piece_count_in_file, piece_length)> }`；`piece_count()`、`piece_length(piece)`、`piece_span(piece) -> Vec<(file_index, offset, len)>`。
    - `verify_piece`：v1 用 SHA-1；v2 用块哈希（SHA-256）自底向上算 Merkle 根与该文件 `pieces root` 比对（缺 `piece_layers` 时逐块与根比对）。
    - v2 文件布局与 v1 一致（按路径落盘），但分片索引空间按文件独立；hybrid 任务同时维护 `owned_v1` 与 `owned_v2` 两套位图，写入时同步更新，下载可只用 v1 校验。
- [ ] **Step 1: 写失败测试**
  1. `src/metainfo/tests.rs`：v2-only 解析（`file tree`、padding、`piece_layers`）、hybrid 解析、缺 `piece_layers` 被拒、未知 `meta version` 被拒、畸形 `file tree` 不 panic（proptest）。
  2. `src/storage/tests.rs`：v2 `PieceMap` 映射（含跨文件边界与 padding）、块哈希与 Merkle 根校验、hybrid 双位图同步。
  3. `tests/m5_v2.rs`（本任务只做本地校验部分）：`v2_storage_verifies_pieces_with_merkle_root`、`hybrid_storage_keeps_both_bitmaps_consistent`。
- [ ] **Step 2: 实现解析与存储映射**
- [ ] **Step 3: 运行测试并修复**
- [ ] **Step 4: 提交**（`git commit -m "feat(metainfo,storage): BitTorrent v2/hybrid 元数据解析与分片校验（BEP 52）"`）

---

### Task 9: v2/hybrid 协议接入与互通（BEP 52，下）

**Files:**
- Modify: `src/wire/mod.rs`、`src/wire/tests.rs`
- Modify: `src/tracker/mod.rs`、`src/tracker/http.rs`、`src/tracker/udp.rs`
- Modify: `src/session/mod.rs`、`src/session/torrent.rs`、`src/session/details.rs`、`src/session/store.rs`、`src/session/peer.rs`
- Create/Modify: `tests/m5_v2.rs`

**Interfaces:**
- Produces:
  - `wire`：`Handshake` 支持 32 字节 info hash（握手总长 80 字节：`pstr_len(1) + pstr(19) + reserved(8) + info_hash(32) + peer_id(20)`）；`Handshake::decode` 依据 `pstr_len` 与长度判定 68/80 两种形态；`Message` 不变（请求/块语义一致）。
  - `tracker`：announce 的 `info_hash` 参数按任务类型选择 v1（hybrid）或 v2（v2-only，32 字节）；v2-only 的 `left`/`downloaded` 按 BEP 52 语义；UDP tracker 仅支持 v1（v2-only 任务跳过 UDP tracker 并记录）。
  - `session`：`TorrentStatus` 新增 `pub info_hash_v2: Option<String>`；持久化文件名 v2-only 用 `<sha256hex>.torrent`；任务按 v2 piece 空间挑选与校验；hybrid 任务对 v1-only 对端按 v1 空间交互、对 v2 对端按 v2 空间交互（握手 info hash 决定）。
  - `PeerState`/`PeerDetails` 记录对端使用的 info hash 形态。
- [ ] **Step 1: 写失败测试**
  1. `src/wire/tests.rs`：80 字节握手往返；68/80 长度误判被拒。
  2. `tests/m5_v2.rs`：`v2_only_seeder_serves_v2_leecher`（回环，SHA-256 校验）、`hybrid_torrent_interops_with_v1_only_peer`、`v2_only_udp_tracker_is_skipped`。
- [ ] **Step 2: 实现协议接入**
- [ ] **Step 3: 运行测试并修复**
- [ ] **Step 4: 提交**（`git commit -m "feat(wire,tracker,session): v2/hybrid 握手、announce 与任务互通"`）

---

### Task 10: Super seeding（BEP 16）

**Files:**
- Modify: `src/session/mod.rs`、`src/session/torrent.rs`、`src/session/store.rs`、`src/session/client.rs`
- Modify: `src/ui/*`（右键菜单/详情页开关、文案）
- Create: `tests/m5_super_seeding.rs`

**Interfaces:**
- Produces:
  - `Session::set_super_seeding(&self, id, enabled: bool) -> Result<(), SessionError>`（仅对已拥有全部分片的任务生效，否则 `InvalidOptions`）；`AddTorrentOptions.super_seeding: bool`；持久化到 resume（`ResumeData.super_seeding`，`#[serde(default)]`）。
  - 行为：super seeding 任务不发送 `Bitfield`；每个 peer 同时只被告知一个 piece（`Have`）；选择策略为"当前网络副本数最少且未向该 peer 发送过"的 piece；peer 报告拥有该 piece（收到其 `Have`/完成该片）后再发下一个；配合 BEP 6 `Suggest` 提示；上传速率不受影响。
- [ ] **Step 1: 写失败测试**
  1. 单元测试：piece 选择（最少副本优先、同一 peer 不重复、不越界）。
  2. `tests/m5_super_seeding.rs`：`super_seeding_never_sends_bitfield_and_advances_pieces`、`super_seeding_disabled_behaves_normally`、`incomplete_task_rejects_super_seeding`。
- [ ] **Step 2: 实现**
- [ ] **Step 3: 运行测试并修复**
- [ ] **Step 4: 提交**（`git commit -m "feat(session): super seeding（BEP 16）"`）

---

### Task 11: IP 过滤

**Files:**
- Create: `src/session/ipfilter.rs`
- Modify: `src/session/mod.rs`、`src/session/torrent.rs`、`src/session/inbound.rs`、`src/session/dht_service.rs`
- Create: `tests/m5_ipfilter.rs`

**Interfaces:**
- Produces:
  - `session::ipfilter`：
    - `pub struct IpFilter { ranges_v4: Vec<(u32, u32)>, ranges_v6: Vec<(u128, u128)> }`（按起点排序、合并重叠）
    - `pub fn from_str(text: &str) -> Result<Self, FilterError>`、`pub fn from_file(path: &Path) -> Result<Self, FilterError>`（文件 ≤ 32 MiB、行数 ≤ 1_000_000）
    - 语法：eMule/P2P `ipfilter.dat`（`start - end , level , name`；点分四段；`//` 注释；空行忽略）与 `start-end` 简写；非法行计入 `skipped` 而不中断加载。
    - `pub fn allows(&self, ip: IpAddr) -> bool`（二分查找）
    - `pub struct FilterStats { pub ranges: usize, pub skipped_lines: usize }`
  - 应用点（统一入口 `SessionInner::peer_allowed(addr) -> bool`）：出站拨号（tracker/DHT/PEX/LSD 提供的地址）、入站 accept、DHT 查询目标。
  - `SessionConfig` 新增 `ip_filter_enabled: bool`（默认 false）、`ip_filter_path: Option<PathBuf>`；`apply_config` 变更时热重载，失败保留旧表并把原因放入 `load_errors`/状态。
- [ ] **Step 1: 写失败测试**
  1. 单元测试：解析（注释/空行/非法行/区间合并）、边界匹配（区间端点）、IPv6 区间、超大文件被拒、随机文本不 panic（proptest）。
  2. `tests/m5_ipfilter.rs`：`filtered_peer_is_never_dialed`、`inbound_from_filtered_ip_is_rejected`、`reload_keeps_old_table_on_error`。
- [ ] **Step 2: 实现并接入统一入口**
- [ ] **Step 3: 运行测试并修复**
- [ ] **Step 4: 提交**（`git commit -m "feat(session): IP 过滤（ipfilter.dat）应用于出入站与 DHT"`）

---

### Task 12: 代理（SOCKS5 / HTTP CONNECT）

**Files:**
- Create: `src/session/proxy.rs`
- Modify: `src/session/mod.rs`、`src/session/peer.rs`、`src/session/inbound.rs`、`src/session/client.rs`（URL 下载）、`src/tracker/http.rs`
- Create: `tests/m5_proxy.rs`、`tests/common/mod.rs`（假代理）

**Interfaces:**
- Produces:
  - `session::proxy`：
    - `pub enum ProxyKind { None, Http, Socks5 }`、`pub struct ProxyConfig { pub kind: ProxyKind, pub host: String, pub port: u16, pub username: Option<String>, pub password: Option<String> }`（`SessionConfig.proxy`，默认 `None`）
    - `pub async fn connect_tcp(config: &ProxyConfig, target: SocketAddr) -> Result<TcpStream, ProxyError>`：SOCKS5（RFC 1928；方法协商；可选 RFC 1929 用户名密码；`CONNECT` 目标以域名或 IP 传递）与 HTTP `CONNECT`（`Proxy-Authorization: Basic`）。
    - 全部握手带 10 s 超时；响应长度与字段先校验再读取；失败映射为 `ProxyError`。
  - 应用：出站 peer 连接经代理（代理流作为 `spawn_peer_stream` 的 `S`）；入站监听在启用代理时默认关闭并在 UI 标注（"使用代理时不监听入站"）；tracker HTTP(S) 与 `.torrent` URL 下载用 reqwest `Proxy::all`；UDP tracker / DHT / uTP / LSD 在 M5 **不**走代理（直连，UI 标注"代理仅作用于 TCP 连接与 HTTP 请求"）。
- [ ] **Step 1: 写失败测试**
  1. `src/session/proxy.rs` 单元测试：SOCKS5 握手报文往返（无认证/用户名密码/方法不支持/目标不可达）、HTTP CONNECT 报文与 407/403 处理、畸形响应不 panic。
  2. `tests/m5_proxy.rs`：`socks5_proxy_relays_peer_connection_and_completes_download`、`http_connect_proxy_relays`、`proxy_auth_failure_is_reported`、`proxy_plus_mse_works`（先 CONNECT 再 MSE）。
- [ ] **Step 2: 实现代理客户端并接入**
- [ ] **Step 3: 运行测试并修复**
- [ ] **Step 4: 提交**（`git commit -m "feat(session,tracker): SOCKS5/HTTP CONNECT 代理"`）

---

### Task 13: UPnP / NAT-PMP 端口映射

**Files:**
- Create: `src/session/portmap.rs`
- Modify: `src/session/mod.rs`、`src/session/details.rs`、`src/ui/*`
- Create: `tests/m5_portmap.rs`、`tests/common/mod.rs`（假 NAT-PMP / 假 UPnP）

**Interfaces:**
- Produces:
  - `session::portmap`：
    - `pub enum PortMappingMode { Disabled, NatPmp, Upnp, Both }`（`SessionConfig.port_mapping`，默认 `Disabled`）
    - NAT-PMP（RFC 6886）：外部地址查询（opcode 1）与映射（opcode 2 UDP / 3 TCP）；请求 12 字节、响应 16 字节；校验 result code；超时重试（250 ms 起，最多 9 次）；lifetime 7200 s，到期前续约；退出/关闭时以 lifetime 0 删除映射。默认网关获取：Windows 用 `windows-sys` 的 `GetBestRoute`/`GetIpForwardTable`，其他平台读 `/proc/net/route`；获取失败则跳过并记录原因。
    - UPnP IGD：SSDP `M-SEARCH`（`239.255.255.250:1900`，`ST: urn:schemas-upnp-org:device:InternetGatewayDevice:1`，`MX: 2`）→ `LOCATION` → `GET` 设备描述（`quick-xml`，大小上限 1 MiB）→ 定位 `WANIPConnection`/`WANPPPConnection` 的 `controlURL` → SOAP `AddPortMapping` / `GetExternalIPAddress` / `DeletePortMapping`（带 `SOAPAction` 头）。
    - `pub struct MappingResult { pub protocol: &'static str, pub internal_port: u16, pub external_port: u16, pub external_ip: Option<IpAddr>, pub lease: Duration }`；结果写入快照（`SessionSnapshot.port_mappings: Vec<MappingResult>`）与状态栏。
  - 映射目标：TCP 监听端口与 UDP（uTP/DHT）端口；端口变化（Task 1 的回退端口）时重新映射。
- [ ] **Step 1: 写失败测试**
  1. 单元测试：NAT-PMP 请求/响应编解码与 result code 处理；SSDP 响应解析；设备描述解析（服务定位、畸形 XML 不 panic，proptest）；SOAP 请求体构造。
  2. `tests/m5_portmap.rs`：`natpmp_maps_tcp_and_udp_and_renews`、`upnp_adds_port_mapping`、`mapping_removed_on_shutdown`、`gateway_unavailable_is_reported_not_fatal`。
- [ ] **Step 2: 实现并接入生命周期**
- [ ] **Step 3: 运行测试并修复**
- [ ] **Step 4: 提交**（`git commit -m "feat(session): UPnP IGD 与 NAT-PMP 端口映射"`）

---

### Task 14: M5 设置项、详情展示与文案

**Files:**
- Modify: `src/ui/dialogs.rs`、`src/ui/details.rs`、`src/ui/state.rs`、`src/ui/strings.rs`、`src/ui/app.rs`、`src/ui/format.rs`
- Modify: `src/session/details.rs`（`PeerDetails` 字段）

**Interfaces:**
- Produces:
  - 设置对话框新增分区：连接（加密策略、uTP 开关、仅 uTP）、发现（DHT 开关 + 实时状态、LSD 开关、端口映射模式）、传输（web seed 开关、允许私有地址）、隐私（IP 过滤开关 + 文件路径）、代理（类型/主机/端口/用户名/密码）；保存后经 `update_config` 生效，校验与错误提示沿用现有 `SettingsDraft` 机制（非法输入给内联错误，不关闭对话框）。
  - 详情页 Peers 页签新增列：来源（tracker/DHT/PEX/LSD/入站/web seed）、传输（TCP/uTP）、加密（是/否）；`PeerDetails` 增加 `source`、`transport`、`encrypted`。
  - 状态栏：监听端口（实际）、DHT 节点数、端口映射外部地址。
  - 右键菜单：super seeding 开关、重新校验（Task 3）。
  - 文案全部集中在 `strings.rs`，不新增散落中文字符串。
- [ ] **Step 1: 写失败测试**
  1. `settings_draft_roundtrip_preserves_m5_fields`（每个新字段往返一致）。
  2. `invalid_m5_settings_show_inline_errors`（端口越界、代理主机为空、IP 过滤路径为空等）。
  3. 无头渲染：`headless_render_m5_settings_sections_do_not_panic`、`headless_render_peers_tab_with_transport_and_encryption_columns`。
- [ ] **Step 2: 实现 UI**
- [ ] **Step 3: 运行测试并修复**（`cargo test --lib ui`、`cargo test --all-targets`）
- [ ] **Step 4: 提交**（`git commit -m "feat(ui): M5 设置分区、Peers 传输/加密/来源列与状态栏信息"`）

---

### Task 15: M5 验收测试、互操作冒烟与验收清单

**Files:**
- Create: `tests/m5_acceptance.rs`
- Create: `docs/acceptance/m5-manual-checklist.md`
- Modify: 视修复需要修改源码/测试

**Interfaces:**
- Produces:
  - `tests/m5_acceptance.rs::m5_acceptance_flow_through_client`：一个综合流程——`Session::open` 临时目录 → `SessionClient::spawn`；添加 v1 任务（本地 tracker + seeder，seeder 启用 MSE 与 uTP）→ 等待 `Completed` 并校验文件；`recheck` → 暂停 → 重启会话验证暂停与进度持久化；启用 DHT/LSD/端口映射（指向本地假实现）→ 添加无 tracker 磁力任务并通过 DHT 完成；启用 web seed 的任务仅靠 Range 服务器完成；super seeding 开关生效；IP 过滤生效；`remove(id, true)` 清理。
  - `docs/acceptance/m5-manual-checklist.md`：构建/运行/测试命令（含 `RUST_TORRENT_DATA_DIR` 隔离）；自动化记录（`cargo test` 实际通过数、每个测试文件与测试名、零警告）；手动验收项（真实公网 DHT bootstrap 与磁力下载、与 qBittorrent 的明文/MSE/uTP/v2/hybrid/web seed 互操作冒烟、Windows 防火墙与 LSD 组播、路由器 UPnP/NAT-PMP 映射验证、代理（本地 SOCKS5/HTTP 代理）验证）；"未验证项与遗留事项"如实记录；结论不宣称"已对标"。
- [ ] **Step 1: 编写验收测试与清单文档**
- [ ] **Step 2: 运行完整验证并修复问题**

```powershell
cargo test --all-targets
cargo build
```
保证零警告、全绿。

- [ ] **Step 3: 如实填写验证记录**（不虚构手动验证结果）
- [ ] **Step 4: 提交**

```powershell
git add tests/m5_acceptance.rs docs/acceptance/m5-manual-checklist.md
git add -u
git commit -m "test(m5): 协议补齐验收测试与手动验收清单"
```

---

## 后续计划

M5 完成后进入 M6 高级功能（`docs/superpowers/plans/2026-12-16-m6-advanced-features.md`）：类别/标签与自动管理、RSS 与自动下载规则、搜索、带宽调度与替代限速、种子制作、日志/统计、多语言；随后是 M7 WebUI 与接口（`docs/superpowers/plans/2026-12-16-m7-webui-api.md`）。M5 中明确延后的项在 M6 计划中登记：IPv6 peer/DHT、SOCKS5 UDP ASSOCIATE 下的 uTP/DHT、DHT 路由表持久化、代理链。
