# M4 桌面端 MVP Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 完成设计 spec 中 M4 里程碑：在 M0–M3 自研内核之上补齐桌面端所需引擎能力（文件优先级、删除任务与删文件、扩展设置持久化、完整快照/详情/事件、命令通道与异步添加、HTTP(S) .torrent 下载），并用 egui/eframe 实现任务列表、状态过滤、排序/多选/右键菜单、详情页签（常规/Peers/Trackers/文件优先级/分片进度）、添加任务与设置对话框、底部状态栏、基础错误提示，以及 Windows 托盘/最小化到托盘、单实例参数转发、用户确认后的 .torrent 关联与 magnet: 协议注册。

**Architecture:** 维持单 Cargo package 与单向模块依赖 `ui → session → {metainfo, tracker, wire, dht, picker, storage} → bencode`。UI 线程只持有 `SessionClient` 与快照/事件接收端：命令通过有界 mpsc + oneshot 回执发往运行在 tokio 多线程 runtime 上的命令 actor；引擎每 250 ms 生成 `Arc<SessionSnapshot>` 经 watch 发布；离散事件经 broadcast 广播并触发 egui `request_repaint`；详情页签通过异步命令按需拉取 `TorrentDetails`，UI 线程不做磁盘/网络阻塞操作。文件优先级映射在 `picker` 纯算法完成；`storage` 支持按文件选择打开（跳过文件不预创建，边界分片按需创建并补零读取）与只删本任务文件；`session` 把优先级写入 resume、提供 `remove_torrent` / `set_file_priorities` / `apply_config`，并在 `SessionInner` 中维护每个任务的运行期详情数据（文件进度、peers、trackers、分片位图）。

**Tech Stack:** Rust edition 2024（rustc 1.99.1）。已有依赖：tokio 1.54.2、reqwest 0.13.5（native-tls）、serde/serde_json/toml、sha1、hex、percent-encoding、thiserror、proptest。M4 新增依赖（Task 5 一次性加入 Cargo.toml）：
- `eframe = { version = "0.38.0", default-features = false, features = ["glow", "default_fonts", "accesskit", "clipboard", "links", "system_fonts", "wayland", "x11"] }`（MIT/Apache-2.0；选 glow 渲染器避免 wgpu 重编译）
- `egui_extras = { version = "0.38.0", default-features = false }`（虚拟化表格 `TableBuilder`）
- `egui-file-dialog = "0.17.0"`（MIT，依赖 egui ^0.38.0，已核实兼容）
- `dirs = "7.0.0"`（配置/下载目录）
- `anyhow = "1.0.105"`（main 入口错误汇总）
- `tray-icon = { version = "0.28.0", default-features = false }`（MIT/Apache-2.0，关闭 Linux libappindicator 默认特性）
- `single-instance = "0.3.3"`（MIT，仅用其跨平台互斥锁判断主实例；其本身不提供参数转发，参数转发由 `ui::instance` 用本地回环 TCP + 端口文件实现）
- `[target.'cfg(windows)'.dependencies] winreg = "0.56.0"`（MIT，仅在用户确认后写 HKCU）

## Global Constraints

- 单 git 仓库、单 Cargo package：不得创建 Cargo workspace 或第二份 `Cargo.toml`；`src/` 内按模块拆分，保持 `ui → session → 内核模块` 单向依赖；`ui` 只使用 `session` 公开类型/命令/快照/详情/事件与自身子系统，不直接依赖 `metainfo/tracker/wire/dht/picker/storage`（添加源文本解析与 .torrent 文件读取/URL 下载统一经 `session` 提供的函数/命令）。
- 从零实现 BitTorrent 协议逻辑；不使用现成 BT 引擎。新增依赖仅限上列 GUI/系统集成基础库。
- 解析不可信输入不 panic、非测试代码不用 `unwrap`/`expect`；bencode 深度上限 64；peer 消息上限 4 MiB；远端 URL 与本地 .torrent 文件下载/读取上限 `MAX_TORRENT_BYTES = 10 * 1024 * 1024` 且网络请求必须带超时；弹窗/错误信息不得泄露敏感信息。
- 许可证 MIT；Windows 优先、代码保持可移植（平台相关代码用 `#[cfg(windows)]` 隔离）；PowerShell（pwsh）语法执行命令；每个任务结束都要 `git commit`；全部测试必须通过且编译/测试零警告。
- 注册表写入（`HKCU\Software\Classes`）只能发生在用户于设置界面点击关联/注册并在确认弹窗中确认之后；应用启动、自动化测试、脚本均不得写注册表。测试只验证纯命令字符串/数据结构，不触碰真实注册表。
- 不破坏 M0–M3 既有行为与测试（当前基线：lib 125 个单元测试 + 集成 16 个测试全部通过，零警告）。

## M4 Scope Boundaries

- 引擎能力：`Session::remove_torrent(id, delete_files)`；文件优先级（`picker::FilePriority`：Skip/Low/Normal/High，映射到分片优先级，跳过文件不请求仅被跳过文件覆盖的分片，高优先级分片先于低优先级分片选择，endgame 亦不请求跳过分片；完成判定 = 所有非跳过分片已拥有）；`Session::set_file_priorities`（持久化到 resume 并重启任务以生效）；`Session::add_torrent_with_options`（保存路径、文件优先级、`start_paused`）；`Session::apply_config`（监听端口、默认下载目录、限速、最大活跃下载/做种数、每任务最大连接数、PEX/DHT/托盘/启动行为开关的持久化，限速/监听端口/PEX/最大连接数即时读取生效，活跃队列槽位大小变更在下次启动生效并在 UI 标注）；HTTP(S) .torrent 下载（仅 http/https、30 s 总超时、10 MiB 上限）；文件读取/解析/URL 下载通过命令通道在引擎侧执行。
- 快照与事件：`TorrentStatus` 增加 `download_rate`、`upload_rate`、`connected_seeds`、`selected_length`、`selected_downloaded`、`save_path`；`SessionSnapshot` 经 `tokio::sync::watch` 每 250 ms 发布 `Arc<SessionSnapshot>`；`SessionEvent` 经 broadcast 广播（Added/Completed/Error/Removed/MetadataLoaded）；`TorrentDetails`（名称、info hash、保存路径、`Vec<FileDetails>`（路径/长度/已下载/优先级）、`Vec<TrackerDetails>`（url/最近通告状态）、`Vec<PeerDetails>`（地址/已拥有分片数/总片数/是否种子/阻塞标志）、`Vec<bool>` 分片位图）；`SessionClient` 命令通道（添加文件/URL/磁力、检视 .torrent、暂停、恢复、删除、设置优先级、更新/读取配置、拉取详情、订阅快照/事件、初始 load_errors）。
- UI：egui/eframe 纯 Rust 桌面界面，全部自研文案集中在 `src/ui/strings.rs`（中文）；顶部工具栏（添加磁力/URL/文件、开始、暂停、删除、设置）；左侧状态过滤栏；中部虚拟化任务表格（列：名称/大小/进度/状态/种子/连接/下载速度/上传速度/ETA/比率，可排序、多选、右键菜单）；详情底部页签（常规/Peers/Trackers/文件优先级/分片进度）；底部状态栏（全局上下行速率、连接数、任务数）；添加任务对话框（磁力/URL/文件，文件来源可检视并勾选文件、保存路径、立即开始）；设置对话框（监听端口、下载目录、限速、最大活跃下载/做种、每任务最大连接数、PEX/DHT 开关、启动时最小化、最小化到托盘、关闭按钮最小化到托盘）；删除确认（可选同时删除文件）；基础错误提示（toast、启动加载错误横幅、失败任务错误信息、对话框内联错误）。DHT 自动发现仍未接入任务（M3 范围仅独立 DHT 模块），设置页允许切换并持久化 `dht_enabled`，但 UI 必须明确标注“当前版本仅保存设置，DHT 自动发现将在后续里程碑接入”，不得暗示已生效；PEX 开关真实生效。
- Windows 集成：托盘图标（显示主窗口/退出，左键/双击显示）、最小化到托盘（可配置）、关闭按钮最小化到托盘（可配置）、启动时最小化到托盘（可配置）；单实例（第二次启动通过 `ui::instance` 把命令行参数转发给主实例后退出，主实例唤起窗口并按启动参数打开添加对话框）；命令行参数解析（`magnet:` URI、http(s) URL、存在的 .torrent 文件路径）；用户确认后的 `.torrent` 关联与 `magnet:` 协议注册到 `HKCU\Software\Classes`（设置对话框按钮 → 确认弹窗 → 写入，结果 toast 提示）。不写 HKLM、不自动注册、不提供卸载注册功能（后续里程碑）。
- 不做（明确延后）：M5+ 的 uTP/MSE/LSD/web seed/v2/代理/UPnP 等；DHT 接入 Session 自动 peer 发现（设置仅保存并标注）；重新校验任务（recheck_torrent）的完整扫描；暂停状态跨重启持久化；qBittorrent WebUI/API（M7）；与 qBittorrent 互操作冒烟（手动验收清单中列为可选手动项，未执行则如实记录）。
- 验收方式：引擎与命令通道由自动化集成测试覆盖；UI 纯逻辑/状态机/文案格式化/单实例 IPC/启动参数解析由单元测试覆盖；egui 界面使用无头 `egui::Context::run` 渲染测试验证不 panic 且大数据量渲染正常；托盘与真实窗口/注册表写入需人工在桌面环境验证，在 `docs/acceptance/m4-manual-checklist.md` 中逐项列出并如实标注未验证项，不宣称“已对标”。

## File Structure

- `src/picker/mod.rs`、`src/picker/tests.rs`（修改）：`FilePriority`、`piece_priority_map`、`Picker` 优先级字段/跳过/高优先级选择/完成判定/`peer_has_piece` 返回值
- `src/storage/mod.rs`、`src/storage/tests.rs`（修改）：`open_selected`、可选文件补零读取与按需创建、`file_paths`、`delete_files`
- `src/session/store.rs`（修改）：`StoredConfig` 新设置字段、`ResumeData.file_priorities`、`Persistence::remove_torrent`、对应测试
- `src/session/mod.rs`（修改）：`SessionConfig` 新字段、`AddTorrentOptions`、`SessionError` 新变体、`add_torrent_with_options`、`set_file_priorities`、`remove_torrent`、`apply_config`、`config` 公开、持久化优先级、任务重启辅助、`Session::open` 恢复优先级
- `src/session/torrent.rs`（修改）：按文件优先级设置 picker、PEX/连接数读取配置、保存含优先级 resume、详情/状态更新、速率/种子统计、任务代际
- `src/session/client.rs`（新建）：`SessionClient`、命令枚举、命令 actor、`fetch_torrent_url`、`parse_add_source`、`TorrentInspection`、`AddTorrentSource`
- `src/session/details.rs`（新建）：`TorrentDetails`/`FileDetails`/`TrackerDetails`/`PeerDetails`、`SessionEvent`、速率统计与快照发布
- `src/ui/mod.rs`、`src/ui/strings.rs`、`src/ui/format.rs`、`src/ui/icon.rs`、`src/ui/state.rs`、`src/ui/app.rs`、`src/ui/table.rs`、`src/ui/details.rs`、`src/ui/dialogs.rs`、`src/ui/tray.rs`、`src/ui/instance.rs`、`src/ui/integration.rs`（新建/修改）
- `src/main.rs`（修改）：数据目录、单实例、启动参数、tokio runtime、Session::open、SessionClient、eframe 入口
- `Cargo.toml`（修改）：新增上述依赖
- `tests/common/mod.rs`（修改）：`spawn_http_file`（本地静态响应服务器）
- `tests/m4_priority.rs`、`tests/m4_remove.rs`、`tests/m4_details.rs`、`tests/m4_commands.rs`、`tests/m4_acceptance.rs`（新建）
- `docs/acceptance/m4-manual-checklist.md`（新建）

---
### Task 1: picker 文件优先级算法与 storage 文件选择/删除

**Files:**
- Modify: `src/picker/mod.rs`、`src/picker/tests.rs`
- Modify: `src/storage/mod.rs`、`src/storage/tests.rs`
- Test: 以上两个模块的内联单元测试

**Interfaces:**
- Consumes: 现有 `Picker`、`TorrentMeta`、`StorageError`
- Produces:
  - `picker::FilePriority { Skip = 0, Low = 1, Normal = 2, High = 3 }`，derive `Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash`，`impl Default` 为 `Normal`；`as_u8(self) -> u8`、`from_u8(u8) -> Option<Self>`。
  - `picker::piece_priority_map(total_length: u64, piece_length: u32, files: &[(u64, u64)], priorities: &[FilePriority]) -> Vec<FilePriority>`：`files` 为 `(offset, length)` 列表；输出长度 `ceil(total_length/piece_length)`。对每个长度 > 0 的文件，其覆盖分片 `first = offset / piece_length` 到 `last = (offset + length - 1) / piece_length` 的分片优先级取与所有相交文件优先级的最大值（`Skip=0` 作为初始值，仅被 `Skip` 文件覆盖的分片保持 `Skip`；与任意非跳过文件相交的边界分片取非跳过最大值）；跳过零长度文件；`priorities` 缺失的索引按 `Normal`；`total_length == 0` 返回空向量；`files` 为空但 `total_length > 0` 时返回全 `Normal`。
  - `Picker::set_piece_priorities(&mut self, priorities: &[FilePriority])`（长度不足补 `Normal`、多余忽略；把变为 `Skip` 的分片在途请求清除并重置 `received_blocks`）；`Picker::piece_priority(&self, piece: u32) -> FilePriority`；`Picker::required_piece_count(&self) -> u32`；`Picker::missing_required_count(&self) -> u32`；`Picker::is_complete(&self)` 改为：`piece_count > 0` 且所有 `priority != Skip` 的分片均已拥有（无跳过时与旧行为一致）。
  - `Picker::pick_for_peer(&mut self, peer: u64) -> Option<BlockId>`：只考虑 peer 拥有、未拥有、未收到、未请求且 `priority != Skip` 的块；先取最高优先级层（`High > Normal > Low`），层内保持 rarest-first + 随机打破平局；无未请求候选时进入 endgame，同样跳过 `Skip` 分片并先取最高优先级层，再按 rarest-first + 随机；不得为 `Skip` 分片返回请求。
  - `Picker::peer_has_piece(&mut self, peer: u64, piece: u32) -> bool`（返回该 peer 是否新获得此分片；原调用点忽略返回值仍兼容）。
  - `StorageError::InvalidSelection(String)` 新变体。
  - `TorrentStorage::open_selected(meta: &TorrentMeta, save_path: impl AsRef<Path>, selected: &[bool]) -> Result<Self, StorageError>`：`selected.len()` 必须等于 `meta.files.len()` 否则 `InvalidSelection`；选中的文件按现有方式创建目录、文件并 `set_len`；未选中文件记录为可选文件（`optional = true`）且不创建文件/目录。`TorrentStorage::open` 保持原行为（全部选中）。
  - 可选文件行为：`write_block` 写跨到可选文件时先创建该文件并把长度 `set_len` 为声明的 `file.length`（后续按偏移写入）；`read_block` 读未创建的可选文件区间时以全 0 填充（已创建则正常读）；`verify_piece` 因此可在可选文件缺失时把对应区域视为 0 计算；`file_stats` 对缺失的可选文件返回 `(path, 0, None)` 而不是报错。
  - `TorrentStorage::file_paths(&self) -> Vec<PathBuf>`。
  - `TorrentStorage::delete_files(&self) -> Result<(), StorageError>`：先校验每个文件路径满足 `path.starts_with(&self.save_path)` 且 `path != self.save_path`（不满足返回 `OutOfBounds`，且校验全部通过前不删除任何文件）；逐个 `remove_file`，`NotFound` 忽略；删除成功后自内向外尝试 `remove_dir` 空父目录（仅限位于 `save_path` 内且不等于 `save_path`，非空/失败忽略并停止向上）；返回第一个非 `NotFound` IO 错误。

