# M0–M3 引擎层缺陷修复 backlog（分支 pre-m4-bugfix，基线 6277ec9）

> 由只读审查 Agent 产出，主 Agent 汇总排期。每条修复必须带回归测试，保持 `cargo test --all-targets` 全绿零警告。

## tracker / dht（审查：tracker+dht，结论：无 P0，P1×5、P2×5）

| ID | 优先级 | 位置 | 缺陷 | 修复方向 | 回归测试 |
|---|---|---|---|---|---|
| BF-TD-01 | P1 | `src/tracker/mod.rs:140-146` | HTTP tracker 不解析字典形态 `peers`（BEP 3 允许），合法响应被静默当成空列表 | list 形态逐项解析 ip(4/16)/port，坏条目跳过；`peers6` 同样兼容 | `src/tracker/tests.rs::parses_dictionary_form_peers` |
| BF-TD-02 | P1 | `src/tracker/udp.rs:81-85,136-143` | UDP 不处理 action=3 错误响应：丢失错误文本、不重新 connect | 抽 `parse_udp_error`；action==3 返回 `TrackerError::Udp(msg)`；announce 遇连接 ID 失效时重连一次（限 1 次） | `udp_announce_parses_action3_error_and_reconnects` |
| BF-TD-03 | P1 | `src/tracker/udp.rs:24,38-43` | UDP 只取 DNS 首个地址且绑定 IPv4-only，双栈机器遇 AAAA 直接失败、无多地址回退 | 遍历全部解析地址，按地址族建 socket，逐个尝试 | `udp_announce_falls_back_to_next_resolved_address` |
| BF-DHT-01 | P1 | `src/dht/routing.rs:56-60,147-181`；`src/dht/node.rs:131-133` | 路由表无 last_seen/刷新/淘汰，满桶后死节点永久占位、新节点被丢弃 | Node 增 `last_seen`；满桶时 ping 最久未响应节点，超时替换；超时淘汰 | `bucket_evicts_dead_nodes_when_full`、`refresh_buckets_does_not_panic_and_bounded` |
| BF-DHT-02 | P1 | `src/dht/routing.rs:228-240`；`src/dht/node.rs:125` | TokenManager secret 用"时间纳秒+pid+计数器"弱派生，却用于 announce_peer 认证（可伪造 token 污染 DHT） | secret 改用 CSPRNG（`rand::rngs::OsRng`）；可选双代轮换 | `random_token_secret_is_distinct_and_verifies` |
| BF-TD-04 | P2 | `src/tracker/mod.rs:47-55,101-156`；`src/tracker/http.rs:56-72` | trackerid 全链路缺失（不解析、不回传） | 响应解析 `tracker id`；请求与 URL 追加 `trackerid=` | `parses_tracker_id_and_echoes_in_url` |
| BF-DHT-03 | P2 | `src/dht/krpc.rs:232-247` | `values` 中单个畸形条目使整条 get_peers 响应被丢弃 | 逐条解析、坏条目跳过；仅字段类型错误才整体报错 | `krpc_response_skips_one_malformed_value_entry` |
| BF-DHT-04 | P2 | `src/dht/krpc.rs:104-119,326-354` | DHT 协议层静默丢弃 IPv6 节点、不解析 `nodes6` | 最小：显式跳过并标注；完整：实现 BEP 32 `nodes6`/`values6` | `krpc_ipv6_nodes_behavior_is_explicit` |
| BF-DHT-05 | P2 | `src/dht/node.rs:70-73,111-120,367-381` | 事务 ID 可预测；响应只校验 txid+源地址，不校验响应 `id` | txid 用 OsRng；pending 记录期望节点 id 并比对 | `rpc_rejects_response_with_mismatched_node_id`、`transaction_ids_are_not_monotonic` |
| BF-TD-05 | P2 | `src/tracker/udp.rs:86-88,111-126,141-143` | tx 不匹配立即硬失败（迟到包消耗重试）；announce key 每次重试重新生成 | 不匹配包忽略并继续等待；key 在重试循环外生成一次（注意现有测试 `udp_announce_rejects_mismatched_transaction_id` 需同步调整） | `udp_announce_ignores_stale_packet_and_accepts_later_reply` |

