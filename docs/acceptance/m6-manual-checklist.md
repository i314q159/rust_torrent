# M6 高级功能验收清单（自动化结果与手动检查表）

- 日期：2026-12-17
- 环境：Windows 10.0.26300 x64 / PowerShell / cargo 1.99.1 / rustc 1.99.1 / debug 构建
- 基线：分支 `m6-swarm`，基线提交 `647ccc2`（M6 Task 1/2/5 UI）与 `911b21b`（Task 8 i18n）、`ccef22c`（Task 4/6/7 会话层）、`fc3a06a`（Task 3 RSS 会话层）
- 本文件与 `tests/m6_acceptance.rs` 由 M6 Task 9 引入
- 范围：M6 高级功能（类别/标签与自动管理、RSS、搜索、带宽调度与替代限速、种子制作、日志/统计、多语言）

> 重要声明：本次自动执行**未启动 GUI 进程、未操作真实窗口/系统托盘、未访问公网**。
> 第 4 节手动验收项均未由人工执行，全部保持未勾选；本清单不宣称“已对标”。

## 1. 构建、运行与测试命令

在仓库根目录的 PowerShell 示例：

```powershell
# 构建 debug 可执行文件
cargo build

# 全部自动化测试（debug，要求零警告）
cargo test --all-targets

# 仅单元测试（会话层 / 引擎 / UI 无头逻辑）
cargo test --lib

# 仅 M6 综合验收测试
cargo test --test m6_acceptance

# 仅某个 M6 子模块的集成测试
cargo test --test m6_categories --test m6_rules --test m6_rss
cargo test --test m6_search --test m6_bandwidth --test m6_create
cargo test --test m6_log_stats --test m6_i18n

# 静态检查（要求零警告）
cargo check --all-targets

# 用隔离的数据目录运行桌面端（手动验收时使用，避免读写真实用户数据目录）
$env:RUST_TORRENT_DATA_DIR = Join-Path $env:TEMP "rust_torrent-m6-manual"
New-Item -ItemType Directory -Force -Path $env:RUST_TORRENT_DATA_DIR | Out-Null
cargo run

# 切换界面语言（可用环境变量临时覆盖 UI 配置中的语言）
$env:RUST_TORRENT_LANG = "en-US"
cargo run

# 手动验收结束后清除隔离数据目录变量（或直接关闭该 PowerShell 会话）
Remove-Item Env:RUST_TORRENT_DATA_DIR
Remove-Item Env:RUST_TORRENT_LANG
```

说明：

- `RUST_TORRENT_DATA_DIR` 非空时，应用数据目录使用该路径；否则为系统配置目录下的 `rust_torrent`（`src/ui/paths.rs`）。`config.toml`、`categories.json`、`rules.json`、`rss_history.json`、`stats.json`、`torrents/` 与单实例端口文件 `runtime/instance.port` 均位于该数据目录下。
- `RUST_TORRENT_LANG` 优先于 UI 配置中的语言（`src/ui/i18n.rs`），取值 `zh-CN` / `en-US`。
- 搜索插件默认从工作目录下的 `search/plugins` 读取；`config.toml` 的 `search_plugin_dir` 可改为其它目录。

## 2. 本次自动验证记录

实际执行的命令与结果（2026-12-17，debug）：

| 命令 | 结果 |
| --- | --- |
| `cargo test --all-targets` | 退出码 0；**28 个测试目标全绿：905 passed / 0 failed / 1 ignored**；无编译或测试警告 |
| `cargo test --lib` | 退出码 0；**800 passed / 0 failed / 0 ignored** |
| `cargo test --test m6_acceptance` | 退出码 0；**1 passed / 0 failed**（`m6_acceptance_flow_through_client`） |
| `cargo check --all-targets` | 退出码 0；**零警告** |

> 唯一的 ignored 用例是 `tests/m6_create.rs::created_v2_torrent_is_downloadable_by_v2_peer`：会话层尚未接入 BEP 52 的 v2 握手与 v2 分片传输，该用例带 `#[ignore]` 并写明原因。

`cargo test --all-targets` 明细（取自实际输出，26 个集成测试文件 + 2 个单元测试目标 = 28 个目标）：