- [ ] **Step 1: 写失败测试**

在 `src/picker/tests.rs` 追加测试：
1. `file_priority_pieces_handle_crossing_and_skip`：`piece_length = 4`、`total = 10`、`files = [(0,5),(5,5)]`、`priorities = [Normal, Skip]` → `piece_priority_map` 等于 `[Normal, Normal, Skip]`；再验 `[Low, High]` → 两片均 `High`（分片 0 仅文件 0 为 Low；分片 1 跨文件 0/1 取 High；分片 2 仅文件 1 High → 实际为 `[Low, High, High]`，测试按此断言）；`files = [(0,0),(0,5)]` 时零长度文件不参与；`priorities` 为空 → 全 `Normal`；`total_length = 0` → 空；`files = []` 且总长 8 → 全 `Normal`。
2. `picker_prefers_high_priority_skips_and_completes_on_required`：总长 12、`piece_length = 4`（3 片）。`set_piece_priorities(&[Normal, Skip, High])`；添加 peer 位图全 true；连续 `pick_for_peer` 返回的首个块 `piece == 2`；`take_block` + `mark_block_received` + `mark_piece_owned(2)` 后下一次返回 `piece == 0`；全程不返回 `piece == 1`；此时 `is_complete()` 在 `piece 0` 尚未拥有时为 false，`mark_piece_owned(0)` 后 `is_complete()` 为 true、`missing_required_count() == 0`、`required_piece_count() == 2`；另验全 `Skip` 时 `required_piece_count() == 0` 且 `is_complete()` 为 true（无要求分片视为完成）。
3. `picker_endgame_skips_skipped_pieces`：两片，`piece 1` 设为 `Skip`；peer1 位图全 true 并请求 `piece 0`（保留在途）；peer2 位图全 true；`pick_for_peer(peer2)` 在 all-unrequested 阶段会得到 `piece 0`（endgame 允许重复请求未跳过分片），绝不会返回 `piece 1`；另用单 peer 重复调用验证在 `piece 0` 已由该 peer 请求后 `pick_for_peer` 返回 `None`。

在 `src/storage/tests.rs` 追加测试：
1. `open_selected_does_not_create_skipped_files_and_reads_zeros`：两文件各 4 字节、`piece_length = 8` 的单分片元数据（用测试内构造 `TorrentMeta` helper），`selected = [true, false]`；打开后文件 0 存在且长度 4、文件 1 不存在；`read_block(0, 0, 8)` 返回 8 个 0；`file_stats` 对文件 1 返回长度 0。
2. `write_to_optional_file_creates_full_length_and_verifies`：同上布局，写入 8 字节模式块 `[0,1,2,3,4,5,6,7]`（对应 `verify_piece` 的 hash 必须与测试 helper 生成元数据时一致，测试内自行计算 piece hash）；文件 1 被创建且长度为 4、内容为 `[4,5,6,7]`；`verify_piece(0)` 为 true；`file_paths` 返回两条预期路径。
3. `delete_files_removes_only_torrent_files_and_prunes_empty_dirs`：多文件布局（含子目录），另建同目录无关文件 `unrelated.txt`；`delete_files` 后任务文件及其空子目录消失，`unrelated.txt` 与根目录仍存在；再次调用 `delete_files` 幂等成功；`selected` 长度不符返回 `InvalidSelection`。

- [ ] **Step 2: 实现 picker 修改**

按 Interfaces 修改 `src/picker/mod.rs`。优先层逻辑先按优先级分组再取 rarest，避免把 `availability` 比较混在 Skip 分片上；默认全 `Normal` 时行为必须与既有测试等价。保留现有 `mark_piece_owned`/`discard_piece` 逻辑与 `Picker::new` 断言。

- [ ] **Step 3: 实现 storage 修改**

按 Interfaces 修改 `src/storage/mod.rs`。`StoredFile` 增加 `optional: bool`；`open` 委托 `open_selected`。`write_block` 对可选文件缺失时创建并 `set_len(file.length)`；对已存在文件保证长度正确。`read_block` 遇 `ErrorKind::NotFound` 且 `optional` 时填入零并推进偏移（不用 `unwrap`）。`delete_files` 先完整校验路径再删除；删除空目录时用 `parent()` 循环且限制在 `save_path` 内。

- [ ] **Step 4: 运行测试并修复**

运行：
```powershell
cargo test --lib
```
确保全部单元测试通过且无警告。若原 `picker`/`storage` 测试受 `peer_has_piece` 返回值或 `is_complete` 语义影响，按新语义调整测试预期（默认无跳过时行为不变）。

- [ ] **Step 5: 提交**

```powershell
git add src/picker src/storage
git commit -m "feat(picker,storage): 文件优先级映射、按选择打开与删除任务文件"
```

---

### Task 2: Session 文件优先级、删除任务、配置扩展与续传持久化

**Files:**
- Modify: `src/session/store.rs`
- Modify: `src/session/mod.rs`
- Modify: `src/session/torrent.rs`
- Modify: `src/session/tests.rs`、`tests/m2_resume.rs`（如字面量需要）
- Create: `tests/m4_priority.rs`、`tests/m4_remove.rs`
- Modify: `tests/common/mod.rs`（仅在需要时补充 helper）

**Interfaces:**
- Consumes: Task 1 的 `FilePriority`、`piece_priority_map`、`TorrentStorage::open_selected`/`delete_files`
- Produces:
  - `SessionConfig` 新增字段（保持 `Debug, Clone, PartialEq, Eq`）：
    - `max_connections: usize`（默认 `DEFAULT_MAX_CONNECTIONS = 50`；每任务最大连接数，范围 1..=200 硬上限）
    - `download_dir: PathBuf`（默认空 PathBuf 表示未设置，由 UI 用系统下载目录解析）
    - `dht_enabled: bool`（默认 true；仅持久化与展示，自动发现留待后续里程碑）
    - `pex_enabled: bool`（默认 true；真实控制 ut_pex 通告/接收/广播与 PEX 发现）
    - `minimize_to_tray: bool`（默认 true）
    - `close_to_tray: bool`（默认 false）
    - `start_minimized: bool`（默认 false）
  - `store.rs`：`StoredConfig` 增加同名字段（`download_dir: String`、`max_connections` 及上述开关），`#[serde(default)]` 保持旧 config.toml 兼容；`from_config`/`to_config` 映射（`download_dir` 用 `to_string_lossy`/`PathBuf::from`，`max_connections` 钳制 `1..=200`，`download_dir` 为空保持空）。`ResumeData` 增加 `#[serde(default)] pub file_priorities: Vec<u8>`（`FilePriority::as_u8` 编码，0..=3）；`load_resume` 对 > 3 的值返回 `StoreError::InvalidResume("invalid file priority")`；空向量视为旧数据默认正常优先级。新增 `Persistence::remove_torrent(&self, info_hash: &InfoHash) -> Result<(), StoreError>`（删除 `.torrent` 与 `.resume.json`，`NotFound` 忽略）。
  - `SessionError` 新增：`#[error("invalid options: {0}")] InvalidOptions(String)`、`#[error("torrent metadata is not available yet")] MetadataUnavailable`。
  - `AddTorrentOptions { pub save_path: PathBuf, pub file_priorities: Vec<FilePriority>, pub start_paused: bool }`，`AddTorrentOptions::new(save_path: impl Into<PathBuf>)` 返回空优先级（=全 Normal）且 `start_paused = false`。
  - `Session::add_torrent_with_options(&self, meta: TorrentMeta, options: AddTorrentOptions) -> Result<TorrentId, SessionError>`：`file_priorities` 为空时规范化为 `vec![Normal; files.len()]`，长度不符返回 `InvalidOptions`；用 `TorrentStorage::open_selected` 按 `priority != Skip` 选区创建存储；持久化 torrent 并在 resume 不存在时写入空位图 + 规范化优先级；条目保存 `priorities`；`start_paused == true` 时状态置 `Paused` 且不 `spawn_task`，否则置 `Queued` 并启动任务。现有 `add_torrent(meta, save_path)` 委托 `add_torrent_with_options(meta, AddTorrentOptions::new(save_path))`。
  - `Session::set_file_priorities(&self, id: TorrentId, priorities: &[FilePriority]) -> Result<(), SessionError>`：未知 id → `UnknownTorrent`；条目无元数据（磁力尚未拿到元数据）→ `MetadataUnavailable`；长度不符 → `InvalidOptions`；更新条目优先级并保存 resume：读取该任务最新已保存位图（`load_resume_owned`，每完成一片即落盘），以新优先级调用 `save_progress`；若当前状态为 `Paused` 则保持暂停不启动任务；否则中止旧任务、置状态 `Queued`/清除错误并 `spawn_task` 以重启任务（任务启动时重新读 resume 校验并按新优先级挑选；不阻塞调用线程等待网络）。重启前后状态中的 `downloaded/uploaded` 保留。
  - `Session::remove_torrent(&self, id: TorrentId, delete_files: bool) -> Result<(), SessionError>`：未知 id → `UnknownTorrent`；中止并移除任务句柄、移除代际（固定锁序避免与状态写入竞争）、移除条目与状态；若有 `meta` 调用 `Persistence::remove_torrent`；若 `delete_files` 调用 `TorrentStorage::delete_files`（失败仍保留已移除的内存状态并返回 `SessionError::Storage`）；磁力未获元数据时仅移除内存条目（无持久化）。重复删除返回 `UnknownTorrent`。
  - `Session::apply_config(&self, config: SessionConfig) -> Result<SessionConfig, SessionError>`：规范化（`listen_port == 0` → `DEFAULT_LISTEN_PORT`；`max_active_downloads/seeds` 钳制 `1..=1024`；`max_connections` 钳制 `1..=200`；`download_limit/upload_limit` 过滤 0 为 `None`）；立即更新全局限速器与配置互斥量；保存 config.toml；返回生效后的 `SessionConfig`。`Session::config(&self) -> SessionConfig` 改为公开（内部调用点保持）。
  - `torrent.rs`：`run_torrent` / `run_magnet` / `run_torrent_inner` / `download` / `Downloader` 接收 `priorities: Vec<FilePriority>`；任务起始按 `piece_priority_map` 设置 `picker` 优先级；`save_progress` 调用传入优先级；磁力在 `prepare_magnet` 拿到元数据后使用全 `Normal` 优先级并把条目优先级更新为对应长度（`set_metadata` 持久化含优先级 resume）。PEX：`ext_handshake` 的 `ut_pex` 仅当 `shared.config().pex_enabled` 为真时写入 `Some(UT_PEX_ID)`；`handle_extended` 处理 `UT_PEX_ID` 前检查开关；`note_peer_activity` 与断线广播 `dropped` 前检查开关；关闭 PEX 时不向对端发送 PEX 消息、不处理收到的 PEX。每任务最大连接数：移除硬编码 `MAX_PEERS = 50` 用法，改为 `let max_peers = shared.config().max_connections.clamp(1, 200)`，初始连接与 `add_discovered_peer` 均受其限制（保留常量 `ABSOLUTE_MAX_PEERS = 200`）。
  - `Session::open`：加载每个持久化任务时同时读取 `resume.save_path` 与 `resume.file_priorities`（转换为 `Vec<FilePriority>`，长度与文件数不符时回退全 `Normal`），用 `add_torrent_with_options` 恢复（保持非暂停启动行为）。

- [ ] **Step 1: 写失败测试**

1. `src/session/store.rs` 测试更新与新增（用 `..` 或显式字段更新 `ResumeData` 字面量）：
   - `file_priorities_roundtrip_and_invalid_rejected`：保存 `[Skip, Normal, High]` 读回一致；手写含 `"file_priorities":[9]` 的 resume JSON → `load_resume` 返回 `InvalidResume`；手写旧格式（无该字段）→ 读回空向量。
   - `config_roundtrip_preserves_new_settings_and_old_file_defaults`：保存带新字段的非默认 `SessionConfig` 再读回相等；手写只含旧 5 字段的 config.toml → `load_config` 得到新字段默认值（`max_connections == 50`、`pex_enabled == true`、`dht_enabled == true`、`close_to_tray == false`、`download_dir` 为空）。
   - `remove_torrent_deletes_torrent_and_resume_files`：保存后 `remove_torrent` 两文件消失且二次调用成功。
