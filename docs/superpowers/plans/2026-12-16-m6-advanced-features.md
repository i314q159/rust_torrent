# M6 高级功能 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 在 M5 协议补齐之后完成设计 spec 的 M6 里程碑：类别/标签与自动管理、RSS 订阅与自动下载规则、搜索、带宽调度与替代限速、种子制作、日志/统计、多语言。每一项都要有可复现的自动化测试（回环/本地 HTTP）或手动验收记录。

**Architecture:** 在 `session` 内新增三块能力，均不改变既有任务状态机：
1. **任务元数据层**（`session/meta.rs`）：类别、标签、自动管理规则；持久化到 resume（每任务）与 `categories.json` / `rules.json`（全局），对 M0–M5 的 `ResumeData` 只做向后兼容的字段追加。
2. **调度层**（`session/scheduler.rs`、`session/rss.rs`、`session/search.rs`）：带宽时段表与替代限速、RSS 抓取/规则/去重、搜索插件执行；全部由 `Session` 持有并随 `dht_enabled` 类似的开关启停，UI 只通过 `SessionClient` 命令与快照交互。
3. **可观测层**（`session/log.rs`、`session/stats.rs`）：结构化日志环形缓冲 + 可选文件轮转、累计统计持久化。

`ui::strings` 的常量表迁移为 i18n 资源（`src/ui/i18n.rs` + `locales/*.toml`），保持现有键名不变，降低迁移风险。

**Tech Stack:** Rust edition 2024。已有依赖：tokio、reqwest、serde/serde_json/toml、sha1/sha2、hex、percent-encoding、thiserror、proptest、eframe/egui、tray-icon、single-instance、dirs、anyhow、winreg、rand、num-bigint、rc4、socket2、quick-xml（M5 引入）。M6 新增依赖：
- `chrono = { version = "0.4", default-features = false, features = ["clock", "std"] }`（RSS 的 RFC 2822/3339 日期解析、带宽调度时段与统计时间轴；MIT/Apache-2.0）
- 不引入 HTML 解析库：搜索插件只支持 **RSS/Atom 与 JSON 接口**（声明式字段映射），HTML 抓取类站点明确不支持并在文档中写明。
- 不引入 `tracing`：日志用自建环形缓冲 + 文件轮转，保持依赖克制。

## Global Constraints

- 单 git 仓库、单 Cargo package；保持 `ui → session → 内核模块` 单向依赖；`ui` 只使用 `session` 公开类型/命令/快照/详情/事件。
- 从零实现协议与业务逻辑，不使用现成 BT 引擎；新增依赖仅限上列基础库。
- 解析不可信输入不 panic；非测试代码不使用 `unwrap`/`expect`。RSS/Atom/JSON 插件输入全部视为不可信：单文档 ≤ 8 MiB、嵌套深度 ≤ 32、条目数 ≤ 10_000、单字段长度 ≤ 4096。
- 自动化测试不得访问外网：RSS、搜索、下载均指向 `127.0.0.1` 的本地测试服务器；真实站点只能作为手动验收项并如实记录。
- 许可证 MIT；Windows 优先、代码保持可移植；命令用 PowerShell 语法；每个任务结束 `git commit`；全部测试通过且编译/测试零警告。
- 不破坏 M0–M5 既有行为与测试。`ResumeData` 字段只追加且全部 `#[serde(default)]`，版本号递增但旧版本必须可读；`TorrentStatus`/`SessionSnapshot` 新增字段需同步所有字面量构造点（优先 `..Default::default()`）。
- 多语言迁移不得改变现有中文文案语义；缺键必须回退到中文并在启动时记录一次警告。
- 手动验收项（真实 RSS 源、真实搜索站点、真实时段调度体感）如实记录，不宣称"已对标"。

## M6 Scope Boundaries

