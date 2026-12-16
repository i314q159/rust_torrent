# M4 桌面端 MVP 验收清单（自动化结果与手动检查表）

- 日期：2026-12-16
- 环境：Windows 10.0.26300 x64 / PowerShell 7.7.1 / cargo 1.99.1 / rustc 1.99.1 / debug 构建
- 基线：提交 `6cd66a2`（M4 Task 1–8 已完成）；本文件与 `tests/m4_acceptance.rs` 由 Task 9 引入
- 最终复审修复：在提交 `99274d1` 之上完成一轮最终复审修复（代际门控 `set_metadata`、`add_torrent_with_options` 原子查重、优先级落盘失败恢复任务、删除持久化/数据文件独立清理、添加对话框重开保留在途回执并 surface 失败、快照更新/过滤裁剪选择、单实例按数据目录隔离与转发总时限、添加对话框文件列表虚拟化、Failed 任务可重试、`max_connections` 上限集成测试），并重跑全部自动化验证
- 范围：M4 桌面端 MVP（引擎 M4 能力 + egui 桌面界面 + 托盘/最小化/单实例/用户确认后的注册表关联）

> 重要声明：本次自动执行**未启动 GUI 进程、未操作真实窗口/系统托盘/注册表、未访问公网**。
> 第 4 节手动验收项均未由人工执行，全部保持未勾选；本清单不宣称“已对标”。

## 1. 构建、运行与测试命令

在仓库根目录（`C:\Users\zjuche\Documents\GitHub\rust_torrent`）的 PowerShell 示例：

```powershell
# 构建 debug 可执行文件
cargo build

# 运行全部自动化测试（debug，零警告）
cargo test

# 仅运行 M4 综合验收测试
cargo test --test m4_acceptance

# 用隔离的数据目录运行桌面端（推荐手动验收时使用，避免读写真实用户数据目录）
$env:RUST_TORRENT_DATA_DIR = Join-Path $env:TEMP "rust_torrent-m4-manual"
New-Item -ItemType Directory -Force -Path $env:RUST_TORRENT_DATA_DIR | Out-Null
cargo run

# 带启动参数运行（单实例转发 / 预填添加对话框）：
cargo run -- "magnet:?xt=urn:btih:<INFO_HASH>"
cargo run -- "C:\path\to\file.torrent"
cargo run -- "https://example.com/file.torrent"

# 手动验收结束后清除隔离数据目录变量（或直接关闭该 PowerShell 会话）
Remove-Item Env:RUST_TORRENT_DATA_DIR
```

说明：

- `RUST_TORRENT_DATA_DIR` 非空时，应用数据目录使用该路径；否则为系统配置目录下的 `rust_torrent`（`src/ui/paths.rs`）。`config.toml`、`torrents/` 与单实例端口文件 `runtime/instance.port` 均位于该数据目录下。
- 应用启动与自动化测试不会写入注册表；注册表写入仅可能发生在设置对话框点击关联按钮并在确认弹窗点击“确认写入”之后。
- 单实例互斥锁名按数据目录派生（`ui::instance::scoped_app_id`）：同一 `RUST_TORRENT_DATA_DIR` 下只运行一个 GUI 实例，第二次 `cargo run -- ...` 会把参数转发给该目录对应的已有主实例后退出；不同 `RUST_TORRENT_DATA_DIR` 的实例互不冲突。参数转发使用自开始起算的总时限（约 3 秒，含重试与单次连接/读写超时）。

## 2. 本次自动验证记录

实际执行的命令与结果（2026-12-16，debug）：

| 命令 | 结果 |
| --- | --- |
| `cargo test` | 退出码 0；全部通过：**324 passed / 0 failed / 0 ignored**；无编译或测试警告 |
| `cargo build` | 退出码 0；`Finished dev profile [unoptimized + debuginfo] target(s)`；无警告 |

`cargo test` 明细（取自实际输出）：

| 测试目标 | 通过数 | 失败数 | 输出显示用时 |
| --- | --- | --- | --- |
| 单元测试 `src/lib.rs`（含引擎与 `ui` 无头/纯逻辑测试） | 292 | 0 | 1.12 s |
| 单元测试 `src/main.rs` | 0 | 0 | 0.00 s |
| `tests/m0_acceptance.rs` | 1 | 0 | 0.00 s |
| `tests/m1_download.rs` | 2 | 0 | 0.04 s |
| `tests/m2_resume.rs` | 5 | 0 | 3.30 s |
| `tests/m2_upload.rs` | 1 | 0 | 0.04 s |
| `tests/m3_magnet.rs` | 6 | 0 | 6.06 s |
| `tests/m3_pex.rs` | 1 | 0 | 0.04 s |
| `tests/m4_acceptance.rs` | 1 | 0 | 1.03 s |
| `tests/m4_commands.rs` | 4 | 0 | 1.30 s |
| `tests/m4_connections.rs` | 1 | 0 | 0.03 s |
| `tests/m4_details.rs` | 4 | 0 | 2.27 s |
| `tests/m4_priority.rs` | 3 | 0 | 0.13 s |
| `tests/m4_remove.rs` | 3 | 0 | 0.05 s |
| Doc-tests | 0 | 0 | 0.00 s |
| **合计** | **324**（lib 292 + 集成 32） | **0** | — |