| 测试目标 | 通过数 | 失败数 | 忽略数 |
| --- | --- | --- | --- |
| 单元测试 `src/lib.rs`（含引擎、会话层与 `ui` 无头/纯逻辑测试） | 800 | 0 | 0 |
| 单元测试 `src/main.rs` | 0 | 0 | 0 |
| `tests/m0_acceptance.rs` | 1 | 0 | 0 |
| `tests/m1_download.rs` | 2 | 0 | 0 |
| `tests/m2_resume.rs` | 9 | 0 | 0 |
| `tests/m2_upload.rs` | 1 | 0 | 0 |
| `tests/m3_magnet.rs` | 7 | 0 | 0 |
| `tests/m3_pex.rs` | 1 | 0 | 0 |
| `tests/m4_acceptance.rs` | 1 | 0 | 0 |
| `tests/m4_commands.rs` | 6 | 0 | 0 |
| `tests/m4_connections.rs` | 1 | 0 | 0 |
| `tests/m4_details.rs` | 4 | 0 | 0 |
| `tests/m4_priority.rs` | 4 | 0 | 0 |
| `tests/m4_remove.rs` | 4 | 0 | 0 |
| `tests/m5_dht.rs` | 3 | 0 | 0 |
| `tests/m5_inbound.rs` | 4 | 0 | 0 |
| `tests/m5_persist.rs` | 4 | 0 | 0 |
| `tests/m5_recheck.rs` | 3 | 0 | 0 |
| `tests/m5_v2.rs` | 2 | 0 | 0 |
| `tests/m6_acceptance.rs` | 1 | 0 | 0 |
| `tests/m6_bandwidth.rs` | 6 | 0 | 0 |
| `tests/m6_categories.rs` | 5 | 0 | 0 |
| `tests/m6_create.rs` | 4 | 0 | 1 |
| `tests/m6_i18n.rs` | 6 | 0 | 0 |
| `tests/m6_log_stats.rs` | 6 | 0 | 0 |
| `tests/m6_rss.rs` | 10 | 0 | 0 |
| `tests/m6_rules.rs` | 5 | 0 | 0 |
| `tests/m6_search.rs` | 5 | 0 | 0 |
| **合计** | **905** | **0** | **1** |

## 3. M6 自动化验收清单

以下各项均由本次 `cargo test --all-targets` 实际执行并通过（0 failed）。所有网络交互只指向本机回环 `127.0.0.1` 的本地 tracker / seeder / HTTP 服务器，不访问外网。

### 3.1 综合验收测试 `tests/m6_acceptance.rs`

- [x] `m6_acceptance_flow_through_client` — 通过。全部通过 `SessionClient` 命令 + 快照驱动，不调用会话内部私有 API。覆盖：
  - **会话启动**：`Session::open` 临时数据目录 → 引导 `config.toml` 指定空闲监听端口 → `SessionClient::spawn`，`load_errors()` 为空；`client.update_config` 写入下载目录、RSS 私网放行、搜索插件目录与常规限速（100 000 / 50 000 B/s），并断言生效后的规范化配置。
  - **类别与标签**：`client.set_categories` 去空白去重排序；`client.set_category` / `client.add_tags` 两次（重复标签）后 `client.details` 得到 `category = "Movies"`、`tags = ["alpha","beta","hd"]`；快照 `categories`/`tags` 一致。
  - **自动管理规则**：`client.set_auto_rules` 设置两条规则（id 10 添加时生效、id 20 仅 `apply_to_existing`）；后续添加的 `auto-movie` 磁力被改写为类别 `TV`、标签 `auto`、暂停启动；`client.apply_auto_rules` 返回受影响任务数 `1`，既有任务被重写为 `TV` 并追加 `reapplied` 标签。
  - **RSS 自动下载与去重**：本地 RSS 源（`127.0.0.1`）按 `must_contain`/`must_not_contain` 规则命中后自动下载，`client.refresh_rss` 首次返回 `1`，条目状态 `Downloaded`，快照中该任务带类别 `Movies` 与标签 `rss`；再次刷新返回 `0`、条目数仍为 `1`、`rss_errors` 为空（去重生效）。
  - **搜索插件**：本地 JSON 插件被加载（`client.search_plugins` 可见 `acceptance-json`）；`client.search` 返回 1 条结果并逐字段断言标题/大小/做种数/下载数/magnet/来源；`client.add_search_result` 把结果加入会话并出现在快照中。
  - **带宽调度**：注入固定时间（周一 12:00）后，命中 09:00–17:00 窗口时 `schedule_decision` 命中且快照生效限速为 1 000 / 500 B/s；改为 20:00–22:00 窗口后不命中，常规限速恢复 100 000 / 50 000 B/s；`client.set_alt_limits_values` + `client.set_alt_limits(true)` 后立即切换到 4 000 / 2 000 B/s 且 `alt_limits_active` 为真，`client.toggle_alt_limits` 立即切回常规限速。
  - **种子制作与本地 leecher**：通过 `client.create_torrent` 制作 v1 / hybrid / v2 三份种子并断言 info hash 组合（v1 只有 v1 hash、hybrid 两个都有、v2 只有 v2 hash）；v1 副本经本地 tracker 从本地假 peer **真正下载完成**（下载字节与内容长度逐字节相等），随后本地 leecher 会话经本地 tracker 从本会话下载完成、内容与源内容完全一致；hybrid 与 v2 副本加入会话并校验完成状态。
  - **日志与统计**：`client.logs` 返回按 id 单调递增的日志；`client.stats` 返回全局累计（`torrents_added >= 7`、`torrents_completed == 1`、`session_downloaded` 至少覆盖内容长度）与每任务累计行（v1 种子 `completed_count == 1`、`downloaded` 等于内容长度）；`client.export_stats_text` / `client.export_stats_csv` 导出内容与累计值一致，CSV 首行等于 `STATS_CSV_HEADER`。
  - **语言切换与无头渲染**：`i18n::set_language` 切到中文/英文后无头渲染工具栏，中文出现“过滤 Torrent...”、英文出现“Filter Torrent...”，两者渲染结果不同且不 panic。
  - **删除与清理**：`client.remove(id, true)` 逐个删除全部 7 个任务，快照归零、`client.details` 返回 `None`、数据文件被删除；`categories.json` 中类别持久化为 `["Movies","TV"]`，`rules.json` 存在。