- 类别/标签：任务级 `category: Option<String>`、`tags: Vec<String>`；全局类别列表；UI 过滤栏"类别/标签"分区、表格列、右键与批量设置；持久化到 resume 与 `categories.json`。
- 自动管理：规则列表（匹配 tracker/保存路径/名称关键字或正则 → 类别/保存路径/启动方式/添加后动作），在添加任务时应用，并提供"对现有任务重新应用"命令。
- RSS：订阅源管理（URL、刷新间隔、启用）、规则（必须包含/不得包含/正则、类别、保存路径、添加后暂停）、条目去重（torrent URL + info hash + 历史记录）、自动下载、UI 面板与手动刷新。
- 搜索：插件框架（`search/plugins/*.json` 声明式：RSS/Atom 或 JSON 接口 + 字段映射 + 分类）、内置示例插件（指向本地/自建索引）、结果列表与一键添加；不支持 HTML 抓取。
- 带宽调度：时段表（星期 + 起止时间 + 上下行限速 + 是否启用替代限速）、替代限速（手动开关、托盘菜单、状态栏指示）、切换时即时生效。
- 种子制作：单/多文件、piece length 选择、私有标志、tracker、web seed、v1 / hybrid / v2、生成后可直接加入会话；分片哈希在引擎侧 `spawn_blocking` 计算。
- 日志与统计：结构化日志（级别、目标、任务、消息）环形缓冲 + 文件轮转；每任务与全局累计统计（下载/上传/做种时长/完成次数）持久化；UI 日志面板与统计对话框；导出为文本/CSV。
- 多语言：中文（默认）与英文；语言切换即时生效并持久化；`RUST_TORRENT_LANG` 覆盖。
- 明确不做（延后或不做）：HTML 抓取型搜索插件、跨设备同步、标签的层级结构、RSS 的 Atom 全文抓取、统计图表的复杂交互、更多语言包（只留扩展点）。

## File Structure

- `Cargo.toml`（修改）：新增 `chrono`
- `src/session/meta.rs`（新建）：类别/标签/自动管理规则的数据模型与持久化
- `src/session/scheduler.rs`（新建）：带宽时段表与替代限速
- `src/session/rss.rs`（新建）：RSS/Atom 解析、订阅与规则、自动下载
- `src/session/search.rs`（新建）：搜索插件加载与执行
- `src/session/log.rs`、`src/session/stats.rs`（新建）：日志与统计
- `src/session/mod.rs`、`src/session/torrent.rs`、`src/session/client.rs`、`src/session/details.rs`、`src/session/store.rs`（修改）：配置/状态/命令/持久化扩展
- `src/metainfo/create.rs`、`src/metainfo/create_tests.rs`（新建）：种子制作
- `src/ui/i18n.rs`、`src/ui/locales/zh-CN.toml`、`src/ui/locales/en-US.toml`（新建）；`src/ui/strings.rs`（改为键查找的薄封装）
- `src/ui/state.rs`、`src/ui/app.rs`、`src/ui/table.rs`、`src/ui/dialogs.rs`、`src/ui/details.rs`、`src/ui/format.rs`、`src/ui/tray.rs`（修改）：类别/标签过滤与列、RSS/搜索/日志/统计/种子制作面板、替代限速入口、语言切换
- `tests/common/mod.rs`（修改）：本地 RSS/搜索服务器、种子制作辅助
- `tests/m6_categories.rs`、`tests/m6_rules.rs`、`tests/m6_rss.rs`、`tests/m6_search.rs`、`tests/m6_bandwidth.rs`、`tests/m6_create.rs`、`tests/m6_log_stats.rs`、`tests/m6_i18n.rs`、`tests/m6_acceptance.rs`（新建）
- `docs/acceptance/m6-manual-checklist.md`（新建）

---

### Task 1: 类别与标签

**Files:**
- Create: `src/session/meta.rs`
- Modify: `src/session/mod.rs`、`src/session/store.rs`、`src/session/client.rs`、`src/session/details.rs`
- Modify: `src/ui/state.rs`、`src/ui/app.rs`、`src/ui/table.rs`、`src/ui/dialogs.rs`、`src/ui/strings.rs`
- Create: `tests/m6_categories.rs`