> 最终复审修复后已重新执行 `cargo clean -p rust_torrent` 后重建：`cargo build` 重新编译 `rust_torrent` 成功（11.57 s）且零警告；`cargo test` 退出码 0，计数与上表一致（324 passed / 0 failed / 0 ignored，零编译/测试警告），上表用时取自该轮 `cargo test` 输出。

## 3. 引擎与命令通道自动化验收清单（全部已勾选）

以下各项（除特别注明的平台条件编译项外）均由本次 `cargo test` 实际执行并通过（0 failed；引擎/命令通道集成测试仅使用本机回环 `127.0.0.1` tracker/seeder，纯 UI/逻辑单元测试使用内存会话且不访问网络；所有测试均不访问外部网络、不写注册表，带 15 s 等有界超时）。

### 3.1 综合验收测试 `tests/m4_acceptance.rs`

- [x] `m4_acceptance_flow_through_client` — 通过（1.02 s）。覆盖：
  - 3 文件各 32 KiB、`piece_length = 16_384`（共 6 分片）的多文件种子，本地 seeder + 本地 HTTP tracker；
  - `Session::open` 临时数据目录 → `SessionClient::spawn`；默认配置为 `SessionConfig::default()`、无加载错误；
  - 写入临时 `.torrent` 文件并通过 `client.add_torrent_file` + 默认选项（全部 Normal、立即开始）添加任务；
  - 通过 `snapshot_receiver` 等待 `Completed`（15 s 超时），校验状态字段（6/6 分片、总长/已选长度/已下载 98 304 字节），并在 5 s 有界超时内等待匹配的 `Completed` 事件；
  - 校验保存目录 `bundle/part_a.bin`、`part_b.bin`、`part_c.bin` 内容与输入逐字节一致；校验 `client.details` 的文件列表、优先级、`pieces_owned`；
  - `client.pause` 等待快照 `Paused`，再 `client.resume` 等待回到 `Completed`；seeder 请求日志无新增请求，证明恢复时校验通过且不重复下载；
  - `client.set_file_priorities(id, [Normal, Skip, Normal])` 后轮询详情确认文件 1 优先级为 `Skip`；读取 `.resume.json` 原始 JSON 与 `Persistence::load_resume` 均确认 `file_priorities == [2, 0, 2]`；
  - `client.update_config` 修改监听端口/限速/队列/连接数/下载目录/PEX/DHT/托盘等字段，返回规范化配置并持久化到 `config.toml`；
  - `client.remove(id, true)` 后快照中任务消失、详情返回 `None`、任务目录与 3 个数据文件删除、无关的 `keep.txt` 保留、`.torrent` 与 `.resume.json` 持久化文件删除；
  - 释放客户端后重新 `Session::open`：配置保持一致（含 `download_limit`/`upload_limit`），无加载错误，已删除任务不会恢复。

### 3.2 命令通道、URL 添加与错误路径 `tests/m4_commands.rs`（4 项）

- [x] `client_drives_add_pause_resume_remove_and_details` — 通过
- [x] `client_adds_torrent_from_http_url_and_rejects_invalid_responses` — 通过（HTTP URL 添加、超限/404/非法协议、缺失/超限本地文件等错误映射）
- [x] `pex_disabled_prevents_pex_peer_discovery` — 通过（PEX 关闭时不通过 PEX 发现对端）
- [x] `client_captures_load_errors_at_startup` — 通过（启动加载损坏种子错误被客户端捕获）

### 3.3 详情、快照与事件 `tests/m4_details.rs`（4 项）

- [x] `snapshot_watch_details_and_events_track_download` — 通过
- [x] `details_reflect_skipped_file_with_selected_metrics` — 通过
- [x] `failed_torrent_emits_error_event` — 通过
- [x] `resuming_completed_torrent_does_not_emit_duplicate_completed` — 通过

### 3.4 文件优先级 `tests/m4_priority.rs`（3 项）

- [x] `skipped_file_is_not_downloaded_and_absent` — 通过（跳过文件不创建、不请求其专属分片）
- [x] `high_priority_file_is_requested_before_low_priority` — 通过
- [x] `set_file_priorities_persists_and_applies_on_restart` — 通过

### 3.5 删除、删文件与配置持久化 `tests/m4_remove.rs`（3 项）

- [x] `remove_torrent_deletes_files_and_persists` — 通过
- [x] `remove_torrent_without_deleting_keeps_files` — 通过
- [x] `apply_config_clamps_and_persists` — 通过