2. `tests/m4_priority.rs`（使用 `tests/common` 的多文件 helper；先阅读 `tests/common/mod.rs` 的 `multi_file_torrent` 签名与结构）：
   - `skipped_file_is_not_downloaded_and_absent`：构造 3 文件各 32 KiB、`piece_length = 16_384` 的多文件种子；临时目录；用 `spawn_seeder_with_log` + `spawn_http_tracker`；`Session::new(SessionConfig::default())` 以 `AddTorrentOptions { save_path, file_priorities: vec![Normal, Skip, Normal], start_paused: false }` 添加；`wait_for_completion` 15 s；断言状态 `Completed`；文件 1 路径不存在；文件 0 与文件 2 内容与源内容一致；seeder 请求日志中不含分片 2、3（文件 1 独占分片）的请求；`status.completed_pieces == 4`。
   - `high_priority_file_is_requested_before_low_priority`：2 文件各 64 KiB、`piece_length = 16_384`（共 8 片，文件 0 占 0..3，文件 1 占 4..7）；文件优先级 `[Low, High]`；使用 `spawn_seeder_with_log`，等待下载完成；收集日志中分片索引的首次出现顺序，断言文件 1 的 4 个分片全部先于文件 0 的任意分片首次被请求（高优先级层全部先于低优先级层；同层内随机）。
   - `set_file_priorities_persists_and_applies_on_restart`：先添加无跳过多文件种子并完成下载；调用 `set_file_priorities` 把文件 1 置 `Skip` 并让任务重启；等待状态回到 `Completed`；读取 `torrents/<info_hash_hex>.resume.json` 断言 `file_priorities` 为 `[2, 0, 2]`；drop session 后 `Session::open` 同数据目录（seeder/tracker 仍运行）验证任务恢复且不报错；再读回 `session.config()` 额外验证配置字段。
3. `tests/m4_remove.rs`：
   - `remove_torrent_deletes_files_and_persists`：单/多文件种子完成下载后 `remove_torrent(id, true)`：`session.status(id).is_none()`、数据文件删除、批量无关文件保留、数据目录 `torrents` 下对应 `.torrent`/`.resume.json` 删除；再次删除返回 `UnknownTorrent`。
   - `remove_torrent_without_deleting_keeps_files`：完成下载后 `remove_torrent(id, false)`：文件保留、持久化删除、状态消失。
   - `apply_config_clamps_and_persists`：`Session::open` 数据目录后调用 `apply_config`（如 `listen_port: 0, max_connections: 999, max_active_downloads: 0, download_limit: Some(0)` 等）断言返回钳制结果、`session.config()` 一致、重新 `Session::open` 后配置保留；并验证 `set_download_limit` 等现有 API 不会丢掉新字段。

- [ ] **Step 2: 扩展 store 与 SessionConfig**

按 Interfaces 修改 `store.rs`、`mod.rs`，更新 `session/tests.rs` 与 `tests/m2_resume.rs` 中任何完整 `SessionConfig`/`ResumeData` 字面量（优先补 `..SessionConfig::default()`）。确保 `Session::new` 仍可在无 tokio 运行时的同步测试中调用。

- [ ] **Step 3: 实现 Session API 与任务优先级/配置读取**

按 Interfaces 实现 `AddTorrentOptions`、`add_torrent_with_options`、`set_file_priorities`、`remove_torrent`、`apply_config`、`Session::open` 优先级恢复；修改 `torrent.rs` 签名、`piece_priority_map` 设置、resume 保存、PEX 与 `max_connections` 读配置。注意锁序：先 `tasks` 中止，再 `generations` → `statuses`/`entries`；`spawn_task` 读取条目数据后在锁外 `tokio::spawn`。`set_file_priorities` 重启前用 `load_resume_owned` 读取当前位图并落盘新优先级；存储为 `None` 时返回 `MetadataUnavailable`。所有错误路径不得 `unwrap`。

- [ ] **Step 4: 运行测试**

```powershell
cargo test
```
确保既有 125 lib + 16 集成测试与新增测试全过、零警告；集成测试等待条件用轮询循环 + 超时断言，不用固定长 sleep。若新增测试需要在 `tests/common/mod.rs` 暴露多文件内容构造 helper，按现有风格补充并保持旧测试不变。

- [ ] **Step 5: 提交**

```powershell
git add src/session tests
git commit -m "feat(session): 文件优先级、删除任务与删文件、配置扩展及续传持久化"
```

---

### Task 3: Session 快照、详情数据、速率与事件

**Files:**
- Create: `src/session/details.rs`
- Modify: `src/session/mod.rs`、`src/session/torrent.rs`、`src/session/tests.rs`
- Create: `tests/m4_details.rs`

**Interfaces:**
- Consumes: Task 2 的条目 `priorities`/`storage`/`meta`、`download` 循环与 peer 事件
- Produces（均由 `session` 模块公开导出）：
  - `TorrentDetails { pub id: TorrentId, pub name: String, pub info_hash: Option<String>, pub save_path: PathBuf, pub files: Vec<FileDetails>, pub trackers: Vec<TrackerDetails>, pub peers: Vec<PeerDetails>, pub pieces_owned: Vec<bool> }`（`Debug, Clone, PartialEq, Eq`）
  - `FileDetails { pub index: usize, pub path: String, pub length: u64, pub downloaded: u64, pub priority: FilePriority }`
  - `TrackerDetails { pub url: String, pub message: String }`
  - `PeerDetails { pub addr: SocketAddr, pub pieces_have: u32, pub total_pieces: u32, pub is_seed: bool, pub is_choked: bool, pub am_choking: bool }`
  - `SessionEvent`（`Debug, Clone, PartialEq, Eq`）：`TorrentAdded { id, name }`、`MetadataLoaded { id, name }`、`Completed { id, name }`、`Error { id, name, message }`、`Removed { id, name }`
  - `TorrentStatus` 新增公开字段：`download_rate: u64`、`upload_rate: u64`（字节/秒）、`connected_seeds: usize`、`selected_length: u64`、`selected_downloaded: u64`、`save_path: PathBuf`。保持现有字段与 `PartialEq, Eq`（PathBuf 满足 Eq）。`selected_length` 为所有非 `Skip` 文件长度之和；`selected_downloaded` 为这些文件按已拥有分片相交字节累计的已下载量；无跳过时两者分别等于 `total_length` 与实际已下载字节。
  - `Session::subscribe_snapshot(&self) -> tokio::sync::watch::Receiver<Arc<SessionSnapshot>>`；`Session::subscribe_events(&self) -> tokio::sync::broadcast::Receiver<SessionEvent>`；`pub(crate) fn events_sender(&self) -> tokio::sync::broadcast::Sender<SessionEvent>`；`Session::torrent_details(&self, id: TorrentId) -> Option<TorrentDetails>`；`pub(crate) fn ensure_publisher(&self)`（需要 tokio runtime 上下文）。
  - 快照发布：`SessionInner` 持有 `watch::Sender<Arc<SessionSnapshot>>`、`broadcast::Sender<SessionEvent>`（容量 256）、`rate_tracker: Mutex<HashMap<TorrentId, RateState>>`。`with_persistence` 创建 inner 后若 `tokio::runtime::Handle::try_current()` 成功则启动 publisher 任务（弱引用 `Weak<SessionInner>`，避免阻止 drop；在 `SessionInner`/`Session` drop 时中止 publisher 句柄）。publisher 用 `tokio::time::interval(Duration::from_millis(250))` 循环：升级弱引用失败即退出；调用 `sample_snapshot` 更新速率并构建 `SessionSnapshot`；向 watch 发送 `Arc::new(snapshot)`。`sample_snapshot` 速率算法：对每个 status，用 `Instant::now()` 与前次样本的 `(downloaded, uploaded, Instant)` 计算 `delta_bytes * 1_000_000_000 / elapsed_nanos.max(1)`（`saturating_mul`/`saturating_div` 防溢出）；无前次样本、`delta == 0` 或 elapsed 超过 5 s 时速率置 0；移除已不存在任务的样本。公开 `fn compute_rate(previous: u64, current: u64, elapsed: Duration) -> u64`（`#[cfg(test)]` 外也 pub(crate)）供单元测试。`Session::snapshot()`（同步）返回当前状态 + `rate_tracker` 中最近速率（不更新时间样本，保证无 runtime 的同步测试可用）；publisher 每次采样后把速率写回 `rate_tracker` 对应项的 `download_rate/upload_rate` 字段。
  - 事件产生（在状态变化处比较旧状态，先放事件再释放状态锁，随后 `send`，无订阅者忽略）：
    - `add_torrent_with_options` / `add_magnet` 插入状态后：`TorrentAdded`；
    - `set_metadata` 成功后：`MetadataLoaded`；
    - 状态从非 `Completed` 变为 `Completed`：`Completed`；
    - 状态从非 `Failed` 变为 `Failed`（含 `fail_torrent` 与 `publish_status`）：`Error { message }`（取 error 文本，None 用 "unknown error"）；
    - `remove_torrent` 移除成功：`Removed`（避免同一状态重复事件：旧状态 == 新状态时不发送；Failed 状态重复写入相同状态不重复发送）。
    - 注意 `set_status_for` 的代际门控：只有代际匹配实际写入时才产生事件；`fail_torrent` 同理。
  - 详情数据：`TorrentEntry` 增加 `details: Arc<Mutex<TorrentDetails>>`；`add_torrent_with_options` 初始化 files（path = `FileEntry::display_path()`、length、downloaded 0、priority 来自规范化优先级）、trackers（url + `"未通告"`）、empty peers、`pieces_owned = vec![false; piece_count]`、info_hash = Some(meta.info_hash.to_hex())、name、save_path；`add_magnet` 初始化 name、info_hash Some(hex)、save_path、空 files/pieces、trackers 来自 `magnet.trackers`（消息 "未通告"）、空 peers；`set_metadata` 用新元数据重建 files/trackers/pieces_owned（保留同一 `Arc`，UI 正在读的引用不失效），优先级使用任务传入的全 `Normal` 并同步条目 `priorities`；`set_file_priorities` 同步更新 `details.files[i].priority`；`Session::torrent_details` 锁条目 details 克隆返回（锁失败返回 None）。
  - 任务侧（`torrent.rs`）：
    - 任务启动（`run_torrent_inner` 校验 resume 位图后、构造 picker 并设置优先级后）用 helper `compute_file_downloaded(meta: &TorrentMeta, owned: &[bool]) -> Vec<u64>`（按文件范围与分片范围重叠字节累计）填充 `details.pieces_owned = verified_owned` 与 `details.files[i].downloaded`；初始化 `Progress.selected_length`（非 Skip 文件长度和）与 `Progress.selected_downloaded`（非 Skip 文件 downloaded 和）。`Progress` 增加 `selected_length`、`selected_downloaded`、`connected_seeds` 字段；`publish_status` 写入 status 的新字段，`save_path` 取 `storage.save_path().to_path_buf()`。
    - 分片校验成功且 `mark_piece_owned` 返回 true 时：更新 `details.pieces_owned[piece] = true`；对与分片相交的文件（helper `files_for_piece(meta: &TorrentMeta, piece: u32) -> Vec<(usize, u64)>`，返回文件索引与该分片落在该文件内的字节数，利用文件偏移有序二分定位起点避免遍历全部文件）把 overlap 累加到 `details.files[idx].downloaded`；若该文件优先级非 Skip 则累加到 `progress.selected_downloaded`；再把 `progress.downloaded += piece_length`（现有逻辑）并更新 `completed_pieces`。
    - Peer 详情：`PeerState` 增加 `pieces_have: u32`、`is_seed: bool`（初始 0/false）；`PeerEvent::Bitfield` 统计 `pieces` 中 true 数量（限制总片数）设置；`PeerEvent::Have` 中使用 Task 1 的 `picker.peer_has_piece` 返回值（为 true 时 `pieces_have += 1`，达到总片数置 `is_seed = true`）；新增/移除 peer 时同步。新增 `Downloader::sync_peer_details(&mut self)`：从 `peers` 构造按 `addr` 排序的 `Vec<PeerDetails>` 写入 details（`is_choked = state.choked` 表示我方被阻塞，`am_choking` 表示我方阻塞对方），并更新 `progress.connected_seeds`（`is_seed` 为 true 的数量）；在 peer 添加/移除/握手位图/have/choke 状态变化后调用（不必在每个 Block 事件上调用）。
    - Tracker 详情：`discover_peers` 与 `discover_magnet_peers` 接收详情引用（或 `Arc<Mutex<TorrentDetails>>`），逐 URL 通告时更新对应 `TrackerDetails.message`：成功有 peer → `"正常（N 个 peer）"`；成功无 peer → `"无可用 peer"`；失败 → `"错误：{err}"`（错误文本截断至 200 字符以内）；磁力无 trackers 时保留空列表。
- [ ] **Step 1: 写失败测试**

1. `tests/m4_details.rs`：
   - `snapshot_watch_details_and_events_track_download`：单文件约 70 KiB、`piece_length = 32_768`；`SessionConfig { download_limit: Some(32_768), ..Default::default() }` 保证下载跨多个 250 ms 周期；启动 seeder + tracker；`Session::new` 后先 `let mut snapshots = session.subscribe_snapshot(); let mut events = session.subscribe_events();`；添加任务；在 15 s 内循环 `tokio::time::timeout(Duration::from_secs(2), snapshots.changed())` 直到收到状态 `Completed` 的快照；收集期间快照并断言至少有一个快照的该任务 `download_rate > 0`；最终快照断言 `selected_length == total_length`、`selected_downloaded == total_length`、`completed_pieces == total_pieces`、`save_path == 临时目录`；期间至少一个快照 `connected_seeds == 1`（seeder 位图全满）；事件循环收集直到出现 `Completed`，断言曾收到 `TorrentAdded`（若订阅发生在添加前）与 `Completed { id, name }`；调用 `session.torrent_details(id)` 断言 files 长度为 1、`downloaded == total_length`、`priority == Normal`、`pieces_owned.iter().all(true)`、trackers 包含 tracker_url 且 message 非空（成功/无 peer 等）、peers 中若连接仍在则有 `is_seed == true && pieces_have == total_pieces`（使用轮询直到 details.peers 出现或下载完成前读取一次）。
   - `details_reflect_skipped_file_with_selected_metrics`：三文件各 16 KiB、`piece_length = 16_384`；以 `[Normal, Skip, Normal]` 添加；等待完成；断言 `status.selected_length == 32768`、`status.selected_downloaded == 32768`、`completed_pieces == 2`；`details.files[1].priority == Skip && downloaded == 0`，且 `details.pieces_owned == [true, false, true]`。
   - `failed_torrent_emits_error_event`：构造无 tracker 的单文件种子（trackers 为空向量，可在测试内构造 `TorrentMeta` 或用现有 helper 传空字符串? 若 helper 不接受空 URL，则克隆 meta 并清空 `trackers`）；`Session::new`；订阅事件；添加任务；15 s 内等待状态 `Failed` 且 `error.is_some()`；事件中出现 `SessionEvent::Error { id, message, .. }` 且 message 非空；后续重复写入相同 Failed 状态不得重复产生 Error 事件（可收集 300 ms 事件确认无更多 Error）。