**Interfaces:**
- Produces:
  - `TorrentStatus` 新增 `pub category: Option<String>`、`pub tags: Vec<String>`（按字母序、去重、单项 ≤ 64 字节、数量 ≤ 32）；`TorrentDetails` 同步。
  - `ResumeData` 新增 `category: Option<String>`、`tags: Vec<String>`（`#[serde(default)]`，`RESUME_VERSION` 升一档，旧文件可读）。
  - `Persistence::save_categories(&[String])` / `load_categories() -> Vec<String>`（`categories.json`，原子写）。
  - `Session`：`set_category(id, Option<String>)`、`add_tags(id, &[String])`、`remove_tags(id, &[String])`、`set_categories(Vec<String>)`、`categories() -> Vec<String>`、`tags() -> Vec<String>`（所有任务的标签并集）。写入后立即持久化并刷新状态；未知 id → `UnknownTorrent`；非法输入（超长/过多/含控制字符）→ `InvalidOptions`。
  - `SessionClient` 对应命令；命令 actor 串行执行，不阻塞 UI。
  - UI：过滤栏新增"类别"与"标签"分区（点击即筛选，可与状态过滤组合）；表格新增"类别""标签"列（可排序）；右键菜单"设置类别…""添加标签…""移除标签…"，支持多选批量；`FilterState` 扩展为 `Filter { state: FilterState, category: Option<String>, tag: Option<String> }`（`matches` 组合判定，选择集裁剪逻辑随之更新）。

- [ ] **Step 1: 写失败测试**
  1. `tests/m6_categories.rs`：`category_and_tags_persist_across_restart`、`invalid_category_or_tag_is_rejected`、`tags_are_deduped_and_sorted`、`batch_set_category_applies_to_all_selected`、`selection_prunes_when_category_filter_hides_task`。
  2. `src/ui/state.rs` 单元测试：组合过滤匹配、类别/标签为空时的行为。
- [ ] **Step 2: 实现元数据层与命令**
- [ ] **Step 3: 实现 UI（过滤栏/列/右键/批量）**
- [ ] **Step 4: 运行测试并修复**（`cargo test --lib`、`cargo test --test m6_categories`、`cargo test --all-targets`）
- [ ] **Step 5: 提交**（`git commit -m "feat(session,ui): 类别与标签（持久化、过滤、批量设置）"`）

---

### Task 2: 自动管理规则

**Files:**
- Modify: `src/session/meta.rs`、`src/session/mod.rs`、`src/session/client.rs`、`src/session/store.rs`
- Modify: `src/ui/dialogs.rs`、`src/ui/strings.rs`、`src/ui/app.rs`
- Create: `tests/m6_rules.rs`

**Interfaces:**
- Produces:
  - `pub struct AutoRule { pub id: u64, pub name: String, pub enabled: bool, pub match_tracker: Option<String> /* 子串，不区分大小写 */, pub match_save_path: Option<String> /* 前缀 */, pub match_name: Option<String> /* 关键字 */, pub match_name_regex: Option<String>, pub category: Option<String>, pub save_path: Option<PathBuf>, pub start_paused: Option<bool>, pub add_tags: Vec<String>, pub apply_to_existing: bool }`；`AutoRule::matches(&self, ctx: &RuleContext) -> bool`（所有非空条件为 AND；正则用 `regex`? 为避免新增依赖，关键字匹配用不区分大小写子串，`match_name_regex` 改为"通配符（`*`/`?`）"实现并写明不支持完整正则）。
  - `Session::set_auto_rules(Vec<AutoRule>)`、`auto_rules() -> Vec<AutoRule>`、`apply_auto_rules_to_existing() -> usize`（返回受影响任务数）；持久化 `rules.json`（原子写）。
  - 应用时机：`add_torrent_with_options` / `add_magnet_with_options` 在插入条目前按规则改写 `AddTorrentOptions`（保存路径、暂停、标签、类别）；规则冲突时按 `id` 升序取第一条匹配。
  - UI：设置对话框"自动管理"分区（规则列表 + 新建/编辑/删除/启用开关 + "应用到现有任务"按钮），带内联校验（保存路径必须为绝对路径、名称非空）。