### 3.6 连接数上限 `tests/m4_connections.rs`（1 项）

- [x] `max_connections_one_caps_peers_and_still_completes_download` — 通过（0.03 s）。`SessionConfig { max_connections: 1, .. }` 下本地 tracker 返回 `[可用 seeder, 第二个仅计数 TCP 监听地址]`：下载全程断言 `status.connected_peers <= 1`，仍由唯一被连接的 seeder 完成全部 4 个分片并写出完整文件（seeder 请求日志非空、文件逐字节一致）；第二个地址的监听器入站连接数为 0，证明超出 `max_connections` 的 peer 地址被截断且从未拨号。

### 3.7 既有 M0–M3 回归（保持通过）

- [x] `tests/m0_acceptance.rs`（1）：`m0_acceptance_torrent_and_magnet`
- [x] `tests/m1_download.rs`（2）：`downloads_single_file_torrent`、`downloads_multi_file_torrent_spanning_piece_boundaries`
- [x] `tests/m2_resume.rs`（5）：`download_limit_bounds_speed`、`pause_stops_download_traffic_and_resume_completes`、`queue_limits_active_downloads`、`restart_restores_resume_progress`、`startup_verification_discards_corrupt_owned_pieces`
- [x] `tests/m2_upload.rs`（1）：`downloads_from_and_uploads_to_peer`
- [x] `tests/m3_magnet.rs`（6）：`magnet_fetches_metadata_and_downloads`、`magnet_without_trackers_fails`、`duplicate_magnet_is_rejected`、`magnet_ignores_poisoned_metadata_from_malicious_peer`、`torrent_serves_metadata_to_peer_with_non_default_id`、`magnet_abandons_peer_stalled_on_wrong_total_size`
- [x] `tests/m3_pex.rs`（1）：`pex_added_peer_is_used_for_download`

### 3.8 UI 无头渲染与纯逻辑（`src/ui` 单元测试，计入 lib 292）

