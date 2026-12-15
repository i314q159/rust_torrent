# rust_torrent 设计文档（对标 qBittorrent）

- 日期：2026-12-15
- 状态：待审阅
- 仓库现状：`cargo new` 生成的空项目（`src/main.rs` 只有 Hello, world!，无依赖、无提交）

## 1. 背景与目标

将 `rust_torrent` 逐步实现为一个功能对标 qBittorrent 桌面版的完整 BitTorrent 客户端，满足以下目标：

- 用 Rust 从零自研 BitTorrent 内核，不使用 librqbit、libtorrent-rasterbar 等现成 BT 引擎，也不做 C++ FFI；只复用通用基础库（tokio、SHA-1、TLS、serde 等）。
- 界面采用 egui/eframe 纯 Rust 实现。
- Windows 优先（Windows 10/11），代码保持可移植，不写死平台相关逻辑。
- 最终演进方向为完整桌面客户端（内核 + 桌面 GUI + WebUI/API），但 WebUI/HTTP API 推迟到 M7，本设计只在架构上预留。
- 工程上保持单个 git 仓库、单个 Cargo package（根目录唯一 `Cargo.toml`），`src/` 内按模块拆分，不使用 Cargo workspace。

## 2. 已确认的决策

| 决策点 | 结论 |
|---|---|
| 目标形态 | 完整桌面客户端（BT 内核 + 桌面 GUI + 后续 WebUI/API） |
| 内核路线 | 从零自研协议栈 |
| 界面技术 | egui/eframe 纯 Rust GUI |
| WebUI / API | 推迟；将来以兼容 qBittorrent WebUI API v2 为目标 |
| 目标平台 | Windows 优先，保持跨平台可移植 |
| 工程结构 | 单 package，`src/` 内按模块拆分 |

## 3. 非目标（当前阶段不做）

- M0–M4 不实现 WebUI、HTTP API、CLI 守护进程模式。
- 不复制 qBittorrent 源码或其资源文件；协议按 BEP 规范从零实现。
- 本设计阶段不验证 macOS/Linux 行为。

## 4. 总体架构

### 4.1 结构与数据流

```
ui (egui/eframe) ── 命令 (mpsc + oneshot 回执) ──▶ session (Session, tokio runtime)
      ▲                                                 │
      └──── SessionSnapshot (watch, ~250 ms) ◀──────────┘
      ◀──── 事件广播 (broadcast: 完成 / 错误 / 日志) ◀────┘
```

- `session::Session` 持有 tokio 运行时和全部任务；每个 torrent 对应一个独立任务，拥有自己的状态、tracker 任务和 peer 连接任务。
- 命令通道（`mpsc`）：添加/暂停/恢复/删除/调整文件优先级/修改限速/重校验等。需要返回结果的操作携带 `oneshot` 回执（例如添加任务校验失败）。
- 快照通道（`tokio::sync::watch`）：引擎按约 250 ms 节流发布 `Arc<SessionSnapshot>`；UI 每帧读取最新值渲染。
- 事件广播（`tokio::sync::broadcast`）：完成、出错、日志等离散事件，供 UI 提示使用，事件同时触发 `egui::Context::request_repaint`。
- 线程模型：tokio 多线程运行时跑引擎；egui 运行在 UI 线程；UI 线程不做任何磁盘/网络阻塞操作。
- 错误处理：各模块用 `thiserror` 定义错误类型；解析不可信输入时不 panic；UI 层用 `anyhow` 汇总并显示错误提示。

### 4.2 模块划分与依赖方向

```
src/
├── lib.rs            # 模块声明；对外只导出 session 的顶层类型
├── main.rs           # 桌面端入口（eframe）
├── bencode/          # bencode 编解码、解析限制
├── metainfo/         # .torrent 解析、magnet URI、info hash
├── tracker/          # HTTP(S) / UDP tracker
├── wire/             # 握手、peer 消息、扩展协议（BEP 6/9/10/11）
├── dht/              # BEP 5 路由表、KRPC、bootstrap
├── picker/           # 分片挑选、文件优先级映射（纯算法）
├── storage/          # 文件布局、按 piece 读写、SHA-1 校验、续传数据
├── session/          # Session、任务生命周期、peer 管理、调度、限速、命令/快照
└── ui/               # egui 桌面界面：任务列表、详情页签、添加/设置对话框、托盘
```