- [ ] **Step 1: 写失败测试**：`rule_matches_by_tracker_path_and_name`、`first_matching_rule_wins`、`rule_applies_on_add_and_persists`、`apply_to_existing_updates_matching_tasks`、`invalid_rule_is_rejected`。
- [ ] **Step 2: 实现规则引擎与持久化**
- [ ] **Step 3: 实现 UI**
- [ ] **Step 4: 运行测试并修复**
- [ ] **Step 5: 提交**（`git commit -m "feat(session,ui): 自动管理规则（添加时应用与批量重应用）"`）

---

### Task 3: RSS 订阅与自动下载

**Files:**
- Create: `src/session/rss.rs`
- Modify: `src/session/mod.rs`、`src/session/client.rs`、`src/session/store.rs`
- Modify: `src/ui/app.rs`、`src/ui/dialogs.rs`、`src/ui/strings.rs`
- Create: `tests/m6_rss.rs`、`tests/common/mod.rs`（本地 RSS 服务器）

**Interfaces:**
- Produces:
  - 解析：`rss::parse_feed(bytes: &[u8]) -> Result<RssFeed, RssError>`（RSS 2.0 `channel/item` 与 Atom `feed/entry` 最小子集；字段：`title`、`link`、`pub_date`、`enclosure url/type/length`、`guid`；单文档 ≤ 8 MiB、深度 ≤ 32、条目 ≤ 10_000；畸形输入返回错误不 panic，proptest 覆盖）。
  - 数据模型：`RssFeedConfig { id, url, name, enabled, refresh_interval: Duration /* 5 min..24 h，默认 30 min */ }`、`RssRule { id, name, enabled, feed_ids: Vec<u64> /* 空=全部 */, must_contain: Vec<String>, must_not_contain: Vec<String>, category: Option<String>, save_path: Option<PathBuf>, add_tags: Vec<String>, start_paused: bool }`、`RssItem { feed_id, guid, title, link, torrent_url: Option<String>, published: Option<i64> }`。
  - `Session`：`set_rss_feeds`、`set_rss_rules`、`rss_items(feed_id) -> Vec<RssItem>`、`refresh_rss(feed_id: Option<u64>)`（手动刷新，立即抓取并返回新增条目数）、`rss_download(item)`（手动下载某条）；调度任务按 `refresh_interval` 周期抓取（HTTP 30 s 超时、10 MiB 上限、仅 http/https、遵守已有 SSRF 防护策略：默认拒绝私有地址，测试显式放行）。
  - 去重：按 `torrent_url` 与（下载成功后）info hash 记录历史（`rss_history.json`，上限 20_000 条，FIFO 淘汰）；已下载条目不再自动下载；同一 GUID 不重复展示。
  - 自动下载：条目匹配启用规则 → 用现有 `fetch_torrent_url` + `add_torrent_with_options` 添加（应用规则的类别/保存路径/标签/暂停）；下载失败记录到日志与条目状态，不无限重试（每条目最多 3 次，间隔递增）。
  - UI：RSS 面板（订阅列表、条目列表、规则编辑、手动刷新/下载、错误提示），条目列表虚拟化。
- [ ] **Step 1: 写失败测试**
  1. `src/session/rss.rs` 单元测试：RSS 2.0/Atom 解析、缺字段容忍、超限与畸形输入（proptest）。
  2. `tests/m6_rss.rs`：`matching_item_is_downloaded_once`、`non_matching_item_is_ignored`、`refresh_interval_is_respected`、`manual_refresh_and_download_work`、`duplicate_item_is_not_redownloaded_after_restart`、`feed_error_is_reported_and_retried_later`。
- [ ] **Step 2: 实现解析、调度与去重**
- [ ] **Step 3: 实现 UI 面板**
- [ ] **Step 4: 运行测试并修复**
- [ ] **Step 5: 提交**（`git commit -m "feat(session,ui): RSS 订阅、规则与自动下载"`）

