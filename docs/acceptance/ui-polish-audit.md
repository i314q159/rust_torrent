# M4 桌面端 UI 交互/可用性审计（ui-polish 排期清单）

- 审计日期：2026-12-16
- 仓库：`C:\Users\zjuche\Documents\GitHub\rust_torrent-ui`（分支 `ui-polish`）
- 基线：提交 `6277ec9`（HEAD）。**本文所有文件:行号均指基线 `6277ec9`**，用 `git show 6277ec9:<file>` 核对，不受审计期间工作区并发改动影响。
- 审计方式：只读通读 `src/ui` 全部 13 个模块 + `docs/acceptance/m4-manual-checklist.md` 第 4/5 节；未运行 cargo、未执行任何 git 写操作、未修改除本文件外的任何文件。
- 并发说明：审计期间 4 个代码代理正在并发修改 `app.rs / tray.rs / mod.rs / paths.rs`（窗口/托盘/主题/快捷键）、`dialogs.rs`（对话框）、`details.rs`（详情面板）、`table.rs / state.rs`（表格与选择）。审计时工作区已出现 `app.rs`、`details.rs`、`mod.rs`、`strings.rs`、`tray.rs` 修改与新文件 `src/ui/window_geometry.rs`（未跟踪）。每条问题给出「在途改动方向」一栏，**基线缺口仍成立的才进入排期**；已被在途改动覆盖的列入第 2 节「转验收」，不重复立项。
- 优先级定义：
  - **P0**：崩溃、数据丢失、核心流程阻断、安全问题。
  - **P1**：明显影响日常使用、与验收清单预期不符、或存在用户被困/误操作风险，建议第一轮处理。
  - **P2**：体验打磨、边界与效率问题，可排入第二/三轮。
- 可验证性标记：**[无头]** 可在无 GUI 下用单元测试/egui 无头渲染/注入按键或几何探针覆盖；**[部分无头]** 逻辑可测、视觉需人工；**[人工]** 必须真实 GUI 验证。

---

## 1. 结论摘要

- **P0：0 条**。未发现崩溃、数据损坏或核心下载/添加/删除流程被阻断的问题；删除默认不删文件（`dialogs.rs:1219` 初始 `false`，`app.rs:677-680`），注册表写入有二次确认 Modal（`dialogs.rs:1115-1188`）。
- **P1：8 条**（P1-01 ~ P1-08），集中在：键盘操作缺失（快捷键、Esc、行导航）、错误可读性（失败行无标识）、长文本不可读、详情面板无法关闭、删除确认信息不足、托盘失败时窗口被困。
- **P2：24 条**（P2-01 ~ P2-24），覆盖表格细节、对话框、通知、窗口/托盘、性能、单实例、无障碍与文档一致性。
- 总体判断：M4 主流程（添加/下载/暂停/删除/设置/托盘/单实例）的**功能闭环完整、无头测试覆盖扎实**；主要短板是**键盘可达性、长文本/错误信息的可读性、面板与对话框的状态管理**三类，恰好都是 ui-polish 分支的目标，且多数为纯 UI 层改动、不触碰引擎命令契约。
- 与在途代理的关系：P1-01（快捷键）、P1-02（Esc）、P1-06（详情面板）、P2-11（详情截断/复制/批量/分片 tooltip）、P2-16/P2-17（托盘）、已知限制中的窗口记忆与主题跟随，**已有代理在改或已预埋文案**；第一轮排期应优先「对齐在途实现 + 补无头测试」，避免重复劳动与合并冲突。

---

## 2. 已覆盖 / 不重复立项

### 2.1 任务说明声明的 4 条已知限制（按要求不重复立项，仅登记）

> 说明：任务说明称这 4 条「已在验收清单第 5 节声明」，但基线 `6277ec9` 的 `m4-manual-checklist.md` 第 5 节（`docs/acceptance/m4-manual-checklist.md:292-302`）实际只列未验证项与 M5 延后项，**未逐条登记这 4 条**。建议按 P2-20 补登。以下按任务说明视为已声明限制，本审计不重复列为新问题。

1. **托盘菜单仅启动/停止（基线实际为「显示主窗口 / 退出」两项，`src/ui/tray.rs:100-104`）**：在途 `tray.rs` 工作区已扩展为「显示主窗口 / 添加任务… / 全部开始 / 全部暂停 / 退出」分组菜单（`tray.rs` 工作区 diff；文案常量 `strings.rs` 工作区 `TRAY_ADD/TRAY_START_ALL/TRAY_PAUSE_ALL`），`app.rs` 工作区已接 `TrayAction::Add/StartAll/PauseAll`。**转验收**，见 P2-17 残留项。
2. **对话框不支持滚轮滚动**：基线设置对话框有固定高度 `ScrollArea`（`dialogs.rs:1055-1061`，`max_height(460)`），添加对话框的文件列表有 `ScrollArea`（`dialogs.rs:583-586`，`max_height(160)`）；但添加对话框整体无外层滚动区，小屏高度不足时底部按钮可能超出屏幕。该项按已知限制不立项；若 dialogs 代理在途处理，转验收。
3. **窗口位置不记忆**：在途新增 `src/ui/window_geometry.rs`（未跟踪）+ `mod.rs` 工作区 diff（加载 `window_geometry.json`、恢复位置/尺寸/最大化）+ `app.rs` 工作区 `WindowStore` 接线。**转验收**（真实多显示器/屏幕外回退需人工，见 7.2）。
4. **深色模式不跟随系统**：在途 `app.rs` 工作区已显式 `egui_ctx.set_theme(egui::ThemePreference::System)`。**转验收**（真实系统深浅色切换需人工）。

### 2.2 验收清单第 5 节已声明的未验证项（不重复列为代码缺陷）

`m4-manual-checklist.md:294-302` 已声明：真实 GUI 渲染/布局观感、鼠标点击/拖拽/滚轮、系统文件/目录选择对话框、错误横幅/toast 视觉、真实托盘事件、真实窗口隐藏/恢复、单实例跨进程唤起、注册表真实写入、真实网络下载、与 qBittorrent 互操作。本审计只在对应条目里标注「需人工验证」，不把这些未验证项当作新缺陷。另：DHT 自动发现仅保存设置（`m4-manual-checklist.md:149-151`，`dialogs.rs` 中 DHT 复选框旁已有说明文案），属 M5 延后，不立项。

### 2.3 并发代理在途已覆盖的基线缺口（转验收，不进入第一轮新开发）

以下基线问题在审计时的工作区中已出现实现或预埋文案，**不再作为新排期项**，但需在代理合并后补测试/验收：

- 详情常规页信息哈希/保存路径一键复制与「已复制」反馈：`details.rs` 工作区 `general_copy_row` + `strings.rs` 工作区 `DETAILS_COPY_*` 常量。
- 详情文件页批量优先级（全部跳过/低/正常/高）：`details.rs` 工作区 `build_batch_priority_action` + `strings.rs` 工作区 `FILES_BATCH_*` 常量。
- 分片页色块悬停提示（单片/区间）与图例：`details.rs` 工作区 `piece_cell_tooltip`/`piece_cell_groups` + `strings.rs` 工作区 `PIECE_LEGEND_*`/`piece_tooltip_*`。
- 详情列表自适应列宽、长文本截断 + hover 全文、错误信息 hover：`details.rs` 工作区 `adaptive_column_width`/`general_text_row`。
- 托盘菜单扩展与批量动作：见 2.1。
- 窗口几何持久化、主题跟随系统：见 2.1。
- 全局快捷键主体（Ctrl+A / Delete / Space / Ctrl+N / Ctrl+,）：`app.rs` 工作区 `handle_shortcuts`（详见 P1-01）。

---

## 3. P1 问题清单（建议第一轮）

