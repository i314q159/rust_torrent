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
| M6 高级功能 | 类别/标签与自动管理、RSS、搜索、带宽调度、种子制作、日志/统计、i18n | 进行中（见第 3 节） |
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
| Task 1 类别与标签 | ✅ `session/meta.rs` 校验/规范化 | ✅ 本次完成 | ⬜ 待做 | ✅ `tests/m6_categories.rs`（5/5） |
| Task 2 自动管理规则 | ✅ `session/meta.rs` `AutoRule`/`RuleContext`/通配符匹配 | ✅ 本次完成 | ⬜ 待做 | ✅ `tests/m6_rules.rs`（5/5） |
| Task 3 RSS 订阅与自动下载 | ✅ `session/rss.rs` 解析/配置/规则匹配/抓取(`fetch_feed`)/历史(`RssHistory`)/`first_matching_rule` | ⬜ 拉取调度/自动下载/会话命令/持久化接线 | ⬜ RSS 面板 | ⬜ `tests/m6_rss.rs` |
| Task 4 搜索 | ✅ `session/search.rs` 插件框架 + `search/plugins/example-*.json` | ⬜ 会话集成/客户端命令 | ⬜ 搜索对话框 | ⬜ `tests/m6_search.rs` |
| Task 5 带宽调度与替代限速 | ✅ `session/scheduler.rs` 时段校验/跨零点/`ResolvedLimits` | ⬜ 配置字段/调度任务/替代限速/客户端命令 | ⬜ 设置分区/工具栏与托盘开关/状态栏标记 | ⬜ `tests/m6_bandwidth.rs` |
| Task 6 种子制作 | ✅ `metainfo/create.rs`（v1/hybrid/v2） | ⬜ `SessionClient::create_torrent`/`add_torrent_bytes` | ⬜ 制作对话框 | 部分：`tests/m6_create.rs` 模块侧 3 项通过，端到端待补 |
| Task 7 日志与统计 | ✅ `session/log.rs`（环形缓冲/文件轮转/`LogService`）、`session/stats.rs`（`TaskStats`/`GlobalStats`/`SessionStats`/文本与 CSV 导出） | ⬜ Session 埋点/累计/持久化/客户端命令 | ⬜ 日志面板/统计对话框 | ⬜ `tests/m6_log_stats.rs` |
| Task 8 多语言 | ✅ `ui/i18n.rs` 运行时 + `ui/locales/zh-CN.toml`/`en-US.toml`（261 键资源） | — | ⬜ `strings.rs` 常量键迁移/使用点 `t()`/语言设置与持久化 | ⬜ `tests/m6_i18n.rs` |
| Task 9 验收 | — | — | — | ⬜ `tests/m6_acceptance.rs` + `docs/acceptance/m6-manual-checklist.md` |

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

1. **会话层补齐**：Task 5 带宽调度/替代限速 → Task 3 RSS 会话集成 → Task 4 搜索会话集成 → Task 6 create 命令通道 → Task 7 日志/统计会话集成，并补齐 `tests/m6_bandwidth.rs`、`tests/m6_rss.rs`、`tests/m6_search.rs`、`tests/m6_log_stats.rs` 与 `tests/m6_create.rs` 端到端用例。
2. **UI 层（可蜂群并行）**：Task 1 类别/标签过滤与列/右键批量；Task 2 自动规则设置；Task 3 RSS 面板；Task 4 搜索对话框；Task 5 调度设置 + 替代限速入口；Task 6 种子制作对话框；Task 7 日志面板与统计对话框。
3. **Task 8 i18n 迁移**：`strings.rs` 常量改为键、全部使用点改 `t()`、语言切换与持久化、`tests/m6_i18n.rs`。
4. **Task 9 验收**：`tests/m6_acceptance.rs`、`docs/acceptance/m6-manual-checklist.md`；全量 `cargo test --all-targets`、零警告。
5. **M7 WebUI API**：按 `docs/superpowers/plans/2026-12-16-m7-webui-api.md` 推进。

## 7. 关键约束（保持遵守）

- 从零实现，不引入现成 BT 引擎；新依赖仅限计划已列基础库。
- 非测试代码不使用 `unwrap`/`expect`；不可信输入解析不 panic。
- 自动化测试只访问 `127.0.0.1` 本地服务器，不访问外网。
- `ui → session → 内核模块` 单向依赖。
- `ResumeData` 只追加字段且 `#[serde(default)]`，旧版本文件可读。
- 保持 M0–M5 既有行为与测试；编译/测试零警告。
- UI 仅参考 qBittorrent 布局，不复制其 C++ 代码或素材。