---

### Task 4: 搜索

**Files:**
- Create: `src/session/search.rs`
- Create: `search/plugins/example-rss.json`、`search/plugins/example-json.json`（示例插件，指向本地/自建索引）
- Modify: `src/session/mod.rs`、`src/session/client.rs`
- Modify: `src/ui/app.rs`、`src/ui/dialogs.rs`、`src/ui/strings.rs`
- Create: `tests/m6_search.rs`

**Interfaces:**
- Produces:
  - 插件描述（JSON）：`{ "name", "url": "https://host/search?q={query}&c={category}", "kind": "rss" | "json", "categories": ["all", "movies", ...], "fields": { "title": "$.title", "size": "$.size", "seeders": "$.seeders", "leechers": "$.leechers", "magnet": "$.magnet", "torrent_url": "$.download" } /* 仅 kind=json */ }`；`{query}`/`{category}` 百分号编码；插件文件 ≤ 64 KiB、字段映射 ≤ 32 项。
  - `search::SearchEngine`：`load_plugins(dir) -> Result<Vec<SearchPlugin>, SearchError>`（目录不存在时返回空列表并记录日志）、`search(plugin_name, query, category) -> Result<Vec<SearchResult>, SearchError>`（并发 ≤ 4、每插件 30 s 超时、响应 ≤ 8 MiB、结果 ≤ 1000 条）；JSON 字段映射用自实现的点路径读取（不支持完整 JSONPath）。
  - `SearchResult { title, size: Option<u64>, seeders: Option<u32>, leechers: Option<u32>, magnet: Option<String>, torrent_url: Option<String>, source: String }`。
  - `Session`：`search_plugins() -> Vec<SearchPluginInfo>`、`search(plugin, query, category) -> Result<Vec<SearchResult>, SessionError>`、`add_search_result(result, options)`（磁力走 `add_magnet_with_options`，URL 走 `add_torrent_url`）；搜索在引擎侧执行，UI 通过命令 + oneshot 回执异步取结果。
  - UI：搜索对话框（插件下拉、分类下拉、关键字输入、结果虚拟化表格、列：名称/大小/种子/下载/来源、"添加"按钮、错误提示）；明确标注"不支持 HTML 抓取型站点"。
- [ ] **Step 1: 写失败测试**：`plugins_are_loaded_and_validated`（非法 JSON/缺字段被跳过并记录）、`rss_plugin_parses_results`、`json_plugin_maps_fields`、`search_timeout_and_oversize_are_errors`、`search_result_can_be_added_to_session`（本地服务器）。
- [ ] **Step 2: 实现插件框架与执行**
- [ ] **Step 3: 实现 UI**
- [ ] **Step 4: 运行测试并修复**
- [ ] **Step 5: 提交**（`git commit -m "feat(session,ui): 搜索插件框架（RSS/JSON）与搜索对话框"`）

---

### Task 5: 带宽调度与替代限速

**Files:**
- Create: `src/session/scheduler.rs`
- Modify: `src/session/mod.rs`、`src/session/client.rs`、`src/session/store.rs`
- Modify: `src/ui/app.rs`、`src/ui/dialogs.rs`、`src/ui/tray.rs`、`src/ui/strings.rs`
- Create: `tests/m6_bandwidth.rs`