### P1-01 全局键盘快捷键为零，`select_all` 已实现但无生产调用方

- 位置：`src/ui/app.rs:225-254`（`render` 无任何按键消费）；`src/ui/state.rs:273-277`（`SelectionState::select_all`）、`src/ui/state.rs:280-284`（`clear`）。全模块基线 `git grep "Key::" 6277ec9 -- src/ui` 仅命中 `integration.rs` 的 `HKEY_CURRENT_USER` 误匹配，**没有任何 `Key::` / `key_pressed` / `consume_key` 调用**。
- 现状：Ctrl+A 全选、Delete 删除、Space 暂停/开始、Ctrl+N 添加、Ctrl+, 设置均无快捷键；`select_all` 目前只在测试中被调用（`app.rs:1396` 等测试模块）。键盘用户只能用 Tab 遍历按钮，表格行不可聚焦（见 P1-03）。
- 在途改动方向：`app.rs` 工作区已新增 `handle_shortcuts`（在控件渲染前消费 Ctrl+A / Delete / Space / Ctrl+N / Ctrl+,）、`shortcuts_allowed(dialog_open, egui_wants_keyboard_input)` 守卫、`toggle_selected`（有运行态则全暂停，否则全开始）。**尚未提交，且无对应无头按键测试**；注释明确「不处理 Esc（归对话框代理）」。
- 建议改法：
  1. 第一轮先与 app 代理对齐在途实现并补测试，不另起炉灶；
  2. 补无头测试：注入 `Key::A`+COMMAND、`Key::Delete`、`Key::Space`、`Key::N`、`Key::Comma`，断言选择集/删除确认/对话框打开；断言对话框打开或 TextEdit 聚焦时快捷键不触发（守卫函数 `shortcuts_allowed` 可直接单测）；
  3. 工具栏按钮 tooltip 追加快捷键提示（如「删除选中的任务（Delete）」），否则快捷键不可发现；
  4. 确认 Windows 下 `Modifiers::COMMAND` 映射为 Ctrl（egui 0.38 行为，需人工在真实 Windows 验证一次）。
- 无头测试：**[无头]** 逻辑与事件注入均可覆盖；tooltip 文案为纯字符串断言。
- 风险：**高冲突**（`app.rs`/`state.rs` 正被窗口/快捷键代理与表格代理并发修改）；不触碰引擎契约，全部走既有 `record_pending_remove`/`resume_selected`/`pause_selected`/对话框打开路径。

### P1-02 添加/设置普通窗口不响应 Esc 关闭

- 位置：`src/ui/dialogs.rs:506-511`（添加窗口 `egui::Window::new(...)`）、`src/ui/dialogs.rs:1042-1047`（设置窗口）。
- 现状：egui 0.38 的 `Window` 容器**不处理 Esc**（已核对框架源码 `~/.cargo/registry/src/.../egui-0.38.0/src/containers/window.rs`，全文无 `Key`/`Escape` 输入处理，仅有指针拖拽）；只有 `Modal::should_close()` 会消费 Esc（`egui-0.38.0/src/containers/modal.rs:151-163`）。基线中删除确认/注册表确认是 `Modal`（`dialogs.rs:1213`、`1115`），Esc 可关；添加/设置是普通 `Window`，Esc 无反应，键盘用户只能 Tab 到「取消」或点 X。
- 在途改动方向：`app.rs` 工作区 `handle_shortcuts` 注释「不处理 Esc（归对话框代理）」，但审计时 `dialogs.rs` 尚未修改，**存在职责空档**。
- 建议改法：在两个窗口的渲染处显式消费 `Key::Escape`（注意仅在窗口打开且无 Modal 叠层时生效，避免与删除/注册表 Modal 的 Esc 冲突），等价于点击「取消」：添加窗口走 `reset_after_close()`（`dialogs.rs:651-654`），设置窗口走 `dialogs.rs:1089-1095` 的丢弃草稿路径；或评估将两窗口改为 `egui::Modal`（见 P2-10，需一并决策）。
- 无头测试：**[无头]** 可注入 Esc 断言 `add_dialog.open == false`、设置草稿被丢弃；注意 Modal 叠层时 Esc 应只关最上层。
- 风险：**中冲突**（`dialogs.rs` 由对话框代理负责，需先对齐其方案）；不碰引擎。

### P1-03 表格行无键盘导航，选择只能鼠标

- 位置：`src/ui/table.rs:122-198`（行渲染与点击）；选择状态 `src/ui/state.rs:227`（`SelectionState::click` 仅由指针事件驱动）。
- 现状：表格是自定义 `egui_extras` 行，未消费任何方向键；`SelectionState.focus` 只在鼠标点击时设置，键盘无法移动焦点/选择，无 Home/End/PageUp/PageDown；accesskit 特性已在 `Cargo.toml:17` 启用（`eframe/accesskit`），但自定义行不暴露为可聚焦/可选择的无障碍节点，读屏用户无法操作任务列表。
- 在途改动方向：表格/选择代理正在改 `table.rs`/`state.rs`；审计时 `strings.rs` 工作区的 `[UI-POLISH: table/state]` 预埋锚点仍为空，尚未落盘（行号随并发写入漂移，以锚点文本为准）。
- 建议改法：
  1. 在 `show_task_table` 消费 ↑/↓（含 Shift 连选）、Home/End、PageUp/PageDown，复用 `SelectionState` 的 anchor/focus/selected 模型（`state.rs:227-277` 已有 click/select_all 基础）；
  2. 焦点行变化时用 `ui.scroll_to_rect`/`scroll_to_cursor` 保证可见（egui_extras 行虚拟化下需按行高换算 rect）；
  3. 与 P1-01 的 Space/Delete 快捷键共用同一选择集，避免两套状态；
  4. 无障碍：为行补 accessible name（任务名+状态），或至少保证 Tab 能到达表格容器。
- 无头测试：**[无头]** 注入按键后断言 `selection.focus/selected` 与滚动偏移（几何探针已有 `table::probe` 模式，`table.rs:221-245`）；滚动可见性的像素级表现 **[人工]**。
- 风险：**高冲突**（table/state 代理正在改）；建议等其当前改动落地后再做，或先与其约定 `SelectionState` 接口；不碰引擎。

### P1-04 失败任务在列表中无红色/错误标识，错误原因只能进详情面板看

