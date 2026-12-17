# rust_torrent 项目进度

> 更新时间：2026-12-17
> 分支：main（推送目标 origin/main）
> 详细任务分解见 `docs/superpowers/plans/`；本文件记录里程碑与任务的当前实际状态。

## 1. 里程碑总览

| 里程碑 | 内容 | 状态 |
| --- | --- | --- |
| M0 基础 | 工程骨架、bencode、metainfo、存储、tracker、peer 协议基础 | 已完成 |
| M1 下载 | 分片选择、peer 连接、下载闭环 | 已完成 |
| M2 做种与续传 | 上传、resume 持久化与恢复 | 已完成 |
| M3 磁力与 DHT | 磁力元数据交换、DHT 路由与 peer 发现、PEX | 已完成 |
| M4 桌面 MVP | egui 桌面端、托盘、设置、详情、验收测试 | 已完成（`docs/acceptance/m4-manual-checklist.md`） |
| M5 协议补齐 | 握手扩展/入站、uTP、MSE/PE、LSD、IP 过滤、代理、端口映射、web seed、v2/hybrid、DHT 自动发现 | 主体已落地；M5 验收清单与计划勾选待补 |
| M6 高级功能 | 类别/标签与自动管理、RSS、搜索、带宽调度、种子制作、日志/统计、i18n | 会话层与自动化已落地；RSS/搜索/种子制作/日志统计的 UI 面板待补（见第 3 节与第 8 节） |
| M7 WebUI API | 兼容 qBittorrent WebUI API v2 的 HTTP API、Web 前端、无头/CLI | 未开始（计划：`docs/superpowers/plans/2026-12-16-m7-webui-api.md`） |

## 2. 近期完成的提交

- `ab6e12b` feat(ui): qBittorrent 风格重构——菜单栏/工具栏/侧栏/页签/状态栏/详情/对话框居中
- `206d252` feat(session,ui): DHT 自动发现接入（含 `tests/m5_dht.rs`）、RSS 抓取与历史辅助、`LogService` 与 `SessionStats` 导出辅助、本地测试 HTTP/RSS/搜索 JSON 服务器辅助、表格列宽拖拽
- `fe349fa` fix(ui): 表格列宽拖拽改为 Excel 风格并保证表头完整显示
- `6b0e5fd` feat(session): `ResumeData` 增加 category/tags 字段与全局类别管理（categories.json）
- 本次提交：M6 Task 1 类别/标签与 Task 2 自动管理规则的**会话层集成**（`src/session/mod.rs`、`store.rs`、`client.rs`、`details.rs`）及集成测试 `tests/m6_categories.rs`、`tests/m6_rules.rs`

## 3. M6 分任务状态

| 任务 | 模块层 | 会话层 | UI 层 | 自动化测试 |
| --- | --- | --- | --- | --- |
| Task 1 类别与标签 | ✅ `session/meta.rs` 校验/规范化 | ✅ 类别/标签命令 + `categories.json`/resume 持久化（`f43ece6`） | ✅ 过滤栏/表格列/右键批量（`647ccc2`） | ✅ `tests/m6_categories.rs`（5/5） |
| Task 2 自动管理规则 | ✅ `session/meta.rs` `AutoRule`/`RuleContext`/通配符匹配 | ✅ 添加时应用 + `apply_auto_rules_to_existing` + `rules.json`（`f43ece6`） | ✅ 设置“自动管理”分区（`647ccc2`） | ✅ `tests/m6_rules.rs`（5/5） |
| Task 3 RSS 订阅与自动下载 | ✅ `session/rss.rs` 解析/配置/规则匹配/抓取(`fetch_feed`)/历史(`RssHistory`)/`first_matching_rule` | ✅ 调度抓取/自动下载/去重/会话命令/持久化（`fc3a06a`、`3905052`） | ⬜ 仅“RSS”页签占位，订阅/条目/规则面板未做 | ✅ `tests/m6_rss.rs`（10/10） |
| Task 4 搜索 | ✅ `session/search.rs` 插件框架 + `search/plugins/example-*.json` | ✅ 插件加载/执行/结果加入会话命令（`ccef22c`） | ⬜ 搜索对话框未做 | ✅ `tests/m6_search.rs`（5/5） |
| Task 5 带宽调度与替代限速 | ✅ `session/scheduler.rs` 时段校验/跨零点/`ResolvedLimits` | ✅ 配置字段/调度任务/替代限速/客户端命令（`5b047a6`、`ccef22c`） | ✅ 设置分区/托盘开关/状态栏标记（`647ccc2`） | ✅ `tests/m6_bandwidth.rs`（6/6） |
| Task 6 种子制作 | ✅ `metainfo/create.rs`（v1/hybrid/v2） | ✅ `SessionClient::create_torrent`/`add_torrent_bytes`（`ccef22c`） | ⬜ 制作对话框未做 | 部分：`tests/m6_create.rs` 4 通过 / 1 忽略（v2 peer 互传未接入）；验收用例覆盖 v1 端到端 |
| Task 7 日志与统计 | ✅ `session/log.rs`（环形缓冲/文件轮转/`LogService`）、`session/stats.rs`（`TaskStats`/`GlobalStats`/`SessionStats`/文本与 CSV 导出） | ✅ 埋点/累计/持久化/客户端命令（`ccef22c`） | ⬜ 日志面板/统计对话框未做 | ✅ `tests/m6_log_stats.rs`（6/6） |
| Task 8 多语言 | ✅ `ui/i18n.rs` 运行时 + `ui/locales/zh-CN.toml`/`en-US.toml`（261 键资源） | — | ✅ 文案键化/`t()`/语言设置与持久化（`911b21b`） | ✅ `tests/m6_i18n.rs`（6/6） |
| Task 9 验收 | — | — | — | ✅ `tests/m6_acceptance.rs`（1/1）+ `docs/acceptance/m6-manual-checklist.md` |