**Interfaces:**
- Produces:
  - `pub struct ScheduleEntry { pub days: [bool; 7] /* 周一..周日 */, pub start: String /* "HH:MM" */, pub end: String /* "HH:MM"，可跨零点 */, pub download_limit: Option<u64>, pub upload_limit: Option<u64>, pub use_alt_limits: bool }`；`pub struct BandwidthSchedule { pub enabled: bool, pub entries: Vec<ScheduleEntry> }`（持久化在 `config.toml` 的 `schedule` 表，`#[serde(default)]`）。
  - `SessionConfig` 新增 `alt_download_limit: Option<u64>`、`alt_upload_limit: Option<u64>`、`alt_limits_enabled: bool`、`schedule: BandwidthSchedule`。
  - `Session`：`set_alt_limits(enabled: bool)`、`toggle_alt_limits()`、`alt_limits_enabled() -> bool`；调度器每秒求值一次当前时段，命中则应用该条目的限速/替代限速，未命中则恢复用户设置的常规限速；切换瞬间通过现有 `set_download_limit`/`set_upload_limit` 生效并广播状态。
  - 跨零点与夏令时：按本地时区 `chrono::Local` 计算，跨零点条目视为"start 当天到 end 次日"。
  - UI：设置"带宽调度"分区（条目表格 + 新建/编辑/删除）、工具栏与托盘菜单"替代限速"开关、状态栏在替代限速生效时显示醒目标记。
- [ ] **Step 1: 写失败测试**：`schedule_applies_limits_inside_window`、`window_across_midnight`、`days_filter`、`alt_limits_toggle_switches_immediately`、`schedule_disabled_restores_user_limits`（用可注入的"当前时间"接口，避免依赖真实时钟）。
- [ ] **Step 2: 实现调度器与配置**
- [ ] **Step 3: 实现 UI 与托盘入口**
- [ ] **Step 4: 运行测试并修复**
- [ ] **Step 5: 提交**（`git commit -m "feat(session,ui): 带宽调度与替代限速"`）

---

### Task 6: 种子制作

**Files:**
- Create: `src/metainfo/create.rs`、`src/metainfo/create_tests.rs`
- Modify: `src/metainfo/mod.rs`
- Modify: `src/session/client.rs`、`src/session/mod.rs`
- Modify: `src/ui/dialogs.rs`、`src/ui/app.rs`、`src/ui/strings.rs`
- Create: `tests/m6_create.rs`

**Interfaces:**
- Produces:
  - `metainfo::create`：
    - `pub enum TorrentVersion { V1, Hybrid, V2 }`
    - `pub struct CreateOptions { pub piece_length: u32 /* 2 的幂，16 KiB..=32 MiB */, pub private: bool, pub trackers: Vec<String>, pub web_seeds: Vec<String>, pub comment: Option<String>, pub created_by: String, pub source: Option<String>, pub version: TorrentVersion }`
    - `pub fn create_torrent(root: &Path, files: &[(PathBuf /* 相对路径 */, u64 /* 长度 */)], options: &CreateOptions, progress: &mut dyn FnMut(u64, u64)) -> Result<Vec<u8>, MetainfoError>`：按文件顺序计算 v1 分片 SHA-1；v2 计算每文件 16 KiB 块 SHA-256 与 Merkle 根（`pieces root`）及 `piece_layers`；hybrid 同时写入 v1 字段与 v2 `file tree`/`meta version`/`piece layers`（padding 文件按 BEP 52 生成）。路径逐段校验（拒绝绝对路径、`..`、空段、保留设备名）。
    - `pub fn suggest_piece_length(total_length: u64) -> u32`（目标分片数 ≤ 1000~2000，2 的幂）。
  - `SessionClient::create_torrent(root, files, options) -> oneshot::Receiver<Result<CreatedTorrent, SessionError>>`（引擎侧 `spawn_blocking` 执行，返回 bencode 字节、建议文件名、info hash v1/v2）；`CreatedTorrent { bytes, suggested_name, info_hash_v1: Option<String>, info_hash_v2: Option<String> }`。
  - UI：种子制作对话框（选择文件/目录、版本、piece length、tracker、web seed、私有标志、注释、进度条、"保存 .torrent"与"保存并加入会话"）。
- [ ] **Step 1: 写失败测试**
  1. `src/metainfo/create_tests.rs`：`v1_created_torrent_parses_and_matches_info_hash`、`v2_piece_layers_are_consistent`、`hybrid_contains_both_v1_and_v2_fields`、`piece_length_must_be_power_of_two`、`path_validation_rejects_traversal`、`progress_is_monotonic`。
  2. `tests/m6_create.rs`：`created_torrent_can_be_added_and_seeded`（制作 → 加入会话 → 本地 leecher 下载完成且内容一致）、`created_v2_torrent_is_downloadable_by_v2_peer`（依赖 M5 Task 8/9）。