2. `src/session/tests.rs` 单元测试：
   - `compute_rate_handles_zero_elapsed_and_delta`：`compute_rate(1000, 2000, Duration::from_secs(2)) == 500`；`compute_rate(1000, 1000, Duration::from_secs(1)) == 0`；`compute_rate(0, 100, Duration::ZERO) == 0`（elapsed 为 0 时返回 0 防止除零/溢出）。
   - `compute_file_downloaded_and_files_for_piece_handle_boundaries`：对跨文件边界的多文件元数据验证 `compute_file_downloaded` 与 `files_for_piece` 的字节重叠计算（可用内存构造 `TorrentMeta` 或调用 `torrent.rs` 内部 helper 的单元测试）。

- [ ] **Step 2: 新建 details.rs 并扩展状态/发布**

按 Interfaces 创建 `src/session/details.rs`，在 `mod.rs` 声明并 `pub use`；实现 `TorrentStatus` 新字段、`Progress` 新字段与 `publish_status` 更新；在 `add_torrent_with_options`、`add_magnet`、`set_metadata`、`set_file_priorities`、`remove_torrent` 初始化/更新 details 与事件；实现 `Session::torrent_details`、`subscribe_snapshot`、`subscribe_events`、`ensure_publisher`；实现 publisher 任务与速率样本（无 runtime 的 `Session::new` 不得 panic）。更新所有构造 `TorrentStatus`/`Progress` 的位置（含测试）。

- [ ] **Step 3: 更新 torrent.rs 详情/peer/tracker 数据**

按 Interfaces 修改 `run_torrent_inner`/`download`/`discover_peers`/`discover_magnet_peers`/`Downloader`/`PeerState`：传递 `Arc<Mutex<TorrentDetails>>`、启动位图/文件下载量计算、分片完成更新、peer 同步、tracker 状态更新。注意锁顺序：不要同时持有 details 锁与 peer/picker 锁；details 锁只做内存拷贝/更新，不跨 `await` 持有（`std::sync::MutexGuard` 不得跨 await 存活）。`set_metadata` 与 magnet 路径需要同步 details（在 `prepare_magnet` 中调用 `set_metadata` 后继续使用同一 details Arc）。

- [ ] **Step 4: 运行测试**

```powershell
cargo test
```
新增与既有测试必须全过、零警告；watch 测试注意超时与 Task 结束时 abort 辅助任务。

- [ ] **Step 5: 提交**

```powershell
git add src/session tests/m4_details.rs
git commit -m "feat(session): 快照速率/种子统计、任务详情与事件广播"
```

---

### Task 4: SessionClient 命令通道、HTTP(S) 种子与配置更新

**Files:**
- Modify: `Cargo.toml`（reqwest 增加 `"stream"` feature）
- Create: `src/session/client.rs`
- Modify: `src/session/mod.rs`、`src/session/tests.rs`
- Modify: `tests/common/mod.rs`（新增 `spawn_http_file`）
- Create: `tests/m4_commands.rs`

**Interfaces:**
- Consumes: Task 2/3 的 Session 方法与公开类型；`reqwest`、`tokio::sync::{mpsc, oneshot, watch, broadcast}`
- Produces：
  - `SessionError` 新增：`#[error("session command channel closed")] ChannelClosed`、`#[error("invalid torrent: {0}")] InvalidTorrent(String)`、`#[error("torrent fetch failed: {0}")] TorrentFetch(String)`。
  - `session::MAX_TORRENT_BYTES = 10 * 1024 * 1024`；`session::TORRENT_URL_TIMEOUT = Duration::from_secs(30)`。
  - `session::AddTorrentSource { Magnet(MagnetLink), Url(String), File(PathBuf) }`（Debug, Clone, PartialEq, Eq）。
  - `session::parse_add_source(text: &str) -> Result<AddTorrentSource, String>`：`trim` 后以 `magnet:` 前缀（大小写不敏感）→ `MagnetLink::parse` 成功返回 `Magnet`、失败返回描述错误；以 `http://` 或 `https://` 前缀（大小写不敏感）→ `Url(trimmed.to_owned())`；其他 → `Err("source must be a magnet link or an http(s) URL")`；空串同样错误。
  - `session::FilePreview { pub path: String, pub length: u64 }`、`session::TorrentInspection { pub name: String, pub info_hash: String, pub total_length: u64, pub piece_length: u32, pub files: Vec<FilePreview>, pub trackers: Vec<String> }`（Debug, Clone, PartialEq, Eq）。
  - `session::inspect_torrent_bytes(data: &[u8]) -> Result<TorrentInspection, SessionError>`：`TorrentMeta::from_bytes` 映射为 `InvalidTorrent`；files 的 path 用 `display_path()`。
  - `session::fetch_torrent_url(url: &str) -> Result<Vec<u8>, SessionError>`（async）：仅接受 http/https（否则 `TorrentFetch("unsupported URL scheme")`）；用 `reqwest::Client::builder().timeout(TORRENT_URL_TIMEOUT).build()` 发 GET，非 2xx 状态返回 `TorrentFetch(format!("http status {}", status))`；流式读取响应块（`response.chunk().await`）累计长度，超过 `MAX_TORRENT_BYTES` 立即返回 `InvalidTorrent`/`TorrentFetch` 错误（错误文本含 `exceeds`）；请求/读取错误映射 `TorrentFetch`。不得一次性 `bytes()` 读取无上限响应。
  - `SessionClient`（不要求 Clone；内部字段私有）：
    - `pub fn spawn(session: Session) -> Self`：调用 `session.ensure_publisher()`；记录 `snapshot_rx = session.subscribe_snapshot()`、`events = session.events_sender()`、`initial_config = session.config()`、`load_errors = session.load_errors()`；把 `session` 包成 `Arc<Session>` 启动 tokio 任务消费有界命令通道（容量 64）。命令 actor 串行处理命令并始终通过 oneshot 回复（接收端已丢弃则忽略发送失败）。需在 tokio runtime 上下文调用（UI main 用 runtime guard，测试用 `#[tokio::test]`）。
    - 查询：`pub fn snapshot_receiver(&self) -> watch::Receiver<Arc<SessionSnapshot>>`、`pub fn subscribe_events(&self) -> broadcast::Receiver<SessionEvent>`、`pub fn initial_config(&self) -> SessionConfig`、`pub fn load_errors(&self) -> Vec<String>`。
    - 命令方法（发送失败返回 `Err(SessionError::ChannelClosed)`；成功返回 `oneshot::Receiver<Result<T, SessionError>>`，由调用方在 UI 轮询或测试中 `await`）：
      - `add_magnet(&self, magnet: MagnetLink, options: AddTorrentOptions) -> Result<oneshot::Receiver<Result<TorrentId, SessionError>>, SessionError>`
      - `add_torrent_file(&self, path: PathBuf, options: AddTorrentOptions) -> ...`（命令 actor 用 `spawn_blocking` 读取文件并检查大小 ≤ `MAX_TORRENT_BYTES`，解析 `TorrentMeta::from_bytes`，再调用 `session.add_torrent_with_options`）
      - `add_torrent_url(&self, url: String, options: AddTorrentOptions) -> ...`（命令 actor 中 `await fetch_torrent_url` 后解析并添加；HTTP 访问不阻塞 UI 线程）
      - `inspect_torrent(&self, path: PathBuf) -> Result<oneshot::Receiver<Result<TorrentInspection, SessionError>>, SessionError>`（`spawn_blocking` 读文件限长后 `inspect_torrent_bytes`）
      - `pause(&self, id: TorrentId) -> ...`、`resume(&self, id: TorrentId) -> ...`
      - `remove(&self, id: TorrentId, delete_files: bool) -> ...`
      - `set_file_priorities(&self, id: TorrentId, priorities: Vec<FilePriority>) -> ...`
      - `update_config(&self, config: SessionConfig) -> Result<oneshot::Receiver<Result<SessionConfig, SessionError>>, SessionError>`（调用 `session.apply_config(config)`，回复生效配置）
      - `details(&self, id: TorrentId) -> Result<oneshot::Receiver<Option<TorrentDetails>>, SessionError>`（回复 `session.torrent_details(id)`，永不返回 SessionError；若 actor 通道关闭返回 `ChannelClosed`）
    - 命令 actor 内的阻塞操作：文件读取/解析用 `tokio::task::spawn_blocking`；`add_torrent_with_options`/`remove` 等 Session 方法直接调用（不占用 UI 线程；保持简单串行语义）。
  - `tests/common/mod.rs` 新增：
    - `pub async fn spawn_http_file(body: Vec<u8>, status: u16) -> (SocketAddr, JoinHandle<()>)`：监听 127.0.0.1:0，循环 accept，读取请求头至 `\r\n\r\n` 后回复 `HTTP/1.1 <status> ...` 与 `Content-Length`、`Connection: close` 和 `body`（不依赖 `hyper` 细节；错误忽略继续 accept）。
- [ ] **Step 1: 写失败测试**

1. `tests/m4_commands.rs`：
   - `client_drives_add_pause_resume_remove_and_details`：启动本地 seeder + tracker，用 `common::single_file_torrent` 生成数据并写入临时 `.torrent` 文件（元数据原始字节可用 `meta.raw_bytes`）；创建临时数据目录，`Session::open` 后 `SessionClient::spawn(session)`；先 `client.inspect_torrent(path)` → `await` 断言 `TorrentInspection` 名称/长度/files/trackers；用 `AddTorrentOptions { save_path: 下载目录, file_priorities: vec![], start_paused: false }` 调 `add_torrent_file` → `await` 得到 `id`；用 `snapshot_receiver` 轮询（`timeout(…, rx.changed())` 或 `borrow()` + sleep）等待该任务 `state == Completed`（15 s 超时）；期间用 `client.details(id)` `await` 断言 files/peers/pieces 数据存在；用 `subscribe_events` 收集 `Completed` 事件；再创建第二个任务（或对同一任务先暂停测试用加法：在等待完成前用 `pause`/`resume` 控制，参考 m2 测试保持简单：单独添加第二个种子并在完成后调用 `pause` → reply Ok、status Paused；`resume` → Ok）；`client.remove(id2, true)` → Ok；确认状态消失、文件删除、事件 `Removed`；`client.update_config` 传 `SessionConfig { download_limit: Some(65536), max_connections: 999, ..client.initial_config() }` → 返回 `max_connections == 200`、`download_limit == Some(65536)`；重新 `Session::open` 数据目录验证 `config()` 一致（先 drop client/session 或另开目录? 直接再 open 同目录可能持久化文件被前 session 使用但读取无冲突；可先 drop client 后 `Session::open`）。
   - `client_adds_torrent_from_http_url_and_rejects_invalid_responses`：用 `spawn_http_file(meta.raw_bytes.clone(), 200)` 提供 .torrent；启动 seeder + tracker（meta tracker URL 指向本地 tracker）；`SessionClient::spawn(Session::new(default))`；`add_torrent_url(format!("http://{addr}/file.torrent"), options)` → `await` Ok(id) 并等待下载完成；再用 `spawn_http_file(vec![0u8; MAX_TORRENT_BYTES + 1], 200)` 调 `add_torrent_url` → `await` 返回 `Err`（文本含 `exceeds` 或 `InvalidTorrent`）；用 404 server → `Err`；用 `ftp://example.com/x` → `Err`；用 `parse_add_source` 单元测试同文件验证 magnet/URL/非法输入；`inspect_torrent` 对不存在的文件返回 `Err(InvalidTorrent/TorrentFetch?)`（实现选用 `InvalidTorrent` 包装 io 错误文本）。
   - `pex_disabled_prevents_pex_peer_discovery`：按 `tests/m3_pex.rs` 搭建 seeder + `spawn_pex_announcer` + tracker；创建 `SessionConfig { pex_enabled: false, ..Default::default() }` 的 Session；添加种子；等待 800 ms 后断言状态不是 `Completed` 且 `completed_pieces == 0`（未通过 PEX 连接数据 seeder）；最后中止任务；此测试防止 PEX 开关失效。若时间敏感可加 `download_limit` 无关；announcer 不提供数据。
   - `client_captures_load_errors_at_startup`：在数据目录 `torrents` 放置损坏 `.torrent` 文件，`Session::open` → `SessionClient::spawn` → `client.load_errors()` 非空且包含该文件名/错误描述（复用 M2 `load_errors` 行为）。
2. `src/session/tests.rs` 或 `tests/m4_commands.rs` 中测试 `parse_add_source`（合法 magnet、含前后空白 URL、`MAGNET:` 大小写、非法字符串）。
- [ ] **Step 2: 实现 client 与 URL 抓取**

新增 `src/session/client.rs`，在 `mod.rs` `mod client; pub use client::{...};`。修改 `Cargo.toml` reqwest features 加 `"stream"`（确认 `cargo test` 可编译；若 `chunk()` 仍需额外 feature，按编译错误调整但不添加新 crate）。实现 `fetch_torrent_url` 流式大小限制、超时、状态校验；实现命令 actor 与 `SessionClient` 方法。非测试代码不使用 `unwrap`/`expect`；`spawn_blocking` 错误映射为 `SessionError::InvalidTorrent`。