- 位置：`src/ui/table.rs:142-144`（状态列仅 `ui.label(format::state_label(status.state))`，无颜色、无 tooltip）；错误详情仅在 `src/ui/details.rs:265-269` 常规页用 `error_fg_color` 显示。
- 现状：验收清单 4.8 明确预期「失败任务在列表/详情显示『错误』/**红色错误信息**并弹出错误 toast」（`docs/acceptance/m4-manual-checklist.md:268`），基线列表状态列是默认文本色，「错误」与「已暂停」视觉上无区分；用户不选中任务、不打开详情就看不到失败原因（`status.error`）。
- 在途改动方向：`details.rs` 工作区已给详情常规页错误行加 hover 全文；审计进行到该条目时 `table.rs` 状态列尚未落盘修改（并发代理可能随后写入，以基线行为准）。
- 建议改法：
  1. `Failed` 状态用 `ui.visuals().error_fg_color` 着色（与详情页一致，深浅色主题均有对比度）；
  2. 状态单元格加 `on_hover_text(status.error)`（错误为空时不弹）；
  3. 可选：状态列加小图标（⚠/●），避免纯颜色编码（无障碍）；
  4. 「开始」按钮对 Failed 可重试的语义已由 `resume_selected` 覆盖（`app.rs:654-665`，含 `Failed`），无需改引擎。
- 无头测试：**[部分无头]** 可断言 Failed 行渲染了错误色 RichText 与 tooltip 文本（egui 输出形状可断言）；实际对比度/视觉 **[人工]**。
- 风险：**中冲突**（table 代理在改）；不碰引擎。

### P1-05 长任务名截断后无 tooltip、无法查看/复制全名

- 位置：`src/ui/table.rs:130-132`（`ui.add(egui::Label::new(status.name.as_str()).truncate())`，无 `on_hover_text`）。
- 现状：名称列是 `Column::remainder().clip(true)`（`table.rs:96`），长任务名被截断且没有任何途径看全名（详情面板常规页名称同样是 Grid 文本，见 P2-11）；用户无法复制任务名/哈希。
- 在途改动方向：`details.rs` 工作区已给详情页长文本加截断+hover（`general_text_row`），但表格名称列未改。
- 建议改法：
  1. 名称 Label 截断后 `.on_hover_text(status.name)`；右键菜单增加「复制任务名」（`ctx.copy_text`，egui 0.38 已在详情复制中使用，见 `details.rs` 工作区 `general_copy_row`）；
  2. **信息哈希不要在表格行复制**：已核对快照 `TorrentStatus`（`src/session/mod.rs:112-129`）只有内部数字 `id: TorrentId(u64)`（`mod.rs:100`），**不含 info_hash**；哈希仅存在于选中后的详情快照 `TorrentDetails.info_hash: Option<String>`（`src/session/details.rs:17`），详情页在途复制按钮已覆盖。若要在列表复制哈希，必须改引擎快照契约，本轮不做。
- 无头测试：**[部分无头]** tooltip 文本可断言；hover 触发的真实显示 **[人工]**。
- 风险：**中冲突**（table 代理在改）；不碰引擎。

### P1-06 详情面板无法关闭/折叠，且没有任何清空选择的入口

- 位置：`src/ui/app.rs:832-858`（`show_details` 仅在 `self.details_id == Some(id)` 时渲染底部面板，无关闭按钮）；表格空白区点击不清除选择（`src/ui/table.rs:167-180` 只处理行 `response`）；Esc 不清选择（无按键处理，见 P1-01/P1-02）。
- 现状：一旦选中任务，底部 230px 高的详情面板常驻（可拖拽调高，`app.rs:847-849`），用户无法关闭它来扩大表格区域；也无法通过点击空白/Esc 清空选择，导致工具栏「暂停/删除」始终作用于旧选择集，容易误操作。
- 在途改动方向：`app.rs` 工作区给详情面板加了自定义拖拽分隔条与双击恢复默认高度（`DETAILS_MIN/MAX_HEIGHT`、`details_height` 字段），但**没有关闭/折叠按钮，也没有清空选择逻辑**；`details.rs` 工作区同样未加关闭入口。
- 建议改法（任选其一或组合）：
  1. 详情面板标题栏右侧加「关闭」按钮，点击置 `details_id = None`（面板消失，选择集可保留或一并清空）；
  2. 表格空白区域点击（非行响应）调用 `selection.clear()`（`state.rs:280-284` 已实现）；
  3. Esc 在无对话框时清空选择（与 P1-01 快捷键同处实现，注意与 P1-02 的对话框 Esc 互斥）；
  4. 折叠为一条标题栏（工作量更大，可放第二轮）。
- 无头测试：**[无头]** 点击关闭按钮后断言 `details_id` 为 `None` 且面板不渲染；空白点击/ Esc 后断言 `selection.is_empty()`。
- 风险：**中高冲突**（app/details 两个代理都在改这两个文件）；建议第一轮先与 app 代理确认交互方案（关闭 vs 折叠），不碰引擎。

### P1-07 删除确认弹窗信息不足、无不可逆后果警示、Enter 不确认

- 位置：`src/ui/dialogs.rs:1205-1244`（Modal 本体）；文案 `dialogs.rs:1217`（仅「确定删除选中的 N 个任务吗？」）；删文件勾选 `dialogs.rs:1219`（默认不勾，`app.rs:677-680`）；按钮 `dialogs.rs:1222-1238`（无 Enter 绑定，全模块无 `Key::` 消费）。
- 现状：
  1. 多选删除时不显示任何任务名，用户无法核对将删哪些任务；
  2. 勾选「同时删除下载的文件」后，弹窗没有「将永久删除磁盘文件且不可恢复」的后果警示（仅复选框一行字），误勾代价高；
  3. Modal 支持 Esc 取消（`dialogs.rs:1240-1242`，框架 `Modal::should_close`），但 Enter 不能确认，键盘流需 Tab 到「删除」按钮。
- 在途改动方向：`dialogs.rs` 审计时未修改；对话框代理负责该文件，需协调。
- 建议改法：
  1. 文案区列出前 3 个任务名 +「等 N 个任务」（任务名可从快照按 `state.ids` 取，纯 UI）；
  2. `delete_files == true` 时显示红色警示行（如「将同时删除已下载的文件，此操作不可恢复」），不勾选时显示普通说明；
  3. 弹窗内消费 Enter 触发确认（注意焦点在复选框/按钮上时避免重复触发，可仅在无文本输入时响应）；
  4. 确认按钮默认焦点（egui `request_focus`），提升键盘可达性。
- 无头测试：**[无头]** 文案/警示随勾选状态切换可断言；Enter 注入可断言 `Confirm` outcome。
- 风险：**低-中冲突**（dialogs 代理在改同文件，建议其合并后再改或先约定）；不碰引擎，删除命令仍走既有 `remove(id, delete_files)`。

### P1-08 关闭到托盘但托盘创建失败时，窗口隐藏后无恢复入口

- 位置：`src/ui/app.rs:158-164`（托盘创建失败仅把错误加入启动横幅，`tray = None`）；`src/ui/app.rs:368-371`（`should_hide_on_close(close_requested, quitting, close_to_tray)` 为真即 `CancelClose` + `hide_to_tray`，**不检查 `self.tray.is_some()`**）。
- 现状：用户在设置中开启「关闭按钮最小化到托盘」（`session/mod.rs:75` 默认 `false`，但可开启）后，若本机托盘图标创建失败（资源管理器异常、托盘组件问题等），点 X 会隐藏窗口且没有托盘图标可恢复；只能靠再次启动程序经单实例转发唤起（`instance.rs` 转发 + `app.rs:321-327` 调 `show_window`），普通用户不知道该路径，表现为「程序消失」。
- 在途改动方向：`app.rs` 工作区扩展了托盘动作接线与窗口几何，但未处理 `tray=None` 与关闭拦截的关系。
- 建议改法：
  1. `should_hide_on_close` 增加 `tray_available: bool` 参数（纯函数，便于测试），托盘不可用时不拦截关闭（直接退出），或拦截时弹 toast/横幅说明「托盘不可用，已改为直接退出」；
  2. 托盘创建失败的横幅（`app.rs:163`）补充恢复方式说明（如「可重新启动程序唤起窗口」）；
  3. 可选：托盘失败时自动把 `close_to_tray` 视为 false 并在设置中回显。
- 无头测试：**[无头]** 纯函数 `should_hide_on_close` 增加 tray 维度用例；`tray=None` 时关闭不被取消可在无头 app 测试中断言。
- 风险：**低冲突**（app 代理在改该函数附近，需协调）；不碰引擎。

---

## 4. P2 问题清单（第二轮及以后）

> 编号为登记序号，按模块分组呈现，因此各小节内编号不连续；排期与交叉引用一律以编号为准。

### 4.1 表格与选择

#### P2-01 表头排序指示符在窄列被裁切，排序反馈可能不可见

- 位置：`src/ui/table.rs:106-111`（表头 `ui.strong(label)`，无截断）、`src/ui/table.rs:207-219`（`header_label` 追加 ` ▲/▼`，`strings.rs:14-16`）；列宽 `src/ui/table.rs:24-31`（状态 48、分享率 48、种子/连接 66、速度/ETA 70）。
- 现状：表头在 `Column::exact` 固定宽单元格内按水平布局默认 `Extend` 不换行（egui `Ui::wrap_mode`，`egui-0.38.0/src/ui.rs:628-644`），列又有 clip；「种子/连接 ▲」「分享率 ▼」等带指示符的文本宽度超过 66/48px 列宽时，箭头被裁掉，用户看不到当前排序列/方向。
- 建议：指示符用独立小列或在表头右侧固定绘制（不占文本宽度）；或表头文本截断并为箭头预留 ~14px；或窄列只显示箭头不显示文字（配合 tooltip）。
- 无头测试：**[部分无头]** 可用 egui 字体测量断言排序后表头 galley 宽度 ≤ 列宽（仓库已有 `table::probe` 几何探针模式）；实际裁切 **[人工]**。
- 风险：**中冲突**（table 代理在改）；不碰引擎。

#### P2-02 空筛选结果与「无任务」共用同一空态文案，且表头消失

- 位置：`src/ui/table.rs:70-76`（`if rows.is_empty() { 显示 EMPTY_TORRENT_LIST; return; }`，提前返回导致表头不渲染）；数据来源 `src/ui/app.rs:915-923`（传入过滤+排序后的行）；空态文案 `src/ui/strings.rs:58`（「暂无任务，点击"添加"开始下载」）。
- 现状：库中有任务但当前筛选（如「错误」）无匹配时，显示与真正空库相同的「暂无任务，点击添加」，误导用户以为任务丢失；且表头随提前返回消失，无法在空结果上切换排序。
- 建议：区分两种空态：`snapshot.torrents` 为空 → 现有引导文案；过滤后为空 → 「当前筛选下没有任务」并保留表头（或提供「清除筛选」按钮）。
- 无头测试：**[无头]** 构造有任务但筛选无匹配的快照，断言文案与表头存在。
- 风险：**低冲突**（table 代理在改，注意合并）。

#### P2-03 工具栏「开始/暂停」按钮启用态与实际语义不符，静默无反馈

- 位置：`src/ui/app.rs:727-740`（仅按 `has_selection` 启用）；`resume_selected` `src/ui/app.rs:654-665`（静默跳过非 Paused/Failed）；`pause_selected` `src/ui/app.rs:667-672`（对所有选中 id 直接发 pause，含已完成任务）。
- 现状：选中全部为「已完成」时「开始」仍可点，点击后无任何反应（`resume_selected` 全部跳过）；对已完成任务点「暂停」会向引擎发无意义命令，可能产生错误 toast；按钮 tooltip 只有固定说明（`app.rs:731,737`），不显示选中数量与可执行性。
- 建议：按选中任务状态计算启用态（存在 Paused/Failed → 开始可用；存在 Queued/Downloading → 暂停可用），或点击后对「无可执行任务」给 toast 说明；tooltip 显示「已选 N 项」。
- 无头测试：**[无头]** 抽纯函数 `selection_actions(ids, snapshot) -> {can_resume, can_pause}` 单测。
- 风险：**中冲突**（app 代理在改工具栏/快捷键，需协调）；不碰引擎（仍走既有命令）。

#### P2-04 右键菜单多选语义不一致，且缺全选/复制等常用项

- 位置：`src/ui/table.rs:181-196`（菜单中「开始/暂停」只作用于 `status.id` 单行，「删除任务」作用于整个 `selection`）；右键先 `selection.right_click`（`table.rs:177-180`）。
- 现状：多选状态下右键其中一行，「开始/暂停」只对该行生效而「删除」对全部选中生效，语义不一致；菜单无「全选」「复制任务名」「打开保存目录」等常用项。
- 建议：多选时右键菜单的开始/暂停/删除统一作用于整个选择集（或右键未选中行时先单选——`right_click` 已实现该行为，需确认多选时不被覆盖）；补「全选」（复用 `select_all`）与「复制名称」；「打开保存目录」涉及系统调用，可放第二轮并评估是否需要引擎/平台层支持。
- 无头测试：**[无头]** 断言菜单 action 载荷（`TableAction::Resume/Pause/Remove` 的 id 列表）。
- 风险：**中冲突**（table 代理）；「打开目录」不建议本轮做（见第 6 节）。

#### P2-05 双击任务行无任何动作

- 位置：`src/ui/table.rs:172-173`（`response.double_clicked()` 仅调用 `selection.click` 选中）。
- 现状：主流下载器双击行通常切换暂停/开始或打开详情；本应用双击只完成与单击相同的选中，无反馈。
- 建议：双击切换暂停/开始（复用 `toggle_selected` 思路，注意双击行可能处于多选集合中，语义需明确为「对该行」或「对选择集」），并在帮助/tooltip 中说明；也可选择双击聚焦详情面板（当前选中已自动显示详情，收益低）。
- 无头测试：**[无头]** 注入 double-click 断言 action。
- 风险：**低冲突**（table 代理）。

#### P2-22 缺少任务名/哈希搜索框，任务量大时定位困难

- 位置：侧栏只有 5 个状态过滤项 `src/ui/app.rs:885-913`；过滤模型 `src/ui/state.rs:55-99`（`FilterState` 仅状态维度）。
- 现状：2000 任务场景（已有无头渲染测试 `headless_render_many_torrents`）只能按状态筛选，不能按名称/哈希子串搜索。
- 建议：在侧栏顶部或工具栏加搜索 `TextEdit`，在 `filtered_sorted` 前叠加名称/info_hash 子串过滤（纯 UI 过滤，不碰引擎）；搜索词与过滤、排序组合；空结果复用 P2-02 的空态。
- 无头测试：**[无头]** 过滤纯函数单测（大小写、哈希前缀、空串）。
- 风险：**中冲突**（app/state 代理在改）；建议第二轮，等表格代理合并后做。

#### P2-23 列宽、排序、筛选状态不持久化

- 位置：`src/ui/table.rs:96-104`（列宽固定，仅名称列 remainder）；`src/ui/state.rs` 的 `UiState` 中 `filter/sort` 为内存态，重启复位。
- 现状：用户调整的排序/筛选重启后丢失；列宽不可拖拽（egui_extras 支持 `Column::resizable`，当前未用）。
- 建议：第二轮评估：列宽可拖拽 + 排序/筛选/列宽持久化到数据目录（可复用在途 `window_geometry.rs` 的防抖落盘/脏数据校验模式，但不要与其耦合）；优先级低于搜索与快捷键。
- 无头测试：**[无头]** 持久化纯函数可测；拖拽交互 **[人工]**。
- 风险：**中冲突**（table 代理）；不碰引擎。

### 4.2 对话框

#### P2-08 设置对话框：取消/X 丢弃未保存修改无确认；校验一次只报第一个错误；数字输入无步进/过滤；无「恢复默认」

- 位置：`src/ui/dialogs.rs:1089-1095`（`cancel_clicked || !open` 直接 `state.open=false` 并清空 error，草稿丢弃）；校验 `src/ui/dialogs.rs:733`（`to_config` 返回首个 `Err`）与 `src/ui/dialogs.rs:956-985`（`submit_settings` 消费）；数字字段渲染在 `src/ui/dialogs.rs:867-955`（`show_settings_sections`，自由 `TextEdit`，下载目录框 `desired_width(380)` 在 `dialogs.rs:902`）。
- 现状：
  1. 改了端口/限速等字段后误点取消或 X，修改静默丢失；
  2. 多个字段同时非法时只显示第一个错误，需反复提交；
  3. 端口/连接数等数字框可输入任意文本（如字母、负数），仅保存时报错，无输入过滤/步进按钮；
  4. 无「恢复默认设置」入口。
- 建议：
  1. 草稿脏检查（与打开时快照比较），有修改时取消弹确认 Modal（复用 `egui::Modal`）；
  2. `to_config` 聚合全部字段错误（或字段级内联错误），一次展示；
  3. 数字字段改用 `egui::DragValue` 或 `TextEdit` + 输入过滤 + 范围约束（范围常量已在 `strings.rs:198-200` 有提示文案）；
  4. 「恢复默认」按钮需二次确认并仅重置草稿（不立即保存）。
- 无头测试：**[无头]** 脏检查、错误聚合、范围校验均为纯函数可测；Modal 交互可注入。
- 风险：**中冲突**（dialogs 代理在改该文件）；不碰引擎（保存仍走 `update_config`，引擎侧已有 clamp，见 `m4-manual-checklist.md:120`）。

#### P2-09 添加对话框：Enter 不提交、检视中无法取消、文件复选框无 accessible name、长路径/哈希无截断复制

- 位置：按钮区 `src/ui/dialogs.rs:630-648`（无 Enter 绑定）；检视中状态 `src/ui/dialogs.rs:540-548`（仅禁用「选择文件」按钮并显示 spinner）；文件复选框 `src/ui/dialogs.rs:599`（`ui.checkbox(checked, "")` 空标签）；已选文件路径/检视信息 `src/ui/dialogs.rs:550-559`（`ui.label` 长文本，垂直布局会换行但不可复制、无截断提示）；文件源优先级 `src/ui/dialogs.rs:420-426`（已检视文件优先于文本源）。
- 现状：
  1. 填完磁力链接后按 Enter 无反应，必须鼠标点「确定」；
  2. 检视 `.torrent` 期间（引擎读取慢/卡住）界面只显示 spinner，用户可关闭窗口（关闭后回执转 detached 轮询，`dialogs.rs:356-394`，设计已考虑），但没有显式「取消检视」按钮；
  3. 文件列表每行复选框无文本标签（文件名在相邻 label），无障碍树中复选框无名；
  4. 长路径/信息哈希换行显示但无法一键复制；
  5. 文本框已输入磁力链接、又选择了 `.torrent` 文件时，提交静默优先文件（帮助文案 `dialogs.rs:533` 有说明，但选择文件后无即时提示）。
- 建议：
  1. 单行输入框内 Enter 触发提交（注意与 P1-02 Esc、P1-01 全局快捷键的焦点守卫协调）；
  2. 检视中提供「取消」（UI 层丢弃回执即可，引擎侧 inspect 不可取消也无妨，结果到达后按 `selected_file` 不匹配丢弃，逻辑已存在于 `dialogs.rs:290-293`）；
  3. 复选框与文件名用同一行可点击区域（`ui.checkbox` 带文件名标签或整行 `selectable_label`），补 accessible name；
  4. 路径/哈希截断 + hover 全文 + 复制按钮（可复用详情页在途的复制模式）；
  5. 选择文件后在文本源区显示「将使用所选文件，文本源被忽略」提示，或清空/禁用文本框。
- 无头测试：**[无头]** Enter 提交、取消检视、文件优先提示均可测；视觉 **[人工]**。
- 风险：**中冲突**（dialogs 代理）；不碰引擎。

#### P2-10 添加/设置窗口为非模态，可与主窗口及彼此堆叠

- 位置：`src/ui/dialogs.rs:506`、`src/ui/dialogs.rs:1042`（普通 `egui::Window`，非 Modal）；`src/ui/app.rs:931-962`（每帧无条件依次渲染添加、设置、删除确认）。
- 现状：添加/设置窗口打开时主窗口工具栏仍可点击，可在添加窗口打开时再开设置、再点删除，形成多窗口堆叠；删除确认是 Modal 会盖住一切，但添加/设置之间、以及它们与主窗口之间没有模态约束，用户可能在不知情下操作背后的任务。
- 建议：评估将添加/设置改为 `egui::Modal`（背景拦截 + 焦点陷阱），或打开任一对话框时禁用主窗口工具栏/侧栏；注意在途设计要求「添加对话框关闭后仍轮询在途回执」（`dialogs.rs:479-485` 注释），模态化不影响后台轮询。
- 无头测试：**[部分无头]** 可断言对话框打开时工具栏按钮 disabled；模态背景拦截需人工确认观感。
- 风险：**中高冲突**（dialogs 代理正在重构该文件）；不碰引擎。

#### P2-24 对话框内联错误与 toast 错误双显

- 位置：添加失败 `src/ui/dialogs.rs:334-341`（`state.error = Some(...)` 同时 `notices.push(...)`）；设置保存失败/校验失败 `src/ui/dialogs.rs:968-983`（同样内联 + notice）。
- 现状：对话框打开时同一错误既显示在对话框内联红色文本，又弹右下角 toast，信息重复；对话框关闭后内联不可见、toast 才是必要通道（代码注释 `dialogs.rs:303-309` 已说明关闭时才需要 toast，但失败分支未按 `state.open` 区分）。
- 建议：对话框打开时只显示内联错误；仅当对话框已关闭（或回执在关闭后到达）时推 toast；`poll_add`/`submit_settings` 分支按 `state.open` 条件推送。
- 无头测试：**[无头]** 打开/关闭两种状态下断言 notices 数量。
- 风险：**低冲突**（dialogs 代理）。

### 4.3 详情面板

#### P2-11 详情列表截断无 tooltip、固定列宽、分片无悬停、批量优先级缺失、常规页长值溢出（基线缺口，在途已大部分覆盖，转验收）

- 位置（基线）：
  - 通用截断单元格无 tooltip：`src/ui/details.rs:294-303`（`text_cell` 仅 `.truncate()`），用于节点地址 `details.rs:342`、Tracker URL `details.rs:384`、文件路径 `details.rs:433`；
  - 节点页 5 列固定宽合计 632 + 4×12 间距 = **680px**：`src/ui/details.rs:318`（`[200,160,64,100,108]`，间距常量 `details.rs:37`）；
  - 文件页优先级每行单独修改、每帧只取第一个变更：`src/ui/details.rs:418-462`（`changed.is_none()` 守卫在 `details.rs:456`）；
  - 分片页 `Sense::hover()` 分配了响应但 `_response` 未使用、无 tooltip/点击：`src/ui/details.rs:513-531`；
  - 常规页 Grid 默认不换行（egui `Grid` 默认 `max_cell_size=INFINITY`，`egui-0.38.0/src/grid.rs`；`wrap_text()==false`），长哈希/长路径在 `src/ui/details.rs:243-271` 中按 Extend 溢出，无截断/复制。
- 在途改动方向：`details.rs` 工作区已实现自适应列宽（`adaptive_column_width`）、常规行截断+hover+复制按钮（`general_text_row`/`general_copy_row`）、批量优先级（`build_batch_priority_action`）、分片区间 tooltip 与图例（`piece_cell_tooltip`/`piece_cell_groups`）、错误行 hover。**上述基线缺口基本被覆盖**。
- 残留建议（合并后验收）：
  1. 节点页 680px 固定宽在 800px 最小窗口（`mod.rs:65`）+ Windows 125%/150% 缩放时的实际裁切需 **[人工]** 确认；在途自适应列宽是否覆盖节点页需核对；
  2. 分片色块点击查看单片详情（序号/状态）暂不做，tooltip 已满足只读需求；
  3. 文件页「已下载」列在途已加 tooltip（`strings.rs` 工作区 `file_downloaded_tooltip`），验收时确认接线。
- 无头测试：**[部分无头]** 在途纯函数（列宽测量、分组、批量 action 构造）可测；视觉与缩放 **[人工]**。
- 风险：**高冲突**（details 代理正在大改，避免重复提交）。

#### P2-12 详情轮询固定 5Hz，空闲时也不退避

- 位置：`src/ui/app.rs:520-572`（`update_details`，节流间隔 `DETAILS_POLL_INTERVAL`，判断在 `app.rs:549-554`）。
- 现状：只要选中任务，每 200ms 发一次 `client.details(id)` 只读查询，即使任务已完成、无速率变化、面板无交互；窗口隐藏时 `render` 不执行所以会暂停（`app.rs:1012-1014` 的 `ui` 入口），但窗口可见且空闲时持续轮询，增加引擎 actor 负担与唤醒。
- 建议：无速率/无状态变化/无待处理优先级回执时退避到 1~2s；或改为事件驱动（快照变化时若选中任务状态/速率变化再拉详情）；保留优先级变更后的立即刷新（现有 `details_epoch` 机制，`app.rs:872-878`）。
- 无头测试：**[无头]** 节流/退避纯函数可测（用注入时钟）。
- 风险：**低冲突**（app 代理在改该文件）；只读查询，不碰引擎契约。

### 4.4 通知、横幅与反馈

#### P2-06 Toast：6 秒过期、无悬停暂停/复制、长文本不换行、遮挡详情面板

- 位置：TTL 常量 `src/ui/app.rs:33`（`TOAST_TTL = 6s`，过期逻辑 `expire_toasts` 起于 `app.rs:622`）；可见上限 `TOAST_MAX_VISIBLE = 5` 在 `app.rs:35`、队列上限 32 在 `app.rs:37`；渲染 `src/ui/app.rs:964-1002`（锚点 `app.rs:971` `RIGHT_BOTTOM, (-12,-40)`、`interactable(true)` `app.rs:973`、最大宽 420 `app.rs:981`、横向行 `app.rs:983-993`）。
- 现状：
  1. 错误 toast（如 `错误: 任务名 - 引擎原因`，`strings.rs:321-323`）6 秒后自动消失，长错误来不及读完，且无「点击复制」；
  2. 无悬停暂停计时；
  3. toast 行在 `ui.horizontal` 内，egui 水平布局默认 `Extend` 不换行（`egui-0.38.0/src/ui.rs:638-643`），超长错误可能撑破 420 上限；
  4. 锚点距底 40px，正好压在底部详情面板右下角（详情面板高 230，`app.rs:849`），toast 显示期间会挡住详情页文件/节点表格的右下角交互；
  5. 最多 5 条可见（`app.rs:35`），无容器最大高度/滚动。
- 建议：错误类 toast 延长 TTL 或常驻至手动关闭；hover 暂停过期；文本显式 `wrap`（在水平布局内给 label 固定可用宽度或改用垂直布局）；加「复制」小按钮；锚点改为相对中央区右下角（避开底部面板）或上移到详情面板之上；容器限高并滚动。
- 无头测试：**[部分无头]** TTL/暂停计时/堆叠裁剪为纯逻辑可测；换行与遮挡需 **[人工]** 几何确认。
- 风险：**低冲突**（app 代理在改该文件，注意合并）。

#### P2-07 启动错误横幅全局一次性关闭，错误文本不可复制、无单条关闭

- 位置：`src/ui/app.rs:113`（`dismissed_errors: bool`）、`src/ui/app.rs:768-790`（横幅渲染，关闭按钮 `app.rs:782-784`，错误列表 `app.rs:786-788` 为普通 `ui.label`）。
- 现状：横幅只有一个「关闭」按钮，关闭后所有启动错误（含托盘失败、数据目录打开失败、损坏种子加载失败）永久消失；错误文本不可选择复制，排查问题时只能手抄；多条错误无逐条关闭。
- 建议：错误文本用可选择 Label（egui 文本选择）或加「复制全部」；支持单条关闭/折叠；关闭后可在状态栏或「关于」中保留入口（后者可放第二轮）。
- 无头测试：**[无头]** 关闭状态机可测；文本选择为框架能力，视觉 **[人工]**。
- 风险：**低冲突**。

### 4.5 窗口、托盘与系统集成

#### P2-16 「最小化到托盘」默认开启但首次隐藏无任何提示

- 位置：默认值 `src/session/mod.rs:74`（`minimize_to_tray: true`，`close_to_tray: false`）；隐藏逻辑 `src/ui/app.rs:375-382`。
- 现状：用户点最小化后窗口直接消失到托盘（任务栏无图标），首次使用时容易误以为程序崩溃/丢失；无 toast 说明「已最小化到托盘，点击托盘图标恢复」。
- 建议：首次触发隐藏时推一条普通 toast（可加「不再提示」持久化到配置，或仅每次会话首次）；与 P2-06 toast 改造一起做。
- 无头测试：**[无头]** 「本会话已提示」状态机可测。
- 风险：**低冲突**（app 代理在改窗口逻辑）。

#### P2-17 托盘 tooltip 仅应用名，菜单项无启用/禁用态

- 位置：基线菜单 `src/ui/tray.rs:100-104`（仅显示/退出，全部 `enabled=true`）；tooltip `src/ui/tray.rs:111`（`with_tooltip(strings::APP_NAME)`）；左键行为 `tray.rs:114`（`with_menu_on_left_click(false)` + 事件处理）。
- 在途改动方向：`tray.rs` 工作区已扩展分组菜单（添加/全部开始/全部暂停），但菜单项仍全部启用；`app.rs` 工作区已接动作。
- 现状（残留）：无任务时「全部开始/全部暂停」仍可点（`resume_selected`/`pause_selected` 静默或发空命令，见 P2-03）；托盘 tooltip 不显示下载/上传速率或任务数，无法快速判断运行状态。
- 建议：按快照状态用 `MenuItem::with_enabled` 禁用无意义项（tray-icon 0.28 支持）；tooltip 显示「rust_torrent · 下载 x/s · 任务 N」（数据已在状态栏聚合，`app.rs:793-815` 可复用）；托盘图标可随状态切换（下载中/空闲），需额外图标资源，可暂缓。
- 无头测试：**[部分无头]** 菜单 id/动作映射已有测试（`tray.rs` 测试模块）；启用态计算可抽纯函数；真实托盘显示 **[人工]**。
- 风险：**中冲突**（tray 代理正在改）；不碰引擎。

#### P2-18 单实例监听线程单连接阻塞、次实例转发失败无 GUI 提示、未知启动参数静默忽略

- 位置：
  - 监听循环内联处理连接：`src/ui/instance.rs:247-248`（`accept` 后直接 `handle_connection`），单连接读写超时 `src/ui/instance.rs:257-259`（`CONNECTION_TIMEOUT`）；
  - 转发总时限 `src/ui/instance.rs:32`（`FORWARD_TOTAL_TIMEOUT = 3s`）、`src/ui/instance.rs:311-312`；
  - 次实例失败路径：`src/ui/mod.rs:37-41`（`acquire(...).map_err(|err| anyhow!("{err}"))?` 失败即把 Err 传出 `run()`；`InstanceOutcome::Forwarded` 时 `mod.rs:40` `return Ok(())` 正常退出）；`src/main.rs` 为 `fn main() -> anyhow::Result<()>` 且无 `windows_subsystem = "windows"` 属性，控制台子系统下失败仅 stderr 输出，资源管理器双击启动时控制台窗口一闪而过；
  - 启动参数解析静默跳过：`src/ui/instance.rs:131`（`trimmed.is_empty() || trimmed.starts_with('-')` 直接跳过；非 `.torrent` 现存文件、未知协议同样被忽略）。
- 现状：
  1. 主实例监听线程是单线程 accept 循环，一个连上但不发数据的连接会阻塞后续 accept 最长 2s（`CONNECTION_TIMEOUT`），期间次实例转发可能重试到 3s 总时限后失败；
  2. 次实例转发失败（主实例卡死/端口文件损坏）时用户看不到任何提示；
  3. 双击一个不支持的文件（如 `.txt`）或带未知参数启动时，参数被静默丢弃，主实例无任何反馈。
- 建议：
  1. `handle_connection` 放到独立线程（或用短超时 + 非阻塞 accept），避免拖慢 accept 循环；
  2. 次实例转发失败时在 Windows 弹原生 MessageBox（或至少写日志文件 + 保留控制台），需评估是否引入新依赖（可先用 `windows-sys`/`winreg` 同生态，或 `rfd`/`native-dialog`，**注意依赖体积与 M5 冲突，建议第二轮再定**）；
  3. 被忽略的启动参数经 `instance_rx`/启动输入通道回传主实例，以 toast 提示「已忽略不支持的参数：xxx」（协议层加一个 ignored 列表，属 UI 层 IPC 扩展，不碰引擎）。
- 无头测试：**[无头]** 参数解析、超时预算、token 校验均已有测试；连接阻塞可加并发测试；MessageBox 与真实跨进程 **[人工]**（验收清单 4.6 已声明未验证）。
- 风险：**低冲突**（`instance.rs` 不在 4 个代理当前修改列表）；第 2 项若引入新依赖需与 M5 依赖规划对齐。

#### P2-19 数据目录回退到当前工作目录

- 位置：`src/ui/paths.rs:19-21`（`dirs::config_dir()` 为 `None` 时 `unwrap_or_else(|| PathBuf::from("."))`）。
- 现状：极端环境（无 `APPDATA`/`HOME`，如某些服务账户）下数据目录退化为进程当前工作目录，可能把 `config.toml`、`torrents/`、`runtime/instance.port` 写到不可预期位置（甚至只读目录导致启动失败）。
- 建议：回退到 `std::env::temp_dir().join("rust_torrent")` 或直接返回错误并在启动横幅/控制台明确提示；与在途窗口代理对 `paths.rs` 的修改协调。
- 无头测试：**[无头]** 路径解析纯函数可测（注入 `config_dir`）。
- 风险：**低冲突**（paths.rs 在窗口代理负责范围内，需协调）；不碰引擎。

### 4.6 性能与状态

#### P2-13 每帧克隆全部任务状态

- 位置：`src/ui/app.rs:916-919`（`filtered_sorted(...).into_iter().cloned().collect::<Vec<TorrentStatus>>()`），随后 `show_task_table(ui, &rows_owned, ...)`（`app.rs:922`）。
- 现状：`filtered_sorted` 已返回 `Vec<&TorrentStatus>`，这里每帧再深拷贝全部任务状态（2000 任务时每帧分配 ~2000 个结构体），而表格只需要只读引用。
- 建议：`show_task_table` 改收 `&[&TorrentStatus]`（或泛型化），消除克隆；注意 `table.rs` 内 `visible_order` 等仍可由引用派生。
- 无头测试：**[部分无头]** 行为测试不变；分配数可用基准/计数断言，收益主要靠代码审查与 2000 行无头渲染耗时对比。
- 风险：**中冲突**（table 代理正在改签名，建议其合并后再做）；不碰引擎。

#### P2-14 过滤计数每帧 5 次全量扫描，且与过滤/排序重复遍历

- 位置：`src/ui/app.rs:895-901`（侧栏 5 个过滤项各 `filter().count()` 一次）+ `app.rs:916`（中央区再次 `filtered_sorted` 全量过滤+排序）。
- 现状：每帧对快照做 5 次计数扫描 + 1 次过滤排序，共 6 次 O(n) 遍历；2000 任务量级无感知，万级任务时可感知。
- 建议：快照更新时（`refresh_snapshot`）一次性计算各过滤计数与可见行缓存，帧内复用；或在 `FilterState` 上提供计数聚合函数。
- 无头测试：**[无头]** 计数聚合纯函数单测。
- 风险：**低冲突**（app/state 代理）；不碰引擎。

#### P2-15 状态栏信息稀疏，单行文本在窄窗口可能溢出

- 位置：`src/ui/app.rs:792-830`（仅下载/上传速率、连接、种子、任务数，`app.rs:816-827` 单行 `ui.label(line)`）；文案 `src/ui/strings.rs:283-303`。
- 现状：无选中任务数、当前筛选名、磁盘剩余空间、DHT 状态；水平布局 label 默认 Extend（同 P2-06），800px 最小窗口下若速率文本很长（如 `1024.00 KiB/s`）存在溢出/挤压风险；无截断或 tooltip。
- 建议：增加「已选 N 项」「筛选：全部」；长文本 truncate + hover 全文；磁盘剩余空间需系统调用/引擎支持，**建议暂缓**（见第 6 节）。
- 无头测试：**[部分无头]** 文案组装可测；溢出需 **[人工]** 几何确认。
- 风险：**低冲突**。

### 4.7 无障碍与文档

#### P2-21 无障碍：自定义表格行/空标签复选框无 accessible name，Tab 顺序未系统走查

- 位置：`Cargo.toml:17`（已启用 `eframe/accesskit`）；自定义表格行 `src/ui/table.rs:122-198`；空标签复选框 `src/ui/dialogs.rs:599`；详情页自定义色块 `src/ui/details.rs:513-531`。
- 现状：accesskit 已接入但未系统补无障碍名称：表格行不是可访问节点、添加对话框文件复选框无名称、分片色块无名称；egui 默认 Tab 焦点顺序未在真实读屏器（Windows 讲述人/NVDA）下走查。
- 建议：第一轮先补低成本项（复选框/行的 accessible name、关键按钮 tooltip 即名称）；完整读屏走查列入人工验证（验收清单 §5 未覆盖）。
- 无头测试：**[人工]** 为主；可在无头测试中断言 `accesskit` 节点树存在性（egui 无头可输出 accesskit 树，成本较高，建议第二轮）。
- 风险：**低冲突**；不碰引擎。

#### P2-20 文档不一致：验收清单示例路径指向另一仓库，第 5 节未登记 4 条已知限制

- 位置：`docs/acceptance/m4-manual-checklist.md:14`（命令示例写的是 `C:\Users\zjuche\Documents\GitHub\rust_torrent`，本仓库实际为 `rust_torrent-ui`，照抄会走错目录）；第 5 节 `docs/acceptance/m4-manual-checklist.md:292-302` 未逐条登记任务说明中的 4 条限制（托盘菜单、对话框滚轮、窗口位置、深色主题）。
- 建议：修正示例路径；在第 5 节补登 4 条限制并标注在途修复状态（窗口几何 `window_geometry.rs`、主题 `app.rs` 工作区）。**本审计按约束不修改该文件**，仅在此建议，可由文档负责人立即处理。
- 无头测试：不适用（文档）。
- 风险：无代码风险。

---

## 5. 建议排期

### 5.1 第一轮（建议 6 项，3–6 项区间内取上限）

| 序号 | 条目 | 理由 |
| --- | --- | --- |
| 1 | **P1-01 + P1-02 快捷键与 Esc 收口** | 在途 `app.rs` 已写快捷键主体、dialogs 代理尚未写 Esc，存在职责空档；先与两个代理对齐契约（Esc 归对话框、输入框守卫、Modal 叠层优先级），并补无头按键测试，避免合并后返工。 |
| 2 | **P1-04 + P1-05 失败行着色/tooltip + 任务名 tooltip** | 同属 `table.rs` 状态列/名称列，一次改动合并；P1-04 直接对齐验收清单 4.8 的明确预期（`m4-manual-checklist.md:268`），P1-05 是一行 `on_hover_text` 的低成本高收益项；table 代理正在改该文件，需先协调。 |
| 3 | **P1-06 详情面板关闭 + 清空选择** | 防止旧选择集误操作（工具栏/删除作用于不可见选择）；app/details 两个代理都在改，需尽早定交互方案（关闭按钮 vs 折叠），否则合并冲突成本高。 |
| 4 | **P1-07 删除确认信息补全 + Enter 确认** | 破坏性操作的安全网，纯 UI 文案/按键，不碰引擎；dialogs 代理在改，合并后顺手完成。 |
| 5 | **P1-08 托盘失败时不隐藏窗口** | 纯函数级修复（`should_hide_on_close` 加 tray 维度），消除「程序消失无入口」的被困场景；可与 app 代理的窗口逻辑改动同批。 |
| 6 | **P2-24 错误双显去重 + P2-02 空筛选态** | 都是小改动、可无头测试，且分别落在 dialogs/table 代理正在改的文件里，随第一轮合并顺手收口，避免第二轮再碰冲突文件。 |

> 第一轮整体原则：**优先对齐在途代理改动并补测试，不新起大功能**；所有条目均为 UI 层、不新增引擎命令。P1-03（表格键盘行导航）工作量与冲突面都较大，放第二轮。

### 5.2 第二轮（建议按模块分批）

- 表格/选择：P1-03（键盘行导航，等 table/state 代理落地）、P2-01（排序箭头裁切）、P2-03（按钮启用态）、P2-04（右键菜单一致性）、P2-05（双击动作）、P2-22（名称搜索）、P2-13（消除克隆，配合 table 签名调整）、P2-14（计数缓存）。
- 对话框：P2-08（设置脏检查/错误聚合/数字输入）、P2-09（添加对话框细节）、P2-10（模态化决策）。
- 通知/窗口：P2-06（toast 体验）、P2-07（横幅）、P2-16（最小化提示）、P2-17（托盘状态）。
- 详情：P2-11 合并后验收（在途实现的测试补齐与缩放人工确认）、P2-12（轮询退避）。
- 系统集成：P2-18（单实例健壮性，含是否引入 MessageBox 依赖的决策）、P2-19（paths 回退）、P2-21（无障碍走查）、P2-15（状态栏增强）。
- 文档：P2-20 可随时由文档负责人修正，不占 UI 排期。

### 5.3 暂缓（见第 6 节理由）

P2-23（列宽/排序持久化）、P2-15 中的磁盘空间显示、P2-04 中的「打开保存目录」、P2-11 中的分片点击详情、P2-18 中的原生 MessageBox 依赖引入、P2-21 完整读屏器适配。

---

## 6. 不建议做的项及理由

1. **不建议本轮做任何需要真实 GUI 才能验证的视觉/交互改造**（真实托盘事件、系统文件对话框、窗口隐藏/恢复观感、主题切换、缩放溢出、读屏器）：验收清单 §5 已声明这些未验证，无头测试无法替代；应安排一次集中人工冒烟（建议按 `m4-manual-checklist.md` 第 4 节 10 项走查），代码侧只做可无头的逻辑与几何探针。
2. **不建议为状态栏磁盘空间、「打开保存目录」、peer 地理位置等新增引擎/系统调用**：这些超出 M4 UI 范围，且另一蜂群正在 `rust_torrent` 主仓库做 M5 引擎改动（本审计严格未读写该目录），新增引擎契约易冲突；UI 层可先做不依赖引擎的部分（选中数、筛选名、复制）。
3. **不建议在 table/state 代理合并前大改表格签名与选择模型**（P1-03 键盘导航、P2-13 引用化重构、P2-22 搜索）：`table.rs`/`state.rs` 正在并发修改，提前大改会造成高冲突与重复劳动；等其落地后在第二轮统一做。
4. **不建议重复实现在途代理已覆盖的功能**：托盘菜单扩展、窗口几何持久化、主题跟随系统、详情复制/批量优先级/分片 tooltip/自适应列宽、快捷键主体——工作区已有实现或预埋文案，重复开发只会制造合并冲突；正确动作是合并后补测试与验收（第 2.3 节）。
5. **不建议为「对话框整体滚轮滚动」做额外改造**：该条属任务说明声明的已知限制；基线设置对话框与添加对话框文件列表已有 `ScrollArea`，剩余问题是添加对话框整体在小屏的高度适配，建议随 P2-10 模态化/布局重构一并评估，单独做滚动容器收益低且易与 dialogs 代理冲突。
6. **不建议本轮引入快捷键自定义配置 UI**：先固定快捷键并在 tooltip 暴露即可；自定义快捷键涉及配置持久化与冲突检测，YAGNI。
7. **不建议做列拖拽/列显隐/排序持久化（P2-23）**：egui_extras 虽支持，但涉及表格状态模型与持久化格式，工作量大且 M5 可能调整表格数据来源；等 M5 稳定后再评估，可复用在途 `window_geometry.rs` 的落盘/校验模式但不耦合。
8. **不建议在未与 M5 对齐前引入新的原生对话框依赖（如 `rfd`/`native-dialog`）解决次实例提示（P2-18）**：当前 `egui-file-dialog` 已覆盖文件选择；新增依赖会影响构建与 M5 依赖规划，次实例失败提示可先用「写日志文件 + 控制台输出」过渡。

---

## 7. 无头测试覆盖总览与人工验证清单

### 7.1 可在无 GUI 下覆盖（建议随第一轮补齐）

- 快捷键/按键守卫：`shortcuts_allowed`、注入 `Key::*` 后的状态变化（P1-01、P1-02、P1-07）。
- 选择模型：`select_all`/`clear`/方向键导航/Shift 连选（P1-03、P1-06）。
- 表格几何：表头/行/单元格 rect 探针（仓库已有 `table::probe`、`filter_probe` 模式），断言排序箭头不越界、空态表头存在（P2-01、P2-02）。
- 纯逻辑：按钮启用态、过滤计数、错误聚合、toast TTL/堆叠、窗口隐藏决策（含 tray 可用性）、启动参数解析、路径回退（P1-08、P2-03、P2-08、P2-12、P2-14、P2-16、P2-18、P2-19）。
- 文案/输出形状：失败行颜色与 tooltip 文本、删除确认警示随勾选切换、空筛选文案（P1-04、P1-07、P2-02）。

### 7.2 必须人工 GUI 验证（代码完成后安排冒烟）

- 真实 Windows 下 Ctrl/Delete/Space/Esc/Enter 行为与焦点守卫（P1-01、P1-02、P1-07）。
- 800×500 最小窗口与 125%/150% 缩放：表格表头、详情节点页 680px 固定列、设置/添加对话框按钮是否溢出（P2-01、P2-11、P2-15）。
- toast 换行/遮挡/悬停暂停的实际观感（P2-06）；错误横幅可读性（P2-07）。
- 托盘真实事件、菜单启用态、tooltip、托盘失败场景（P1-08、P2-17）。
- 窗口几何记忆/多显示器/屏幕外回退、主题跟随系统（在途功能，第 2.1 节）。
- 系统文件/目录选择对话框、单实例跨进程唤起、注册表写入（验收清单 §5 已列，本审计不重复）。
- 读屏器（讲述人/NVDA）下表格行与复选框的可访问性（P2-21）。

---

## 8. 附：审计覆盖文件

已通读（基线 `6277ec9`，行数经 `git show ... | Measure-Object` 实测）：`src/ui/app.rs`（2687 行）、`dialogs.rs`（2346 行）、`details.rs`（1064 行）、`table.rs`（589 行）、`state.rs`（770 行）、`instance.rs`（671 行）、`strings.rs`（442 行）、`format.rs`（245 行）、`tray.rs`（135 行）、`icon.rs`（144 行）、`integration.rs`（138 行）、`mod.rs`（90 行）、`paths.rs`（48 行）；并核对 `Cargo.toml`、`src/main.rs`、`src/session/mod.rs` 默认配置、egui 0.38.0 框架源码（`window.rs`/`modal.rs`/`ui.rs`/`grid.rs`/`label.rs`）与 `docs/acceptance/m4-manual-checklist.md` 第 4/5 节。所有行号均经 `git show 6277ec9:<file>` 逐锚点核对。