- [ ] **Step 2: 实现制作逻辑**
- [ ] **Step 3: 实现命令通道与 UI**
- [ ] **Step 4: 运行测试并修复**
- [ ] **Step 5: 提交**（`git commit -m "feat(metainfo,session,ui): 种子制作（v1/hybrid/v2）"`）

---

### Task 7: 日志与统计

**Files:**
- Create: `src/session/log.rs`、`src/session/stats.rs`
- Modify: `src/session/mod.rs`、`src/session/torrent.rs`、`src/session/client.rs`、`src/session/store.rs`、`src/session/details.rs`
- Modify: `src/ui/app.rs`、`src/ui/dialogs.rs`、`src/ui/details.rs`、`src/ui/strings.rs`
- Create: `tests/m6_log_stats.rs`

**Interfaces:**
- Produces:
  - `session::log`：
    - `pub enum LogLevel { Debug, Info, Warn, Error }`、`pub struct LogEntry { pub id: u64, pub ts_ms: i64, pub level: LogLevel, pub target: &'static str, pub torrent: Option<TorrentId>, pub message: String }`
    - 环形缓冲（容量 10_000）+ 可选文件输出（`logs/rust_torrent.log`，单文件 10 MiB × 3 轮转）；`Session::logs(since_id: u64, min_level) -> Vec<LogEntry>`、`Session::set_log_level`、`SessionConfig.log_to_file: bool`、`log_level: LogLevel`。
    - 埋点：任务状态迁移、tracker 通告结果、peer 连接/断开、磁盘错误、命令失败、DHT/端口映射状态变化（复用现有 `SessionEvent` 产生点，不新增事件类型）。
    - 单条消息 ≤ 4096 字节，超长截断并标记。
  - `session::stats`：
    - 每任务累计（写入 resume）：`uploaded`、`downloaded`、`seeding_seconds`、`completed_count`、`last_completed_at`；全局（`stats.json`）：`session_downloaded`、`session_uploaded`、`total_uptime_seconds`、`torrents_added`、`torrents_completed`。
    - `Session::stats() -> SessionStats`、`TorrentStatus` 暴露 `seeding_seconds`/`completed_count`；快照聚合全局速率与连接数（已有）。
  - UI：日志面板（级别过滤、关键字过滤、按任务过滤、虚拟化列表、导出为文本）、统计对话框（全局累计 + 每任务表格 + 简易柱状图用 `egui::Painter` 绘制，不引入图表库）。
- [ ] **Step 1: 写失败测试**：`log_ring_buffer_evicts_oldest_and_supports_since_id`、`log_message_is_truncated`、`log_file_rotates_at_size_limit`、`stats_accumulate_and_persist_across_restart`、`per_task_seeding_seconds_increases_only_while_seeding`、`stats_export_matches_accumulated_values`。
- [ ] **Step 2: 实现日志与统计**
- [ ] **Step 3: 实现 UI 面板**
- [ ] **Step 4: 运行测试并修复**
- [ ] **Step 5: 提交**（`git commit -m "feat(session,ui): 结构化日志、累计统计与导出"`）

---

### Task 8: 多语言（i18n）

**Files:**
- Create: `src/ui/i18n.rs`、`src/ui/locales/zh-CN.toml`、`src/ui/locales/en-US.toml`
- Modify: `src/ui/strings.rs`（改为键查找）、`src/ui/mod.rs`、`src/ui/app.rs`、`src/ui/dialogs.rs`、`src/ui/format.rs`、`src/ui/details.rs`、`src/ui/table.rs`、`src/ui/tray.rs`
- Create: `tests/m6_i18n.rs`