### 附加 P2 观察（未排期）
- HTTP announce 每次新建 `reqwest::Client`、无 User-Agent、非 2xx 不读 body 的 failure reason（`http.rs:17-32`）。
- `lookup_peers` 10s 总超时仅在循环顶部检查（实际可达约 12s）；`announce_peer` 无整体截止（均有界）。
- 多处 `Mutex::lock()` 中毒后 `unwrap_or_default()` 静默降级（`node.rs` 多处）。
- peer store 满时任意淘汰而非 LRU；TokenManager secret 不轮换。
- `krpc::decode` 入口未显式限制报文长度（生产路径由 4096 字节缓冲兜底）。

### 该模块确认无问题的方面
bencode 解码无 panic 路径；长度先校验后读取；UDP magic cookie/announce 98 字节布局/event 码符合 BEP 15；XOR 距离、桶分裂、token 恒定时间比较、pending 清理、RPC 超时均正确；生产代码无 unwrap/expect；tracker 侧 peers6 已正确支持。

## session 核心 A（mod.rs / torrent.rs；结论：无 P0，P1×5、P2×5）

| ID | 优先级 | 位置 | 缺陷 | 修复方向 | 回归测试 |
|---|---|---|---|---|---|
| BF-SC-01 | P1 | `session/mod.rs:1106-1122`（resume）、`254-264`（无条件 set_status）、`1303-1344`（remove） | `resume_torrent` 检查-写入无锁：与 remove 竞态产生无法删除的幽灵 status；与 pause 竞态使暂停失效 | resume 在同一临界区内 re-check entry + 置状态/占代际，spawn 移锁外；remove 在 entry 缺失时清理残留 status | `session/tests.rs::resume_racing_remove_leaves_no_status`、`resume_racing_pause_does_not_revive_task` |
| BF-SC-02 | P1 | `session/mod.rs:1054-1078`（spawn_task 代际与句柄插入非原子） | 并发 spawn 交叉致旧代际任务存活、状态永久 Queued、信号量槽位泄漏 | 同一锁内完成"占槽→插代际→插句柄→abort 旧句柄"，或插入后回查代际自毁 | `concurrent_spawn_task_generation_matches_handle` |
| BF-SC-03 | P1 | `session/torrent.rs:377-421`、`659-665` | 暂停/删除磁力任务时 `fetch_metadata` 已建立的 peer 任务无 Drop 守卫，连接与任务泄漏 | 为 metadata peer 集合实现 Drop guard（Drop 时全 abort）或 select! 取消分支清理 | `tests/m3_magnet.rs::pause_during_metadata_fetch_aborts_peer_tasks` |
| BF-SC-04 | P1 | `session/mod.rs:1294-1302`、`1359-1367`；`storage/mod.rs:171-199,301-318` | `remove_torrent` abort 后不 join 即删文件，与 detached `spawn_blocking` 写块竞态（文件复活/残留）；删盘失败后内存已移除且不可重试 | abort 后 await 句柄结束（带超时）再删盘；跟踪在途 blocking 写；删盘失败保留可重试状态 | `tests/m4_remove.rs::remove_during_active_block_writes` |
| BF-SC-05 | P1（计划已延后） | `session/torrent.rs:923-952`、`851-906` | 做种任务 tracker 通告失败/无 peer 即 Completed 退出，无周期 re-announce 与退避；下载一次失败即 Failed | 周期 re-announce + 指数退避 | `tests/m2_tracker_retry.rs` |
| BF-SC-06 | P2 | `session/mod.rs:426-448,805-830,384-391`；`client.rs:455-477` | 多处持 Session 锁做磁盘 I/O，阻塞暂停/删除/详情；命令 actor 内联阻塞 I/O | 锁内只做内存变更，I/O 移锁外；actor 统一 spawn_blocking | `slow_persistence_does_not_block_details` |
| BF-SC-07 | P2 | `session/mod.rs:190,244-246,732` | broadcast 容量 256、send 错误静默丢弃，慢订阅者 Lagged 后终态事件丢失且无回放 | Lagged 后主动拉全量快照；终态事件带序号或落 watch | `slow_subscriber_lagged_terminal_events` |
| BF-SC-08 | P2 | `session/torrent.rs:1665-1674`、`1098-1120` | 每上传一个块即 publish_status、每次 Have/Unchoked/Disconnect 全量克隆 peers（写放大） | 按时间/分片粒度合并发布；详情增量更新 | `upload_blocks_publish_status_at_bounded_rate` |
| BF-SC-09 | P2 | `session/torrent.rs:835-848`、`923-952`、`1122-1128` | 占槽后、tracker 通告完成前状态一直 Queued（UI 误显排队中） | 占槽后即发布 Downloading | `tests/m1_download.rs::slow_tracker_shows_downloading_after_slot` |
| BF-SC-10 | P2 | `session/mod.rs:825-830`；`torrent.rs:212-216`；`mod.rs:1359-1366` | 持久化/代际失败后已创建文件与目录无清理；磁力元数据前 storage=None 无法删盘 | 失败时 best-effort 删除已创建文件；remove 对磁力条目按 save_path 兜底 | `failed_persist_cleans_created_files`、`remove_during_metadata_storage_cleans_files` |