- [ ] **Step 3: 运行测试**

```powershell
cargo test
```
确保全部测试通过、零警告；超时类测试用 `tokio::time::timeout` + 轮询，不依赖固定长时间 sleep（除 pex_disabled 的短观察窗口）。

- [ ] **Step 4: 提交**

```powershell
git add Cargo.toml Cargo.lock src/session tests
git commit -m "feat(session): SessionClient 命令通道、HTTP(S) 种子添加与配置更新"
```

---

### Task 5: UI 基础设施、主窗口、任务列表与状态栏

**Files:**
- Modify: `Cargo.toml`（新增全部 M4 GUI/系统依赖）
- Create: `src/ui/strings.rs`、`src/ui/format.rs`、`src/ui/icon.rs`、`src/ui/state.rs`、`src/ui/app.rs`、`src/ui/table.rs`
- Modify: `src/ui/mod.rs`、`src/main.rs`
- Test: 各 UI 模块单元测试（含无头 egui 渲染）

**Interfaces:**
- Consumes: Task 4 的 `SessionClient`、`AddTorrentOptions`、`TorrentDetails`、`SessionConfig`、`SessionSnapshot`、`SessionEvent`、`SessionError`、`TorrentState`、`TorrentStatus`、`TorrentId`
- Produces:
  - `Cargo.toml` 依赖（见 Tech Stack 列表）：`eframe`、`egui_extras`、`egui-file-dialog`、`dirs`、`anyhow`、`tray-icon`（default-features = false）、`single-instance`；以及 `[target.'cfg(windows)'.dependencies] winreg = "0.56.0"`。注意 `eframe` 0.38 API 以 cargo 下载后的源码为准（如 `eframe::run_native`、`NativeOptions`、`ViewportBuilder`、`eframe::Renderer::Glow`、`egui::ViewportCommand`）；若 glow 特性组合在 Windows 编译缺 winit 后端，允许补充 `eframe` 特性或增加直接依赖但必须保持版本 0.38 且不引入 wgpu（除非确认必要）。确保 `cargo test` 零警告。
  - `ui::strings`：集中全部中文文案常量与少量格式化函数（窗口标题、工具栏、过滤器、表头、状态名、详情页签、按钮、对话框标题/标签/提示、托盘菜单、错误前缀等）；不要求穷举下面测试未列出的条目，但所有 `ui` 其他模块中的用户可见文本必须引用 `strings`，不得散落硬编码中文/英文。
  - `ui::format`（纯函数，带单元测试）：
    - `format_size(bytes: u64) -> String`：`< 1024` 显示 `"N B"`，否则按 KiB/MiB/GiB/TiB 保留 1-2 位小数（如 `"1.50 KiB"`、`"32.0 MiB"`）。
    - `format_rate(bytes_per_sec: u64) -> String`：`"0 B/s"` 或 `format!("{}/s", format_size(rate))`。
    - `format_eta(remaining_bytes: u64, rate: u64) -> String`：`remaining == 0` → `"—"`（或 "完成" 常量）；`rate == 0` → `"—"`；否则换算秒为 `HH:MM:SS` 或 `MM:SS`，超过 99 小时显示 `"∞"` 或 `">99h"`（测试按实现断言固定格式）。
    - `format_ratio(uploaded: u64, downloaded: u64) -> String`：两者 0 → `"—"`；`downloaded == 0` 且 `uploaded > 0` → `"∞"`；否则 `format!("{:.2}", uploaded as f64 / downloaded as f64)`。
    - `progress_fraction(status: &TorrentStatus) -> f32`：`selected_length == 0` 时若状态 `Completed` 则 1.0 否则 0.0；否则 `(selected_downloaded as f64 / selected_length as f64).clamp(0.0, 1.0) as f32`。
    - `state_label(state: TorrentState) -> &'static str`（经 `strings`：排队中/下载中/已完成/已暂停/错误）。
    - `file_priority_label(priority: FilePriority) -> &'static str`（跳过/低/正常/高）。
    - `effective_download_dir(config: &SessionConfig) -> PathBuf`：若 `config.download_dir` 非空返回之，否则 `dirs::download_dir().or_else(|| std::env::current_dir().ok()).unwrap_or_default()`（无配置下载目录时使用系统下载目录）。
  - `ui::icon`：`pub fn icon_rgba(size: u32) -> Vec<u8>`（size×size×4，生成简单可辨识的蓝绿底+白色下载箭头/圆形图案，不依赖外部资源）；`pub fn app_icon() -> egui::IconData`；`pub fn tray_icon_data() -> (Vec<u8>, u32, u32)`（32×32）。测试验证长度、非全透明。
  - `ui::state`（纯逻辑，无 egui 依赖，带单元测试）：
    - `SortColumn { Name, Size, Progress, State, Peers, DownSpeed, UpSpeed, Eta, Ratio }`，`SortDirection { Ascending, Descending }`，`SortSpec { column, direction }`。
    - `FilterState { All, Downloading, Completed, Paused, Failed }`，`FilterState::label`（经 strings）、`matches(&self, status: &TorrentStatus) -> bool`（Downloading 包含 Queued 与 Downloading）。
    - `fn filtered_sorted<'a>(snapshot: &'a SessionSnapshot, filter: FilterState, sort: Option<SortSpec>) -> Vec<&'a TorrentStatus>`：先过滤；无排序保持 id 升序；有排序按列比较（名称不区分大小写；大小用 total_length；进度用 progress_fraction；状态用 state_label；种子/连接用 connected_seeds 后 connected_peers；速度用 rate；ETA 用剩余/速率（rate 0 视为极大）；比率用 uploaded/downloaded；方向反转），相等时按 id 升序稳定打破平局。
    - `SelectModifiers { pub ctrl: bool, pub shift: bool }`；`SelectionState { selected: BTreeSet<TorrentId>, anchor: Option<TorrentId>, focus: Option<TorrentId> }`：`click(id, visible_order: &[TorrentId], modifiers: SelectModifiers)`（普通点击仅选中该 id 并设 anchor/focus；ctrl 切换该 id；shift 从 anchor 到 id 在 visible_order 中的区间全选；anchor 不存在时退化为普通点击）、`right_click(id, visible_order)`（若 id 未选中则仅选中它；设 focus）、`select_all(visible_order)`、`clear()`、`prune(existing: &[TorrentId])`（移除已不存在的 id 并修正 anchor/focus）、`contains/len/is_empty/iter/focus`。
  - `ui::table`：`pub enum TableAction { Pause(TorrentId), Resume(TorrentId), Remove(Vec<TorrentId>) }`；`pub fn show_task_table(ui: &mut egui::Ui, rows: &[TorrentStatus], selection: &mut SelectionState, sort: &mut Option<SortSpec>) -> Vec<TableAction>`：
    - 使用 `egui_extras::TableBuilder` 虚拟化（`body.rows(row_height, rows.len(), |mut row| ...)`），固定表头与可点击表头排序（点击同列切换升降序，异列设该列升序并写入 `sort`）；
    - 列：名称（remainder/min width）、大小、进度（`egui::ProgressBar` + 百分比文本）、状态、种子/连接（`connected_seeds/connected_peers`）、下载速度、上传速度、ETA（剩余 = `selected_length.saturating_sub(selected_downloaded)`，速率 = `download_rate`）、比率；
    - 行选择高亮；单击按 `SelectModifiers`（从 `ui.input(|i| i.modifiers)` 读取 `ctrl/command` 与 `shift`）更新选择；双击设置选择为仅该行（或触发 focus）；右键菜单（`response.context_menu` 或等效）在 `Pause/Resume/Remove` 中产生动作；右键未选中行时先调用 `selection.right_click` 并把操作目标改为新选择集；删除动作携带当前所有选中 id（若右键行已选中则整个选择集）。
    - 空白列表显示 `strings::EMPTY_TORRENT_LIST` 提示。
  - `ui::app`：`pub struct TorrentApp` 实现 `eframe::App`；构造 `pub fn new(client: SessionClient, settings: SessionConfig, startup_errors: Vec<String>, wake: Option<(egui::Context, tokio::runtime::Handle)>) -> Self`：
    - `wake` 为 `Some` 时在给定的 tokio `Handle` 上用 `snapshot_receiver` 与 `subscribe_events` 启动后台任务：每当快照变化或事件到达调用 `egui_ctx.request_repaint()`（循环直到 receiver 关闭）；无头测试传 `None`。
    - 字段：client、snapshot_rx、events_rx、snapshot: Arc<SessionSnapshot>（初始从 `snapshot_rx.borrow_and_update().clone()`）、settings、startup_errors/load_errors（合并展示横幅）、selection、filter、sort、toasts（`VecDeque<Toast { text, is_error, created: Instant }>`）、pending_ops（`Vec<oneshot::Receiver<Result<(), SessionError>>>`，处理 pause/resume 回执错误 toast）、dismissed_errors: bool。
    - `render(&mut self, ctx: &egui::Context)`（由 `eframe::App::update` 调用，也供无头测试直接调用）：
      1. 排空 `events_rx.try_recv()`：`Completed` → 成功 toast；`Error` → 错误 toast；`Removed/MetadataLoaded/TorrentAdded` 可按需要 toast（避免过噪）；`Lagged` 忽略；收到事件后 `ctx.request_repaint()`。
      2. 轮询 `pending_ops`：完成且 `Err(e)` → 错误 toast。
      3. `if snapshot_rx.has_changed().unwrap_or(false)` 更新 `snapshot`（`borrow_and_update().clone()`）；`selection.prune` 当前存在的 id。
      4. 清理超过 6 s 的 toast；`ctx.request_repaint_after(Duration::from_millis(250))` 作为兜底。
      5. 渲染 `TopBottomPanel::top("toolbar")`：标题/版本 + 按钮 `开始`（对选中任务调 `client.resume`，非 Paused 可忽略）、`暂停`（对选中任务调 `client.pause`，接收回执放入 `pending_ops`）。添加/设置/删除按钮由 Task 7 加入；按钮在无选中时 disabled。
      6. `SidePanel::left("filters")`：状态过滤项（全部/下载中/已完成/已暂停/错误）显示各计数，`selectable_label` 切换 `filter`。
      7. `CentralPanel::default()`：`let rows_owned: Vec<TorrentStatus> = filtered_sorted(...).into_iter().cloned().collect();` 调用 `ui::table::show_task_table`；处理返回的 `TableAction`：`Pause/Resume` 发命令并入 `pending_ops`，`Remove` 存入 `pending_remove: Option<Vec<TorrentId>>`（Task 7 的确认弹窗消费；Task 7 前可仅记录，不影响编译警告）。使用筛选后排序的顺序作为 `visible_order` 传入 selection 调用（选中后再过滤/排序需注意使用当前行 id 列表）。
      8. `TopBottomPanel::bottom("status_bar")`：全局下载速率和、上传速率和、连接数（`connected_peers` 求和）、种子连接和、任务数，用 `format_rate` 与 `strings` 拼接。
      9. 错误横幅：若 `dismissed_errors` 为 false 且 startup_errors/load_errors 非空，在工具栏下方/中央顶部显示 `TopBottomPanel::top("error_banner")` 黄色背景文案列表 + 关闭按钮。
      10. Toast 浮层：`egui::Area` 锚定右下显示最近至多 5 条，错误用红色文本，可点击 × 移除。
    - `eframe::App::update(&mut self, ctx, _frame) { self.render(ctx); }`。
    - 测试辅助：`#[cfg(test)] pub(crate) fn replace_snapshot_for_test(&mut self, snapshot: SessionSnapshot)` 直接替换 `self.snapshot`。
  - `src/ui/mod.rs`：`pub mod ...`；`pub fn run() -> anyhow::Result<()>`：
    - 数据目录 `paths::data_dir()`：`RUST_TORRENT_DATA_DIR` 环境变量若非空则使用之，否则 `dirs::config_dir().unwrap_or_else(|| PathBuf::from(".")).join("rust_torrent")`（便于测试/手动隔离）。
    - 创建多线程 tokio runtime（`Builder::new_multi_thread().enable_all().build()?`）；在 `runtime.enter()` 作用域内：`match Session::open(&data_dir)`，成功用该 session，失败则用 `Session::new(SessionConfig::default())` 并把错误加入 `startup_errors`（如 "加载数据目录失败: {e}"）；创建 `SessionClient::spawn(session)`，取 `settings = client.initial_config()`、`load_errors = client.load_errors()`，并克隆 `runtime.handle()`。
    - 作用域结束后调用 `eframe::run_native("rust_torrent", native_options, Box::new(move |cc| Ok(Box::new(TorrentApp::new(client, settings, startup_errors, Some((cc.egui_ctx.clone(), handle)))))))`；`NativeOptions` 设置 `viewport: ViewportBuilder::default().with_inner_size([1120.0, 720.0]).with_min_inner_size([800.0, 500.0]).with_icon(Arc::new(app_icon()))`（按 0.38 实际类型调整），`renderer: eframe::Renderer::Glow`；将 `eframe::Error` 用 `anyhow::anyhow!` 映射。
    - `main.rs` 改为 `fn main() -> anyhow::Result<()> { rust_torrent::ui::run() }`（Task 8 再扩展单实例/参数）。
- [ ] **Step 1: 写失败测试**