**Interfaces:**
- Produces:
  - `ui::i18n`：`pub enum Language { ZhCn, EnUs }`（`from_tag(&str)`、`tag()`）、`pub fn set_language(Language)`、`pub fn current() -> Language`、`pub fn t(key: &str) -> String`（当前语言缺失时回退中文并记录一次警告）、`pub fn keys() -> &'static [&'static str]`。
  - 资源：`locales/zh-CN.toml` 与 `locales/en-US.toml` 通过 `include_str!` 内嵌，启动时解析为 `HashMap<String, String>`（值 ≤ 4096 字节、键集合在启动时校验一次）。
  - `src/ui/strings.rs`：保留现有常量名作为**键**（`pub const TOOLBAR_START: &str = "toolbar.start";`），所有使用点改为 `t(strings::TOOLBAR_START)`；动态文案函数（`add_failed(&str)` 等）改为 `format!("{}: {err}", t("dialog.add_failed"))`。
  - 语言选择：设置对话框"界面语言"下拉；持久化到 UI 侧配置（`ui.toml` 或复用 `config.toml` 的 `ui_language`）；`RUST_TORRENT_LANG` 环境变量优先。
  - 数值/日期格式：`format.rs` 的速率、大小、ETA 保持语言无关；统计与日志时间戳按语言格式化。
- [ ] **Step 1: 写失败测试**：`zh_and_en_key_sets_are_identical`、`missing_key_falls_back_to_chinese`、`language_switch_changes_rendered_text`（无头渲染断言两种语言下工具栏文案不同且不 panic）、`env_var_overrides_config`。
- [ ] **Step 2: 迁移 `strings.rs` 与全部使用点**（机械迁移，保持键名与中文语义不变）
- [ ] **Step 3: 实现语言切换与持久化**
- [ ] **Step 4: 运行测试并修复**（`cargo test --lib ui`、`cargo test --test m6_i18n`、`cargo test --all-targets`）
- [ ] **Step 5: 提交**（`git commit -m "feat(ui): 多语言（中文/英文）与语言切换"`）

---

### Task 9: M6 验收测试与验收清单

**Files:**
- Create: `tests/m6_acceptance.rs`
- Create: `docs/acceptance/m6-manual-checklist.md`
- Modify: 视修复需要修改源码/测试

**Interfaces:**
- Produces:
  - `tests/m6_acceptance.rs::m6_acceptance_flow_through_client`：综合流程——添加任务并设置类别/标签 → 自动管理规则对后续任务生效 → RSS 本地源按规则自动下载并去重 → 搜索插件（本地）返回结果并加入会话 → 带宽调度在窗口内生效、窗口外恢复、替代限速可切换 → 制作 v1/hybrid/v2 种子并加入会话、由本地 leecher 下载完成 → 日志与统计可查询并导出 → 切换语言后无头渲染正常 → 删除任务清理。
  - `docs/acceptance/m6-manual-checklist.md`：构建/运行/测试命令；自动化记录（实际通过数、零警告）；手动验收项（真实 RSS 源、真实搜索站点、时段调度体感、种子制作后与 qBittorrent 互操作、英文界面完整性）；"未验证项与遗留事项"如实记录；不宣称"已对标"。
- [ ] **Step 1: 编写验收测试与清单文档**
- [ ] **Step 2: 运行完整验证并修复问题**（`cargo test --all-targets`、`cargo build`，零警告）
- [ ] **Step 3: 如实填写验证记录**
- [ ] **Step 4: 提交**

```powershell
git add tests/m6_acceptance.rs docs/acceptance/m6-manual-checklist.md
git add -u
git commit -m "test(m6): 高级功能验收测试与手动验收清单"
```

---

## 后续计划

M6 完成后进入 M7 WebUI 与接口（`docs/superpowers/plans/2026-12-16-m7-webui-api.md`）：兼容 qBittorrent WebUI API v2 的 HTTP API、Web 前端、无头/CLI 模式。M6 明确不做/延后的项：HTML 抓取型搜索插件、更多语言包、标签层级、统计图表高级交互、跨设备同步。