### 3.2 分任务集成测试（全部通过）

- [x] Task 1 类别与标签 `tests/m6_categories.rs`（5）：持久化往返、非法类别/标签被拒、标签排序去重、批量设置类别、按类别过滤时选择集裁剪。
- [x] Task 2 自动管理规则 `tests/m6_rules.rs`（5）：按 tracker/路径/名称/通配符匹配、id 升序首条命中、添加时应用并持久化、对现有任务重应用、非法规则被拒。
- [x] Task 3 RSS `tests/m6_rss.rs`（10）：命中条目只下载一次、未命中条目忽略、刷新间隔生效、手动刷新与手动下载、重启后去重历史生效、抓取失败报错并重试、失败重试上限、非法配置被拒、订阅/规则持久化、命中规则应用类别与标签。
- [x] Task 4 搜索 `tests/m6_search.rs`（5）：插件加载与校验、RSS 插件解析、JSON 插件字段映射、超时与超限报错、搜索结果加入会话。
- [x] Task 5 带宽调度 `tests/m6_bandwidth.rs`（6）：窗口内生效、跨零点、星期过滤、替代限速即时切换、调度关闭后恢复常规限速、配置默认字段。
- [x] Task 6 种子制作 `tests/m6_create.rs`（4 通过 / 1 忽略）：v1 解析回环一致、v2 存储层 Merkle 校验、hybrid 双版本解析与校验、制作后加入会话并被本地 leecher 下载完成；v2-only 与 v2 peer 互传因会话层未接入 BEP 52 而忽略。
- [x] Task 7 日志与统计 `tests/m6_log_stats.rs`（6）：环形缓冲淘汰与 `since_id`、超长消息截断、日志文件按上限轮转、累计值跨重启持久化、做种时长仅在做种时增长、导出与累计值一致。
- [x] Task 8 多语言 `tests/m6_i18n.rs`（6）：中英键集合一致、缺键回退中文、语言切换改变渲染文本、环境变量优先于 UI 配置、UI 配置读写与损坏回退、配置文件路径。

### 3.3 仍为“仅实现、不等价于成熟客户端”的部分

- 搜索插件只支持 RSS/Atom 与 JSON 接口，**不支持 HTML 抓取型站点**（计划已明确不做，UI 中已标注）。
- 统计的 `downloaded` 口径为“已拥有字节”，校验通过的既有数据同样计入（与选择性下载口径一致，见 `src/session/torrent.rs` 的 BF-PS-05 说明），因此全局累计值可能大于本次实际从网络下载的字节数。
- 会话层尚未接入 BEP 52 的 v2 握手与 v2 分片传输，v2-only 种子无法与 v2 peer 互传（`tests/m6_create.rs` 中该用例带 `#[ignore]`）。