- [x] 无头渲染：`ui::app::tests::headless_render_empty_session_does_not_panic`、`headless_render_with_wake_tasks_does_not_panic`、`headless_render_error_banner_and_toasts`、`headless_render_dialogs_open_does_not_panic`、`headless_render_selected_details_tabs_with_panel`；`ui::details::tests::headless_render_details_tabs`、`headless_render_details_tabs_show_expected_text`、`headless_render_details_empty_states_show_messages`、`headless_render_pieces_many_cells` — 通过。
- [x] 2000 行渲染不阻塞：`ui::app::tests::headless_render_many_torrents`（2000 个任务、多种筛选/排序、3 帧无头渲染，虚拟化保证只渲染可见行）；详情大列表由 `ui::details::tests::headless_render_virtualized_large_lists` 覆盖；添加对话框 2000 个文件的检视列表由 `ui::dialogs::tests::add_dialog_file_list_virtualizes_large_inspection` 覆盖（`show_rows` 虚拟化，测试探针统计实际实例化的文件行数 `> 0` 且 `< 200`，勾选状态与首个文件保持不变）— 通过。
- [x] 命令通道不阻塞：`session::tests::client_actor_serves_commands_while_url_add_is_in_flight`、`client_returns_channel_closed_after_runtime_shutdown`、`try_send_error_maps_full_to_busy_and_closed_to_channel_closed` — 通过。
- [x] 筛选/排序/多选/右键/表格：`ui::state::tests::*`、`ui::table::tests::*`、`ui::app::tests::pointer_click_on_filter_label_switches_filter_and_prunes_hidden_selection`、`snapshot_update_prunes_selection_when_task_leaves_active_filter`（快照更新后任务离开当前过滤视图时同步裁剪选择集/锚点/焦点）、`resume_selected_targets_paused_and_failed_and_actions_dispatch`（工具栏“开始”对 Paused 与 Failed 均发 resume，`TableAction::Resume` 对 Failed 同样生效）等 — 通过。
- [x] 托盘菜单与窗口行为纯逻辑：`ui::tray::tests::menu_ids_map_to_all_tray_actions`、`ui::tray::tests::menu_id_constants_are_unique_and_map_to_actions`、`ui::app::tests::tray_add_action_shows_window_then_opens_add_dialog`、`tray_start_all_and_pause_all_dispatch_commands_to_snapshot`、`close_requested_without_tray_does_not_cancel_close_even_when_close_to_tray`、`tray_quit_sets_quitting_and_does_not_cancel_close`、`start_minimized_hides_on_first_frame_without_startup_input`、`start_minimized_keeps_window_visible_when_startup_input_opens_dialog`、`minimize_to_tray_hides_once_and_restore_is_not_rehidden`、`window_hide_decision_helpers`、`window_store_persists_on_screen_geometry_and_corrects_off_screen`、`real_close_request_flushes_pending_window_geometry` — 通过（仅逻辑/无头，未创建真实托盘图标）。
- [x] 单实例 IPC 与启动参数：`ui::instance::tests::single_instance_forwards_args_and_releases_after_drop`、`token_line_must_match_and_payload_is_json_array`、`parse_startup_args_extracts_magnet_url_and_existing_torrent`、`parse_startup_args_accepts_lowercase_magnet_and_http`、`scoped_app_id_is_deterministic_and_scoped_by_data_dir`（同一目录/词法等价路径映射同一 id，不同目录 id 不同）、`acquire_with_scoped_ids_is_independent_for_distinct_data_dirs`（不同数据目录可同时各为主实例，同目录第二次仍转发）、`forward_args_deadline_bounds_retries_when_no_primary_is_listening`（总时限约束重试，不再按固定 30 次累加超时）、`forward_args_with_deadline_reaches_reachable_primary`；`ui::app::tests::startup_prefill_opens_add_dialog`、`torrent_startup_input_prefills_selected_file`、`queued_startup_inputs_open_next_after_dialog_closes`、`forwarded_instance_args_restore_window_and_open_add_dialog`、`forwarded_empty_args_only_restore_window` — 通过（未在真实 GUI 下验证跨进程联动；不同数据目录隔离仅在进程内验证）。
- [x] 注册表确认流程与命令字符串（不写真实注册表）：`ui::dialogs::tests::registry_actions_list_target_keys_and_open_command`、`registry_confirm_modal_renders_without_executing_registration`、`registry_confirm_cancel_closes_dialog_without_registration`、`reopen_clears_pending_registry_confirm_and_notice`；`ui::integration::tests::open_command_value_quotes_exe_path_and_placeholder`、`open_command_value_neutralizes_embedded_quotes` — 通过。
- 补充：`ui::integration::tests::non_windows_registration_returns_unsupported_error` 带 `#[cfg(not(windows))]`，仅在非 Windows 平台编译；本次 Windows 运行**未编译也未执行**该测试，不计入 lib 292 个通过数。
- [x] 设置与持久化：`session::tests::open_loads_persisted_config_and_torrent`、`set_limits_updates_config_and_persists_to_disk`；`ui::dialogs::tests::settings_draft_roundtrip_preserves_all_fields`、`dht_note_explains_save_only_behavior`、`reopen_settings_while_save_in_flight_keeps_receipt_and_updates_settings` — 通过。
- [x] 错误提示链路：`ui::app::tests::events_map_to_toasts`、`headless_render_error_banner_and_toasts`、`pending_ops_report_failures_as_error_toasts`；`ui::dialogs::tests::closed_add_dialog_keeps_polling_pending_receipts_and_surfaces_errors`、`reopening_add_dialog_keeps_in_flight_receipts_and_surfaces_failure`（重开添加对话框时旧在途添加/检视回执移入 detached 列表继续轮询：旧添加失败仍弹错误 toast 且不改写新表单，旧添加成功不重复 toast、不关闭新对话框，通道关闭提示错误）（以及 3.2/3.3 的错误路径集成测试）— 通过。
- [x] 引擎加固回归（`session::tests`）：`set_metadata_is_gated_by_task_generation`（过期/已移除代际不写 `.torrent`/`.resume.json`、不改条目/详情/状态、不广播 `MetadataLoaded`；当前代际正常生效）、`add_torrent_with_options_rejects_duplicates_and_keeps_single_entry`（文件/磁力同 info hash 顺序重复均返回 `DuplicateTorrent`，存储失败不残留占位且重试成功）、`concurrent_add_torrent_with_options_yields_one_success_and_one_duplicate`（双线程并发添加同一 `.torrent` 恰好一个成功一个 `DuplicateTorrent`）、`set_file_priorities_save_failure_restores_live_task`（resume 落盘失败返回 Store 错误，非暂停任务恢复 Queued 并以旧优先级重启任务，暂停任务保持 Paused 不启动任务）、`remove_torrent_deletes_files_even_when_persistence_removal_fails`（持久化删除失败仍删除数据文件、发出 Removed 并返回首个错误）、`resume_torrent_restarts_failed_task_and_clears_error`（Failed 任务可恢复：清错误 → Queued → 新代际任务重试并再次失败；Completed 保持空操作）— 通过。

### 3.9 仍为“仅保存设置 + 文案标注”的能力

- DHT 自动发现尚未接入 `Session`（M3 仅实现独立 DHT 模块）。设置项 `dht_enabled` 会持久化并在重启后保留，但不会触发 DHT peer 发现；设置页展示“当前版本仅保存设置，DHT 自动发现将在后续里程碑接入”（`ui::dialogs::tests::dht_note_explains_save_only_behavior` 验证文案存在）。DHT 自动发现与 `dht_enabled` 开关真正接入 Session 留待 M5。

## 4. 手动验收项清单