**范围判定**：BF-SC-05（周期 re-announce）与 BF-SC-09 属计划明确延后项（M1 计划 L24/L3616），bugfix 分支只做"不改变公开行为"的缺陷修复，这两项建议登记跟踪而非在本分支实现。

### 文档明确延后（与代码一致，登记跟踪）
`max_active_*` 变更重启生效；DHT 未接入 Session；暂停状态不跨重启持久化；无入站 TCP 监听；无 IPv6 PEX；无 optimistic unchoke 轮换；tracker 周期 re-announce / completed / stopped 事件缺失。

### session 核心 A 确认无问题的方面
非测试代码无 unwrap/expect；算术使用 saturating/checked；锁序固定 generations→statuses→entries 无反转；permit 在正常/错误/abort 路径均由 Drop 释放；命令通道 Busy 有界；令牌桶限速算法正确；082a527 的 set_metadata 原子性、并发查重、Failed 重试、Completed 去重保持完好。

## session 核心 B（peer / store / client / choke / rate / details；结论：无 P0，P1×5、P2×5）

**测试基线（该 worktree）**：`cargo test --all-targets` → exit 0，**324 passed / 0 failed，零警告**（lib 单元 292 + 集成 32）。

| ID | 优先级 | 位置 | 缺陷 | 修复方向 | 回归测试 |
|---|---|---|---|---|---|
| BF-PEER-02 | P1 | `session/peer.rs:183,17,189-201` | writer 无写超时 + 本端从不发 keep-alive："只发 keepalive 不读"的对端可永久占满 peer 槽（远端可触发连接池耗尽） | 写包加超时（~30s）失败即断开；空闲周期发 keep-alive；读超时与 keepalive 周期解耦 | `peer_that_never_reads_but_sends_keepalive_is_reaped`、`idle_peer_receives_periodic_keepalive` |
| BF-STORE-01 | P1 | `session/store.rs:152-173`（尤其 164-171） | `write_atomic` 失败回退"先删目标再改名"存在数据丢失窗口，且无 fsync | rename 成功前绝不删目标；临时文件 `sync_all` 后 rename；失败保留旧文件并报错 | `write_atomic_keeps_old_file_when_second_rename_fails`、`concurrent_write_atomic_never_loses_existing_file` |
| BF-PEER-01 | P1（**main 已覆盖**） | `session/peer.rs:122`；`wire/mod.rs:32-38` | 出站握手 reserved 全 0，从不宣告 BEP 10 扩展位却发送扩展握手（真实对端互操作失效） | 置 `reserved[5] |= 0x10` | `handshake_advertises_bep10_extension_bit` |
| BF-CMD-01 | P1 | `session/client.rs:461-467` → `mod.rs:1361` → `storage/mod.rs:181-197` | `Remove` 的阻塞式删文件在命令 actor 内同步执行，删除期间所有后续命令不回执（feae932 长 I/O 卸载的遗漏） | Remove 改 `tokio::spawn` + `spawn_blocking`，完成后再 reply | `tests/m4_commands.rs::remove_with_many_files_does_not_block_subsequent_commands` |
| BF-STORE-02 | P1 | `session/store.rs:212-214`；`mod.rs:663`；UI 兜底 `ui/mod.rs:49-55` | 损坏/类型不匹配的 `config.toml` 使 `Session::open` 整体失败，UI 回退为无持久化会话，整个任务库不恢复 | 坏 config 备份为 `config.toml.corrupt-<ts>` 并回退默认、记 load_error、继续加载 torrent/resume，且仍用原 data_dir 的 Persistence | `open_with_corrupt_config_falls_back_and_still_loads_torrents` |
| BF-CMD-02 | P2 | `session/client.rs:254-258,400-481` | 命令 actor 无 panic 隔离，单条命令 panic 杀死整个 actor 并丢失在途 oneshot | 每条命令 `catch_unwind`，panic 时回 `Internal` 并继续循环 | `actor_survives_panicking_command_and_replies_error` |
| BF-CMD-03 | P2 | `session/client.rs:137-145`；`wire/ext.rs:235`；`torrent.rs:1344-1362` | URL 下载无 SSRF/内网/重定向/Content-Type 校验；PEX 接受内网地址（远端可触发内网连接） | 解析后拒绝 loopback/私网/链路本地，重定向逐跳校验；PEX 复用同一过滤（测试用开关放行回环） | `url_redirect_to_private_ip_is_rejected`、`pex_private_address_is_not_dialed` |
| BF-STORE-03 | P2 | `session/store.rs:320-340`；`mod.rs:321-324` | resume 位图本身损坏被静默重置为全 false，无 load_error/事件/备份 | 预校验位图长度，损坏记 load_error 并备份坏文件 | `corrupt_owned_bitfield_is_reported_not_silently_reset` |
| BF-RATE-01 | P2 | `session/torrent.rs:1518,1647`；`rate.rs:64-72` | 限速器在串行 peer 事件循环内 await 造成队头阻塞；桶容量与 M2"1 秒配额"约定不一致、混合大小请求有饥饿 | 限速等待移出事件循环；桶容量固定为 limit；acquire 排队保证公平 | `slow_upload_limit_does_not_block_other_peer_events`、`rate_limiter_mixed_size_requests_do_not_starve` |
| BF-STORE-04 | P2（**已知延后**） | `session/mod.rs:700`；`store.rs:296-318` | 暂停状态跨重启不持久化（`start_paused: false` 硬编码） | M5 Task 3 已规划（`ResumeData.paused` + 版本 2 + open 传值） | `paused_torrent_stays_paused_after_restart` |