## 4. 手动验收项清单

> 统一状态：**需人工在桌面环境验证（本次自动执行未操作 GUI 窗口/托盘）**。
> 以下 6 项本次均**未执行**，预期结果来自实现与自动化测试，不代表已人工验证；复选框全部保持未勾选。

### 4.1 [ ] 真实 RSS 订阅源抓取与自动下载

状态：需人工在桌面环境验证（本次自动执行只使用 `127.0.0.1` 本地 RSS 源）。

步骤：

1. 按第 1 节设置 `RUST_TORRENT_DATA_DIR` 后运行 `cargo run`。
2. 打开 RSS 面板，添加一个真实站点的 RSS 地址（需要公开可访问的 RSS/Atom 源，且源站允许程序抓取）。
3. 点“刷新”，观察条目列表出现条目（标题、发布时间、下载链接）。
4. 新建一条规则：必须包含某个关键字、不包含另一个关键字、设置类别与保存路径、勾选“添加后暂停”。
5. 点“刷新”，观察命中规则的条目被自动下载并在任务列表中出现，任务的类别/标签/保存路径与规则一致，且处于暂停状态。
6. 再次点“刷新”，观察同一 GUID 条目不重复出现、不重复下载（去重）。
7. 观察“下载”失败时的错误提示与条目重试次数。

预期：真实 RSS 源可抓取并解析；命中规则的条目自动下载并带上规则的类别/标签；重复刷新不重复下载；抓取失败有错误提示且会重试。自动化对应：`tests/m6_rss.rs` 全部 10 项（仅本地源）。

### 4.2 [ ] 真实搜索站点检索与一键添加

状态：需人工在桌面环境验证（本次自动执行只使用本地 JSON 插件）。

步骤：

1. 打开搜索对话框，观察插件下拉中可见 `search/plugins` 目录下的插件（仓库自带 `example-rss.json` / `example-json.json` 示例插件，指向本地/自建索引）。
2. 选择插件、输入关键字、选择分类，点“搜索”，观察结果表格列出名称/大小/做种/下载/来源。
3. 选中一条结果点“添加”，观察任务进入列表并按选项开始下载。
4. 把一个插件 JSON 放到 `search/plugins` 目录，指向真实站点的 RSS 或 JSON 接口，重启客户端后再次搜索。

预期：插件按声明式字段映射工作；结果可一键加入会话；HTML 抓取型站点明确不支持（UI 已标注，需自建 RSS/JSON 索引）。自动化对应：`tests/m6_search.rs` 全部 5 项（仅本地插件）。

### 4.3 [ ] 时段调度的真实时钟体感（含跨零点与替代限速）

状态：需人工在桌面环境验证（本次自动执行使用 `Session::set_schedule_time_for_tests` 注入固定时间，不依赖真实时钟）。

步骤：

1. 打开设置 → “带宽调度”，新建一条时段：选择今天与明天、起止时间跨越午夜（例如 22:00–06:00）、下载限速 100 KiB/s、上传限速 50 KiB/s。
2. 把当前时间调到窗口内（或等待到窗口开始），观察状态栏/托盘出现醒目的替代限速标记，实际下载速率被限制。
3. 调出窗口（例如 07:00），观察限速立即恢复到常规值。
4. 用托盘菜单或工具栏切换“替代限速”，观察限速立即切换并有状态指示。
5. 观察时段表在客户端重启后仍然保留。

预期：窗口内限速生效、窗口外恢复常规限速、跨零点条目按“开始日 → 次日”计算、替代限速可即时切换并有界面指示。自动化对应：`tests/m6_bandwidth.rs` 全部 6 项（注入固定时间）。

### 4.4 [ ] 种子制作后与 qBittorrent 的互操作

状态：需人工在桌面环境验证（本次自动执行只在 `127.0.0.1` 回环上互传）。

步骤：

1. 在“种子制作”对话框中选择一个含单文件/多文件的目录，设置分片长度、tracker、web seed、私有标志与注释，生成并保存 `.torrent`。
2. 用 qBittorrent 添加该 `.torrent`：观察能否识别分片长度、私有标志、tracker、注释，并能与本客户端互传数据。
3. 反向：用 qBittorrent 制作一个种子，在本客户端添加并完成下载。
4. 观察本客户端制作出的 hybrid / v2 种子在 qBittorrent 中的兼容性（qBittorrent 对 BEP 52 的支持程度取决于其版本）。