> 统一状态：**需人工在桌面环境验证（本次自动执行未操作 GUI 窗口/托盘/注册表）**。
> 以下 10 项本次均**未执行**，预期结果来自实现与自动化测试，不代表已人工验证；复选框全部保持未勾选。

### 4.1 [ ] 添加真实 .torrent / 磁力 / HTTP URL 并完成下载

状态：需人工在桌面环境验证（本次自动执行未操作 GUI 窗口/托盘/注册表）。

步骤：

1. 按第 1 节 PowerShell 示例设置 `RUST_TORRENT_DATA_DIR` 后运行 `cargo run`。
2. 点击工具栏“添加”打开“添加任务”对话框：
   - 本地 `.torrent`：点击“选择 .torrent 文件…”，选择文件，等待检视完成并显示文件勾选列表；填写/确认“保存路径”，保持勾选“立即开始”，提交。
   - 磁力链接：在“磁力链接或 HTTP(S) URL”输入 `magnet:?xt=urn:btih:...`，确认保存路径与“立即开始”后提交。
   - HTTP(S) URL：输入 `https://.../file.torrent`，确认保存路径与“立即开始”后提交。
3. 观察任务出现在列表，进度推进至“已完成”，数据文件写入所选保存路径。
4. 再次添加时取消“立即开始”，观察任务保持暂停/未自动开始，手动“开始”后才继续。

预期：三种来源均可添加并完成下载；保存路径与“立即开始”选项生效；不自动开始时不会下载。真实公网资源属于第 4.10 项的可选手动冒烟（本次未验证）。

### 4.2 [ ] 暂停 / 恢复 / 删除（不删文件与同时删除文件）

状态：需人工在桌面环境验证（本次自动执行未操作 GUI 窗口/托盘/注册表）。

步骤：

1. 在任务列表选中正在下载或已完成的任务，点击工具栏“暂停”（或右键“暂停”），观察状态变为“已暂停”；点击“开始”（或右键“开始”）观察恢复。
2. 选中任务点击“删除”（或右键“删除任务”），确认弹窗中**不勾选**“同时删除下载的文件”并确认：任务从列表消失，保存目录中的已下载文件保留。
3. 再次添加任务（或使用已完成任务），删除时**勾选**“同时删除下载的文件”并确认：任务消失且该任务的数据文件/任务目录被删除，保存路径下其它无关文件保留。
4. 重启客户端，确认已删除任务不再出现。
5. 添加一个无法完成的任务（如无可用 tracker 的种子），等待其进入“错误”状态；选中后点击工具栏“开始”（或右键“开始”）：任务应清除错误信息并重新进入队列/再次尝试（无 tracker 时会再次进入“错误”）。

预期：暂停后不再增长下载量、恢复后继续；未勾选删文件时文件保留；勾选删文件时数据文件删除（即使持久化文件清理失败也仍尝试删除数据文件并返回错误提示）；删除后持久化的 `.torrent`/`.resume.json` 被清理；Failed 任务可通过“开始”重试（清空错误 → Queued → 新代际任务重新运行）。自动化对应用例：`client_drives_add_pause_resume_remove_and_details`、`remove_torrent_deletes_files_and_persists`、`remove_torrent_without_deleting_keeps_files`、`remove_torrent_deletes_files_even_when_persistence_removal_fails`、`pause_stops_download_traffic_and_resume_completes`、`resume_torrent_restarts_failed_task_and_clears_error`。

### 4.3 [ ] 文件优先级：添加时取消勾选 + 详情页修改优先级

状态：需人工在桌面环境验证（本次自动执行未操作 GUI 窗口/托盘/注册表）。

步骤：

1. 添加多文件 `.torrent` 时，在检视出的文件列表中取消勾选一个文件（优先级为“跳过”），再添加任务。
2. 观察被取消勾选的文件不应创建/下载；其余文件正常下载完成。
3. 在任务列表选中多文件任务，打开底部详情面板的“文件”页签，将某文件优先级改为“高”、某文件改为“跳过”，观察优先级更新并持久化（重启后保留）。
4. 若用可控的本地测试种子观察请求顺序，高优先级分片应先于低优先级分片被请求。

预期：跳过文件不创建/不下载；高优先级先下载；已选大小/已选已下载指标随跳过文件变化。自动化对应：`skipped_file_is_not_downloaded_and_absent`、`high_priority_file_is_requested_before_low_priority`、`set_file_priorities_persists_and_applies_on_restart`、`details_reflect_skipped_file_with_selected_metrics`。

### 4.4 [ ] 设置保存后重启保留；活跃并发数变更的“重启后生效”提示

状态：需人工在桌面环境验证（本次自动执行未操作 GUI 窗口/托盘/注册表）。

步骤：