1. `format.rs` 内联测试：`format_size(0) == "0 B"`、`format_size(1536)` 含 `"KiB"`；`format_rate(0) == "0 B/s"`；`format_eta(0, 100)` 与 `format_eta(100, 0)` 为 `"—"`、`format_eta(3661, 1)` 为 `"01:01:01"`（按实现格式固定）；`format_ratio(0,0) == "—"`、`format_ratio(5,0) == "∞"`、`format_ratio(1_500_000, 1_000_000)` 含 `"1.50"`；`progress_fraction` 对选中长度 0、Completed、部分进度（clamp 0..1）的断言。
2. `state.rs` 内联测试：构造多个 `TorrentStatus`（不同状态、名称、速度、大小），验证 `FilterState::matches` 各分支与 `filtered_sorted` 的过滤、按名称/大小/速度/进度排序、降序、相等 id 打破平局；`SelectionState` 普通点击/ctrl 切换/shift 区间/right_click 保持多选/prune 清理/select_all 的断言。
3. `icon.rs` 测试：`icon_rgba(32).len() == 32*32*4` 且含非零像素；`tray_icon_data` 尺寸 32×32。
4. `app.rs` 无头测试：
   - 构造多线程 runtime，`runtime.enter()` 下创建 `Session::new(SessionConfig::default())` 与 `SessionClient::spawn`；创建 `TorrentApp::new(client, SessionConfig::default(), vec![], None)`；用 `egui::Context::default()`，执行 `ctx.run(egui::RawInput::default(), |ctx| app.render(ctx))` 两次，确认不 panic。
   - `headless_render_many_torrents`：构造 2000 个 `TorrentStatus` 的 `SessionSnapshot` 注入 `replace_snapshot_for_test`，用不同 `filter`/`sort` 组合（默认、下载速度降序、按名称）和选中若干行执行 3 帧无头渲染，确认不 panic/不超时（不写严格时间阈值断言；虚拟化由 `body.rows` 保证只渲染可见行）。
   - `session_client` 在测试结束前随 runtime 丢弃。

- [ ] **Step 2: 添加依赖并实现 UI 基础模块**

修改 `Cargo.toml` 添加依赖并 `cargo check` 固定 `Cargo.lock`。按 Interfaces 实现 `strings`、`format`、`icon`、`state`。实现时先 `cargo build` 确认 eframe 0.38 实际 API（`NativeOptions` 字段、`IconData`、`TableRow`/`TableBuilder` 的点击/右键响应方式、`Context::run` 签名），按编译错误调整调用方式；若 `TableBuilder` 行点击需要 `.sense(Sense::click())` 并在列渲染后取 `row.response()`，以 crate 源码为准。

- [ ] **Step 3: 实现表格、主应用与入口**

实现 `src/ui/table.rs`、`src/ui/app.rs`、`src/ui/mod.rs` `run` 与 `main.rs`。保持 `ui` 不引用内核模块（只用 `crate::session::*`）。注意非测试代码禁止 `unwrap`/`expect`：初始化失败通过 `anyhow::Result` 传播；可选值用 `if let`/`unwrap_or`。

- [ ] **Step 4: 编译、测试与无头渲染**

```powershell
cargo test
```
首次编译 GUI 依赖较慢（数分钟），耐心等待。确保零警告；若 eframe 0.38 的 `glow` 特性组合在 Windows 无法编译，优先补齐 `eframe` 所需特性/直接 `winit` 依赖（版本与 eframe 一致 0.30.13、features 参考 eframe 的 Cargo.toml），仍须零警告。

- [ ] **Step 5: 提交**

```powershell
git add Cargo.toml Cargo.lock src/ui src/main.rs
git commit -m "feat(ui): egui 主窗口、虚拟任务列表、过滤/排序/多选与状态栏"
```

---

### Task 6: UI 详情页签（常规/Peers/Trackers/文件优先级/分片进度）

**Files:**
- Create: `src/ui/details.rs`
- Modify: `src/ui/state.rs`（如 DetailTab 放此处）、`src/ui/app.rs`、`src/ui/strings.rs`
- Test: `src/ui/details.rs` 与 `app.rs` 单元测试

**Interfaces:**
- Consumes: `TorrentDetails`、`FileDetails`、`PeerDetails`、`TrackerDetails`、`TorrentStatus`、`FilePriority`、`SessionClient`
- Produces:
  - `ui::state::DetailTab { General, Peers, Trackers, Files, Pieces }`，`Default` 为 `General`。
  - `ui::details::piece_cells(owned: &[bool], max_cells: usize) -> Vec<f32>`：空输入返回空；`owned.len() <= max_cells` 时每片返回 `1.0` 或 `0.0`；超过时把连续分片均分为至多 `max_cells` 组，每组返回已拥有比例（`0.0..=1.0`），`max_cells == 0` 返回空。测试全空/全满/部分/聚合比例/边界。
  - `ui::details::DetailsAction { SetFilePriorities { id: TorrentId, priorities: Vec<FilePriority> } }`。
  - `pub fn show_details_panel(ui: &mut egui::Ui, details: Option<&TorrentDetails>, status: Option<&TorrentStatus>, tab: &mut DetailTab) -> Option<DetailsAction>`：
    - 顶部水平页签按钮：常规 / Peers / Trackers / 文件 / 分片（使用 `selectable_value`）。
    - 常规：名称、信息哈希、状态（state_label）、保存路径、总大小（format_size）、已下载/已上传、已选大小/已选已下载、下载/上传速度（format_rate）、分享率（format_ratio）、分片 `completed_pieces/total_pieces`、种子/连接 `connected_seeds/connected_peers`、错误信息（若有以错误色显示）。数据优先取 `status` 与 `details`，缺失显示 `"—"`。
    - Peers：表格/`Grid` 列：地址、进度（`pieces_have/total_pieces` + 百分比）、种子（是/否）、对方阻塞我（是/否）、我阻塞对方（是/否）；空列表显示 `strings::NO_PEERS`。
    - Trackers：每行 URL + message；空列表 `strings::NO_TRACKERS`。
    - 文件：逐行显示路径、大小、已下载量/百分比、优先级下拉框（`egui::ComboBox` 选项 跳过/低/正常/高）；当用户改变某文件优先级时，用当前 `details.files` 的优先级构造新 `Vec<FilePriority>` 并返回 `Some(DetailsAction::SetFilePriorities { id: details.id, priorities })`（每个下拉框只产生一次动作；取第一个变化返回）。空文件列表（磁力未获取元数据）显示提示文案。
    - 分片：摘要“已完成 X / Y 分片”，用 `piece_cells(&details.pieces_owned, 2048)` 画网格：根据可用宽度算列数（如最多 64 列或固定每格 6-8 px），用 `ui.painter().rect_filled` 绘制色块（0 → 深灰，1 → 蓝色渐变，聚合值按比例混合）；在 `ScrollArea::vertical()` 内渲染；空位图显示提示文案。
  - `app.rs` 集成：
    - 字段新增：`detail_tab: DetailTab`、`details: Option<TorrentDetails>`、`details_pending: Option<(TorrentId, oneshot::Receiver<Option<TorrentDetails>>)>`、`details_last_request: Instant`（或 `Option<Instant>`）、`details_id: Option<TorrentId>`、`priorities_pending: bool`（可选，防止每秒重复发送时并发；收到 details 更新或 1 s 后解除）。
    - 每帧：`details_id = selection.focus().filter(|id| snapshot.torrents.iter().any(|t| t.id == *id))`；若 id 变化则清空 `details` 与 pending；若 id 为 `Some` 且无 `details_pending` 且距离上次请求 ≥ 300 ms：调用 `client.details(id)`，成功则存 `details_pending`（发送失败记 toast）；轮询 `details_pending`：`Ok(Some(d))` 且 `d.id == 当前 id` → 存入 `details`；`Ok(None)` → `details = None`；`Err`（通道关闭）→ toast（忽略/记录一次）。
    - 布局：当 `details_id.is_some()` 时显示 `TopBottomPanel::bottom("details_panel").resizable(true).default_height(230.0).show`（在状态栏面板之上；egui 面板顺序按添加顺序控制：先添加状态栏 bottom 再添加 details bottom，或先 details 后 status 需要按 egui 自下而上规则调整；最终状态栏在最底、详情在其上）。在面板内调用 `show_details_panel`；若返回 `DetailsAction::SetFilePriorities`：先把本地 `details` 对应文件优先级设为新值（乐观更新），再调 `client.set_file_priorities(id, priorities)`，回执放入 `pending_ops`，错误 toast；成功后下次轮询刷新真实 details。
- [ ] **Step 1: 写失败测试**

在 `details.rs` 增加 `piece_cells` 单元测试（空/短/聚合/部分/`max_cells == 0`）；在 `app.rs` 或 `details.rs` 增加无头测试：
- `headless_render_details_tabs`：构造带 2 个文件、1 个 peer、1 个 tracker、4 个分片的 `TorrentDetails` 与对应 `TorrentStatus`，依次把 `DetailTab` 设为 5 个页签并执行 `ctx.run` 无头渲染，确认不 panic；空 details / 磁力空文件列表也渲染一次。
- 验证 `show_details_panel` 在文件优先级 ComboBox 交互无法无头模拟时跳过交互断言，仅保证渲染与 `piece_cells` 逻辑测试。

- [ ] **Step 2: 实现详情面板并接入 app**

按 Interfaces 实现 `details.rs`、`DetailTab`、`strings` 补充文案、`app.rs` 轮询与底部面板。注意 borrowing：`show_details_panel` 返回动作后在 app 中处理，避免同时借用 `self.details` 与 `self.client` 造成借用冲突（可先克隆需要的 details 或分步处理）。

- [ ] **Step 3: 运行测试**

```powershell
cargo test
```
确保通过且零警告。

- [ ] **Step 4: 提交**

```powershell
git add src/ui
git commit -m "feat(ui): 详情页签（常规/Peers/Trackers/文件优先级/分片进度）"
```

---

### Task 7: UI 添加任务与设置对话框

**Files:**
- Create: `src/ui/dialogs.rs`
- Modify: `src/ui/app.rs`、`src/ui/strings.rs`、`src/ui/state.rs`（如需）
- Test: `dialogs.rs` 与 `app.rs` 单元测试