预期：v1 种子可被 qBittorrent 正常识别并互传；hybrid/v2 的兼容范围以 qBittorrent 实际版本为准。自动化对应：`tests/m6_create.rs` 的模块侧与本地 leecher 用例（仅回环，未与 qBittorrent 互操作）。

### 4.5 [ ] 英文界面完整性与切换即时生效

状态：需人工在桌面环境验证（本次自动执行只做无头渲染断言）。

步骤：

1. 在设置 → “界面语言”选择 English，观察整个界面（菜单、工具栏、表格列、右键菜单、设置/添加/RSS/搜索/日志/统计各对话框、托盘菜单）文案切换为英文。
2. 关闭窗口重开，确认语言被保留。
3. 设置 `RUST_TORRENT_LANG=en-US` 后启动，确认环境变量优先于 UI 配置。
4. 逐屏检查是否残留中文文案或未翻译的键。

预期：切换即时生效并持久化；环境变量优先；英文文案完整无缺键回退。自动化对应：`tests/m6_i18n.rs` 全部 6 项（中英键集合一致、缺键回退中文、无头渲染差异、环境变量优先）与 `tests/m6_acceptance.rs` 的语言切换段。

### 4.6 [ ] 日志面板与统计对话框的展示与导出

状态：需人工在桌面环境验证（本次自动执行只校验查询与导出内容）。

步骤：

1. 打开日志面板，按级别（Debug/Info/Warn/Error）、关键字与任务过滤，观察条目内容与滚动性能。
2. 打开统计对话框，观察全局累计（下载/上传字节、运行时长、添加/完成任务数）与每任务表格、柱状图。
3. 分别导出为文本与 CSV，用记事本/Excel 打开，确认内容与面板一致。

预期：日志与统计数据与面板一致、可导出为可读文本与 CSV。自动化对应：`tests/m6_log_stats.rs` 全部 6 项。

## 5. 未验证项与遗留事项（如实记录）

本次自动化执行**没有**验证以下内容（不宣称“已对标”）：

- 真实 GUI 交互：窗口布局观感、鼠标点击/拖拽/滚轮、系统文件/目录选择对话框、错误横幅与 toast 的真实视觉呈现。
- 真实 RSS 源与真实搜索站点：只验证了 `127.0.0.1` 本地源；真实站点的可达性、robots/条款合规、字段结构差异均未验证。
- 真实时钟下的时段调度体感：只验证了注入固定时间的求值结果；跨午夜、夏令时、调度与系统休眠/唤醒的交互未在真实时钟下观察。
- 与 qBittorrent 的互操作：完全未执行。
- 英文界面的人工逐屏检查：只做了无头渲染与键集合一致性断言。
- 日志/统计面板的人工查看与大列表性能：只验证了导出内容。
- 真实网络下载：未使用公网 tracker/peer/真实 `.torrent`/HTTP URL；使用网络的集成测试仅连接本机回环（`127.0.0.1`）并带超时有界。
- 端口占用边界：验收测试通过引导 `config.toml` 指定空闲端口；若 6881 已被占用，`Session::open` 会在 `load_errors` 中记录监听失败。

M6 明确不做或延后的事项（来自计划“Scope Boundaries”）：

- HTML 抓取型搜索插件。
- 跨设备同步。
- 标签的层级结构。
- RSS 的 Atom 全文抓取。
- 统计图表的复杂交互。
- 更多语言包（只保留扩展点）。

会话层已知限制：

- v2-only（BEP 52）种子的 peer 互传未接入（`tests/m6_create.rs::created_v2_torrent_is_downloadable_by_v2_peer` 带 `#[ignore]`）。
- 统计的 `downloaded` 口径包含校验通过的既有数据（BF-PS-05）。

## 6. 结论

- 自动化：`cargo test --all-targets` 共 28 个测试目标、**905 passed / 0 failed / 1 ignored**；`cargo test --lib` **800 passed / 0 failed**；`cargo check --all-targets` 零警告；M6 综合验收测试 `tests/m6_acceptance.rs::m6_acceptance_flow_through_client` 通过。
- 手动：第 4 节 6 项均“需人工在桌面环境验证（本次自动执行未操作 GUI 窗口/托盘）”，尚未人工验证。
- 自动化覆盖范围如上，兼容范围以逐项清单为准；本清单**不宣称已对标 qBittorrent**。