1. 打开“设置”对话框，修改：监听端口（如 6887）、默认下载目录、下载限速/上传限速（KiB/s，0 表示不限）、最大同时下载数/最大同时做种数、每任务最大连接数、取消“启用 PEX”、修改“启动时最小化到托盘/最小化到托盘/关闭按钮最小化到托盘”开关，点击“保存”。
2. 观察保存成功提示（toast“设置已保存”）；“最大同时下载数/最大同时做种数”两个字段应标注“重启后生效”。
3. 通过托盘菜单“退出”关闭客户端，再以同一 `RUST_TORRENT_DATA_DIR` 重启，重新打开“设置”确认上述值全部保留；观察限速与托盘相关开关（启动时最小化到托盘/最小化到托盘/关闭按钮最小化到托盘）保存后即时生效；观察活跃并发队列（最大同时下载数/最大同时做种数）重启后按新值生效。
4. 检查数据目录下 `config.toml` 已保存相应值；检查 DHT 区域仍显示“当前版本仅保存设置，DHT 自动发现将在后续里程碑接入”。

预期：设置保存后重启保留；最大同时下载数/最大同时做种数有“重启后生效”提示且重启后生效；限速与托盘开关保存后即时生效；PEX 开关对之后新开始或重启的任务生效（扩展握手 `ut_pex` 在任务启动时确定，运行中的已有任务不会被即时改变，可通过暂停/恢复任务或重启客户端后重新开始任务验证）；DHT 仅保存并明确标注未接入（`dht_enabled` 不触发 DHT 自动发现）。自动化对应：`apply_config_clamps_and_persists`、`open_loads_persisted_config_and_torrent`、`set_limits_updates_config_and_persists_to_disk`、`dht_note_explains_save_only_behavior`。

### 4.5 [ ] 托盘图标与窗口最小化行为

状态：需人工在桌面环境验证（本次自动执行未操作 GUI 窗口/托盘/注册表）。

步骤：

1. 启动客户端，确认系统托盘区出现应用图标；若窗口被遮挡/隐藏，左键单击或双击托盘图标，观察主窗口显示并前置。
2. 右键托盘图标（菜单项“显示主窗口”“退出”）：点击“退出”观察进程退出、窗口关闭，数据目录下 `runtime/instance.port` 被删除。
3. 分别在“最小化到托盘”关闭/开启时点击窗口最小化按钮，观察窗口是最小化到任务栏还是隐藏到托盘（开启时隐藏到托盘、可从托盘恢复）。
4. “关闭按钮最小化到托盘”关闭（默认）时点击关闭按钮应退出应用；开启该开关后点击关闭按钮，窗口应隐藏到托盘且进程保持运行。
5. 开启“启动时最小化到托盘”后重启应用（不带启动参数）：窗口应初始隐藏到托盘；先带启动参数（magnet/URL/.torrent）启动时，为显示添加对话框窗口应保持可见。

预期：托盘左键/双击显示窗口、菜单“退出”退出进程、最小化/关闭/启动最小化开关按设置生效。自动化仅覆盖菜单 ID 映射、托盘动作分发与窗口隐藏/恢复纯逻辑（`ui::tray::tests::menu_ids_map_to_all_tray_actions`、`ui::tray::tests::menu_id_constants_are_unique_and_map_to_actions`、`ui::app::tests::tray_add_action_shows_window_then_opens_add_dialog`、`tray_start_all_and_pause_all_dispatch_commands_to_snapshot`、`close_requested_without_tray_does_not_cancel_close_even_when_close_to_tray`、`tray_quit_sets_quitting_and_does_not_cancel_close`、`start_minimized_hides_on_first_frame_without_startup_input`、`start_minimized_keeps_window_visible_when_startup_input_opens_dialog`、`minimize_to_tray_hides_once_and_restore_is_not_rehidden`），**未创建真实托盘图标或验证真实系统事件**。

### 4.6 [ ] 单实例：第二次启动转发参数并唤起已有窗口

状态：需人工在桌面环境验证（本次自动执行未操作 GUI 窗口/托盘/注册表）。

步骤：

1. 在第一个终端设置 `$env:RUST_TORRENT_DATA_DIR = "<隔离目录>"` 并 `cargo run`，等待主窗口出现。
2. 保持主实例运行，在第二个终端设置相同 `RUST_TORRENT_DATA_DIR` 后执行：
   - `cargo run -- "magnet:?xt=urn:btih:<40位十六进制>"`，或
   - `cargo run -- "C:\path\to\file.torrent"`。
3. 观察第二个 `cargo run` 很快结束（退出码 0，不打开第二个 GUI 窗口）；主实例窗口被唤起/显示到前台，并打开“添加任务”对话框：磁力文本已预填，或 `.torrent` 已选择并检视/预填。
4. 再执行 `cargo run --`（无参数）：应仅唤起主窗口，不新开第二个实例。
5. 退出主实例后检查 `runtime/instance.port` 已清理，随后可重新启动主实例。
6. 在第三个终端设置**不同**的 `RUST_TORRENT_DATA_DIR` 后执行 `cargo run`：应作为独立数据目录的主实例启动（单实例锁名按数据目录派生，不与第一个实例冲突）；在该实例运行期间，以相同（第二个）数据目录再次 `cargo run` 仍会转发到它。