**Interfaces:**
- Consumes: `SessionClient`（add_torrent_file/add_torrent_url/add_magnet/inspect_torrent/remove/update_config）、`parse_add_source`、`AddTorrentSource`、`TorrentInspection`、`AddTorrentOptions`、`SessionConfig`、`egui-file-dialog::FileDialog`
- Produces:
  - `ui::dialogs::AddPrefill { pub text: Option<String>, pub file: Option<PathBuf> }`（用于启动参数/单实例转发预填入，Task 8 使用）。
  - `AddDialogState`：字段含 `open: bool`、`text_source: String`、`selected_file: Option<PathBuf>`、`inspection: Option<TorrentInspection>`、`inspection_path: Option<PathBuf>`、`file_checks: Vec<bool>`、`save_path: String`、`start_now: bool`、`error: Option<String>`、`pending_add: Option<oneshot::Receiver<Result<TorrentId, SessionError>>>`、`pending_inspect: Option<oneshot::Receiver<Result<TorrentInspection, SessionError>>>`、`file_dialog: FileDialog`、`dir_dialog: FileDialog`；方法 `open_new(&mut self, settings: &SessionConfig)`（重置字段，`save_path = effective_download_dir(settings).display().to_string()`、`start_now = true`）、`open_with_prefill(&mut self, settings, prefill: AddPrefill)`（若 `prefill.file` 为 Some 设 `selected_file` 并标记需要发起 inspect；若 `prefill.text` 为 Some 设 `text_source`）。
  - 纯逻辑 helper（带单元测试）：`fn priorities_from_checks(checks: &[bool]) -> Vec<FilePriority>`（true→Normal，false→Skip）；`fn parse_u16_in_range(text: &str, min: u16, max: u16) -> Result<u16, String>`；`fn parse_usize_in_range(text: &str, min: usize, max: usize) -> Result<usize, String>`；`fn parse_kib_limit(text: &str) -> Result<Option<u64>, String>`（trim 为空或 `"0"` → `None`（不限），非负整数 KiB/s → `Some(kib * 1024)` 用 `checked_mul`，溢出报错；负数/非数字报错）。
  - `SettingsDraft`（字段为字符串/布尔以便编辑）：`listen_port: String`、`max_connections: String`、`max_active_downloads: String`、`max_active_seeds: String`、`download_limit_kib: String`、`upload_limit_kib: String`、`download_dir: String`、`pex_enabled: bool`、`dht_enabled: bool`、`minimize_to_tray: bool`、`close_to_tray: bool`、`start_minimized: bool`；`fn from_config(config: &SessionConfig) -> Self`（限速换算为 KiB/s 显示，`None` 显示 `"0"` 或空；download_dir 用 `effective_download_dir(config)` 展示？保留为空则显示空；为方便用户显示实际生效目录：若 `config.download_dir` 为空显示 `effective_download_dir` 字符串，否则显示配置值）；`fn to_config(&self, base: &SessionConfig) -> Result<SessionConfig, String>`：解析校验（监听端口 `1..=65535`、最大连接数 `1..=200`、活跃下载/做种 `1..=1024`、限速 `parse_kib_limit`、下载目录非空），以 `base` 为底填充所有字段返回 `SessionConfig`。
  - `SettingsDialogState`：`open: bool`、`draft: SettingsDraft`、`error: Option<String>`、`pending_save: Option<oneshot::Receiver<Result<SessionConfig, SessionError>>>`。（Task 8 会追加注册表确认状态与按钮。）
  - `DeleteConfirmState { pub ids: Vec<TorrentId>, pub delete_files: bool, pub error: Option<String> }`。
  - `pub enum DialogContext / 或直接在 app 中实现渲染函数：
    - 在 `dialogs.rs` 提供 `pub fn show_add_dialog(ctx: &egui::Context, state: &mut AddDialogState, client: &SessionClient, settings: &SessionConfig, toasts: &mut Vec<(String, bool)>)` 或返回 `Vec<UiNotice>`；具体签名可调整但需保持 UI 渲染与状态分离，便于 `ctx.run` 无头测试。行为：
      - `egui::Window::new(strings::ADD_DIALOG_TITLE).open(&mut state.open).collapsible(false).resizable(true).default_width(560.0).show(ctx, ...)`；
      - 文本源输入框（提示 magnet 或 http(s) URL） + 说明；文件选择按钮（`state.file_dialog.pick_file()` 触发，每帧 `state.file_dialog.update(ctx)`，取 `take_picked()` 后设置 `selected_file`、清空旧 inspection 并调用 `client.inspect_torrent(path)` 存入 `pending_inspect`）；显示已选 .torrent 名称/总大小/信息哈希；检视成功显示文件列表（每行复选框 + 路径 + 大小，可全选/全不选按钮），`file_checks.len() == inspection.files.len()`；
      - 保存路径输入框 + `浏览…` 按钮（`dir_dialog.pick_directory()`、每帧 `update`、`take_picked()` 写入 `save_path`）；
      - `立即开始` 复选框（`start_now`，默认勾选）；
      - `确定` 按钮：若存在 `pending_add` 则禁用；校验：若文件 inspection 存在则用文件模式（优先级 = `priorities_from_checks`；调用 `client.add_torrent_file(path, options)`），否则要求文本源非空并 `parse_add_source`：Magnet → `client.add_magnet`、Url → `client.add_torrent_url`（文件优先级传空向量）；保存路径非空校验；命令发送失败或 `parse_add_source` 失败设置 `state.error`；成功存 `pending_add`；
      - `取消` 关闭并重置；
      - 每帧轮询 `pending_inspect` 与 `pending_add`：inspect 失败设 `error` 并清空文件选择；成功更新 inspection/checks；add 成功关闭窗口并通过参数/返回结构发成功 toast（如 `"已添加任务"`），失败设置 `error` 同时可 toast；窗口内联显示 `error` 红色文本；
      - `open_with_prefill` 的 `prefill.file` 需要在下一帧发起 inspect（可存 `pending_inspect_request: Option<PathBuf>` 字段并在渲染开始时触发）。
    - 设置对话框渲染（同样放在 `dialogs.rs`，签名含 `client` 与 `on_saved` 回调/返回 `Option<SessionConfig>`）：
      - 分组控件：连接（监听端口、每任务最大连接数、最大同时下载数、最大同时做种数，后者标注“重启后生效”）、目录（默认下载目录文本 + 浏览目录）、限速（下载 KiB/s、上传 KiB/s，提示 0 表示不限）、协议（启用 PEX；启用 DHT 附录说明“当前版本仅保存设置，DHT 自动发现将在后续里程碑接入”）、启动与托盘（启动时最小化到托盘、最小化到托盘、关闭按钮最小化到托盘；最后两项可在 Task 8 才实际生效但设置在此持久化）；
      - `保存`：`draft.to_config(&settings)` 校验；成功送 `client.update_config` 存 `pending_save`；轮询回执：`Ok(effective)` 返回给 app 更新 `self.settings`、关闭窗口、成功 toast；`Err` 设置 `error`；`取消` 关闭不保存；
      - Task 8 将在对话框中加入注册表按钮；此处保持结构易扩展。
    - `show_delete_confirm(ctx, state: &mut DeleteConfirmState) -> DeleteConfirmOutcome`（enum `Cancel / Confirm { ids: Vec<TorrentId>, delete_files: bool }`）：模态窗口显示“确定删除选中的 N 个任务吗？”、复选框“同时删除下载的文件”、取消/删除按钮；确认返回 ids。
  - `app.rs` 集成：
    - 字段新增：`add_dialog: AddDialogState`、`settings_dialog: SettingsDialogState`、`delete_confirm: Option<DeleteConfirmState>`、`pending_remove: Vec<oneshot::Receiver<Result<(), SessionError>>>`（或并入 pending_ops）、`current_dir_hint`?；工具栏新增按钮 `添加`（打开 add dialog，使用 `open_new(&self.settings)`）、`设置`（`SettingsDialogState::from_config(&self.settings)` 打开）、`删除`（打开删除确认，选中 id 非空时可用）；右键菜单 `Remove` 动作与工具栏删除都进入 `DeleteConfirmState`（去重 ids，按 snapshot 存在过滤；若 `TableAction::Remove(ids)` 来自右键未选中行，ids 为新选择集）；确认后对每个 id 调 `client.remove(id, delete_files)`，回执放 `pending_remove` 轮询错误 toast；全部成功 toast `"已删除 N 个任务"`（可简单每条成功不 toast，最后一次统计完成；实现自定但要反馈错误）。
    - 设置保存成功后调用方接收 `Some(effective)` 更新 `self.settings = effective`（托盘/默认下载目录立即使用新值；Task 8 的托盘行为每帧读取 `self.settings`）。
    - 渲染顺序：在 render 中调用 `show_add_dialog`、`show_settings_dialog`（若 open）、`show_delete_confirm`（若 Some）；它们借用的字段与 `self` 其他借用注意拆分调用（例如先 let mut state = std::mem::take(...)? 或直接方法内分字段访问）。
- [ ] **Step 1: 写失败测试**

1. `dialogs.rs` 单元测试：`priorities_from_checks`（[true,false,true] → [Normal, Skip, Normal]）；`parse_u16_in_range`（边界 1/65535、0/65536/非数字/空白报错）；`parse_usize_in_range`；`parse_kib_limit`（`""`/`"0"` → None、`"64"` → Some(65536)、溢出/负数/字母 → Err）；`SettingsDraft::from_config` → `to_config` 往返保留全部字段（含限速 KiB 换算、布尔开关、目录）且非法端口/连接数报错；`AddDialogState::open_with_prefill` 设置保存路径为 `effective_download_dir` 且填入 prefill。
2. `app.rs` 无头测试：创建 `SessionClient` 与 `TorrentApp`，将 `add_dialog.open = true`、打开 `settings_dialog`、设置 `delete_confirm = Some(...)`，用 `egui::Context::default()` 执行 `ctx.run` 多次确认不 panic；设置对话框含 DHT 说明文案（可断言 `strings` 中存在对应常量且渲染无 panic）。不模拟真实文件对话框点击（OS/复杂交互由人工清单验证）。

- [ ] **Step 2: 实现对话框与 app 集成**

按 Interfaces 实现 `dialogs.rs` 与 `app.rs` 改造。`egui-file-dialog` 0.17 使用方式参考 crate README/源码：`FileDialog::new().initial_directory(...)`、`pick_file()` / `pick_directory()`、每帧 `update(ctx)`、`take_picked()`；可在 `AddDialogState::open_new` 中重建/设置初始目录（当前保存路径/用户目录），若 crate API 细节不同按编译调整。所有中文文案进入 `strings.rs`（包括“重启后生效”“DHT 说明”等）。

- [ ] **Step 3: 运行测试**

```powershell
cargo test
```
确保通过且零警告。

- [ ] **Step 4: 提交**

```powershell
git add src/ui
git commit -m "feat(ui): 添加任务与设置对话框、删除确认与错误提示"
```

---

### Task 8: 托盘、最小化到托盘、单实例参数转发与 Windows 关联注册

**Files:**
- Create: `src/ui/instance.rs`、`src/ui/tray.rs`、`src/ui/integration.rs`
- Modify: `src/ui/mod.rs`、`src/ui/app.rs`、`src/ui/dialogs.rs`、`src/ui/strings.rs`、`src/main.rs`
- Test: `instance.rs`、`integration.rs`、`app.rs` 单元测试

**Interfaces:**
- Consumes: `single-instance::SingleInstance`、`tray-icon`（`TrayIconBuilder`、`Icon`、`menu::{Menu, MenuItem, PredefinedMenuItem, MenuEvent}`、`TrayIconEvent`）、`winreg`（仅 `cfg(windows)`）、`serde_json`、`SessionClient`、`AddPrefill`
- Produces:
  - `ui::instance`：
    - `#[derive(Debug, Clone, PartialEq, Eq)] pub enum StartupInput { Magnet(String), Url(String), TorrentFile(PathBuf) }`
    - `pub fn parse_startup_args(args: &[String]) -> Vec<StartupInput>`：跳过空串与以 `-` 开头的选项；`magnet:` 前缀（大小写不敏感）→ `Magnet(原样 trimmed)`；`http://`/`https://`（大小写不敏感）→ `Url(trimmed)`；其他按路径处理：仅当 `path.is_file()` 且扩展名为 `torrent`（不区分大小写）→ `TorrentFile(path)`；其余忽略。保持参数顺序。
    - `pub struct InstanceGuard`（Drop 时置停止标志、删除端口文件、join 监听线程；内部持有 `SingleInstance` 互斥锁保证进程内唯一主实例）。
    - `pub enum InstanceOutcome { Primary { guard: InstanceGuard, receiver: std::sync::mpsc::Receiver<Vec<String>> }, Forwarded }`
    - `pub fn acquire(app_id: &str, data_dir: &Path, args: &[String]) -> Result<InstanceOutcome, String>`：
      * 先创建 `data_dir/runtime` 目录（`create_dir_all` 错误转字符串）；`SingleInstance::new(app_id)` 失败返回错误；
      * 若 `!instance.is_single()`：调用 `forward_args(data_dir, args)?` 后返回 `Forwarded`；
      * 主实例：`std::net::TcpListener::bind(("127.0.0.1", 0))`（转字符串错误），读取本地端口；生成随机 token（用 `std::time::SystemTime` 纳秒 + `std::process::id()` + 原子计数经 `std::hash::DefaultHasher` 生成 16 进制字符串，不新增依赖）；把 `token\nport\n` 原子写入 `data_dir/runtime/instance.port`（先写同目录 `.instance.port.<pid>.tmp` 再 `fs::rename`）；创建 `std::sync::mpsc::channel()`；监听线程（`std::thread::spawn`，循环：`set_nonblocking(true)` 的 `accept`，`WouldBlock` 时 `sleep(50ms)` 并检查 `AtomicBool` 停止标志；对每个连接设读/写超时 2 s，用 `BufReader` 读两行：第一行 token 严格相等、第二行 JSON `Vec<String>`（`serde_json::from_str`，限制读取总长 ≤ 64 KiB），成功后向 UI channel `send(args)` 并回复 `"ok\n"`，否则回复 `"err\n"`；错误忽略继续循环）；返回 `Primary`。
      * `pub fn forward_args(data_dir: &Path, args: &[String]) -> Result<(), String>`：最多重试 30 次（每次间隔 100 ms，总约 3 s）：读 `data_dir/runtime/instance.port` 解析 token/port；用 `TcpStream::connect_timeout`（127.0.0.1:port，500 ms 超时）连接；写 `"{token}\n{json}\n"`；以读超时 1 s 读取一行响应；若为 `"ok"` 返回 `Ok(())`；否则继续重试（主实例尚未写好端口文件时等待）；超时返回 `Err("could not reach running instance")`。`args` 为空也发送（用于唤起已有窗口）。
      * 线程相关字段需可 Send；`InstanceGuard` 不要求 Sync；所有错误路径不 `unwrap`。
  - `ui::integration`：
    - `pub fn open_command_value(exe: &Path) -> String`：返回 `format!("\"{}\" \"%1\"", exe.display())`（用于验证/提示与注册命令值；若路径含引号替换为空格或报错由实现决定但不得注入额外参数）。
    - `pub fn current_exe_path() -> Result<PathBuf, String>`（`std::env::current_exe` 映射错误）。
    - `#[cfg(windows)] pub fn register_torrent_association(exe: &Path) -> Result<(), String>`：用 `winreg` 打开 `HKCU\Software\Classes` 写入：`.torrent` 默认值 `"rust_torrent.torrent"`；`rust_torrent.torrent` 默认值 `"BitTorrent 种子文件"`；`rust_torrent.torrent\shell\open\command` 默认值 `open_command_value(exe)`。所有 `winreg` 错误附带回调上下文返回 `Err(String)`。
    - `#[cfg(windows)] pub fn register_magnet_protocol(exe: &Path) -> Result<(), String>`：写入 `magnet` 默认值 `"URL:BitTorrent Magnet Link"`、字符串值 `URL Protocol` 为 `""`、`magnet\shell\open\command` 默认值 `open_command_value(exe)`。
    - 非 Windows 平台提供同名函数返回 `Err("仅支持 Windows")`（使用 `strings` 或英文错误避免中文硬编码），保证跨平台可编译。
    - 严禁在 `main`/启动/测试中调用注册函数；只由设置对话框确认弹窗触发。
  - `ui::tray`：
    - `pub enum TrayAction { Show, Quit }`；`pub struct TrayManager { _icon: tray_icon::TrayIcon, actions: std::sync::mpsc::Receiver<TrayAction> }`；`pub fn create_tray(ctx: &egui::Context) -> Result<TrayManager, String>`：
      * 构建菜单：`MenuItem::with_id("show", strings::TRAY_SHOW, true, None)`、`PredefinedMenuItem::separator()`、`MenuItem::with_id("quit", strings::TRAY_QUIT, true, None)`；`Menu::new().append_items(&[...])`（API 以 muda 0.22 导出为准）；
      * 设置 `MenuEvent::set_event_handler` 与 `TrayIconEvent::set_event_handler`（闭包捕获 `std::sync::mpsc::Sender<TrayAction>` 与 `egui::Context`）：菜单 "show" 或托盘图标左键单击/双击（`TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. }` 或 `DoubleClick { button: MouseButton::Left, .. }`）→ 发 `Show`；菜单 "quit" → 发 `Quit`；每次事件后 `ctx.request_repaint()`。注意事件处理器签名与 `Arc` 包装以 crate 源码为准；
      * `TrayIconBuilder::new().with_tooltip(strings::APP_NAME).with_icon(Icon::from_rgba(rgba, 32, 32)...).with_menu(Box::new(menu)).with_menu_on_left_click(false).build()`；错误转字符串；`Icon` 数据来自 `icon::tray_icon_data`。
    - `impl TrayManager { pub fn poll(&self) -> Vec<TrayAction>`（排空 try_recv）。
  - `app.rs` 扩展：
    - `TorrentApp::new` 参数扩展为 `(client, settings, startup_errors, wake: Option<(egui::Context, tokio::runtime::Handle)>, startup_inputs: Vec<StartupInput>, instance_rx: Option<std::sync::mpsc::Receiver<Vec<String>>>)`（可按实际调整为 builder/struct 参数，但测试与 main 调用要一致）：
      * 当 `wake` 为 `Some`（真实 GUI）时调用 `tray::create_tray(ctx)`，成功存 `Some(manager)`，失败把错误信息加入 `startup_errors`（显示错误横幅，不崩溃）；无头测试传 `None` 不创建托盘。
      * 记录 `startup_inputs` 队列（`VecDeque<StartupInput>`）与 `instance_rx`；若 `startup_inputs` 非空，立即用 `AddPrefill::from_startup_input` 打开添加对话框（`add_dialog.open_with_prefill(&settings, prefill)`），其余排队。
    - 新增字段：`tray: Option<TrayManager>`、`instance_rx: Option<Receiver<Vec<String>>>`、`quitting: bool`、`hidden_to_tray: bool`、`startup_queue: VecDeque<StartupInput>`、`initial_visibility_applied: bool`、`pending_tray_errors` 等。
    - `render(ctx)` 开始时：
      * 处理托盘动作（`tray.poll()`）：`Show` → 恢复窗口；`Quit` → `quitting = true; ctx.send_viewport_cmd(ViewportCommand::Close)`。
      * 处理 `instance_rx`（`try_recv` 循环）：把收到的 `args` 经 `parse_startup_args` 转为输入；非空则调用恢复窗口 `show_window(ctx)`，并将输入排队/打开添加对话框（若对话框已打开先排队，对话框关闭后再打开下一个）；即使 args 为空也恢复窗口并 `ctx.request_repaint()`。
      * 窗口状态处理（API 以 egui 0.38 为准，如 `ctx.input(|i| i.viewport().close_requested())` 与 `i.viewport().minimized`）：
        - `close_requested()` 且 `!quitting` 且 `settings.close_to_tray` → `ctx.send_viewport_cmd(ViewportCommand::CancelClose)` 并 `hide_to_tray(ctx)`；
        - 处于最小化（`minimized == Some(true)`）且 `settings.minimize_to_tray` 且 `!hidden_to_tray` → `hide_to_tray(ctx)`；
        - 首帧且 `settings.start_minimized` 且 `!initial_visibility_applied` → 标记已应用；若没有启动输入需要展示对话框则 `hide_to_tray(ctx)`。
      * `hide_to_tray`：`hidden_to_tray = true; ctx.send_viewport_cmd(ViewportCommand::Visible(false))`。
      * `show_window`：`hidden_to_tray = false; ctx.send_viewport_cmd(ViewportCommand::Visible(true)); ctx.send_viewport_cmd(ViewportCommand::Minimized(false)); ctx.send_viewport_cmd(ViewportCommand::Focus); ctx.request_repaint()`。
      * 添加对话框关闭后若 `startup_queue` 非空则取出下一个调用 `open_with_prefill`。
      * 托盘创建失败/托盘动作不 panic。
    - 设置对话框集成注册表（`dialogs.rs` 修改）：
      * `SettingsDialogState` 增加 `registry_confirm: Option<RegistryAction>` 与 `notice: Option<(String, bool)>`（或通过返回值传递提示）；`pub enum RegistryAction { TorrentAssociation, MagnetProtocol }`。
      * 设置窗口底部加一行/一组按钮 `关联 .torrent 文件`、`注册 magnet: 协议`（仅展示，点击设置 `registry_confirm`）。当 `registry_confirm` 为 Some 时渲染确认弹窗（`egui::Window`，不可折叠）：说明将写入 `HKCU\Software\Classes`、列出目标注册表键/值（`.torrent` / `rust_torrent.torrent\shell\open\command` 或 `magnet` / `magnet\shell\open\command`）、显示将写入的命令（`integration::current_exe_path().map(open_command_value)`，失败显示错误）、按钮 `确认写入` / `取消`。确认时调用对应 `integration::register_*`，结果写入 `notice`（成功/失败文本）并由 app 转成 toast；清除 `registry_confirm`。只有用户点击确认才执行注册；测试与启动流程绝不调用。
      * app 每帧轮询 `settings_dialog` 的 `notice` 并转 toast（在 SettingsDialogState 中取走）。
  - `ui::mod::run` 与 `main.rs` 重构：
    - `ui::run()` 内：取 `args: Vec<String> = std::env::args().skip(1).collect()`；数据目录 `paths::data_dir()`；`let app_id = "rust_torrent-single-instance-v1";`；`match instance::acquire(app_id, &data_dir, &args)? { InstanceOutcome::Forwarded => return Ok(()), InstanceOutcome::Primary { guard, receiver } => { let startup_inputs = instance::parse_startup_args(&args); ... 保留 guard 到 run_native 返回后; ...run_native(..., TorrentApp::new(client, settings, startup_errors, Some((ctx, handle)), startup_inputs, Some(receiver))) ... } }`；确保 `guard` 变量在函数作用域存活至 eframe 退出；`main.rs` 仅调用 `rust_torrent::ui::run()`。
    - 单实例转发失败（`acquire` Err）时 `main` 返回 `Err` 打印错误（不弹 GUI）；数据目录创建失败同样返回 Err。