依赖方向（单向、无环）：

```
ui → session → { metainfo, tracker, wire, dht, picker, storage } → bencode
```

- `ui` 只依赖 `session` 暴露的 `Session`、命令类型、快照类型，不直接使用其他模块。
- `bencode`、`picker` 不依赖其他业务模块。
- 模块内部状态字段私有，模块间只通过显式类型接口通信，不跨模块访问内部数据。
- 纯逻辑与 I/O 分离：`bencode`、`metainfo`、`picker` 以及 `wire`、`dht` 的编解码部分不依赖 tokio 运行时，保持同步、可直接单测；`tracker` 的网络请求、`dht` 的节点服务、`wire` 的连接循环、`storage` 的磁盘任务由 `session` 启动并驱动。
- `lib.rs` 对外只导出 `session` 的顶层类型及必要配置类型（`Session`、`SessionConfig`、`AddTorrentOptions`、`TorrentId`、`SessionSnapshot`、命令/事件类型）；`main.rs` 只负责组装引擎与 UI 入口。

### 4.3 各模块职责

#### bencode

- 编解码 bencode：字节串、整数、列表、字典。
- 严格解析：嵌套深度上限 64 层；长度必须落在输入范围内；字典编码时键按字节序排序。
- 接口：`Value` 枚举、`decode(input, limits)`、`encode(&Value)`、便捷访问器、`BencodeError`。
- 测试：往返、畸形输入、proptest。

#### metainfo

- 解析 `.torrent`：announce / announce-list（BEP 12）、info 字典、name、piece length、pieces、length/files、private 标志。
- 计算 v1 info hash（info 字典原始字节的 SHA-1）；为 v2/hybrid（BEP 52）预留解析入口，M1–M4 不启用。
- 解析 `magnet:` URI：`xt=urn:btih:...`（预留 `btmh`）、`dn`、`tr`、`ws` 等参数。
- 文件条目表：路径、长度、相对偏移；拒绝绝对路径、`..` 路径段、空路径段。
- 类型：`TorrentMeta`、`FileEntry`、`InfoHash`、`MagnetLink`。

#### tracker

- HTTP(S) tracker：announce 请求构造、compact peers（BEP 23）解析、interval / min interval、failure reason、tracker id；多 tracker 分层与失败轮换；scrape 可选。
- UDP tracker（BEP 15）：connect / announce / scrape，事务 ID 校验与超时重试。
- 事件：started / stopped / completed / 无事件。
- 输出统一的 `AnnounceResponse { peers, interval, min_interval, seeders, leechers, warning }`，由 `session` 决定调度。

#### wire

- 握手编解码（`BitTorrent protocol`、保留位、info hash、peer id）。
- peer 消息编解码：keep-alive、choke、unchoke、interested、not interested、have、bitfield、request、piece、cancel、port，以及 fast extension（BEP 6）的 have all / have none / suggest / allowed fast / reject。
- 扩展协议（BEP 10）握手与消息分发；ut_metadata（BEP 9）元数据请求/分片/组装状态机；ut_pex（BEP 11）消息编解码。
- 所有长度字段先校验上限（单条 peer 消息不超过 4 MiB；metadata 大小上限 4 MiB）。

#### dht

- BEP 5：节点 ID、k-bucket 路由表（k=8）、KRPC（ping / find_node / get_peers / announce_peer）。
- 引导节点、周期性 bucket 刷新、token 生成与校验。
- IPv4 优先；IPv6 在 M5 后续补充。
- 暴露可被 `session` 驱动的异步节点服务，以及同步的 KRPC 编解码供测试。

#### picker

- 分片可用性统计、rarest-first + 随机起点挑选、endgame 模式、重复请求抑制。
- 文件优先级到分片优先级的映射（含多文件跨分片边界）；顺序下载、首尾分片优先的开关接口。
- 纯状态机，不做任何 I/O；输入为分片数、已拥有位图、各 peer 位图，输出为待请求分片或块。

#### storage