预期：参数转发成功（总时限约 3 秒，超时返回统一错误而非长时间等待）、主窗口唤起并打开添加对话框预填、第二进程退出、端口文件清理正确；不同数据目录的实例互不冲突。自动化仅覆盖 IPC/参数解析/队列逻辑与按数据目录派生的互斥锁名（`ui::instance::tests::single_instance_forwards_args_and_releases_after_drop`、`token_line_must_match_and_payload_is_json_array`、`scoped_app_id_is_deterministic_and_scoped_by_data_dir`、`acquire_with_scoped_ids_is_independent_for_distinct_data_dirs`、`forward_args_deadline_bounds_retries_when_no_primary_is_listening`、`forward_args_with_deadline_reaches_reachable_primary`、`ui::app::tests::forwarded_instance_args_restore_window_and_open_add_dialog`、`forwarded_empty_args_only_restore_window` 等），**真实 GUI 下跨进程唤起对话框与双数据目录并行实例未验证**。

### 4.7 [ ] 关联注册：仅用户确认后写 HKCU；取消不写入

状态：需人工在桌面环境验证（本次自动执行未操作 GUI 窗口/托盘/注册表）。

步骤：

1. 未做任何确认操作前，先运行 `reg query "HKCU\Software\Classes\magnet" /s`（以及 `reg query "HKCU\Software\Classes\rust_torrent.torrent" /s`、`reg query "HKCU\Software\Classes\.torrent"`），记录当前状态；确认仅启动客户端与运行自动化测试不会创建/修改这些键。
2. 打开“设置”对话框的“系统关联”区域，点击“关联 .torrent 文件”或“注册 magnet: 协议”，弹出“确认写入注册表”确认窗口，查看其中列出的目标注册表项与将写入的命令；点击“取消”：确认没有写入（再次 `reg query` 应无变化）。
3. 再次点击按钮，在确认窗口点击“确认写入”：观察结果 toast；用 `reg query "HKCU\Software\Classes\magnet" /s` 等命令查看 HKCU 下的写入结果（若手动验证 `.torrent`：`reg query "HKCU\Software\Classes\rust_torrent.torrent" /s` 与 `reg query "HKCU\Software\Classes\.torrent"`）。

预期：只有点击“确认写入”才写 `HKCU\Software\Classes`（不写 HKLM）；取消不写入；自动化测试未触碰真实注册表（仅验证命令字符串/确认弹窗渲染与取消逻辑）。注意：当前未提供卸载注册功能；本项由人工按需验证，执行“确认写入”会真实修改当前用户注册表，请先确认可接受再操作。

### 4.8 [ ] 基础错误提示

状态：需人工在桌面环境验证（本次自动执行未操作 GUI 窗口/托盘/注册表）。

步骤：

1. 准备损坏的 `.torrent`（如把任意文本文件改名为 `broken.torrent`），在“添加任务”中通过“选择 .torrent 文件…”选择它；或直接输入无效 URL/磁力链接（如 `ftp://example.com/x`、非法 `magnet:` 文本）并提交。
2. 添加一个无法完成的任务（例如无可用 tracker/peer 的任务），等待其进入“错误”状态。
3. 在数据目录的 `torrents/` 下放入损坏的 `.torrent` 文件后重启客户端。
4. 在添加对话框提交一个慢速/不可达的 URL（如本机未监听端口或不可达地址）后立即取消/关闭并重新打开“添加”对话框，等待旧添加失败：旧请求失败仍应弹出错误 toast，且不覆盖/关闭新打开的对话框；若旧请求成功，只由任务添加事件提示一次。

预期：损坏种子/无效 URL 在对话框内显示内联错误或 toast；失败任务在列表/详情显示“错误”/红色错误信息并弹出错误 toast（`SessionEvent::Error`），可通过“开始”重试；启动加载错误在顶部显示“启动时遇到问题”横幅且可关闭，程序不崩溃；重新打开添加对话框不丢失旧在途添加/检视回执的失败提示。自动化仅覆盖引擎错误与无头 toast/横幅渲染（`reopening_add_dialog_keeps_in_flight_receipts_and_surfaces_failure`、`closed_add_dialog_keeps_polling_pending_receipts_and_surfaces_errors`），真实桌面视觉呈现需人工确认。

### 4.9 [ ] UI 不阻塞与大量任务滚动

状态：需人工在桌面环境验证（本次自动执行未操作 GUI 窗口/托盘/注册表）。

步骤：