**范围判定**：BF-PEER-01 已由 main 分支 M5 Task 1（握手保留位 + `with_flags`）覆盖，bugfix 分支跳过以避免重复；BF-STORE-04 属 M5 Task 3 范围，bugfix 分支只登记。

### session 核心 B 确认无问题的方面
peer 帧解析健壮（4 MiB 上限、半包、keep-alive、握手 10s 超时、info_hash 与自连拒绝）；Piece/Request 的 index/begin/length 在 `torrent.rs` 下游有完整守卫，无远端可触发 panic；choke/兴趣状态机与 tie-break 正确；`rate.rs` 主路径无溢出、锁中毒恢复、上下行独立 limiter；`details.rs` 文件偏移与边界正确；位图 pack/unpack 长度严格、resume 逐条容错、临时文件名含 pid+原子计数；命令通道容量 64 有界、Busy/Closed 映射、长 I/O 已派生；082a527 的代际门控/原子查重/Failed 重试均已落地。

## bencode / metainfo / wire（结论：无 P0，P1×1、P2×4；bencode 解码器已用真实 decode.rs 跑对抗输入实证无 panic）

| ID | 优先级 | 位置 | 缺陷 | 修复方向 | 回归测试 |
|---|---|---|---|---|---|
| BF-BMW-01 | P1（**≡ BF-PEER-01，main 已覆盖**） | `wire/mod.rs:32-38`；`session/peer.rs:122`；`torrent.rs:993-996,1374-1377` | 出站握手保留位全 0、从不宣告 BEP10 扩展位却无条件发扩展握手，且不读对端 reserved | 见 BF-PEER-01 | — |
| BF-BMW-02 | P2 | `metainfo/torrent.rs:46`；`session/store.rs:245-246,275-276` | `.torrent` 10 MiB 硬上限未在 `TorrentMeta::from_bytes` 入口强制；持久化重载 `fs::read` 无界读入（bencode 广度无界，内存放大） | 在 `from_bytes` 入口统一校验长度（常量与 `client.rs` 合并），覆盖所有调用方 | `metainfo/tests.rs::from_bytes_rejects_oversized_torrent` + store 超大文件被跳过 |
| BF-BMW-03 | P2 | `wire/ext.rs:14,49,112,192`（现仅 `peer.rs:278` 强制） | 扩展负载 64 KiB 上限只在 peer 分发处强制，三个 `decode` 入口不校验（新调用方漏检即可放大） | 三个 decode 开头统一校验 `MAX_EXTENDED_PAYLOAD` | `wire/ext.rs::tests::extended_decoders_reject_payload_over_64k` |
| BF-BMW-04 | P2 | `wire/ext.rs:215-219,235-246` | PEX `added.f` 只校验类型不校验长度与 `added` 条目数一致（BEP 11） | 存在 `added.f` 时校验 `flags.len() == added.len()`，否则报错；缺失仍容忍 | `pex_decode_rejects_added_f_length_mismatch` |
| BF-BMW-05 | P2 | `metainfo/magnet.rs:41-50` | magnet 重复 `xt`/`dn` 静默 last-wins，与 `tr`/`ws` 去重策略不一致 | 明确策略（建议重复 `xt` 拒绝或首值优先）并注释固化 | `metainfo/tests.rs::magnet_duplicate_xt_uses_documented_policy` |