### 本次完成的会话层细节（Task 1 + Task 2）

- `ResumeData`：追加 `category`/`tags`（`#[serde(default)]`），`RESUME_VERSION = 3`，兼容旧版本 1/2 读取。
- `TorrentStatus`/`TorrentDetails`：新增 `category: Option<String>`、`tags: Vec<String>`；`AddTorrentOptions` 新增 `category`/`tags`。
- 持久化：`Persistence` 支持 `categories.json` 与 `rules.json` 原子读写，`Session::open` 加载并记录损坏错误。
- `Session`：`set_category`、`add_tags`、`remove_tags`、`set_categories`、`categories`、`tags`、`set_auto_rules`、`auto_rules`、`apply_auto_rules_to_existing`；添加任务时按 `id` 升序应用首条匹配规则。
- `SessionSnapshot`：新增 `categories`、`tags`、`auto_rules`。
- `SessionClient`：对应 `set_category`/`add_tags`/`remove_tags`/`set_categories`/`set_auto_rules`/`apply_auto_rules` 命令。

## 4. 验证记录（2026-12-17，本次提交前）

- `cargo check --all-targets`：通过，零编译警告。
- `cargo test --lib`：767 passed / 0 failed。
- `cargo test --test m6_categories --test m6_rules`：10 passed / 0 failed（5 + 5）。
- 既有 M0–M5 集成测试保持原有行为与通过状态。

## 5. 蜂群（Workflow）状态

- 工作流 `m6-session-swarm`（run `wf_2e7b0cdb-70b`）已按用户要求停止，当前无运行中的后台蜂群任务。
- **Prep 阶段（3 个并行 agent）已完成**，成果已并入 `206d252`：RSS 抓取/历史辅助、`LogService`/`SessionStats` 辅助、`tests/common/mod.rs` 本地 HTTP/RSS/Atom/搜索 JSON 服务器辅助。
- **Integrate 阶段**：S1（类别/标签 + 自动规则）完成并随本次提交落地；S2（带宽调度）、S3（RSS + 搜索）、S4（种子制作命令 + 日志/统计）与 Verify 未运行。
- 恢复运行所需信息：脚本 `m6-session-swarm-wf_2e7b0cdb-70b.js`，run id `wf_2e7b0cdb-70b`（Prep 结果已缓存，可从 S2 继续）。

## 6. 下一步建议