- [ ] **Step 1: 写失败测试**

1. `instance.rs` 单元测试：
   - `parse_startup_args_extracts_magnet_url_and_existing_torrent`：创建唯一临时目录与真实 `.torrent` 文件；输入含 `["--flag", "", "magnet:?xt=...", "HTTPS://example.com/a.torrent", path_str, nonexistent_path]`；断言返回顺序为 `[Magnet(...), Url("HTTPS://example.com/a.torrent"), TorrentFile(path)]`；不存在/非 torrent/选项被忽略。
   - `single_instance_forwards_args_and_releases_after_drop`：唯一 app_id（含 `process::id` + `AtomicU64` 计数），唯一临时目录；`acquire(app_id, &dir, &["primary"])` 返回 `Primary { guard, receiver }`；调用 `acquire(app_id, &dir, &["magnet:?xt=...", "hello"])`（同进程第二次获取互斥锁返回 !is_single）期望 `Forwarded`（内部 `forward_args` 连接主实例）；主实例 `receiver.recv_timeout(Duration::from_secs(3))` 收到转发参数 `["magnet:?xt=...", "hello"]`；drop guard 后端口文件不存在；再次 `acquire(app_id, &dir, &[])` 返回 `Primary`（验证锁已释放）。测试结束清理临时目录与端口文件；若测试并发，使用唯一 id/目录互不干扰。
   - 注意：主实例 `acquire` 成功时可能返回 `Primary` 而不是 `Forwarded`，因为 `SingleInstance::new` 同进程第二次返回 !is_single，实际应走转发；断言按此。
2. `integration.rs` 单元测试：`open_command_value` 对含空格路径生成 `"C:\Program Files\rust_torrent\rust_torrent.exe" "%1"`（用原始字符串断言）；不调用任何注册函数。
3. `app.rs` 无头测试：不创建真实托盘；新增构造参数传空 `startup_inputs`/`None` 保持原有无头测试通过；可加 `startup_prefill_opens_add_dialog`（传一个 `StartupInput::Magnet(...)`，构造 App 后断言 `add_dialog.open == true && text_source` 为该磁力文本）；以及 `should_hide…` 纯逻辑若抽成函数则测试。
4. 编译测试：确保 `tray.rs`/`integration.rs` 在 Windows 上编译通过（`cargo test` 编译全部模块）。

- [ ] **Step 2: 实现单实例与启动参数转发**

按 Interfaces 实现 `src/ui/instance.rs`；用标准库线程与回环 TCP，不新增依赖。`InstanceGuard` Drop 清理端口文件并 join 线程；通道发送失败忽略；读行限制长度避免恶意本机连接占内存（用 `BufRead::take` 或 `read_until` 后检查长度并断开）。确保 `acquire` 在测试下可重复使用不同 data_dir/app_id。

- [ ] **Step 3: 实现托盘、窗口行为与注册表集成**

按 Interfaces 实现 `tray.rs`、`integration.rs`、`dialogs.rs` 设置对话框按钮与确认弹窗、`app.rs` 托盘动作/窗口隐藏恢复/启动输入队列/instance_rx。`tray-icon` 0.28 与 `muda` 的菜单/处理器 API 以 cargo 源码为准（`MenuEvent::set_event_handler` 可能需要 `Arc<dyn Fn…>` 或闭包，按编译调整）。Windows 上托盘图标需在运行中的 winit 事件循环线程创建——App::new 在 eframe 创建窗口后主线程内调用，满足要求。所有平台相关函数正确 cfg 隔离。

- [ ] **Step 4: 重写启动流程并运行测试/构建**

修改 `ui::mod::run` 与 `main.rs` 接入单实例、启动参数、托盘；运行：
```powershell
cargo test
cargo build
```
确保测试全过、编译/测试零警告。若 `eframe` 窗口命令在编译期 API 名称不同（如 `ViewportCommand::CancelClose`、`ViewportCommand::Close`、`Visible` 等），按 egui 0.38 源码调整。不要实际运行 GUI 或写注册表。

- [ ] **Step 5: 提交**

```powershell
git add src/ui src/main.rs
git commit -m "feat(ui): 托盘与最小化到托盘、单实例参数转发、启动参数与关联注册确认"
```

---

### Task 9: M4 验收清单、集成测试与收尾

**Files:**
- Create: `tests/m4_acceptance.rs`
- Create: `docs/acceptance/m4-manual-checklist.md`
- Modify: 视修复需要修改源码/测试

**Interfaces:**
- Consumes: 全部 M4 引擎与 UI 模块
- Produces:
  - `tests/m4_acceptance.rs`：一个综合验收测试 `m4_acceptance_flow_through_client`：
    * 构造 3 文件各 32 KiB、`piece_length = 16_384` 的多文件种子（文件 0/1/2），本地 seeder + tracker；
    * `Session::open` 临时数据目录 → `SessionClient::spawn`；
    * 通过 `client.add_torrent_file`（把 meta.raw_bytes 写入临时 .torrent 文件）+ `AddTorrentOptions` 默认全部 Normal 添加任务；
    * 通过 `snapshot_receiver` 等待 `Completed`（15 s 超时）；检查文件内容正确；
    * 通过 `client.pause` 等待状态 `Paused`；再 `client.resume` 等待任务恢复至 `Completed`（重启时 resume 校验通过、不重复下载）；
    * 通过 `client.set_file_priorities` 将文件 1 置 `Skip` 并等待详情中 `priority == Skip`；读取 `.resume.json` 验证 `file_priorities` 持久化；
    * 调 `client.update_config` 改 `download_limit`/`max_connections` 等并验证返回与重新 `Session::open` 后的配置持久化；
    * 通过 `client.remove(id, true)` 删除任务，断言状态消失、数据文件删除、持久化文件删除。
  - `docs/acceptance/m4-manual-checklist.md`：
    * 标题、日期、构建/运行命令（`cargo build`、`cargo run`、`cargo test`、用 `$env:RUST_TORRENT_DATA_DIR` 隔离数据目录的 PowerShell 示例）；
    * 引擎自动化验收项清单（对应测试文件/测试名，全部勾选并注明实际执行结果：`cargo test` 通过数量）；
    * 手动验收项清单（逐项可操作步骤与预期，当前状态标注为“需人工在桌面环境验证（本次自动执行未操作 GUI 窗口/托盘/注册表）”）：
      1. 添加真实 .torrent/磁力/HTTP URL 并完成下载（含保存路径与立即开始）；
      2. 暂停/恢复/删除（不删文件与同时删除文件）；
      3. 文件优先级：添加时取消勾选文件 + 详情页修改优先级，确认跳过文件不创建/不下载、高优先级先下载；
      4. 设置保存后重启客户端保留（端口/下载目录/限速/连接数/PEX 开关/托盘行为），活跃并发数变更重启生效提示；
      5. 托盘图标：左键/双击显示窗口，菜单退出；关闭按钮最小化到托盘与最小化到托盘开关行为；启动时最小化；
      6. 单实例：已有主实例时再次运行 `cargo run -- "<magnet 或 .torrent 路径>"` 应转发参数、唤起已有窗口并打开添加对话框预填，第二个进程退出；
      7. 关联注册：仅点击设置中按钮并在确认弹窗点确认后写入 HKCU（可手工用 `reg query "HKCU\Software\Classes\magnet" /s` 查看）；取消不写入；测试未触碰注册表；
      8. 基础错误提示：损坏 .torrent/无效 URL/无 tracker 失败任务的 toast/横幅/红色错误显示；
      9. UI 不阻塞与大量任务滚动：无头测试已覆盖 2000 行渲染；人工可添加大量任务观察滚动；
      10. 与 qBittorrent 互操作与真实公网磁力/DHT：未自动执行，标注为可选手动项/未验证（DHT 自动发现延后）。
    * 明确记录未验证项（真实 GUI 交互、托盘事件、单实例跨进程在真实 GUI 下的对话框联动、注册表写入及真实网络下载/与 qBittorrent 互操作），不宣称“已对标”。
  - 收尾：运行完整验证 `cargo test`、`cargo build`（debug 即可；如需可 `cargo test --release` 但至少 debug 全绿且零警告）；检查 `git status` 无意外文件；提交。
- [ ] **Step 1: 编写验收测试与清单文档**

按 Interfaces 编写 `tests/m4_acceptance.rs` 与 `docs/acceptance/m4-manual-checklist.md`。测试复用 `tests/common` 辅助（如需要可在 `tests/common` 添加通用等待函数；避免同一测试文件内重复 sleep 魔法数）。

- [ ] **Step 2: 运行完整验证并修复问题**

```powershell
cargo test
cargo build
```
若发现集成/时序/警告问题当轮修复（包括但不限于 UI 无头测试、实例 IPC 端口文件清理、Session 重启后状态、事件重复等）。保证 `cargo test` 输出零警告。

- [ ] **Step 3: 如实填写验证记录**

在 `docs/acceptance/m4-manual-checklist.md` 中记录实际执行的命令与结果（测试数量、构建结果、哪些项目自动覆盖、哪些未人工验证）；不要虚构手动验证结果。

- [ ] **Step 4: 提交**

```powershell
git add tests/m4_acceptance.rs docs/acceptance/m4-manual-checklist.md
git add -u
git commit -m "test(m4): 桌面端 MVP 验收测试与手动验收清单"
```

---

## 后续计划

M4 完成后：整理验收记录与未验证项，进入 M5 协议补齐（uTP、MSE/PE、LSD、web seed、v2/hybrid、super seeding、IP 过滤、代理、UPnP/NAT-PMP，并把 DHT 自动发现与设置开关真正接入 Session）。M4 遗留项在 M5 计划中列出：DHT 开关接入、recheck_torrent 全量校验、暂停状态跨重启持久化、按文件懒创建存储的进一步优化、与 qBittorrent 互操作冒烟。