### bencode/metainfo/wire 确认无问题的方面
bencode 解码（深度 64、重复键、超长长度、i64 边界、尾部数据）实证无 panic；字典按字节序排序、拒绝重复键；info hash 对原始 info 字节切片计算；路径校验（绝对路径/`..`/空段/`:`/`\`/保留设备名/尾随空格点）闭合且 storage 只拼接已校验组件；magnet 40hex 与 32 位 base32、`%XX` 解码行为正确；wire 帧在分配前校验 4 MiB，握手 68 字节校验完整；ut_metadata 分片长度/total_size/piece 范围与哈希双重把关；base32 位缓冲在 debug/release 下均不 panic；三模块非测试代码无 unwrap/expect。

## picker / storage（结论：无 P0，P1×2、P2×8）

| ID | 优先级 | 位置 | 缺陷 | 修复方向 | 回归测试 |
|---|---|---|---|---|---|
| BF-PS-01 | P1 | `picker/mod.rs:242-246,259-267`；`session/peer.rs:17`；`torrent.rs:1448` | 无请求级超时/陈旧在途驱逐：只发 KeepAlive 不交付 Piece 的 peer 可让单来源块永久挂起 | picker 新增 `expire_stale_requests(now, ttl)` 清除超时块 owner（保留 received_blocks）；torrent 周期 tick 调用后重填流水线 | `picker/tests.rs::stale_in_flight_request_is_evicted_and_repickable` + 集成"只发 KeepAlive 的 peer 不阻塞完成" |
| BF-PS-02 | P1 | `storage/mod.rs:258-267`；`torrent.rs:1538-1546,1649-1657,1525-1529` | 运行期 verify/read/write 的 I/O 错误被当致命错误杀任务，与"哈希不符可重下"策略不对称 | `read_block` 对已创建但被截断的 optional 文件按缺失补零；运行期 verify/read Err 走 discard+有限重试，仅不可恢复错误才 Failed；上传读失败只跳过该请求 | `truncated_existing_optional_file_reads_zero_padded` + 集成"下载中外部截断文件→不 Failed→重下后一致" |
| BF-PS-03 | P2 | `storage/mod.rs:67-69`；`metainfo/torrent.rs:108-126` | single_file 启发式误判合法"多文件单分量同名"种子，落盘少一层目录 | `TorrentMeta` 增 `single_file: bool`（按 info 有无 length/files 置位），`open_selected` 改用该字段 | `multi_file_single_component_named_like_root_uses_name_directory` |
| BF-PS-04 | P2 | `torrent.rs:1521-1524,1538-1541`；`storage/mod.rs:215,275` | abort 不取消 detach 的 blocking 写/校验，旧代际滞后写入与新任务并发同一文件（幂等但可致假性校验失败） | 写/校验闭包捕获 generation，过期即放弃；或重启前 await 旧 blocking 句柄 | `tests/m4_priority.rs` 快速连续切换优先级不损坏不卡死 |
| BF-PS-05 | P2 | `torrent.rs:786-791,867-868,1574` | 启动 `downloaded` 计入 Skip 已拥有片，选择性下载统计与 announce `left` 失真 | 启动循环仅对非 Skip 片累加 `downloaded`；`left` 口径统一 | `skipped_owned_pieces_excluded_from_downloaded_stat` |
| BF-PS-06 | P2 | `storage/mod.rs:138-144`；`session/mod.rs:347,1196-1201` | `file_stats` 对非 optional 缺失/权限错误直接报错，阻塞 resume 落盘与优先级变更 | 缺失文件统一返回 `(path,0,None)`，把"文件是否存在"与"resume 能否落盘"解耦 | `missing_selected_file_stats_returns_zero_not_error` + 优先级切换仍可用 |
| BF-PS-07 | P2 | `torrent.rs:27-28,1448`；`picker/mod.rs:226-231` | 无全局在途请求上界（200 peer×16 槽≈50 MiB 缓冲），`in_flight_for` 每次 O(块数) 全表扫描 | picker 维护全局与 per-peer 在途计数（O(1)）；`fill_pipeline` 加全局上限 | `in_flight_for_matches_manual_count`、`global_in_flight_cap` |
| BF-PS-08 | P2 | `storage/mod.rs:301-318` | 非 optional 选中文件被外部删除后写路径不重建，直接 NotFound 致任务 Failed | 写路径对非 optional 也允许 `create(true)` + `set_len` | `deleted_selected_file_is_recreated_on_write` |
| BF-PS-09 | P2 | `storage/mod.rs:291-296` | `file_for_offset` 线性 O(文件数) 扫描（session 层已有二分实现） | 改 `partition_point` 二分，跨文件边界仅在相邻文件内推进 | 多文件（1000 个）跨边界写/读/verify 一致性 |
| BF-PS-10 | P2 | `picker/mod.rs:432-435,148-151` | `piece_priority_map` OOM 返回空 Vec，消费端把缺失优先级全补 Normal，静默下载 Skip 文件（fail-open） | 返回 `Result`，OOM 时中止或保留旧 map（fail-closed） | `priority_map_oom_does_not_flip_skip_to_normal` |

### picker/storage 确认无问题的方面
16 KiB 切块与末片长度正确；同 peer 重复抑制与 endgame 判定正确；优先级分层→rarest→随机平局正确；跨文件偏移写/读/校验映射一致、边界完备无死循环；路径穿越在 metainfo 解析层完整封堵，`delete_files` 另做分量级校验；resume 位图长度校验与启动逐片 SHA1 清位正确；算术无溢出；非测试代码无 unwrap/expect（仅 M4 计划要求保留的 3 个构造断言）；`delete_files` 先校验后删除、部分失败不 prune；xorshift RNG 状态恒非零。

## 排期与归属（避免冲突）

- tracker/dht → 修复 Agent「tracker/dht」
- session 会话层（mod/client/store）→ 修复 Agent「session 会话层」
- peer/rate/torrent（BF-PEER-02、BF-SC-03、BF-RATE-01，另加 BF-PS-01 接线、BF-PS-02 运行期处理、BF-PS-04 代际门控、BF-PS-05 统计口径）→ 修复 Agent「peer 与限速」
- picker/storage（BF-PS-01 picker API、BF-PS-02 storage 侧、BF-PS-03、BF-PS-06~10）→ 修复 Agent「picker/storage」
- metainfo/wire（BF-BMW-02~05）→ 修复 Agent「metainfo/wire」
- 跨 Agent 约定：picker 必须暴露 `pub fn expire_stale_requests(&mut self, now: std::time::Instant, ttl: std::time::Duration) -> usize`（清除超时在途请求的 owner、保留 `received_blocks`，返回清除数量），torrent 侧据此接线；`TorrentMeta.single_file` 字段由 picker/storage Agent 追加，metainfo Agent 不得回滚。
- 不做（范围外）：BF-SC-05、BF-SC-08、BF-SC-09、BF-STORE-04、BF-PEER-01、BF-BMW-01（计划延后或 main 的 M5 已覆盖）。