- 根据 `TorrentMeta` + 保存路径 + 文件选择构建文件布局，按 piece 映射到文件偏移。
- 按 piece 读写、创建稀疏文件、可选预分配；写入后 SHA-1 校验；启动时全量或抽样校验。
- 续传数据：带版本号的 JSON，记录 info hash、已完成分片位图、文件选择与优先级、保存路径、各文件大小与修改时间；加载后对缺失或变更的文件重新校验。
- 删除任务文件：只删属于该任务的文件，删除前做路径校验。
- 磁盘 I/O 通过 `spawn_blocking` 或专用 I/O 任务执行，避免阻塞 tokio worker。

#### session

- 公共 API：
  - `Session::new(config) -> Session`
  - `add_torrent(source, options) -> Result<TorrentId>`；source 支持本地 `.torrent` 文件、magnet URI、内存 metainfo，HTTP(S) 下载 `.torrent` 在 M4 加入。
  - `pause_torrent` / `resume_torrent` / `remove_torrent(id, delete_files)` / `recheck_torrent(id)`
  - `set_file_priority(id, files)`、`set_download_limit`、`set_upload_limit`（全局）
  - `snapshot() -> Arc<SessionSnapshot>`、`subscribe_events()`
- 每任务状态机：Queued / Checking / Downloading / Seeding / Paused / Completed / Error。
- peer 管理：连接上限、连入/连出、握手与扩展握手、基础 peer 评分与封禁、连接超时。
- 调度：全局限速令牌桶（下行/上行）、下载/做种并发队列（最大活跃下载数/做种数）、全局连接数上限。
- 持久化：配置与任务续传数据保存在用户配置目录。
- 统计：全局与每任务的速率、进度、已上传/下载、peer 数、ETA、比率，汇总进 `SessionSnapshot`。

#### ui（egui / eframe）

- 顶部工具栏：添加磁力/URL/文件、开始、暂停、删除。
- 左侧过滤栏：M4 先做状态过滤；类别/标签在 M6 加入。
- 中部任务表格：可排序、多选、右键菜单；列：名称、大小、进度、状态、种子/连接、下载速度、上传速度、ETA、比率。
- 详情页签：常规、Peers、Trackers、文件（优先级）、分片进度。
- 底部状态栏：全局上下行速率、连接数；替代限速在 M6 加入。
- 对话框：
  - 添加任务：磁力/URL/文件、保存路径、文件勾选、立即开始。
  - 设置（M4）：监听端口、下载目录、限速、连接数、DHT/PEX 开关、启动行为；M5 起追加协议加密、代理、LSD、UPnP/NAT-PMP 等设置项。
- Windows 集成：托盘图标与最小化到托盘、单实例（二次启动把参数交给已有实例）、`.torrent` 文件关联与 `magnet:` 协议注册（仅在用户确认后写入 HKCU）。
- 文案：中文，集中在文案模块中，便于后续加语言包。
- 刷新：读取引擎快照渲染，事件到达时请求重绘。

### 4.4 配置与文件位置

- 配置目录：`dirs::config_dir()/rust_torrent/`
  - `config.toml`：用户设置
  - `torrents/<infohash>.torrent`：缓存的种子元数据
  - `torrents/<infohash>.resume.json`：续传数据
- 下载目录默认使用系统下载目录，可在设置中修改。
- 不写注册表，除非用户在设置中明确启用文件关联或协议注册。

### 4.5 错误处理与安全约束

- 网络与解析输入全部视为不可信：限制 bencode 深度与尺寸、peer 消息长度、metadata 大小，分片长度必须为 2 的幂且不超过 32 MiB。
- 种子中的文件路径必须规范化校验：拒绝绝对路径、盘符、`..`、Windows 非法字符与保留设备名，防止路径穿越。
- 磁盘满、权限不足、文件被占用等错误使对应任务进入 Error 状态并上报，不导致进程崩溃。
- 解析边界不使用 `unwrap`/`expect`，所有长度先检查再读取。

### 4.6 测试与验证

- 单元测试：各模块内 `#[cfg(test)]`；`bencode`、`metainfo`、`wire`、`dht`、`tracker` 覆盖畸形输入并引入 proptest，fuzz 目标在 M0 后逐步接入。
- 集成测试（`tests/`，不访问外网）：进程内自建 seeder/leecher 走回环、本地假 tracker，验证下载、SHA-1 校验、续传、限速、文件优先级。
- 互操作冒烟：与 qBittorrent 互做种/下载的手动测试，作为里程碑验收的补充，结果如实记录。
- 每个里程碑以可运行、可复现的检查为验收依据；M4 闭环走通前不宣称“已对标”。