1. **M7 WebUI API**（`docs/superpowers/plans/2026-12-16-m7-webui-api.md`）：按计划 Task 1→10 推进——HTTP 服务基础与生命周期 → 认证与安全 → `app` 分组 → `torrents` 只读端点 → `torrents` 写端点 → `sync` 增量同步 → `transfer` 分组 → Web 前端 → 无头/CLI 模式 → 兼容范围文档与第三方冒烟。优先落地只读链路（`app`/`torrents` 只读/`transfer`）与认证，再补写端点；兼容范围按计划要求在文档中逐条列明，不用“已实现”代替“已兼容”。
2. **补齐 M6 剩余 UI 面板**（会话层命令已就绪，UI 只消费快照与事件）：Task 3 RSS 面板（订阅/条目/规则/手动刷新与下载）；Task 4 搜索对话框（插件/分类/关键字/结果表/一键添加）；Task 6 种子制作对话框（文件选择/版本/分片长度/tracker/web seed/私有标志/进度/保存或保存并加入）；Task 7 日志面板与统计对话框（级别/关键字过滤与导出）。
3. **M6 遗留**：会话层接入 BEP 52 的 v2 握手与 v2 分片传输，解除 `tests/m6_create.rs::created_v2_torrent_is_downloadable_by_v2_peer` 的 `#[ignore]`；M7 的 HTTP API 需要复用同一批会话能力，新增能力仍应落在 `session` 层并经 `SessionClient` 暴露。
4. **验收清单维护**：按 `docs/acceptance/m6-manual-checklist.md` 第 4 节逐条执行手动验收（真实 RSS 源、真实搜索站点、时段调度体感、与 qBittorrent 互操作、英文界面完整性、日志/统计面板）并回填勾选状态；兼容范围以逐项清单为准。
5. **保持既有约束**：单 Cargo package、`ui → session → 内核模块` 单向依赖、不引入计划外依赖、编译与测试零警告、自动化测试只访问 `127.0.0.1`。

## 7. 关键约束（保持遵守）

- 从零实现，不引入现成 BT 引擎；新依赖仅限计划已列基础库。
- 非测试代码不使用 `unwrap`/`expect`；不可信输入解析不 panic。
- 自动化测试只访问 `127.0.0.1` 本地服务器，不访问外网。
- `ui → session → 内核模块` 单向依赖。
- `ResumeData` 只追加字段且 `#[serde(default)]`，旧版本文件可读。
- 保持 M0–M5 既有行为与测试；编译/测试零警告。
- UI 仅参考 qBittorrent 布局，不复制其 C++ 代码或素材。

## 8. M6 Task 9 验收完成情况（2026-12-17）

### 交付物

- 新增 `tests/m6_acceptance.rs`：综合流程用例 `m6_acceptance_flow_through_client`，全部经 `SessionClient` 命令 + 快照驱动（不调用会话内部私有 API），覆盖“类别/标签 → 自动管理规则 → RSS 自动下载与去重 → 本地搜索插件与加入会话 → 带宽调度窗口内/窗口外与替代限速 → 制作 v1/hybrid/v2 并加入会话（v1 由本地 leecher 下载完成且内容一致）→ 日志与统计查询与导出 → 语言切换后无头渲染 → 删除任务并清理”。全部网络交互只指向 `127.0.0.1` 本地服务器；调度时间由 `Session::set_schedule_time_for_tests` 注入固定值。
- 新增 `docs/acceptance/m6-manual-checklist.md`：构建/运行/测试命令（Windows PowerShell）、本次自动验证记录、逐任务自动化清单、6 项手动验收项（真实 RSS 源、真实搜索站点、时段调度体感、与 qBittorrent 互操作、英文界面完整性、日志与统计面板）、未验证项与遗留事项与结论（不宣称“已对标 qBittorrent”）。
- 更新本文件第 3 节任务状态表与第 6 节下一步建议（M7 推进）。

### 本次验证记录（实际输出）

| 命令 | 结果 |
| --- | --- |
| `cargo test --test m6_acceptance` | 1 passed / 0 failed（`m6_acceptance_flow_through_client`，连续 4 次运行稳定） |
| `cargo test --lib` | 800 passed / 0 failed / 0 ignored |
| `cargo test --all-targets` | 28 个测试目标全绿：905 passed / 0 failed / 1 ignored（忽略项为 v2 peer 互传用例） |
| `cargo check --all-targets` | 零警告 |

### 验收测试暴露的实现事实（未修改既有行为）

- 全局统计的 `downloaded` 口径为“已拥有字节”：校验通过的既有数据同样计入（BF-PS-05），因此混合场景下全局累计值会大于本次实际从网络下载的字节数。验收用例按此口径断言，既有 `tests/m6_log_stats.rs` 行为不变。
- 会话层尚未接入 BEP 52 的 v2 握手与 v2 分片传输，v2-only 种子无法与 v2 peer 互传；`tests/m6_create.rs` 中该用例仍保持 `#[ignore]`。hybrid/v2 的分片级正确性由存储层用例（`tests/m6_create.rs` 模块侧）覆盖。