1. 启动客户端后添加大量任务（或使用含大量任务的测试数据目录），反复滚动任务列表、切换筛选（全部/下载中/已完成/已暂停/错误）与排序，点击多选、打开详情页签。
2. 在存在进行中下载/限速/长耗时 URL 添加时操作界面，观察窗口仍可响应（命令队列/长 I/O 不阻塞 UI 线程）。

预期：滚动/筛选/排序/选择流畅，无明显卡顿或假死；大量任务下仅渲染可见行（含添加对话框的大文件列表虚拟化）。自动化已覆盖：`ui::app::tests::headless_render_many_torrents`（2000 个任务多种筛选/排序无头渲染 3 帧）、`ui::details::tests::headless_render_virtualized_large_lists`、`ui::dialogs::tests::add_dialog_file_list_virtualizes_large_inspection`（2000 文件仅实例化可见行）、`session::tests::client_actor_serves_commands_while_url_add_is_in_flight`；实际桌面帧率与手感仍需人工观察。

### 4.10 [ ] 与 qBittorrent 互操作与真实公网磁力/DHT（可选手动项，未验证）

状态：需人工在桌面环境验证（本次自动执行未操作 GUI 窗口/托盘/注册表）；同时为本轮**未验证/可选手动项**。

步骤（可选）：

1. 使用真实公网 `.torrent`（带可用 tracker）或磁力链接，在桌面客户端中执行第 4.1 项流程，观察真实网络下载完成。
2. 与 qBittorrent 互操作冒烟：用本客户端做种一个本地任务，让 qBittorrent 通过同一 tracker/peer 下载；或反向由 qBittorrent 做种、本客户端下载（需同一可达网络与 tracker）。记录结果。

预期/当前状态：**未自动执行，未人工验证**。说明：M4 未将 DHT 自动发现接入 `Session`（`dht_enabled` 仅保存并在 UI 标注将在后续里程碑接入）；没有 tracker 的真实公网磁力链接在当前版本无法通过 DHT 自动发现 peer。已自动覆盖的仅是本机回环 tracker/seeder 的 `.torrent` 下载与本地 tracker 磁力元数据获取，不代表公网或与 qBittorrent 的互操作已验证。

## 5. 未验证项与遗留事项（如实记录）

本次自动化执行**没有**验证以下内容（不宣称“已对标”）：

- 真实 GUI 交互：窗口渲染/布局观感、鼠标点击/拖拽/滚轮、系统文件/目录选择对话框、真实桌面上的错误横幅/toast 视觉呈现。
- 系统托盘事件：托盘图标能否在真实 Windows 桌面上创建/显示，左键单击/双击、右键菜单“显示主窗口/退出”的真实事件链路。
- 真实窗口行为：最小化到托盘、关闭按钮最小化到托盘、启动时最小化在真实窗口中的隐藏/恢复（仅逻辑与无头测试）。
- 单实例跨进程在真实 GUI 下唤起窗口、打开添加对话框并预填的联动（IPC 与参数解析/预填状态逻辑有测试，真实双 GUI 进程未操作）；按数据目录派生互斥锁名仅在进程内验证，两个真实 GUI 进程使用不同 `RUST_TORRENT_DATA_DIR` 并行运行的场景未手动验证。
- 注册表写入：未执行任何 `HKCU\Software\Classes` 写入，未测试 `.torrent`/`magnet:` 双击启动；仅命令字符串与确认弹窗逻辑被测试，测试套件没有触碰注册表。
- 真实网络下载：未使用公网 tracker/peer/真实 `.torrent`/HTTP URL 下载；使用网络的集成测试仅连接本机回环（`127.0.0.1`）的 tracker/seeder 与有界超时，纯逻辑测试不访问网络。
- 与 qBittorrent 互操作冒烟：未执行。
- 第 4 节的 10 项手动验收项本次均未由人工执行，全部保持未勾选。

M4 明确延后到 M5 的事项（来自任务 brief/计划）：

- DHT 自动发现接入 `Session` 并让 `dht_enabled` 设置开关真正生效（当前仅保存并在设置页明确标注）。
- `recheck_torrent` 全量重新校验。
- 暂停状态跨重启持久化。
- 按文件懒创建存储的进一步优化。
- 与 qBittorrent 互操作冒烟。
- M5 协议补齐：uTP、MSE/PE、LSD、web seed、v2/hybrid、super seeding、IP 过滤、代理、UPnP/NAT-PMP 等。

## 6. 结论

- 自动化：`cargo test` 共 324 个测试通过（lib 单元 292 + 集成 32，0 失败、0 忽略），`cargo build` 成功，编译与测试零警告；M4 综合验收测试 `tests/m4_acceptance.rs::m4_acceptance_flow_through_client` 通过；新增 `tests/m4_connections.rs::max_connections_one_caps_peers_and_still_completes_download` 通过。
- 手动：第 4 节 10 项均“需人工在桌面环境验证（本次自动执行未操作 GUI 窗口/托盘/注册表）”，尚未人工验证；本清单不宣称“已对标”。