## 5. 里程碑与验收

### M0 基础骨架

- 内容：`src/` 下各模块骨架（最小可编译接口）、`lib.rs` / `main.rs`；`bencode` 完整实现；`metainfo`（.torrent + magnet 解析）；proptest 与畸形输入测试；添加 MIT LICENSE 文件（项目负责人已于 2026-12-15 选定 MIT）。
- 验收：`cargo test` 通过；bencode 往返与畸形输入用例通过；能解析示例 `.torrent` 与 magnet 并得到正确的 v1 info hash。

### M1 可下载

- 内容：`tracker`（HTTP(S) + UDP）、`wire` 基础消息、`picker`、`storage`、`session` 单任务；只支持 BitTorrent v1 over TCP，通过 tracker 发现 peer。
- 验收：进程内集成测试中，本地假 tracker + 测试用 seeder，`session` 完成单文件与多文件 torrent 下载，全部分片 SHA-1 校验通过。

### M2 可做种与恢复

- 内容：基础上传与 choking（tit-for-tat 起步）、暂停/恢复、续传加载与启动校验、全局限速令牌桶、并发队列、配置与任务持久化。
- 验收：集成测试验证双向传完；重启后按续传数据恢复进度；限速生效且可复现（速率上限断言允许误差）；暂停后不再产生该任务的下载流量。

### M3 磁力与去中心化

- 内容：`dht`（BEP 5）、ut_metadata（BEP 9）、ut_pex（BEP 11）；扩展协议（BEP 10）完整接入。
- 验收：DHT 在模拟网络下完成 get_peers/announce_peer 测试；回环测试中通过 ut_metadata 从 seeder 获取磁力元数据并开始下载；真实网络 DHT 冒烟手动完成并记录结果。

### M4 桌面端 MVP

- 内容：`ui` 任务列表 / 详情页签 / 添加对话框 / 设置 / 状态栏；托盘、最小化到托盘、单实例；用户确认后的 `.torrent` 关联与 `magnet:` 注册；基础错误提示。
- 验收：手动清单通过——添加真实种子并完成下载；暂停/恢复/删除（含删文件）；文件优先级生效；设置项重启后保留；托盘与单实例行为符合预期；UI 不阻塞，任务量增大时列表滚动流畅。

### M5 协议补齐

- 内容：uTP、协议加密（MSE/PE）、本地 peer 发现（LSD，BEP 14）、web seed（BEP 19/17）、BitTorrent v2/hybrid（BEP 52）、super seeding（BEP 16）、IP 过滤、代理、UPnP/NAT-PMP 端口映射。
- 验收：逐项给出可复现测试或互操作冒烟记录（含与 qBittorrent 的加密连接、v2/hybrid 种子下载/做种）。

### M6 高级功能

- 内容：RSS 与自动下载规则、类别/标签与自动管理、搜索、带宽调度与替代限速、种子制作、日志/统计、多语言。
- 验收：对应功能的集成/手动测试清单通过。

### M7 WebUI 与接口

- 内容：HTTP API（以 qBittorrent WebUI API v2 兼容为目标，逐步覆盖 auth / app / torrents / sync / transfer 等分组）、Web 前端、无头/CLI 模式。
- 验收：第三方工具或脚本可通过 `/api/v2/` 登录、查询任务、添加任务、暂停/恢复；兼容范围与未覆盖项列明。

## 6. 关键取舍与风险

- 自研协议栈工作量大、互操作风险高：依靠规范驱动测试、不可信输入 fuzz、回环集成测试和 qBittorrent 互操作冒烟逐步收敛。
- egui 大量任务时的性能：任务表格使用虚拟化行；快照按 250 ms 节流并以 `Arc` 共享。
- 单 package 模块化依赖可见性自律：跨模块只走公开类型接口，代码评审时检查；重构时保持依赖单向。
- v2/hybrid、协议加密、web seed、uTP 推迟到 M5；M1–M4 只针对 v1 over TCP，避免过早扩大协议面。
- 不复制 qBittorrent 代码；许可证已选定为 MIT（2026-12-15），M0 添加 LICENSE 文件。
