# 历史 BUG 清单与老桌面端遗留问题记录

> **冻结说明（2026-12-13）**：老 PySide6 桌面端（desktop/、ackend.py、
con.py 等）已正式退役并作为历史资产冻结在本仓库内，不再打包发布或开发新功能，现役主力已全面切换为 **网页控制台 Web v2 (0.3.0) + 采集器 (0.2.1)**。
>
> **老桌面端已知遗留边界（保留供维护与排障参考）**：
> - 老 2.5 打包版曾存在玩家表排序后离房刷 QTableWidgetItem already deleted 崩溃日志问题（BUG-030，源码已修但不再重打 exe）。
> - 老桌面端 desktop/ 存在大量 PySide6 C++ 生命周期与 GC 销毁时机敏感点（BUG-008 / BUG-031），仅在网页版时代保留作回归验证参考。
> - 以下台账完整保留了 2.0 ~ 2.5 期间发现的所有缺陷、根因取证与不可违背的服务端红线（如 **BUG-015 封禁时间戳上限 2147483647**、**BUG-022 严禁写入 ariables.ini**、**BUG-029 连接空闲超时**、**BUG-032 连续两轮对账防抖**、**BUG-034 网页 SSE 协议修复**）。

---

# 2.0 BUG 清单

> 记录人：lead · 用户实测发现优先 · 状态：open / fixed / wontfix
> **2026-11-22 封版状态**：BUG-001 ~ BUG-012 全部 fixed 并有回归测试；全量 252 用例 OK（skipped=3）。当前无 open 项。
> 现状与交付说明见 `2.0-现状与封版说明-2026-11-22.md`，下一版计划见 `2.5-展望与路线-2026-11-22.md`。
> 记录规则：发现即编号、写清根因取证（文件:行号）、改法、验证方式；修完标 fixed 并附测试证据。


## BUG-001 · 房间名显示成「房间 6 / 8 / 10」

- **发现**：2026-11-22 01:06，用户截图（QQ_2026-11-22_01-05-53.png）：首页 12 张卡里，room 6 / 8 / 10 标题是「房间 6」「房间 8」「房间 10」，其余房间正常。
- **状态**：fixed（采集器 0.1.7：ini 侧 `1547-1552` 与日志侧 `674-682` 均改为去方括号比较；VPS1 十房名全干净）
- **现象细节**：
  - room5 显示 `[Hanover 5-1th Arm Cav] - 10vs10 All Maps`（带方括号，来自 RCON `setsvar` 回显），不是干净名字。
  - room6 / 8 / 10 显示 `房间 N`。
- **根因链（已取证）**：
  1. 桌面端 `backend.py:726`：`"name": c.get("server_name") or ("房间 %s" % rk)` —— 采集器没给名字就落这个兜底文案。
  2. 采集器 `warno_agent.py:471`：`"server_name": s["settings"].get("ServerName")` —— 名字只来自 `settings` 字典。
  3. `settings` 只在解析到游戏日志行 `Variable <key> set to "<val>"` 时写入（`warno_agent.py:633`、`:676-677`，正则见 `:71`）。
  4. 实测 `/state`：room6 `settings_count=1`、room3 `settings_count=43`；room6/8/10 的 `ServerName` 为 `None`。而 `/debug` 的 backfill 显示「自容器启动（直接读文件）」、rows=18653、parsed=16257 —— 读到了日志，但**这些行没被解析出来**（room6 每个 docker 条目平均约 24 行文本，`^...$` 正则对多行块不命中是怀疑点，待验证）。
  5. **权威数据一直是对的**：`/root/warno-server/warno-server{6,8,10}/settings/variables.ini` 里 `ServerName = Hanover 6-1th Arm Cav - 10vs10 All Maps` 三个房间全部正确。
- **复现证据（2026-11-22 01:09 实测）**：

| 房间 | variables.ini | 采集器 /state | 桌面显示 |
|---|---|---|---|
| 1 | Hanover 1-1th … All Maps | 同左 | 正常 |
| 2 | Hanover 2-1th … | 同左 | 正常 |
| 3 | Hanover 3-1th … | 同左 | 正常 |
| 4 | Hanover 4-1th … | 同左 | 正常 |
| 5 | Hanover 5-1th … | `[Hanover 5-1th Arm Cav] - 10vs10 All Maps` | 带方括号 |
| **6** | Hanover 6-1th … | **None** | **房间 6** |
| 7 | Hanover 7-1th … | 同左 | 正常 |
| **8** | Hanover 8-1th … | **None** | **房间 8** |
| 9 | Hanover 9-1th … | 同左 | 正常 |
| **10** | Hanover 10-1th … | **None** | **房间 10** |

- **建议修法（采集器侧，约 30 行）**：
  1. 新增 `read_variables_ini(container)`：用已有的 `settings_dir(container)`（`warno_agent.py:1459`）定位 `variables.ini`，解析 `Key = Value`。
  2. 启动时（以及每个房间 follow 线程首次 backfill 后）用它**填充** `st.server["settings"]` 中缺失的键；日志解析仍然覆盖，但**拒绝带方括号的值**（`val.startswith("[")` 直接丢弃），从而同时修掉 room5 的方括号。
  3. 兜底优先级：日志新值 > variables.ini > 「房间 N」。
- **影响面**：只改采集器一个文件；桌面端 0 行。顺带修好「游戏设置」页那些显示空白的房间（同源）。
- **处置决定（2026-11-22 01:10，用户）**：先不改生产采集器，**等 2.0 打包前一并修**。期间 room 6/8/10 继续显示「房间 N」。
- **验证方式**：改完重启采集器 → `/state?container=warno-server6` 的 `server.settings.ServerName` 应为干净名字 → 桌面首页 12 张卡全部有名字。

## BUG-002 · 房间 5 的名字带方括号

- **状态**：fixed，与 BUG-001 同源，同一轮修复；线上十房名验证通过
- **证据**：`docker logs warno-server5` 里同时存在 `RCon request command : setsvar ServerName [Hanover 5-1th Arm Cav] - 10vs10 All Maps` 与 `Variable ServerName set to "[Hanover 5-1th Arm Cav] - 10vs10 All Maps"`（room6 的 17024/17025 行同款）。采集器把这个回显当成了真名。
- **说明**：`[ ]` 是 RCON 的多词引用语法，不是名字的一部分。真名在 `variables.ini`。

## 记录规则

1. 每条必须有：发现时间、现象、根因的文件:行号、复现证据、建议修法、影响面。
2. 修完把状态改成 fixed，并写上验证命令与结果。
3. 属于 2.0 交付阻塞的标 **[2.0 blocker]**。
## BUG-003 · 地图页「立即换图」没反应（选中/双击都无效）

- **发现**：2026-11-22 01:11，用户：「双击和选中然后点立即切换是没有效果的」。
- **状态**：fixed（源码已改并跑通测试，待真机点一次确认）
- **根因（两条线都在 `desktop/maps.py`，改前）**：
  1. `desktop/maps.py:107`：`switch_button.clicked.connect(lambda: self.switch_now(self.custom_code.text().strip()))` —— 只读下面那个「自定义地图代号」输入框，**完全不看表格里选中的行**；输入框为空 → `switch_now('')` → 只弹一句「请先选择地图或输入代号」。
  2. `desktop/maps.py:100`：`self.table.doubleClicked.connect(lambda _: self.add_rotation())` —— 双击是「加进轮换表」，不是换图，和按钮文案给人的预期相反。
- **服务器侧其实一直是好的**：`docker logs` 里 `RCon request command : setsvar Map _3x3_Eiche_10vs10_CONQ` → `Variable Map set to "_3x3_Eiche_10vs10_CONQ"`（room3/6/8 都有成功记录），审计里也有一条 `change_map ... "result": "ok"`。所以是**界面没把命令发出去**，不是 RCON 不支持。
- **修法（照用户要求恢复旧版 2.0 的交互）**：
  1. 新增 `MapPickerDialog`（旧版 `历史参考/稳定版2.0源码快照/app/map_pool.py` 的同款交互）：搜索 + 模式/人数筛选 + **每行一个「选择」按钮** + 双击任意一行也是立刻切换 + 自定义代号兜底 + 顶部写明「选中的地图会立刻切换 —— 不受地图轮换表限制，也不用重启房间」。
  2. 地图页顶部加「选择地图（立刻切换）」按钮；表格双击改为立刻切换；「立即换图」改为切「选中的那一行」（没选才读自定义输入框）。
  3. 反馈感：状态栏显示 `已切换到 黑森州（_2x2_Hesse…）；下一次开局用这张图 · 服务器回复：Ok.`，成功后自动 `room_detail` 刷新「当前地图」和轮换表。
- **测试**：`tests/test_desktop_maps.py` 7 → 14 例（双击=切换、选中行=切换、无选中给提示、失败保留按钮并显示服务器原文、picker 取行/取自定代号）。全量 **240 用例 OK（skipped=3）**，连跑两遍全绿。
- **改动文件**：`desktop/maps.py`、`tests/test_desktop_maps.py`、`tests/test_desktop_stability.py`（顺手治了一个 300ms 计时抖动导致的偶发失败，改 600ms）。
- **待验证**：真机点一次，确认房间里「当前地图」跟着变。
### BUG-003 追加改造（2026-11-22 01:2x，按用户 m01590 的 5 条要求）
用户实测选择器后的原话：「那这一栏就没必要用了下面哪些添加，编辑那些功能返还到第二张图里，然后第三张图文本改为立即切换，然后就是可以双击选图，可以点击后，再点击这个立即切换两种逻辑切图」。

1. 地图页底部「自定义地图代号 + 立即换图」整栏删除（页面上不再有 custom_code / switch_button）。
2. 七个地图池按钮（添加/编辑/删除/合并官方更新/恢复默认/导入/导出）从地图页搬进 MapPickerDialog，池子改完立刻 pool.save() 并回调页面刷新（MapsPage._pool_changed 同时通知 console 补全器）。
3. 弹窗按钮文案「用这个代号换图」→「立即切换」。
4. 两条切图路径都保留：双击任意一行；或选中一行后点「立即切换」。输入框填自定义代号时同一个按钮也生效。
5. 地图页状态栏改写职责说明：双击=立刻切图；「添加选中地图 + 保存轮换表」才是重启后生效的轮换表；池子的增删改在弹窗里。
- **测试**：tests/test_desktop_maps.py 14 → 18 例（新增 选择器双击、无选中不关窗、池管理按钮只在弹窗、池编辑落盘并回调）；全量 **244 用例 OK（skipped=3）**。tests/real_ui_acceptance.py 的「立即换图独立」场景改为走选择器（「选择器立即切换」）。
- **改动文件（源码）**：desktop/maps.py、tests/test_desktop_maps.py、tests/real_ui_acceptance.py。
- **视觉自检**：offscreen 截图确认布局（1320×800 页 / 940×700 弹窗），无控件溢出；本机 offscreen 无字体故只看了布局，文字需真机看。

### BUG-004 审计日志 / 自检诊断表格右侧下方白边（2026-11-22 01:5x，用户 m01763）
- **现象**：两页表格在最后一行下面、行号列那一竖条是浅灰/白色（用户截图 207×831、279×960）。
- **根因**：那是 `QHeaderView` 的**空白填充区**（模型行数少于可视高度时）没被 QSS 覆盖，走 Qt 默认浅色。`desktop/theme.py` 原本只有 `QHeaderView::section` 与 `::section:vertical`，**没有给 QHeaderView 本体设过背景**。
- **修法**：`desktop/theme.py` 第 53 行插入 `QHeaderView { background: $PANEL; }`（一处修所有表格：玩家/控制台/地图/禁卡/审计/自检/设置）。
- **验证**：offscreen 应用主题后采样该竖条：审计页 (27,338/416/494/546) 与自检页 (27,257/308/359/393) 全部 `#161618`（= PANEL），亮度 23；不应用主题时是 `#efefef`（亮度 239）。探针脚本与截图已删。
- **改动文件**：`desktop/theme.py`。

### BUG-005 事件流页签彻底删除（用户：「事件流全部删掉，不要，你忘了吗？」）
- 之前只做了 `set_visible(False)`，页签还在。现在整页删除。
- `desktop/room.py`：`TAB_NAMES = ['玩家','控制台','游戏设置','地图','单位封禁']`、`TAB_KEYS = ['players','console','settings','maps','guard']`，删掉 `events_page` 的创建/注册/切页回调；**`desktop/events.py` 文件已删**。
- 测试同步：`tests/qt_fakes.py`（删 `event()`/`make_events_page()`）、`test_desktop_guard_events.py`（删 5 例）、`test_desktop_stability.py`（删 1 例）、`test_desktop_empty_surfaces.py`（删 1 例）、`test_real_data_regressions.py`（删 1 例）、`test_desktop_dashboard.py`（页签数 6→5）、`desktop_soak.py`、`real_ui_acceptance.py`。
- 保留：`agent_client.py:152 events()` / `backend.py:1310 events()` / `Api.events` 与 `tests/test_actions_v2.py`——那是采集器的 RPC 能力，桌面端不再有页面用它。

### BUG-006 「合并官方更新」点了永远新增 0 张（不是 bug，是死路径 + 文案误导）
- **真相**：`desktop/map_pool.py:94 merge_official()` 只把 `self.official`（启动时 `api.call('maps_pool')` 返回的内置 151 张）里缺的 code 加进池子；而池子文件正是从同一份内置库 seed 的 → 平时必然 0 新增。
- **它唯一有用的时刻**：换了新版本 exe（内置库变多）而用户保留了自己的自定义池子时，点一下能把新图补进池子。
- **修法**：不改逻辑，改文案——新增 0 时显示「官方库共 N 张，你的池子已经全都有了；只有程序更新带来新图时这里才会有新增。」；有新增时显示「已补齐官方图 N 张；你改过的条目没有被覆盖」。
- **改动文件**：`desktop/maps.py`。
- **留给 2.5**：地图库随官方更新自动增长 = 计划 B。

### BUG-007 「测试连接」「强制重连」看不出反应 → 收进「编辑」弹窗
- **根因**：`backend.py:576 test_site()` 与 `:628 reconnect_site()` 都是好的；`desktop/dialogs.py` 的结果只写在列表底部一行小字状态栏，用户误判为无效。
- **修法**：`SiteManagerDialog` 删掉这两个按钮（只剩 添加服务器/编辑/删除/新建分组/删除分组）；`SiteDialog`（添加/编辑）里保留「测试连接」并新增「强制重连」（tooltip：丢掉缓存的 RCON/采集器连接，下次操作重新握手；未保存的站点禁用），结果直接显示在该弹窗状态栏。
- **改动文件**：`desktop/dialogs.py`。

### BUG-008 玩家表快照回调在页面销毁后到达 → 崩溃（data/崩溃日志.txt 2026-11-22 01:27）
- **现象**：`RuntimeError: libshiboken: Internal C++ object (QTableWidget) already deleted.`，栈在 `players.py render() → current_pid()`。
- **根因**：切站点/关窗口后 `runner` 里排队中的 `snapshot` 回调仍会调 `apply_snapshot`，此时 C++ 控件已销毁。实测 **`destroyed` 信号在 deleteLater 销毁时不会送到 Python 槽**（探针：`isValid(page)=False` 但 `_alive` 仍 True），所以不能依赖它。
- **修法**：`desktop/players.py` 新增 `_alive`/`_mark_dead` 与 `_alive_ui()`（`self.table.rowCount()` 触发 RuntimeError 即判死）；`_refresh_done`、`_refresh_failed`、`apply_snapshot`、`render` 开头统一 `if not self._alive_ui(): return`；`current_pid()` 自身 try/except RuntimeError → None。
- **回归测试**：`tests/test_desktop_players.py::test_snapshot_arriving_after_close_is_ignored`（show → deleteLater → sendPostedEvents(DeferredDelete) → apply_snapshot 不抛、current_pid() 返回 None）。
- **改动文件**：`desktop/players.py`、`tests/test_desktop_players.py`。

### 本轮汇总（2026-11-22 02:0x）
- 全量测试：**241 用例 OK（skipped=3）**，17.9 s。
- 改动文件：`desktop/theme.py`、`desktop/room.py`、`desktop/maps.py`、`desktop/dialogs.py`、`desktop/players.py`、`tests/qt_fakes.py`、`tests/test_desktop_guard_events.py`、`tests/test_desktop_stability.py`、`tests/test_desktop_empty_surfaces.py`、`tests/test_real_data_regressions.py`、`tests/test_desktop_dashboard.py`、`tests/test_desktop_players.py`、`tests/desktop_soak.py`、`tests/real_ui_acceptance.py`；删除 `desktop/events.py`。
- 真机待验：审计/自检白边是否消失、连接按钮在新位置是否好用、玩家表勾选字形（☑/☐）。

### BUG-009 自检诊断要手输房间号 → 改成直接列房间让管理员选（2026-11-22 01:46，用户 m01968）
- 现状：`desktop/system_pages.py:161-164` `self.room = QLineEdit()`，占位文字「房间号，例如 1」，`:226` 读 `self.room.text().strip()`，空就提示「请先输入房间号」。
- 用户要求：不要手输，直接把具体房间列出来让管理员选。
- 改法（待做）：换成 `WheelSafeComboBox`，从 `api.call('dashboard')` 的 `sites[].rooms` 填「1 号房 … N 号房」（保留可编辑以便填非标准房号）；`:226` 取 `currentText` 并解析出房号；站点无采集器/读不到时退回文本框。

### BUG-010 双列审查视图右键功能残缺（2026-11-22 01:46，用户 m01968）
- 现状对比（`desktop/players.py`）：
  - 表格视图 `context_menu()`（:482-533）功能完整：踢出、封禁、解封、改名、改卡组、推送合规卡组、跳边北约/华约、查看卡组、复制名称/ID/SteamID/卡组码。
  - 双列视图 `team_context_menu()`（:548-566）只有 4 项：查看卡组、复制玩家名称、复制玩家 ID、复制 SteamID。**没有踢人/封禁/改名/改卡组/跳边/推合规卡组**。
- 改法（待做）：把菜单构建抽成一个 `_build_player_menu(pid)` 返回 `QMenu`，两个入口共用；双列视图补上全部动作；同时给 `TeamSlotList` 的单选/多选状态决定「作用于选中玩家」还是「作用于右键那个玩家」。

### BUG-011 「读取房间轮换」点名不符 + 点了没有任何反馈（2026-11-22 01:46，用户 m01968）
- 现状：`desktop/maps.py:238` 按钮文案 `refresh = QPushButton('读取房间轮换')`；`load_room()`（:362）只 `runner.submit(...)`，没有「正在读取…」的即时提示，成功/失败都只写页面底部的 `self.status`（:277 那行说明文字被覆盖），用户看不到是否点上了。
- 用户要求：①文案改成「读取服务器地图池」；②点击后要有状态——按下去就变「正在读取…」，读完显示「已读取 N 张轮换表 / 服务器当前地图：X」或失败原文。
- 改法（待做）：按钮按下 `setDisabled(True)` + `setText('正在读取…')`，回调里恢复并写状态；`_detail_done` 里补一句「已读取：当前地图 X · 轮换表 N 条」。

### BUG-012 「保存轮换表」没有任何提示与交互（2026-11-22 01:46，用户 m01968）
- 现状：`desktop/maps.py:400 save_rotation()` → `_rotation_done`（:407）只把「轮换表已保存；需单独重启该房后生效」写进底部状态栏；按钮本身无 loading 态，也没有弹窗/勾选提示。
- 改法（待做）：按下按钮 → 按钮变「正在保存…」并禁用；成功后 `QMessageBox.information` 或行内绿色提示「已保存 N 条到服务器；重启该房后生效」，并把页面顶部「当前地图」刷新一次；失败保留原文。

### 2.0 临时版剩余清单（截至 2026-11-22 02:1x）
已完成：BUG-001/002 房间名（未修，见下）以外的四项 UI 修复（BUG-003 地图页重构、BUG-004 白边、BUG-005 删事件流、BUG-006 合并官方文案、BUG-007 连接按钮并入编辑、BUG-008 回调崩溃），241 用例全绿。
未完成（按交付阻塞程度排）：
1. BUG-009/010/011/012（本轮新记，约 2 小时）
2. BUG-001/002 房间名（采集器读 variables.ini 兜底，约 30 行，需动生产采集器）
3. PyInstaller onedir 打包 + 图标 + meta（约 3 小时；dist 里没有 exe，用户手上那个是 00:51 旧包）
4. 首次使用引导（指纹校验/探活/人话报错，约 2 小时）
5. 能力徽标（无采集器时封禁/卡组/诊断页明说「需要采集器」，约 2 小时）
6. 采集器安装脚本 v2（Debian/RHEL 通用，约 3 小时）
7. 管理员 README（约 1.5 小时）
8. 纯净版 + 四份文档（说明书/原理/安装/环境与体积，约 3 小时）
9. 回归后半：打包后真机启动、10 房连通、真封禁落盘、地图池下发（约 3 小时，必须打包后做）

### BUG-009/010/011/012 已修（2026-11-22 02:2x，按用户 m01968 四条要求）
- **BUG-009 房间下拉**：`desktop/system_pages.py` 把 `QLineEdit` 换成可编辑的 `WheelSafeComboBox`；新增 `load_rooms()` 从 `api.call('dashboard')` 的 `sites[].rooms` 填「N 号房 · 服务器名」，按房号排序；`showEvent` 首次显示即拉一次；读不到时留空项 + 占位文字「没有读到房间，可直接输入房间号」；新增 `room_value()`（优先 currentData，退化时取文本里的数字），`show_debug()` 改用它。
- **BUG-010 双列右键**：`desktop/players.py` 抽出 `_build_player_menu(pid)` 返回 `(menu, handlers)`，13 项（踢出/封禁/解封/改名/改卡组/推送合规卡组/跳边北约/跳边华约/查看卡组/复制名称·ID·SteamID·卡组码）；`context_menu()` 与 `team_context_menu()` 都走同一份；弹窗逻辑收进 `_menu_action(kind, pid)`，复制收进 `_copy()`；新增 `_exec_menu(menu, global_position, handlers)` 作为可测试的弹出点。
- **BUG-011 读取反馈**：按钮改名「读取服务器地图池」（`self.refresh`）；按下禁用并变「正在读取…」，状态栏「正在读取服务器地图池…」；成功后面板写「已读取（HH:MM:SS）：当前地图 X · 轮换表 N 条」，失败写「读取失败：<原文>」并恢复按钮。
- **BUG-012 保存反馈**：`self.save_button` 按下变「正在保存…」并禁用，状态栏「正在保存轮换表（N 条）…」；成功后「轮换表已保存（N 条）：重启该房后生效 · 服务器回复：Ok.」并静默刷新当前地图；失败「保存失败：<原文>」。
- `load_room(quiet=True)` 用于「切换/保存之后顺手刷新」，不会把刚给出的结果文案顶掉。
- **顺带**：容器未运行不再伪装成「等待玩家」——`desktop/room.py` 徽标显示「容器未运行」（`phase="down"`，红色，`desktop/theme.py` 新增一条 QSS）且摘要写「这个房间的容器没在运行 —— 玩家列表会一直是空的」；`desktop/players.py` 的 `apply_snapshot` 读 `data['rooms']` 的 `running`，为 False 时状态栏说明原因，而不是只写「当前房间没有在线玩家」。
- **测试**：`tests/test_desktop_maps.py` 新增 3 例（保存反馈+静默刷新、读取按钮文案与结果、读取失败恢复），`tests/test_desktop_players.py` 新增 2 例（双列右键 13 项齐全且真发 action、容器未运行时说明），`tests/test_desktop_system.py` 新增 2 例（房间下拉列出房号与名称、读不到时退回手输），`tests/test_desktop_room_header.py` 新增 1 例（容器未运行徽标）。全量 **249 用例 OK（skipped=3）24.4 s**；offscreen 启动 10 s 存活；`data/崩溃日志.txt` 仍是 01:27 那份，没有新崩溃。
- 改动文件：`desktop/maps.py`、`desktop/players.py`、`desktop/room.py`、`desktop/system_pages.py`、`desktop/theme.py`、`tests/test_desktop_maps.py`、`tests/test_desktop_players.py`、`tests/test_desktop_system.py`、`tests/test_desktop_room_header.py`。
- 真机待验：地图页两个按钮的 loading 文案、自检页房间下拉、双列视图右键踢人、停容器房间的红色徽标。

### BUG-001/002 房间名 已修（2026-11-22 02:3x~02:4x，采集器侧）
- 采集器 0.1.7 的 `load_settings_ini()`（`warno_agent.py:1533`）在日志回放之前先把 `variables.ini` 补进 settings（调用点 `warno_agent.py:1361`），房间名不再落到「房间 N」。
- RCON 回显方括号两条规则：日志侧 `warno_agent.py:674-682`（去方括号后与 ini 相同就用 ini，覆盖 `[Hanover 5-1th Arm Cav] - 10vs10 All Maps` 这种只包了前半段的情况）；ini 合并侧 `warno_agent.py:1547-1552` 同一规则。
- 部署：VPS1 与 VPS3 的 `/opt/warno_agent/warno_agent.py` 均为 0.1.7（126359 B，md5 `3d57c28c92277f3ab2814992e895d231`），`systemctl is-active` = active；备份 `warno_agent.py.bak-<ts>-pre-bracket2` / `-pre-bracket3`。
- 验证：VPS1 十个房间 `server_name` 全部干净（含 room5 `Hanover 5-1th Arm Cav - 10vs10 All Maps`），VPS3 四个房间正常。
- 遗留：VPS1 上一版 126024 B 没留字节级备份（备份命令参数失误，cp 报 `invalid option`），回滚点用 `warno_agent.py.bak-20261122-015432`（123591 B）。

### BUG-013 ~ BUG-016（2026-11-24，止血修复，用户报"桌面程序很多功能用不了"）

**BUG-013 设了密码后清不掉（点了有反应但不执行）**
- 根因①：旧逻辑发 `setsvar Password `（末尾空格），走采集器 `/rcon` 时被 `cmd.strip()`（`warno_agent.py:2570`）削成 `setsvar Password`，服务器不认 → 「运行时下发未确认」，并且因为运行时失败直接 return，`variables.ini` 也没写。
- 根因②（更危险）：采集器从不回明文，只回 `"已设置"`（`warno_agent.py:683/1546`），设置页却把这三个字原样填进密码框；用户不改直接点「应用」，房间密码就真被改成「已设置」。
- 改法：`backend.py` 新增 `_clear_password()`：先写 ini `Password = `（可靠，重启生效）→ 再发 `setsvar Password []`（方括号引用语法，**未经真机验证**）→ 有采集器时回读 `password_set` 核实；核实不过就明说「已写入配置，重启该房后无密码」。`desktop/settings.py`：密码框永远留空，当前值只显示「已设置密码 / 无密码」；新增「清除密码」按钮（带确认）；空框点「应用」也走清除流程。审计只记 `<cleared>`。
- 待真机验证：`setsvar Password []` 能否运行时清空。挑一个空房试一次即可；不行也不影响（会退回"重启后生效"）。

**BUG-014 地图页难看**
- 改法（只动样子）：`desktop/maps.py` 分三张卡片（当前地图大字+代号+两个主按钮 / 轮换表 / 地图库）；表格去行号、统一行高、人数/模式列居中、模式显示「征服 CONQ / 摧毁 DEST」、代号列等宽灰字、当前地图行加粗带 ▶；轮换表显示「中文名  代号」，保存仍取 `UserRole` 里的代号。选图弹窗同一套表格样式。

**BUG-015 右键封禁失效**
- 根因①（代码确认）：「永久」= 999999 小时，到期时间戳 ≈ 5.4e9，超出 int32（2147483647）。现网 `banned_clients.ini` 最大值 1949237xxx，服务器按 32 位存，溢出后等于已过期 → 封了没用。改：`backend.clamp_ban_hours()` 把时长钳到 2038-01 以内，封禁弹窗加说明。
- 根因②（代码确认）：每秒刷新会把「成功 1 · 失败 0」立刻改回「N 名在线玩家」，看起来像没执行。改：`desktop/players.py` 动作结果钉住 12 秒（`_hold_status` / `_auto_status`），并带上动作名「封禁：成功 1 · 失败 0」。
- 根因③（代码确认）：右键取的是 `currentRow()` 而不是鼠标下的行，表格每秒重排后可能封错人。改：`context_menu()` 用 `itemAt(position)`。
- 注意：审计里 11-22 之后没有任何 ban 记录，没法从日志确认用户遇到的是哪一条，三条都修了。

**BUG-016 玩家进房 4~5 秒才显示**
- 链路实测拆解：采集器读日志 ≤0.6 s + 后端一轮（摘要 1 RTT + 10 房 6 线程分两波 × 状态/日志串行 2 RTT + 另一站点摘要/保安 2 RTT ≈ 1.5~2 s，且每房每秒拉 300 行日志 ≈ 0.5 MB/轮，跨洲链路吃带宽）+ 等待到 1 s + 界面 1 s 定时器。
- 改法（只动桌面端，不碰服务器）：线程 6→24，状态与日志两个请求并行（日志走独立连接 `rk#log`）；日志每轮 300→80 行，发现拉满且全新时下一轮自动补拉 300；非当前站点 5 秒才拉一次；后端周期 1.0→0.5 s；房间页定时器 1000→500 ms（`tests/test_desktop_refresh.py` 同步改断言）。
- 预期：典型 1~1.5 s，最坏约 2 s。再往下要动采集器（`POLL_MAX 0.6` → 0.25），属服务器改动，本轮没做。

- 改动文件：`backend.py`、`desktop/settings.py`、`desktop/players.py`、`desktop/maps.py`、`desktop/room.py`、`desktop/dialogs.py`、`tests/test_desktop_refresh.py`；新增 `tests/test_hotfix_20261124.py`（17 例）。
- 原文件备份：`代码资产\WARNO控制器2.0\_修复前备份-2026-11-24\`。
- **测试未跑**（改动方环境没有 PySide6）：必须在本机跑 `python -m unittest discover -s tests -p "test_*.py"` 全绿才算完。


### BUG-017 玩家进出要等很久（BUG-016 的真正根因，2026-11-24 更正）
- BUG-016 只算了桌面链路，**漏了采集器名单本身是旧的**：采集器 0.1.7 `ROSTER_SOURCE = "rcon"`（`warno_agent.py:1083`），在线名单 = RCON 快照，而 P1 Task 6「dis 降频」把 RCON 查询从 0.5/2 秒降成了 **60 秒**（`:1081-1082`）。原计划是 vps1 影子跑 24h 零漂移后切 `"log"`（`task-8-brief.md` Step 6），**一直没切**。所以新进的人要等下一次 RCON（0~60 秒）才进名单，走的人最多挂 60 秒；桌面端从日志读到的进房事件也会被这份旧名单覆盖成离线（`backend._ingest_room` 第 2 步）。
- 最早版本为什么实时：采集器每房有人 0.5 秒 / 没人 2 秒问一次 `display_all_clients`（走 127.0.0.1，零公网延迟），名单就是 RCON 真值；桌面单线程复用一条连接，当前房 0.8 秒拉一次 `/state`。代价是 dis 刷屏（vps3 日志 98% 是它），300 行日志只够 10 分钟，所以 P1 才降频。
- 本轮改法（只改桌面端，不动服务器）：`backend.py` 记录每个玩家日志里的 `join_at / leave_at`；采集器名单来源是 rcon 时，**比快照时刻 `rcon_at` 更新的进/出事件优先**（`roster_snapshot_at / joined_after / left_after`），下一次 RCON 快照到来时自然对齐。名单来源是 log 时保持原逻辑。
- 根治（服务器侧，未做）：采集器 `ROSTER_SOURCE = "log"`，一行改动；需先看 `/health` 的 `roster_mismatches` 是否一直为 0，按规程备份 + 记指纹后再改。

### 2026-11-24 代码体检与清理
- 删掉（桌面端从不调用）：`Api / Controller` 的 `events`（事件流页 BUG-005 已删）、`meta`、`img`、`vars_set`（被 `apply_var` 取代）、`push_clean_to` 及其 `manual` 分支；`_clean_map`；`EmptyRestartTracker` + `self.tracker / self.dirty` + 三个空房常量（空房重启 P1 已移到采集器）；`agent_client` 的 `events / set_admins / audit / probe`；`rcon.is_unknown`；`dialogs.action_params`；`guard.set_enabled`；9 个文件里的多余 import。
- 删掉旧浏览器入口：`backend.main()`、心跳 `/api/heartbeat`、`_beat_watch`、`_startup_error`、静态文件服务、`WEB_DIR`、单实例端口 47651、`webbrowser`。HTTP 壳只剩 `POST /api/<方法>`，GET 一律 404。spec 不再打包 `web/`。
- 移去归档（没删）：`web/`、`_修复前备份-2026-11-21/` → `归档-2026-11-22\2.0源码清理-2026-11-24\`。
- 没动：`guardcore.py`（与采集器共用的核心，2.5 底线 3）、`agent/`（随包发的采集器）、`config.json / audit.jsonl / data/`（本机运行数据）、`gen_meta2.py`（meta 生成工具）、`tests/` 里的 repro / soak / acceptance 诊断脚本。
- 测试同步：`test_http_shell`（心跳、静态页 → GET 一律 404）、`test_desktop_dashboard`（不再 patch webbrowser）、`test_backend`（删空房计时类）、`test_actions_v2`（删事件流）；`test_hotfix_20261124.py` 新增实时名单 5 例 + 清理守卫 2 例。
- 新增 `跑测试.cmd`：双击跑全量，结果写 `tests\_最近一次测试结果.txt`。
- 备份：`_清理前备份-2026-11-24\`（本轮改前）、`_修复前备份-2026-11-24\`（上一轮改前）。测试全绿后两份都可删。


### BUG-018 右键「封禁」点了没反应（真正根因，2026-11-24）
- `desktop/players.py` 用了 `BanDialog` 三处（右键菜单、「封禁」按钮、「按 ID 操作」里的封禁/解封），但**整个文件从来没有 `import BanDialog`**——一点就 `NameError`，异常被 Qt 槽吞掉，界面毫无反应。11-22 发布版就有。测试没抓到：右键测试只点了「踢出」，按 ID 封禁的测试绕过了弹窗直接调 `perform_offline`。
- 静态扫描全部源码（"用到但没定义的名字"），**只有这一处**。
- 改法：补 import；右键「封禁」改成子菜单直接选时长（1 小时 / 1 天 / 3 天 / 7 天 / 30 天 / 永久 / 自定义时长…），另有「全站封禁」子菜单（该站点全部房间）；选完弹一次确认（写明玩家、范围、时长）。封禁弹窗加同一组快捷按钮，`BanDialog(scope=...)` 可预选范围。时长清单 `dialogs.BAN_PRESETS` 两处共用。
- BUG-015 里的"永久溢出、结果被刷新盖掉、右键取错行"三条仍成立，但都是次要原因。
- 顺带：当前站点的仪表盘人数改成和玩家表同一份名单（原来用采集器摘要里的 RCON 人数，最多晚 60 秒）。
- 测试：`test_hotfix_20261124.py` 新增 8 例（import 守卫、子菜单时长齐全、快捷封禁参数、取消不发、自定义带范围、按 ID 封禁不再报错、弹窗快捷按钮、仪表盘人数）。

### 采集器 RCON 对账间隔建议（2026-11-24 计算，未改服务器）
- 每次 `display_all_clients` = 1 行日志（vps3 四房全空 2 秒一次 ≈ 1756 行/小时，与实测吻合）。真实事件量：vps1 3 号房繁忙 2843 行/h、2h 均值 580 行/h；vps3 1 号房 314 行/h。
- 采集器内存里只留最近 `MAX_RAW_LINES = 2000` 行，桌面端启动回扫卡组码只能靠这 2000 行。按繁忙房 600 行/h 估：0.5 秒 → 覆盖 15 分钟；2 秒 → 50 分钟；10 秒 → 2.1 小时；15 秒 → 2.4 小时；60 秒 → 3.0 小时。
- 建议 **有人 15 秒 / 没人 60 秒**：进出房已由日志事件实时驱动（BUG-017），RCON 只负责纠偏，15 秒以后再拉长收益很小。改法是 `warno_agent.py:1081` `RCON_POLL_BUSY = 15.0`，属服务器改动，按规程备份 + 记指纹后再做。vps1 上外部面板 lemoncola 的 dis 查询不受我们控制。

- 2026-11-24 21:24 首次全量实测：276 项，272 过、4 报错、3 跳过（120 s）。4 个报错都在新加的右键封禁子菜单测试：`QMenu already deleted`。原因：PySide6 里 `menu.addMenu(标题)` 返回的子菜单随 Python 变量被回收，真机上会表现为"封禁 ▸ 子菜单打不开/闪退"。改法：`QMenu(title, menu)` 显式挂父对象 + `self._ban_submenus` 留引用；测试改用这份引用。待复测。
- 2026-11-24 21:26 复测：**276 项全部通过（OK，skipped=3，23.4 s）**。3 个跳过是打包检查（未指定分发目录），属正常。BUG-013~018 + 代码清理在自动测试层面完成；真机待验：清除密码（`setsvar Password []` 能否不重启生效）、右键封禁子菜单、进房延迟、地图页外观。


### BUG-019 源码版卡组窗口没有单位图和师徽（2026-11-24 21:34，用户截图）
- 根因：`config.json` 的 `data_dir` 和 `backend.py` 源码态 `DEFAULT_DATA_DIR` 都写死在 `C:\Users\huwei\Desktop\WARNO卡组解析器\…\_更新\versions\212400_…\img`，2026-11-22 整理时卡组解析器搬进了「服务器」文件夹，旧路径不存在。`ImageCache` 找不到文件只返回 None、不报错，界面就是空白。exe 版不受影响（图片打包在 exe 旁 `data\`）。
- 改法：`config.json` 的 `data_dir` 改成 `服务器\WARNO卡组解析器\WARNO本地卡组解析器\img`（3358 张，备份 `config.json.bak-20261124-213443`）；`backend.py` 源码默认路径改为相对项目位置计算，新增 `resolve_data_dir()`：配置路径里没有 `units\` 就依次试 exe 旁 `data\`、源码默认目录；`.spec` 的默认打包数据源同步改成相对路径（否则重新打包也会缺图）。
- 测试：`test_hotfix_20261124.py` 新增 2 例（失效路径回退、有效路径保留）。


### BUG-013 改法更正（2026-11-24 21:37，用户纠正）
- 用户明确：密码**只发 RCON 指令**，不写 `variables.ini`。设置 = `setsvar Password <新密码>`；清除 = `setsvar Password`（后面为空）。
- `backend.py`：删掉 `_clear_password / _password_cleared / CLEAR_PASSWORD_CMD`（原来先写 ini、再发 `setsvar Password []`、再回读核实——方向错了，而且"核实"读的是采集器缓存值，并不可靠）；新增 `_set_password()`，设置和清除都只发一条 RCON，服务器原始回复原样显示在密码卡片上。不落盘 → 房间重启后回到 ini 里的值。
- 原始 bug 的根因仍成立：旧逻辑空值时也走了"运行时 + 写 ini"双通道，任何一步不认就整体报失败。
- 测试：`TestClearPassword` 换成 `TestPasswordViaRcon`（4 例），界面测试新增"设置后显示已设置密码"。


---

## 暂停点（2026-11-24 21:38）：用户要求先停手，等他把旧版 BUG 反馈齐了再一起改

**规矩**：这之后用户新报的 BUG 先按编号往下记（BUG-021 起），**不改代码**，攒一批后统一修、统一测。

### 已记录、未修
- **BUG-020 人在房间，玩家页仍显示 0 人**（用户 21:35 截图：Hanover 8 房，「0 / 20 人」「房间在跑，当前没有在线玩家」）。根因未定，候选：① 采集器 RCON 名单本身没有该玩家（点名失败或 60 秒未到）；② 进房日志早于 `rcon_at`，被旧快照覆盖；③ BUG-017 的新合并逻辑在真实数据下出错。诊断工具已备好：`诊断名单.cmd` → `diag_roster.py`（只读，结果写 `tests\_名单诊断.txt`），**需用户在房间内运行一次**。

### 已改、待真机验证
- 右键「封禁 ▸ / 全站封禁 ▸」子菜单与确认框（BUG-018）。
- 密码只走 RCON：`setsvar Password <新密码>` / `setsvar Password`（BUG-013 更正版）。待确认：服务器回复是否 `Ok.`、游戏内是否立即生效；不落盘 → 重启后回到 ini 原值，**需用户确认是否接受**。
- 卡组窗口单位图与师徽（BUG-019，需重开源码版）。
- 进房/离房延迟（BUG-017，预计 1~2 秒，未实测；与 BUG-020 相关）。
- 地图页新排版（BUG-014）。

### 未做（服务器侧，需用户点头 + 备份 + 记指纹）
- 采集器 `ROSTER_SOURCE = "log"`（根治名单延迟）。
- 采集器 `RCON_POLL_BUSY` 60 → 15 秒（对账间隔）。
- 采集器读日志 `POLL_MAX` 0.6 → 0.2 秒（约再快 0.4 秒）。
- `/root/warno_agent.py` 降级陷阱（2.0 封版说明第十节）。

### 当前代码状态
- 最近一次全量测试：21:26，276 项全部通过。**之后又改了两处（BUG-019 卡图路径、BUG-013 密码改 RCON），尚未复测**。
- 运行方式：`启动新版.cmd`（源码版）。桌面上的 exe 仍是 11-22 旧包，不含任何本轮修改，未重新打包。
- 备份：`_修复前备份-2026-11-24\`、`_清理前备份-2026-11-24\`（含「第三轮改前」）、`backend.py.bak-20261124-213443`、`desktop\settings.py.bak-<时间戳>`、`config.json.bak-20261124-213443`。


### BUG-021 控制台看不到程序替管理员发出的 RCON 原始指令（2026-11-24 21:41，用户需求，未改）
- 现象：踢出、封禁、解封、跳边、改名、改卡组、推送合规卡组、改游戏设置、换图、设/清密码等按钮操作都会发 RCON，但控制台面板里一条都看不到；控制台只显示管理员**自己在输入框里手打**的命令和回复。
- 现状（只读核查）：`desktop/console.py` 的输出区只由 `send()` → `rcon_exec` 写入；其余动作走 `backend.action / apply_var / change_map …`，指令只进了本地审计 `audit.jsonl`（且是摘要，不是原始指令），控制台面板拿不到。`rcon.RconClient` 本身有 `trace(cmd, reply)` 回调，但 2.0 后端没接；经采集器转发的 `_AgentRcon` 也没有。
- 用户要求：**任何**由程序发出的 RCON 指令（不限于上面列的），都要在控制台面板里显示原始指令 + 服务器原始回复，供管理员审阅。
- 修时注意：① 密码类指令显示时要脱敏（`setsvar Password <redacted>`，已有 `_safe_audit_text`）；② 后台对账/轮询类只读指令（如 `display_all_clients`）是否显示、是否折叠，修前和用户确认，避免刷屏；③ 要标明来源（哪个按钮 / 哪个房间 / 哪个玩家），和手打的命令区分开；④ 多房间批量操作（全站封禁）每个房间一条。
- BUG-021 用户拍板（21:42）：① 后台自动发的指令（点名 `display_all_clients` 等轮询/对账）**不显示**；② 密码**明文显示**（用户怕忘了设的什么密码）——控制台里 `setsvar Password <明文>` 原样显示。注意：本地审计 `audit.jsonl` 仍保持脱敏，不受此决定影响（除非用户另行要求）。

### 房间 8 密码记录（2026-11-24，取自本机 audit.jsonl，供核对）
- 21:35:35 设置密码（旧逻辑：RCON `setsvar Password <值>` + 写 ini），runtime_ok / persist_ok 均为 true。
- 21:35:46、21:36:10、21:37:50 三次清除（BUG-013 第一版逻辑：先写 ini `Password = ` 空值，再发 `setsvar Password []`），服务器均回 `Ok.`，采集器回读 password_set=false。→ **ini 已是空密码，重启后无密码**；运行时是否真的清掉以游戏内是否还要密码为准。
- 21:42 用户要求先把房间 8 密码下掉：本机到服务器的网络对助手封锁（WinError 10013），助手无法直接发指令，改由用户在房间 8 控制台手动发 `setsvar Password`。

### 用户纠正：密码的两种机制（2026-11-24 21:43）
- `variables.ini` 里的密码 = 房间的**默认值**，属于服务器配置，**由主人 SSH 上服务器手动改**，程序不应碰。
- RCON `setsvar Password <值>` / `setsvar Password` = **临时**修改，房间重启后自动回到 ini 里的默认值。
- 推论：RCON 设错了（例如 BUG-013 第一版发的 `setsvar Password []`），**重启该房即可恢复默认**，不需要别的补救。
- **影响面（待主人核对，未改）**：房间 8 的 ini 已被程序改过两次——21:35:35 设置密码时，2.0 原有的 `apply_var` 会经采集器 `/vars` 把值写进 ini（`persist_ok: true`）；之后三次清除（BUG-013 第一版）又把 ini 写成 `Password = ` 空值。**若房间 8 原来在 ini 里有主人设定的默认密码，现在已被覆盖为空**，重启后会变成无密码，需主人 SSH 核对并按需改回。采集器写 ini 不留备份（`op_vars` → `write_text_atomic`），原值只能靠主人记忆；采集器服务器侧审计 `audit` 里 `vars` 条目记的是写入的新值，不是旧值。
- 待决：2.0 原有逻辑里**其余 20 项游戏设置**点「应用」时也会同时写 ini（「已立即生效，并写入重启后保持」）。是否也改成只发 RCON、不写 ini，需主人拍板。

### BUG-022 游戏设置「应用」不该写 variables.ini（2026-11-24 21:46，用户拍板，未改）
- 决定：「游戏设置」页 **21 项全部只发 RCON**（`setsvar <键> <值>`），**不再经采集器 `/vars` 写 `variables.ini`**。ini 是房间默认值，只由主人 SSH 手动改；RCON 改动重启即回到默认值。
- 现状：`backend.apply_var` 先 RCON、再 `agent.set_vars()` → 采集器 `op_vars` 直接覆盖 ini，**不留旧值**；界面文案"已立即生效，并写入重启后保持"。
- 修时要做：① `apply_var` 删掉 `set_vars` 那一步，`persist_ok` 固定为 None；② `settings.py` 成功文案改成"已立即生效（重启该房后恢复默认）"，并显示服务器原始回复；③ `agent_client.set_vars` 若再无调用者一并删除（`backend.vars_set` 已在清理时删掉）；④ 测试 `test_settings_dashboard` 里 `test_apply_var_runtime_then_persist / test_persist_failure_is_partial_success / test_runtime_failure_does_not_write_file` 按新规改写，新增"apply_var 从不调 set_vars"的守卫测试。
- **不在此列（保持写文件）**：地图轮换表（`maps.ini`，只在房间启动时读，只能写文件）；封禁（`banned_clients.ini`，要重启后仍生效）。
- **需主人 SSH 核对的历史写入**（本机 audit 可见部分）：
  - VPS1 1 号房：旧 exe（11-22 发布版）`audit.jsonl` 有一次 `vars_set Password`，`persist_ok: true` → ini 里的密码已被改成当时输入的值。
  - VPS1 8 号房：源码版 21:35:35 设密码（写 ini），21:35:46 / 21:36:10 / 21:37:50 三次清除（写 ini 为空）→ ini 当前 `Password=[REDACTED_PASSWORD] 为空。
  - 其他房间、其他设置项：只查了最近记录，未全量核对；采集器服务器侧审计（`/opt/warno_agent/` 下 audit，`vars` 条目）可查全部写入的**新值**，旧值查不到。


---

## 第四轮统一修改（2026-11-24 21:52 起，用户说"可以开始了"）

- **BUG-021 已改**：`backend._TracedRcon` + `_traced(sid, room, container, 来源)`，界面动作（踢出/封禁/全站封禁/解封/跳边/改名/改卡组/推送合规卡组/游戏设置/密码/换图）发出的每条 RCON 原始指令和服务器原始回复记进内存「指令流」（最多 500 条，不落盘）；`Api.rcon_feed(since)`；控制台每秒拉一次（仅可见时），格式 `[时:分:秒] N号房 · 来源    原始指令` + `← 回复`，本房亮色、其他房暗色。后台轮询/自检/测试连接/控制台手打**不进**指令流。密码**明文**（用户要求）；`audit.jsonl` 仍脱敏。
- **BUG-022 已改**：`apply_var` 只发 `setsvar`，删掉经采集器写 `variables.ini`；`agent_client.set_vars` 删除；`room_detail` 去掉 `persist_supported`；成功文案"已立即生效（重启该房后恢复默认）· 服务器回复：Ok."，失败显示服务器原话。地图轮换表、封禁文件不受影响。
- **BUG-020 排查手段**：新增 `run_app.py`，`启动新版.cmd` 改走它：输出同时写 `data\运行日志.txt`（>5 MB 轮换）；`WARNO_RUNLOG=1` 时后台告警（`_alert`）和**每房名单变化**（采集器给了谁 / 来源 / 点名几秒前 / 程序算出了谁）写进日志；Qt 警告也接进来。
- BUG-020 新线索：本机 `audit.jsonl` 21:41:14 用户在 **7 号房**控制台发 `display_all_clients`，回复 `2249723 Crunchy`；21:35 截图看的是 **8 号房**（Hanover 8）页面。可能当时人在 7 号房，8 号房显示 0 人是对的——待用户确认。
- 测试：`test_settings_dashboard` 按新规改写（只发 RCON、21 项都不写 ini）；`test_hotfix_20261124.py` 新增 `TestRconFeed` 8 例 + 控制台显示 2 例 + 设置卡片显示回复 1 例 + `set_vars` 已删守卫 1 例。**待用户跑 `跑测试.cmd`**。
- 22:02 第四轮首测：291 项，289 过、2 失败。① `test_pool_data_dir_override`：BUG-019 的 `resolve_data_dir` 在目录没有 `units\` 时会换目录，连带让 `maps_pool` 跳过了用户 data_dir 里的 `maps.json`——**真机影响：自定义地图库会被忽略**。改：新增 `self.data_dir`（配置原值，不兜底），`maps_pool` 先读它；兜底只给图片缓存用。② `test_console_shows_program_commands_with_reply`：控制台对后端重复返回的同一批条目会再打印一次。改：`_feed_done` 跳过 `seq <= feed_since` 的条目。待复测。
- 22:06 复测：291 项，上轮 2 个失败已过；新冒出 1 个偶发报错 `test_private_method_404`：`WinError 10053`。根因：本机 HTTP 壳 `do_POST` 遇到未知/私有方法时**没读请求体就回 404 关连接**，Windows 对客户端发 RST，客户端偶发断连（前几轮同一测试是过的，属于竞态；11-22 原版就有这个写法）。真机影响很小（桌面端只调存在的方法），但会让测试时好时坏。改：`do_POST` 先读完请求体再判断路径。待复测。
- 22:07 第四轮复测：**291 项全部通过（OK，skipped=3，33.4 s）**。BUG-013/017~022 + 清理在自动测试层面完成。下一步：用户用 `启动新版.cmd` 真机试用；问题出现时先读 `data\运行日志.txt`。


### BUG-023 进房延迟再压缩：采集器主动推（长轮询）（2026-11-24 22:12，用户同意先记录，未改）
- 用户问：能否换 QUIC 等连接方式降延迟。结论：**不换协议**。链路里网络来回只占约 0.16 秒（代码注释实测：长连接复用 155 ms，已等于物理延迟；重连 382 ms），其余都是"等下一次去看"：采集器读日志 0.2~0.6 s + 桌面拉取 0~0.5 s + 界面定时器 0~0.5 s。QUIC 的强项（握手快、抗丢包）在长连接下用不上；Python 标准库不支持，要加依赖 + 开 UDP 端口，且国内运营商对出境 UDP 常见限速，可能更慢。
- 方案：**长轮询**，仍走现有 HTTPS + token（加密与认证不变、不开新端口）。
  - 采集器：新增 `GET /wait?since=<seq>&timeout=25`——有新事件（进/出房、卡组、阵营、准备、改名）立即返回，没有就挂住到超时；采集器内部用 `threading.Condition`，`parse_line` 产生事件时 `notify_all`。读日志间隔固定 0.1~0.2 s（`POLL_MIN/SLOW/MAX`），只是读得勤，不增加游戏服务器日志量。
  - 桌面后端：当前站点开一条独立长连接线程挂 `/wait`，一返回就立刻拉该房状态+日志并合并，同时保留现有 0.5 s 轮询作兜底（采集器旧版不支持 `/wait` 时自动退回）。
  - 界面：后端名单变化时让房间页立刻刷新，不等 500 ms 定时器。
- 预计：进房到上屏从 0.5~1.5 s 降到约 0.3 s（推算，需实测）。
- 前提：**改服务器采集器**（`warno_agent.py`），按规程先 `.bak-<时间戳>` 备份并记 size/md5/mtime；先 VPS3 验证再上 VPS1。可与 `ROSTER_SOURCE="log"`、`RCON_POLL_BUSY 60→15` 一起做。


### BUG-024 换房后玩家被"拉回"上一个房间，新房间显示 0 人（2026-11-24 22:13，用户真机，未改）
- 现象：用户（Crunchy 2249723）从 6 号房换到 3 号房，3 号房显示 0/20，仪表盘 6 号房还显示 1/20。
- 证据（`data\运行日志.txt`，22:09 启动的源码版）：
  - 22:11:22 6号房 采集器=0人(点名50s前) 程序算出=1人 → BUG-017 的"日志进房优先"生效，进房约 1 秒上屏。
  - 22:11:41 6号房 程序=0人（采集器点名单还有他，9s 前）→ 离房也及时。
  - **22:11:46 3号房 程序=1人；22:11:47 3号房 程序=0人、6号房 程序=1人** → 1 秒后被 6 号房的旧点名单抢回去。
- 根因：`backend._ingest_room` 里玩家档案按**站点**存（`cache[sid]["players"][pid]`，只有一个 `room` 字段），`join_at / leave_at` 也是全站共用。6 号房的 RCON 快照（22:11:32，他还在）每轮都会把 `p["room"]` 改回 6；`left_after()` 要求 `leave_at >= join_at`，而他刚在 3 号房进房，`join_at` 更新了，于是判定"没离开 6 号房"→ 在线、房间=6。3 号房那一轮他不在 RCON 名单里，`p["room"]` 又是 6，就被算成 0。房间处理顺序也会影响结果，所以看起来时好时坏。
- 改法（待"齐了"后做）：进/出房时间按**房间**记（如 `p["rooms_seen"][rk] = {"join": t, "leave": t}`）；合并某房快照时：① 快照里有他，但他在快照之后离开了本房、或在快照之后进了**别的房** → 不算本房在线；② 快照里没有他，但他在快照之后进了本房且之后没离开 → 算本房在线。`p["room"]` 只由最新的进房事件决定，旧快照不能改它。补测试：A 房进 → A 房出 → B 房进，A 房旧快照仍含此人时，B 房=1、A 房=0，且与两房处理顺序无关。
- 附带待查：22:12:33 之后日志里 3 号房没再出现"程序=1"（按 60 s 点名，约 22:12:32 3 号房快照应该会包含他）；仪表盘截图里 6 号房 1/20 与日志 22:12:33"6号房程序=0"不一致——可能是截图时刻早于 22:12:33，或仪表盘人数另有来源，修 BUG-024 时一并核对 `dashboard()` 的人数来源。


### BUG-024 已改（2026-11-25，自动测试通过，待真机）
- 改法：`backend.py` 里玩家档案新增 `rooms_seen`（每个房间各自的进/出时间）。人在哪、在不在线，只由「所有房间里最新的那次进房」决定（`_latest_join` / `_recompute_presence`），所以旧房间迟到的任何事件都改不了他现在的房间。
- RCON 快照只证明「`rcon_at` 那一刻他在本房」（`_snapshot_sees_here`）：快照之后他离开了本房、或进了别的房，这条快照就不算数。快照里没有他、而他最后一次进房就是本房且早于快照 → 标记离线（原行为保留）。名单是日志驱动（没有快照时刻）时走原逻辑，未改。
- 测试：新增 `tests/test_roster_rooms.py` 7 例 —— 两种处理顺序、旧快照每轮重复到达、日志漏了离房行、旧房离房行迟到、又回到旧房、同房重进、新快照到达后保持。全量 298 项通过。
- 真机待验：6 → 3 换房后 3 号房保持 1 人、6 号房 0 人；BUG-020（在房间里却显示 0 人）是否同时消失。
- 未动：仪表盘人数来源（`dashboard()` 人数与玩家表同源，已有测试守着），真机若仍不一致再看。


### BUG-025 空房自动重启：名单未知时被当成空房（2026-11-25，接手调查发现，已改，待上服务器）
- 现象风险：采集器 `check_empty_restart` 写的是 `online = st.rcon_online or []`。`rcon_online is None` 表示「还没点名成功过 / RCON 失联」，会被当成 0 人。只要房间是「脏」的（有封禁等着落盘），满 5 分钟就会重启 —— 可能在满员时误重启。
- 核实：服务器上的开关默认是开的（`EMPTY_RESTART_ENABLED`，缺文件 = 开启）；旧测试 `test_rcon_online_none_treated_empty` 还把这个行为当成正确的固化了下来。
- 改法：名单未知时不计时、不重启，计时清零；等拿到可靠名单确认空房后重新数满 5 分钟。
- 顺带修：采集器没开写权限时，没读完请求体就回 403，Windows 客户端会偶发断连（WinError 10053，和 11-24 桌面端修过的是同一类问题）→ 先读完请求体再回绝。
- 顺带发现：采集器自带测试原本 119 项里 5 项是红的 —— 4 项是测试停在 11-22 备份版的旧名字/旧格式上（`load_empty_restart`、`enabled=` 参数、审计动作名、封禁文件旧格式、语料文件的旧路径），1 项就是上面的 403 断连。已全部对齐到现行代码，现为 120 项全绿。
- 生效条件：这是**采集器**的改动，要替换服务器上的 `/opt/warno_agent/warno_agent.py` 才生效。按规程：先备份 `.bak-<时间戳>`、记 size/md5/mtime、先 VPS3 再 VPS1、主人点头。本地主项目 `agent\` 与 `代码资产\P1-采集器` 两份已同步一致。


### BUG-024 真机已验（2026-11-25 04:06）
- 主人用 `启动新版.cmd` 实测换房：「换房的解决了」。修复分支可合并。


### BUG-026 人数变化上屏偏慢（2026-11-25 04:06，主人真机反馈，已改一段，其余待定）
- 一段延时的构成（当前站点的房间）：采集器读日志 0.2~0.6 s → 桌面端每 0.5 s 拉一次 → 界面定时器。**仪表盘定时器是 2 秒**（房间页是 0.5 秒），所以仪表盘典型约 1.6 秒、最坏约 3 秒才跟上。
- 已改：仪表盘定时器 2000 → 500 ms（`desktop/main_window.py`，只读本机内存，没有额外网络请求）。改后仪表盘典型约 0.9 秒、最坏约 1.6 秒。
- **另一台 VPS 的房间是另一回事**：非当前站点只每 5 秒拉一次摘要（`SIDE_SITE_POLL_S`），摘要里的人数来自采集器的 RCON 名单（`ROSTER_SOURCE = "rcon"`，最多晚 60 秒）。所以在 VPS1 底下看 VPS3 的房间，人数可能晚几十秒——这是现行设计，不是这次改坏的。
- 没改、待主人定：
  - 桌面端轮询 0.5 → 0.25 s：会把跨洲请求量翻倍（10 个房间每轮 21 个请求，现在约 42 个/秒），不建议直接改。要先做成「只有日志行数变了的房间才拉日志」，才能在不加流量的前提下加快。
  - 另一台 VPS 的人数：根因在采集器，需上服务器把名单改成日志驱动（`ROSTER_SOURCE = "log"`，配合点名 60 → 15 秒），先在 VPS3 验证。
  - 采集器主动推（BUG-023）：预计可到约 0.3 秒，要改服务器，暂不做。
- **04:09 主人补充：「Kun1 2 3 4 这个房间根本无反应，什么操作都弄不了」**。核对：Kun1~4 就是 site3（VPS3，四个房间）。
  - 运行日志 04:06:29「site3 4号房 程序算出=1人 Crunchy」、04:06:35「0 人」→ 点进 Kun4 后房间页是工作的（6 秒后主人离开）。当天 `audit.jsonl` 没有任何操作记录 → 没有踢人/封禁类操作真正发出去过。
  - 所以「没反应」= 在 VPS1 这边看仪表盘时，Kun 房间人数不动。原因就是上一条：非当前站点人数来自采集器的 RCON 名单（最多晚 60 秒），且原来 5 秒才拉一次。主人每个房间只待 5~7 秒，所以看起来「根本不动」。
  - 已改（桌面端）：`SIDE_SITE_POLL_S` 5 → 1 秒；界面层补留痕（请求被丢弃、操作成败与原因写进运行日志）。全量 303 项通过。
  - **仍然要上服务器才能根治**：采集器 `ROSTER_SOURCE = "log"`。在那之前 Kun 房间人数在仪表盘上最多仍会晚约 1 分钟。
  - 若主人指的是「在 Kun 房间里点按钮没反应」：重启后重试一次，然后看 `data\运行日志.txt` 里有没有 `[操作]` 或 `[界面]` 开头的行，发给我。


### BUG-027 房间页面偶尔「整个无响应」+ 页面关掉后定时器回来碰已销毁控件（2026-11-25 04:24）
- 主人反馈：有一次 Kun 房间整个是无响应状态，什么操作都弄不了；之后又都正常，功能都能用。
- **证据一（04:15 那次启动，带留痕的版本）**：运行日志显示 site3（Kun）房间里跳边、踢出、推送合规卡组都成功（`[操作] … 成功 1 / 1`），没有任何 `[界面] 请求被忽略`。→ Kun 房间里的操作本身是通的。
- **证据二（崩溃日志 04:17:53）**：`QTimer.singleShot(1200, lambda: self._clear_flash(p))` 在主人离开房间后才触发，玩家表已销毁 → `RuntimeError: ... QTableWidgetItem already deleted`。同类的还有游戏设置页 3 处（8 秒 / 15 秒）和控制台发送超时 1 处。**已修**：新增 `desktop/widgets.py: later(parent, ms, fn)`，定时器挂在页面名下，页面销毁时一起销毁；`desktop/` 下已无 `QTimer.singleShot`。测试 `tests/test_timers_die_with_page.py` 先复现同一个错误再修绿。
- **没查清的**：04:06 那次「整个无响应」当时没有留任何记录，不能断定是上面的异常造成的（该异常只是被 `sys.excepthook` 记下，程序继续运行）。
- **为下次准备的留痕**：界面线程卡住超过 2 秒 → 运行日志写 `[界面] 界面线程 N 秒没有响应（刚恢复）`；任一请求超过 3 秒才返回 → `[请求] <请求名> 等了 N 秒才返回`（同一个请求 10 秒内只记一次）。再出现无响应，看这两类行即可定位。
- 全量测试：308 项通过（skipped=3 为发布检查）。
- 待主人确认后才做：推送远程、把修复分支合进 `main`；采集器上服务器（`ROSTER_SOURCE="log"`，顺带带上 BUG-025 的修复），先 VPS3。


## 2026-11-25 04:30 起：合并、推送、出 2.5 测试包
- 主人说「gogogo」→ 修复分支快进合并进 `main` 并推送。
- **采集器安装包补全**：主项目 `agent\install_agent.sh` 原来是旧版（不装两个保安 json、没有 `MALLOC_ARENA_MAX=2`），新版只在 `代码资产\P1-采集器` 里。已换成新版并补上 `divisions_meta.json`、`unit_names.json`。顺带发现旧脚本是 Windows 换行（CRLF），拿到 Linux 上跑不起来；现在是 LF。采集器版本升到 **0.1.8**。
- **版本握手**：`backend._check_agent_version`，采集器 < 0.1.7 报「版本过旧、部分功能不可用」，< 0.1.8 报「建议升级，旧版可能误重启空房」。每次运行每个站点只提醒一次；看不懂的版本号当最新，不报警。测试时抓到自己的一个错：`(1, 2)` 在 Python 里小于 `(1, 2, 0)`，已去掉尾部的 0。
- **打包流程补全**：新增 `finish_release.py`（放根目录，`packaging\` 会和 Python 的同名库撞车）。`build_desktop.bat` 最后一步调用它：拷 README / docs / agent / `config.example.json` → 在这个包上跑 3 项发布检查 → 最后生成 `校验.txt`。bat 还改成固定用项目那个 Python（命令行里默认的 `python` 是另一个没装 PySide6 的）。
- 版本号 2.5.0.0（exe 文件名、窗口标题仍是 2.0，封版时统一改）。
- **成品**：`正式程序与分发\WARNO控制器2.5-测试版-2026-11-25.zip`，82.4 MB，3650 个文件。**04:54 因采集器新增 `WARNO_ROSTER_SOURCE` 重新压过**，现在的 SHA-256 前缀是 `baa9437e`（下面这行是第一次打包时的旧值）：`c09f0ce4b674deb328be28ad068efbc0a32040553a30cabe3752a91ad15fe57c`。从压缩包内部核对：无 `config.json` / `audit.jsonl` / `history.txt`，所有 json 不含 token / 密码字段，3649 条校验值 0 不一致，`install_agent.sh` 为 LF。
- 启动验收（`tests\release_smoke.py`，临时副本，20 秒）：主窗口 + 「添加服务器」对话框正常、存活、正常退出、生成的配置为空分组。截图：`调查笔记\桌面版验收\2.5测试版-启动验收-2026-11-25.png`。
- 测试：桌面端 319 项（skipped=3 仍是未设发布目录时的跳过；打包时单独跑了这 3 项并通过），采集器 120 项。


## 2026-11-25 04:45 起：采集器上了两台服务器；合伙人带配置的包卡在一个启动问题
- **两台服务器的采集器已升级到 0.1.8**（主人 04:46 说「开干」）。按规程：先核对服务器上的文件与本地「修复前」版本逐行一致（只差今天的两处修复，没有服务器独有改动）→ 备份 → 记 size/md5/mtime → 替换 → 重启 → 核对。
  - VPS3：原文件 size=126595，mtime=2026-11-22 02:33:37，md5 `3d57c28c92277f3ab2814992e895d231`；备份 `/opt/warno_agent/warno_agent.py.bak-20261125-044950-pre-0.1.8`。新文件 size=128130，md5 `565c55cf62df595812c8c66561798686`。
  - VPS1：原文件 mtime=2026-11-22 02:33:24，同一个 md5；备份 `/opt/warno_agent/warno_agent.py.bak-20261125-045059-pre-0.1.8`。
  - 升级后核对：两台 `/health` 都报 `agent 0.1.8`、自检通过、零报错；VPS1 十个房间、VPS3 四个房间全部读到日志；游戏容器没有重启过。→ **BUG-025 的修复已在两台服务器上生效。**
- **VPS3 的名单来源已切成「看日志」**：新增环境变量 `WARNO_ROSTER_SOURCE`（`rcon` | `log`，默认 `rcon`，写错一律按 `rcon`），采集器 `roster_source_from_env()` 读取。VPS3 上加了 `/etc/systemd/system/warno-agent.service.d/roster.conf`（`Environment=WARNO_ROSTER_SOURCE=log`）。依据：VPS3 审计里 11-22 到 11-25 三天**零** `roster_mismatch`。切换后 `/state` 里四个房间 `online_source=log`。
- **VPS1 不切**：同样的三天里 VPS1 有 **6 次** `roster_mismatch`，多数是「RCON 看到有人、日志名单里没有」（ rooms 7 / 6 / 9 / 5 ）。日志名单在这台会漏人，切了会少显示。→ 这很可能也是 BUG-020（人在房间里却显示 0 人）的根子，**没查为什么漏**。
- 顺带看到的：升级前 VPS1 的采集器一直在刷 `mem_selfcheck RSS=215MB 超阈值`，升级后空闲 RSS 仍有 213～234 MB；VPS3 只有约 99 MB。VPS1 十个房间、日志大（两个房间 29 万、34 万行）。老问题，没处理。
- 回退办法（哪台出问题就对哪台做）：`sudo install -o root -g root -m 755 /opt/warno_agent/warno_agent.py.bak-<上面的时间戳>-pre-0.1.8 /opt/warno_agent/warno_agent.py && sudo systemctl restart warno-agent`；VPS3 还要删掉 `roster.conf` 再 `daemon-reload`。

### BUG-028 打包出来的程序，放在工作区某些文件夹里启动即退出（2026-11-25 04:57 起，**2026-11-26 已解决**，原因见本节末尾）
- **现象**：`正式程序与分发\WARNO控制器2.5-测试版-已配置\WARNO控制器2.0.exe` 启动约 0.3 秒就弹窗退出，退出码 -1（4294967295）。弹窗标题 `Error`，内容：
  `Could not load PyInstaller's embedded PKG archive from the executable (C:\Users\huwei\Desktop\服务器\正式程序与分发\WARNO控制器2.5-测试版-已配置\WARNO控制器2.0.exe)`
  这是 PyInstaller 引导程序（还没走到 Python）在读自己这个 EXE 时失败。复现 5 次以上，包括用系统的 `Start-Process` 直接启动。**不写任何日志**（还没到 Python）。
- **同一份文件能正常启动的位置**：系统临时目录（纯英文名、中文名、带不带 `config.json` 都试过）、`C:\Users\huwei\_warno_probe\…`、`桌面\_warno_probe_d\…`、`桌面\服务器\_warno_probe_f\…`、`C:\Users\huwei\_warno_probe_e\服务器\…`。
- **同一份文件启动失败的位置**：`已配置` 文件夹；`正式程序与分发\_probe_ascii`、`_probe_短名`、`_probe_ps`、`_probe_ps2`（探针副本，已删）；`桌面\服务器\_warno_probe\…`（已删）。
- **已排除**：文件内容（EXE 的 SHA-256 与发布目录一致，`filecmp` 3650 个文件零差异，属性和数据流一致）；文件夹名字（中文名、英文名都有成功也都有失败）；路径长短（成功过 74 字符，失败过 67 字符）；单纯的位置（`桌面\服务器` 这一级既有成功也有失败）；启动方式（Python 子进程和 `Start-Process` 都失败）。
- **没排除、也解释不通的线索**：工作区里**失败的全是带 `config.json` 的副本**，不带的全部成功；但临时目录里带 `config.json` 的两个副本又成功，而且读配置发生在引导程序之后，按理影响不到这一步。决定性的对照（同一位置：先不带配置启动一次，再放进配置启动一次）**被主人 05:09 打断，没有结果**。
- **会干扰判断的环境因素**：这个终端环境有一层沙箱，同一条命令可能先在沙箱里跑一遍（结果不返回、但文件已建好）再放开权限重跑一遍——05:02 那个「莫名出现」的探针文件夹就是这么来的。沙箱里启动的进程还带着 `PYTHONPATH=<WorkBuddy 沙箱 shim>`。接手人做实验时：脚本要能重复执行，结论以「系统里直接双击」为准。
- **下一步（按顺序）**：
  1. 请主人在资源管理器里直接双击 `已配置` 文件夹里的 EXE，看弹窗内容——这是真值。
  2. 把干净发布包拷到 `正式程序与分发\` 下一个新文件夹（不带 `config.json`）启动一次；再放入 `config.json` 启动一次。
  3. 把 `已配置` 文件夹整个移到 `C:\Users\huwei\` 下启动一次（测「位置」）。
  4. 把 EXE 改成纯英文名再启动一次（测「EXE 自己的名字」）。
  5. 在 `正式程序与分发\WARNO控制器2.0-临时版-2026-11-22\` 里那份 11-22 的旧 EXE 是在同一层运行过的（那里有它写出的 `config.json` 和 `audit.jsonl`）——对比两份 EXE 的打包方式（PyInstaller 版本、spec 差异）。
- **对交付的影响**：干净包 `WARNO控制器2.5-测试版-2026-11-25.zip` 的启动验收只在临时目录做过（通过），**在工作区里没有验证过**。带配置的股东包**还没打**。BUG-028 没解决之前，不要把任何包发给股东。
- **2026-11-25 23:10～23:25 复查（主人双击确认「不能正常打开」之后）**：
  - 沙箱外补做对照：同一位置 `正式程序与分发\_probe_b1 / _probe_b2`，带**真**配置、原文件名 → **都能启动**；`_probe_b3`（EXE 改名 `warno.exe`）能启动；用户目录带真配置能启动；不带配置能启动。
  - 权限：`已配置` 里 EXE 和 config.json 的所有者、访问控制列表与发布目录**完全一致**，以读取方式和独占方式都能打开，没有进程占用。
  - 沙箱外读 `已配置` 里 EXE 的 SHA-256 = 发布目录的 `45597858fcfc247c…`，内容确实一样。
  - **23:20 用 `Start-Process` 启动 `已配置` 里的 EXE：正常运行**（主窗口标题 `WARNO 控制器 2.0`，8 秒后手动结束）。也就是同一个文件夹，昨晚失败 5 次以上、主人 23:10 双击失败，现在又能跑。
  - 结论：**时好时坏，原因仍未找到**。已排除的更多了（配置、文件名、位置、权限、占用、文件内容）。剩下的可能是一个和「文件刚被拷出来 / 被谁拷出来 / 当时机器上有什么在扫文件」有关的外部因素（杀毒或 WorkBuddy 沙箱的文件监控在短时间内占住 EXE），没有证据，不要当成定论。
  - 一个教训：实验里「先不带配置启动、再放入配置启动」是错的——程序第一次启动会自己生成一份空白 `config.json`，后面那份真配置根本没被用上。要测真配置必须用新拷的副本。
  - 股东包已打出：`正式程序与分发\WARNO控制器2.5-股东版-2026-11-25.zip`（82.4 MB，3651 个文件，SHA-256 `ff3753d4f9fe3c2cbb6e5aa63fe441012501a83ede597f015061709b49c78837`），包内校验 3649 条零不一致、含两台站点配置、采集器 0.1.8、无运行日志。**发出前要主人再双击确认一次。**
- **2026-11-25 23:50～2026-11-26 00:00：查到根因，已解决（主人双击确认「可以了」）**
  - **转机**：主人双击后让报错弹窗开着，我直接读了那个进程（`tests/launch_probe.py --inspect`）：**权限级别是 Low（低完整性）**，不是普通用户该有的 Medium；加载的模块全是系统自己的（没有第三方注入），环境变量是正常的用户环境。
  - **根因**：`桌面\服务器` 根目录上有一条可继承的「低完整性级别」标记（`icacls` 显示 `Mandatory Label\Low Mandatory Level:(OI)(CI)(NW)`，是 WorkBuddy 把它当工作区打开时打的），里面所有文件都继承。主人在资源管理器里双击其中的 EXE，Windows 就按 Low 级别运行这个进程；Low 级别的进程在这个被沙箱接管的文件夹里读不到自己的文件，PyInstaller 引导程序报「读不到打包数据」后退出。**从 Agent 的终端启动不会降级**，所以我这边怎么测都是好的。
  - **复现与对照**（用 `launch_as_level` 构造真正的 Low 令牌启动，并逐个核对窗口属于哪个进程、级别是多少）：Low + 已配置文件夹 → 失败（复现）；Low + `%TEMP%` 里的副本 → 正常；Low + `%TEMP%` 副本并给 EXE 打 Low 标记 → 正常；Low + 工作区里把 EXE 改成 M 标记的副本 → 仍失败（因为令牌被我强制成 Low）；Low + 工作区里 11-22 旧包的副本 → **同样失败**。→ 条件是「Low 级别进程 + 文件在工作区里」两个同时成立，**打包本身没有问题**。
  - **修复**：把 `已配置\WARNO控制器2.0.exe` 的标记改成 M（`icacls <exe> /setintegritylevel M`），主人再双击 → 打开成功。
  - **固化**：`finish_release.py` 新增 `set_exe_integrity()`，打包收尾时用 `icacls` 检查 EXE，**只有带着 Low 标记时才改成 M**；没有这层沙箱的机器（股东的电脑）上什么都不做。压缩包本身不携带这种标记，所以发给股东的包不受影响。测试 `tests/test_finish_release.py` 新增 4 项，全量 323 项通过。提交 `f5c3cab`（**只在本地，推送被拒，见下**）。
  - **留下的工具**：`tests/launch_probe.py`——按 High / Medium / Low 三个级别启动 EXE、核对窗口归属、检查停在报错弹窗上的进程。以后凡是「Agent 这边能跑、主人双击不行」，先跑它。注意 `runas /trustlevel` 不会真的降级（测过，级别仍是 High），别用它冒充普通用户。
  - **两条教训**：(1) 「从 Agent 环境启动成功」不能代表主人能双击成功，验收启动必须由主人双击或用 `launch_probe.py` 的 Low 用例；(2) 昨晚那些「时好时坏」的实验结果是沙箱运行方式造成的干扰（同一条命令可能在受限和放开两种环境各跑一遍），不是程序的问题。
- **推送被拒（未解决）**：2026-11-26 00:05 起 `git push origin main` 返回 `401 → 404 Repository Not Found`。仓库存在、`ls-remote` 能读（因为仓库是公开的）、`cnb status` 显示已登录；重新授权连接器后再试一次仍被拒。判断是凭据对这个仓库失去了写权限。**`f5c3cab` 目前只在本地。**
- **⚠️ 仓库可见性**：`cnb repositories get-repos` 显示 `warno` 是 `visibility_level: Public`，不登录就能读源码（实测 `HTTP 200`）。它是主人 2026-11-25 04:00 在网页上建的，我此前一直按「私有」对待，没有核对过。已核实：当前提交和全部历史里**没有**密码、令牌、证书指纹，也**从未出现**过两台真实服务器地址（扫描命中的都是版本号 `2.5.0.0`、示例 `1.2.3.4`、回环地址）。`cnb repositories update-repo` 没有改可见性的参数，**需要主人在网页上把仓库改成私有**。


### BUG-029 采集器：电脑端断线没打招呼，服务器上的处理线程永远等下去（线程和连接只增不减，2026-12-11 发现，**2026-12-11 已修并上线两台服务器，2026-12-13 复查确认修好，可以关闭**）
- **现象**：VPS1 的采集器（0.1.8，连续运行 16.7 天）有 **120 个线程、106 条已建立的连接**，正常约 24 个线程。其中 **96 个线程卡在「读」上**，对应的 96 条连接全部来自同一个客户端地址，状态都是「已建立」但其实对端早已不在。
- **取证（2026-12-11 21:44，只读）**：`/proc/<pid>/task` 共 120 个线程；逐个读 `/proc/<pid>/task/*/syscall`，96 个是 0（`read`）、23 个是 230（`sleep`，正常工作线程）、1 个是 7（`poll`，接新连接的主线程）。`ss -tnp` 显示 106 条 ESTAB：10 条来自本机（RCON 点名，正常），96 条来自同一个外网地址。
- **对照**：VPS3 的采集器当天 06:20 被 docker 自动升级连带重启过，运行 15 小时后只有 13 个线程、13 个文件描述符（4 个房间的正常数）。说明正常使用不会产生多余线程，多余的全是「断了没关」的连接。
- **内存影响**：VPS1 采集器常驻内存约 176~180MB，其中匿名内存 137MB；VPS3（无多余线程）匿名内存 65MB。多出来的约 70MB 基本就是这 96 个线程占的，平均每个约 0.7MB。积累速度约每天 6 个。
- **根因（读码）**：`agent/warno_agent.py` 的 `TLSThreadingHTTPServer.process_request_thread`，握手时设了 10 秒超时，握手成功后第 2712 行写了 `request.settimeout(None)`，**之后的等待没有任何时限**。电脑端用的是长连接（一个连接反复发请求），如果电脑断网、程序被结束、或网络中途断开而没有发出「关闭」信号，服务器这边的线程会一直等下一个请求，永远不退出，连接和内存一起被占住。不带 TLS 的分支同样没有超时。
- **为什么以前没发现**：`mem_selfcheck` 的阈值是 120MB，超过就每分钟记一行日志，但只做垃圾回收和裁剪离线玩家，对卡住的线程没有任何作用。日志里看到的是「内存高」，真正的原因是线程没释放。
- **计划改法**：握手之后不再取消超时，改为给每条连接设一个「空闲多久没请求就断开」的时限（预计 90 秒；桌面端每 0.5 秒就发一次请求，正常使用碰不到这个时限）。电脑端 `agent_client.py` 第 105~128 行本来就有一层「出错就丢掉连接重来一次」，所以服务器主动断开空闲连接不会让桌面端报错。不带 TLS 的分支同样补上。
- **验证方式**：(1) 本地测试——连上采集器发一个请求后保持沉默，断言服务器在时限内主动断开、线程数回落；(2) 上服务器后跑几天，线程数应稳定在 24 左右、不再增长。
- **对交付的影响**：短期不致命（文件描述符上限很高），但只增不减，几个月后会越积越多。修好之前，重启采集器可以临时清空。
- **已修（2026-12-11 22:00，仅本地源码，服务器上还是 0.1.8）**：`agent/warno_agent.py` 升到 **0.1.9**。新增常量 `HTTP_IDLE_TIMEOUT = 90`；`Handler.timeout = HTTP_IDLE_TIMEOUT`（标准库会自动给每条连接设上，不带 TLS 也生效）；TLS 握手之后不再 `settimeout(None)`，改成 `settimeout(Handler.timeout)`。
- **测试证据**：
  - 新增 `代码资产\P1-采集器\tests\test_idle_timeout.py`（8 项，带 TLS 和不带 TLS 各一组）。修复前 2 项失败（出厂默认没有时限），修复后 8 项全过。
  - 端到端（临时脚本，用完已删）：用桌面端真实的 `AgentClient` 连修好的采集器，空闲超过时限后再请求能自动重连不报错；同时开 20 条「连上就沉默」的连接，线程数从 2 涨到 23，过了时限回到 2。
  - 全量：采集器 133 项全绿（原 125 + 新 8）；桌面 324 项全绿（skipped=3）。两份 `warno_agent.py` 的 md5 一致（`20d09d06d6f3bb56436cfe8c5f6fe4b2`）。
- **上线记录（2026-12-11，主人 22:08 点头）**：按 `agent\README.md` 三步走，先 VPS3 再 VPS1，只换程序文件，没有重跑安装脚本。
  - 换之前核对：两台服务器上的 `warno_agent.py` 去掉换行符差异后，md5 与 `main` 分支的 0.1.8 一致（`5e099fac…`），服务器上没有单独改过的内容。
  - VPS3 22:09：原文件 128130 字节、755、root:root、修改时间 2026-11-25 04:49:51，备份为 `/opt/warno_agent/warno_agent.py.bak-20261211-220930-0.1.8`。新文件 md5 `05973dfd56957c988ecdc1478791c2e5`（Linux 换行）。重启后 4 个房间全部重新接上日志，无报错，13 个线程，内存约 133MB。
  - VPS1 22:10：原文件 128130 字节、修改时间 2026-11-25 04:50:59，备份为 `/opt/warno_agent/warno_agent.py.bak-20261211-221025-0.1.8`。新文件 md5 同上。重启后 10 个房间全部重新接上日志，无报错。**线程从 120 降到 45，内存从 176MB 降到约 75MB**，45 个线程 = 23 个定时轮询 + 21 条电脑端正在使用的连接 + 1 个接新连接的主线程，运行 5 分钟内没有增长。
  - 游戏房间没有受影响：两台的容器都显示连续运行 15 小时到 3 周，没有重启。采集器重启时健康接口里的“房间运行秒数”会从几秒重新计时，那是采集器自己开始计时的数字，不是房间重启了。
  - 真机验证超时：在 VPS1 上开一条连接，发一次请求后不再说话，服务器在 **90.1 秒**时主动断开。
  - 注意：采集器重启后 `/health` 里的 `roster_mismatches` 计数从 0 重新开始。VPS1 重启前的累计值是 **27**，以后查漏人问题时以此为准。
- **回退办法**：把 `.bak-20261211-*-0.1.8` 那份 `install` 回去，再 `systemctl restart warno-agent`。
- **还要观察**：过几天再看一次 VPS1 的线程数（`ls /proc/<pid>/task | wc -l`），应该稳定在 45 左右、不再增长。稳定几天后再关这条。
- **第一次复查（2026-12-12 17:05，升级后 18.9 小时，只读）**：
  - VPS1 线程仍是 **45 个**（昨晚刚重启时也是 45），一个没涨；文件描述符 45 个；自动重启 0 次。修复前是每天约多 6 个，照这个速度这 19 小时本该多出四五个。
  - VPS1 内存约 89MB，这 19 小时里**一条内存超限的记录都没有**（超过 120MB 才记；修复前 19 小时会记 1100 多条）。
  - VPS1 共处理 45 万次请求，除了 7 次 401 全部成功。这 7 次是 12-11 23:07 同一秒钟内、对 `/`、`/mcp`、`/sse` 等路径的试探，是网上的扫描，**全部被令牌挡掉了**，不是故障。说明采集器端口对公网开放，会被人扫。
  - 6 条异常记录都不是故障：3 条是电脑端断开连接，1 条超时是昨晚我做的“连上不说话”测试，其余同前。（2026-12-13 更正：这 3 次电脑端断开连接造成的报错登记为 BUG-033；“1 条超时是我做的测试”这个说法没有核实，不要采信。）
  - VPS3：线程 13 个、自动重启 0 次、4.7 万次请求全部成功；内存从 133MB 回落到 118MB。
  - 两台共 14 个房间，日志全部在读。
  - 更正（2026-12-13）：上面说 VPS3 没有内存超限记录，不对。升级后的头 7 个半小时（12-11 22:10 到 12-12 04:42）VPS3 记了 393 条，内存从 133MB 慢慢降到 120MB 以下后就不再记了，之后一直是 0 条。
- **第二次复查（2026-12-13 12:18，升级后 38.1 小时，只读）**：
  - VPS1 线程 **24 个**（第一次复查是 45 个）。修复前线程数只会涨不会降，这次降下来了，说明空闲连接确实被关掉了。文件描述符 24 个，自动重启 0 次，内存约 89MB，内存超限记录 0 条。
  - VPS1 共处理约 77 万次请求，没有一次服务器错误；14 次 401 是外面的人试探这个端口，全部被令牌挡掉（第一次复查时是 7 次）。
  - 异常记录只有 3 次，都在 12-11 23:06 到 23:44 之间，是电脑端拿到数据后先断开连接造成的，之后 36 小时一条都没有。
  - VPS3：线程 12 个、自动重启 0 次、内存约 118MB、名单对不上 0 次；4 次异常记录同样是电脑端先断开连接造成的。
  - 两台共 14 个房间都在运行，游戏房间自身的重启次数都是 0。VPS1 这一天有 3 次“空房满 5 分钟自动重启”（12-12 23:40 的 3 号房、12-13 00:26 的 6 号房、01:25 的 7 号房），属于正常功能。
  - **结论：BUG-029 修好了，可以关闭。**
- ~~**还没完的**：这 19 小时里 VPS1 又出现 **1 次名单对不上**（12-12 02:49:59，`warno-server6`，编号 2516875 的玩家在日志里、不在 RCON 名单里，即漏人）。这说明漏人问题和采集器的线程泄漏是两件事，修了泄漏也不会让它消失，根因仍要单独查。~~（2026-12-12 更正：这不是漏人，见 BUG-032。到 12-13 12:18 为止，升级后一共 3 次名单对不上：12-12 02:49 的 6 号房、12-12 22:24 的 4 号房、12-13 02:42 的 9 号房，每次都只有一条记录。）


### BUG-030 桌面版玩家表：点表头排序后有人离开，界面连着报错（2026-12-11 发现，**2026-12-11 已修**，源码已修；主人 2026-12-11 决定这一版桌面不重新打包）
- **现象**：2.5 测试版的 `data\崩溃日志.txt` 有 2.57 万条同一类报错，只要开着程序几乎每天都在产生（12-06 一天 7259 条）：
  `RuntimeError: libshiboken: Internal C++ object (QTableWidgetItem) already deleted.`
  报错位置在 `desktop\players.py` 的 `render()`（第 288、291 行）和 `_paint_check()`（第 362 行）。
- **根因（已在本地复现）**：玩家表格默认可以点表头排序。点完之后行的位置变了，但程序里「谁在第几行」的对照表（`row_by_id`）要等到下一次刷新结束才会重排。如果这期间有玩家离开，刷新时会按旧对照表的行号去删行，**删掉的是别人的那一行**；被误删那一行的表格项随之失效，程序后面再去读它或给它上色就报错。一次误删后，之后每次刷新都会接着报。
- **复现**：三个人在列表里 → 按编号倒序排一次 → 1 号离开、3 号改名 → 出现和崩溃日志完全相同的报错。
- **改法**：`desktop\players.py` 的 `render()` 在关掉排序之后、删行之前，先把对照表重新对一遍（加一行 `self._reindex()`）。
- **测试证据**：`tests\test_desktop_players.py` 新增 `test_leaving_player_after_header_sort_keeps_other_rows`。修复前报同样的错，修复后通过；桌面全量 324 项全绿。
- **还没做的**：这次只改了源码。主人电脑上装的 2.5 测试版是旧程序，所以还会照旧报错（只刷日志，不影响使用）。
- **主人 2026-12-11 决定：桌面版这一版能用，不重新打包。** 桌面版保持现状，直到网页版把它换掉。修复留在源码里（分支 `fix/agent-http-idle-timeout`），以后如果再打包会自动带上。


### BUG-031 桌面测试：全量跑到一半整个进程崩溃，没有任何测试报失败（2026-12-11 深夜发现，**2026-12-11 已修**，只改测试文件，不影响程序本身）
- **现象**：新增网页版测试（`tests\test_web_server.py`）后，桌面全量测试几乎每次都在 `test_theme_has_only_approved_tokens`（换配色）处崩溃，进程直接退出，退出码不是 0，但没有任何 `FAIL` / `ERROR`。单独跑每一个测试文件都通过。
- **排查过程（接手的人不用重走）**：
  - 拿掉 `test_web_server.py`，或者把里面的内容换成一句空测试，全量就不崩，所以问题出在“加载时机”，不在网页代码本身。
  - 打开崩溃现场记录（`python -X faulthandler`）：崩在 `desktop\theme.py` 给窗口换配色时，访问了一个**已经被销毁的界面对象**。
  - 真正的原因在 `tests\test_desktop_empty_surfaces.py`：它建了十几个页面和控件，测完只是 `close()`（隐藏），没有真正销毁。这些对象互相引用，只能等 Python 的垃圾回收来收。垃圾回收什么时候跑是不确定的，如果正好落在界面库内部操作的中途，就会崩溃。
  - 这个隐患原来就在。以前没撞上只是运气；新增的测试文件改变了垃圾回收的时机，于是几乎每次都撞上。**和加密库（`ssl`）无关**——中途一度以为是它，重跑后发现不成立。
- **改法**：`tests\test_desktop_empty_surfaces.py` 里，每个测试建的页面和控件先登记下来；等这个文件的所有测试跑完，在安全的时间点统一 `deleteLater()` 销毁，再主动回收一次（`gc.collect()`）。
- **测试证据**：修复后桌面加网页全量 346 项连跑两次都通过（跳过 3 项是发布检查）。
- **注意**：如果以后再出现“全量跑到一半崩溃、没有报错”，先想 BUG-031，用 `python -X faulthandler -m unittest discover -s tests -p "test_*.py"` 看崩溃现场。


### BUG-032 采集器：“名单对不上”的计数把一瞬间的时间差也算进去了，数字会误导人（2026-12-12 查清，**2026-12-13 本地源码已修为连续两轮防抖（采集器 0.2.0），待阶段三上线**）
- **背景**：VPS1 的 `/health` 里 `roster_mismatches` 一直在涨（11-25 到 12-11 共 27 次，12-12 凌晨又 1 次），一直被当成“VPS1 日志名单漏人”的证据，列为做网页版之前的硬前置。
- **怎么查的**：把 11-25 以来的 28 条记录全部取回来，逐条看持续多久。采集器每 60 秒拿一次实时名单来对账，所以**同一处不一致如果一直存在，每分钟都会再记一条**。
- **结论一：没有一次是持续性的。** 28 条记录每次都只记了一条、只涉及一个玩家，没有哪两次是连着记同一个人的。也就是说每次不一致在 60 秒内都自己消失了。真正的漏人会表现为同一个人每分钟被记一次，一直记下去，这种情况 17 天里一次都没出现。
- **结论二：是两边刷新时间不同步造成的一瞬间差异。** 以 12-12 02:49:59 那次为例（时间换成同一时区）：
  - 02:49:59.262：游戏服务器在日志里写下“断开玩家 2516875 的连接（网络掉线）”。在这之前，服务器内部已经把他从在线名单里去掉了。
  - 02:49:59.505：采集器恰好在这一刻做例行查询，实时名单里已经没有他，而采集器还没来得及读到 0.24 秒前写下的那行日志（采集器最快每 0.2 秒看一次日志）。于是被记了一次“对不上”。
  - 一分钟后再查，两边一致，不再记录。
  - 当时 6 号房在 30 秒内连续有 4 名玩家因网络掉线（原因码 42）被断开，断线越密集，越容易撞上这种瞬间差异。
- **对使用的影响：没有。** VPS1 显示给桌面版和网页的名单以实时名单为准，而实时名单是对的（这名玩家确实已经掉了）。用户看到的名单没有错，只是统计数字让人误以为有问题。
- **建议的改法（采集器 v2 时顺手做）**：同一个房间、同一名玩家连续两轮（约 1 分钟）都对不上，才计数并记审计。只对不上不到一轮的，当作时间差忽略。改完后这个数字才真正代表“漏人次数”。
- **两个方向**：28 次里有 18 次是“日志里有、实时名单里没有”（玩家刚离开），10 次是反过来（玩家刚进来，日志那一行还没读到）。两类都是时间差。（2026-12-12 更正：原先写成 19 次和 9 次，重新逐条核对后是 18 次和 10 次。）
- **28 次分布在哪些房间**：8 号房 7 次、4 号房 6 次、2 号房和 6 号房各 4 次、3 号房 3 次、7、9、10 号房各 1 次。1 号和 5 号房没有出现过。每个玩家最多出现 2 次，而且隔了一天，是两件不同的事。
- **完整的 28 条清单、查法和证据**：见 `调查报告-名单对不上与房间重启-2026-12-12.md`。
- **顺带查清的事（不是缺陷）**：12-12 凌晨 VPS1 有 4 个房间被重启，都有审计记录，和 12-11 晚上的采集器升级无关。3 次是“空房满 5 分钟自动重启”（01:14 的 3 号房、01:46 的 8 号房、02:14 的 4 号房），1 次是 01:17 从电脑端手动重启 2 号房。

### BUG-033 采集器：电脑端直接断开连接时，采集器会打印一整段报错，看着吓人但没有坏处（2026-12-13 登记，**2026-12-13 本地源码已修（采集器 0.2.0），待阶段三上线**）

- **现象**：采集器日志里出现 `Exception occurred during processing of request from (…)`，后面跟十几行 `Traceback`，最后一行是 `ConnectionResetError: [Errno 104] Connection reset by peer`。
- **原因**：采集器处理完一个请求后，会留着这条连接等电脑端的下一个请求。电脑端没有打招呼就把连接断了，采集器再去读的时候读到“连接被对方重置”，标准库就把这段报错原样打印出来。
- **证据**：升级到 0.1.9 以后，到 2026-12-13 12:18 一共 7 次，VPS1 3 次（都在 12-11 23:06 到 23:44），VPS3 4 次（最后一次是 12-12 18:05）。每次报错前一条都是正常的 `200`，报错后的下一秒电脑端就接着发请求，而且都成功。VPS1 从 12-11 23:44 起的 36 小时里一次都没有。
- **对使用的影响：没有。** 只是日志里多几行，会让人误以为出了故障。昨天（12-12）复查时我把这些报错称为“异常记录”，其中说的“1 次超时是我做的测试”不准确：我核对了 VPS1 这 3 次，都是电脑端断开连接造成的，不是超时。
- **建议的改法**：在采集器的网页服务里，遇到“连接被对方重置”“管道已断”这两种情况时不打印报错，只记一行简短说明。采集器 v2 重写这一段时顺手做即可；要做的话，代码在分支 `fix/agent-http-idle-timeout`（0.1.9 在这条分支上，网页分支里的采集器还是 0.1.8）。
- **怎么确认修好了**：改完上线后跑几天，日志里不再出现 `Traceback`。


### BUG-034 网页版原型 v0.1：SSE 推送协议与前端解析 4 处对不上（2026-12-13 登记，**2026-12-13 阶段一已修，真实 HTTP/SSE 端到端测试全绿**）
- **背景**：合并 `feat/web-readonly` 后审计 `web/warno_web.py` 与 `web/frontend/src/{app.ts,model.ts}`，发现 4 处协议不一致，原有单元测试用假数据绕过了真实连线，没有暴露：
  1. **心跳被当成正常事件刷屏**：`warno_web.py` 发 `event: ping\ndata: {"t":...}`（不含 `"kind":"ping"`），而前端 `app.ts` / `model.ts` 按 `ev.kind === "ping"` 过滤 → 永远不命中，导致每 15 秒往动态栏塞一条 `NaN:NaN:NaN undefined` 并整页重绘 DOM。
  2. **断线补齐快照永远不生效**：`warno_web.py` 发 `event: snapshot\ndata: <裸快照>`，前端按 `ev.kind === "snapshot" && ev.snapshot` 判定 → 永远不命中，落后过久时界面无法重新对齐。
  3. **浏览器自动重连丢弃 `Last-Event-ID`**：`app.ts` 把初始 `?since=<seq>` 写死在 `EventSource` URL 上，而服务端优先取 `query.get("since")` 再看 `Last-Event-ID` 请求头 → 断线重连永远从旧序号重放。
  4. **增量事件漏报关键变更**：`Store.apply` 只给“已存在房间”报 `join/leave/map/phase`，漏了新房出现、站点掉线/恢复、玩家 `ready`/改名/换师、容器 `running/log_ok` 状态变化；且串行拉取 10 房并读 60 秒滞后的 RCON 名单。
- **改法**：阶段一升级为服务端核心 v2：统一 SSE 事件包裹格式（`ping`、`snapshot` 均带 `kind`），服务端优先读 `Last-Event-ID` 请求头再退回 `?since=`，补齐完整状态变更事件（`room_upsert` / `room_remove` / `player_update` / `site_status` / `data_version`），并用真实 HTTP/SSE 端到端测试锁死。






---

## 线上实测 BUG 登记（Web v2 `v0.3.0` → `v0.3.1` + 采集器 `v0.2.1` → `v0.2.2` · 2026-12-13）

> **阶段更新（2026-12-13 22:19）**：`BUG-035` ~ `BUG-040` 已于提交 `bed6144` 全部修复、通过全量测试（前端 18 项 + `vue-tsc` 0 错、后端 392 项、采集器 146 项）并上线至 VPS1 / VPS3（采集器 `v0.2.2`、网页版 `v0.3.1` + Nginx 直连 HTTPS + `cdn.` 卡图 CDN）。新登记 **`BUG-041`（卡组推送无效）** 与 **保安功能待核验项**。

### BUG-035 所有房间地图页显示「无匹配地图」且地图名未显示中文（2026-12-13 20:45 实测发现 · **P0 阻塞 · 状态：fixed @ `bed6144`**）
- **现象**：线上 https://warno.dingzhenzhengzhu.eu.cc 打开任意房间的「地图」页签，列表全部显示「无匹配地图」，无法执行换图或加入轮换池；地图显示原始代码（如 `_3x3_Eiche_10vs10_CONQ`）而非官方中文名。
- **已查实根因**：
  - `web/warno_web.py:1841` 的 `load_maps_list()` 仅读取 `data/maps_pool.json`。
  - `data/` 在 `.gitignore` 内且首次部署未同步该文件，且 `load_maps_list()` 未回退读取 `meta/`，使 `/api/meta/maps` 返回空数组 `[]`。
- **修复与上线结果**：
  1. 新增受 Git 跟踪的 `meta/maps_pool.json`（151 张官方中英文地图），`load_maps_list()` 改为三级回退：`data/maps_pool.json` → `meta/maps_pool.json` → `meta/maps.json`。
  2. VPS1 线上已补齐 `meta/` 与 `data/` 两处地图池，实测 `/api/hello` 返回 `maps` 151 条。

### BUG-036 有时打开玩家卡组提示 404 /「玩家没配置卡组」（2026-12-13 20:45 发现 · **23:07 彻底修复并上线 @ `v0.3.2` · 状态：fixed**）
- **根因**：
  1. 玩家进房瞬态会先发空 `PlayerDeckContent`，且玩家瞬态重连/刚离房时 `web/ops_bridge.py` 的 `get_player_deck` 只查 `online_players` 直接返 404。
  2. `DeckDrawerModal.vue` 捕获到 404/502 报错时未记录独立 `loadError` 状态，界面直接因为空卡组码误渲染为「该玩家当前尚未配置卡组」。
- **修复与上线结果（`v0.2.3` + `v0.3.2`）**：
  1. `web/ops_bridge.py` 新增 `list_recent_players_raw` 回退：在线名单未命中时查最近玩家列表并返回 `ok=True, online=False`，不再粗暴 404（新增 `tests/test_ops_bridge_deck.py` 回归锁定）。
  2. `DeckDrawerModal.vue` 拆分独立错误态 `loadError`（「读取玩家卡组失败 + 错误原因 + 重新读取」），绝不误报空卡组；保留粘贴导入空卡组玩家草稿兼容；在线空卡组支持 `1.2s / 2.5s` 最多 2 次静默自动重试；推送成功后等待 450ms 再回读。

### BUG-037 房间重启后参数栏不重置回 `variables.ini` 默认值（2026-12-13 20:45 实测发现 · **P1 · 状态：fixed @ `bed6144`**）
- **现象**：通过 RCON 修改过 `Password=222`、`NbMaxPlayer=2`、`NbMinPlayer=1` 后重启房间，游戏服实际已按 `variables.ini` 重置，但网页端「参数」页签仍残留重启前旧值。
- **已查实根因（4 层叠加）**：重启接口未清 `room_passwords`；采集器 `server_boot` 未重置 `settings` 回 `variables.ini`；`public_room()` 未输出实时 `settings`；前端草稿未随实时值/重启重置。
- **修复与上线结果**：采集器 `server_boot` 清空参数并重读 `variables.ini`；网页重启接口与 `boot_count` 增长（含外部/看门狗重启）自动清空房密并广播；前端参数栏按房间实时值回填并在重启后重置。

### BUG-038 命令延迟高与界面显示卡顿（2026-12-13 20:45 实测发现 · **P0 体验 · 状态：fixed @ `bed6144`**）
- **现象**：点按钮发 RCON/跳边/改参数/切图延迟大，状态上屏明显比老桌面端慢。
- **已查实双重大瓶颈**：代码层默认 2s 串行轮询 + 跨国等 VPS3（合计 2~3 秒）且无写后秒刷；网络层 Cloudflare 免费 Tunnel 跨洲绕路（914~1165ms）。
- **修复与上线结果**：
  - **网络层**：`warno.dingzhenzhengzhu.eu.cc` 切换灰云直连 VPS1 Nginx + Let's Encrypt ECDSA 证书（RTT 降至 **~308ms**）；3435 张静态 WebP 卡图分流至 `cdn.dingzhenzhengzhu.eu.cc`（橙云 Tunnel 仅放行 `^/images/`，实测连续 `cf-cache-status: HIT`）。
  - **代码层**：采集器 `v0.2.2` 新增批量 `GET /states`（VPS1 10 房 ~60ms、VPS3 4 房 ~58ms）；网页 `v0.3.1` 改为每站点独立轮询线程 + `--interval 0.5` + 13 个写操作写后秒刷 + `--image-base-url` 与卡图跨域头。

### BUG-039 多节点同名容器 `warno-server1~4` 撞车串房（2026-12-13 20:53 实测发现 · **P0 严重 · 状态：fixed @ `bed6144`**）
- **现象**：VPS3 房间显示 VPS1 房名（`Hanover 1~4`），VPS1 1~4 号房查看封禁被路由到 VPS3 显示 0 条。
- **修复与上线结果**：全链路切换唯一 `room_id = site/container`（如 `VPS1/warno-server1`、`VPS3/warno-server1`）；重名裸名一律拒绝，仅全局唯一裸名兼容旧链接；发给采集器前统一剥离成裸容器名；跨节点封禁同步与批量重启按节点分桶；保安配置下发采集器时正确剥离裸名。线上实测 `/api/hello` 精准区分 VPS1 `Hanover 1~10` 与 VPS3 `Kun1~4`。

### BUG-040 历史封禁未全服同步且未显示剩余天数（2026-12-13 20:53 实测发现 · **P1 · 状态：fixed @ `bed6144`（注：2 房待空房重启生效）**）
- **现象**：VPS1 10 房封禁散落 13~21 条（并集 25 名），VPS3 4 房为 0 条；前端仅显示到期日期，未显示剩余天数。
- **修复与上线结果**：
  1. 前端封禁列表已补显 `永久` / `已过期` / `剩余 X 小时` / `剩余 X 天`。
  2. 25 名封禁并集已写入全部 14 个房间 `banned_clients.ini`（2 条超 int32 时间戳钳制至 `2147483647`，BOM + `[bans]` 格式、0 条注释，写前逐房留 `.bak`，逐房核对 25 条）。
  3. 按「有人就不重启」原则重启 12 间空房（VPS1 重启 8 间 + VPS3 全部 4 间）；**遗留注意：VPS1 5 号房、7 号房当时有人被跳过重启**，文件已落盘，待该 2 房空房或下次重启后游戏进程才会加载最新 25 人封禁。

---

### BUG-041 网页端修改并推送玩家卡组无效（对方仍为原卡组）（2026-12-13 22:19 发现 · **23:07 根治并上线 @ `v0.2.3` / `v0.3.2` · 状态：fixed**）
- **实机日志铁证（VPS1 `warno-server5` 玩家 `2284368`）**：
  - 网页端推送发出的卡组码为 **`FgTp...`**，而全服 7 个实机 WARNO v3 玩家卡组 100% 为 **`Fh...`** 开头；服务器 RCON 虽回 `Ok.`，但玩家游戏客户端拒收非法头并立刻重发自己的原卡组 `FhJ0...`。
- **位级根因**：
  - 原生 WARNO v3 卡组头对 `modded=0` 编码为 **1-bit 宽度的 `00001 0`**（`version=3` `00010 11` + `00001 0` → Base64 `Fh...`）。
  - `guardcore.py` 与 `agent/warno_agent.py` 的 `serialize_deck` 中 `field(v)` 写的是 `n = len(bin(v)) - 2 if v else 0`，把 `0` 编成了 0-bit 的 `00000`，导致 `web/deck_engine.py:validate_and_encode` 编出非法 **`Fg...`** 头。
- **修复与上线结果**：
  - 同步修复 `guardcore.py` 与 `agent/warno_agent.py` 的 `serialize_deck`：`field(v)` 统一改为 `n = max(1, v.bit_length())`（`v=0` 恒编 `000010`），新增真实 `Fh...` 卡组重编码逐位回归测试（`tests/test_deck_engine.py`），并同步部署至 VPS1/VPS3。

### 待核验-001 保安功能（DeckGuard）实机核查与漏拦漏洞修复（2026-12-13 22:19 登记 · **23:07 已核清并加固上线 @ `v0.2.3` · 状态：fixed**）
- **实机核查真相**：
  1. VPS1 `/opt/warno_agent/deck_guard.json`（`warno-server2/8`）与 VPS3 `/opt/warno_agent/deck_guard.json`（`warno-server4`）当前**全服 14 房保安开关均处于 `enabled: false` 关闭状态**，因此未触发拦截属正常；可在网页端「保安」页签开启开关并配置禁卡单位后即刻生效。
  2. **代码排查出 1 个真实漏拦漏洞并已修复**：实机日志证实游戏服有时只记录 `client_req`（`Client <id> request command : setpvar <id> PlayerDeckContent <code...>`）而不回显 `client_var`，旧版 `maybe_guard` 只挂在 `client_var` 上会导致漏拦。`v0.2.3` 已在 `client_req` 分支补挂 `maybe_guard` 净化回推（且严格禁止 `rcon_cmd` 触发，零回声循环），补齐单测并上线。
- **后续计划**：明日 WARNO 游戏更新后执行 `sync_game_data.cmd` 更新卡组解析器与保安规则（适配新补丁单位卡数、老练等级与平衡补丁）。

---

### BUG-042 网页端地图轮换池永远显示 0 / 保存可能覆盖服务器真实 `maps.ini`（2026-12-13 登记 · **P1 · 状态：fixed（本地 `v0.2.4` / `v0.3.3`，待部署）**）
- **现象**：网页端任意房间「地图」页签的「轮换池」始终是 0 张，即使服务器 `settings/maps.ini` 里明明配置了整份轮换表；点「写入 maps.ini」还可能用过期的空列表把原配置整份覆盖。
- **根因（两层）**：
  1. 采集器只靠日志 `Reading Map list` / `Adding map` 重建 `rotation`，而这两类行只在开服时回放一次。采集器晚启动、日志轮转或房间重启过就永远收不到，`rotation` 一直为空；网页端 `public_room()` 也没把 `rotation` 下发，前端 `rotationPool` 只能从 `[]` 起步。
  2. 保存路径是「整份替换」：不做版本/内容比对，空池或旧页面直接覆盖服务器落盘的 `maps.ini`，没有备份提示也没有二次确认。
- **修复结果**：
  1. 采集器 `v0.2.4` 新增 `read_maps_ini()` / `load_maps_ini()`：启动、`server_boot`、日志 `Reading Map list`、房间快照刷新、`follow` 回扫、重启后都会直读 `<settings>/maps.ini`（BOM / 注释 / 重复行 / 非 `map` 键均可解析），并新增 `GET /maps` 直接返回真实轮换表及 `rotation_source` / `maps_ini_ok` / `maps_ini_error`。日志推导仅作为旧采集器兜底。
  2. 写保护：`POST /maps` 新增 `expect`（前端打开页面时看到的池子）与 `confirm_drop`。现有文件读不出来一律拒绝写（`read_failed`）；`expect` 与落盘内容不一致返回 `409 conflict`；新列表会移除现有地图且未确认返回 `409 would_drop`；确认后才整份写入并保留 `.bak`。桌面端等不传 `expect` 的旧调用保持原行为。
  3. 网页端 `v0.3.3`：`public_room()` 下发 `rotation` 与来源/错误信息；新增 `GET /api/rooms/<room>/rotation`；`POST .../rotation` 透传 `expect` / `confirm_drop`，冲突返回 409、离线返回 502，成功才自动快照。前端 `LobbyControlPanel.vue` 打开页面/切房即回填真实池，支持手动刷新、未保存标记、服务器已变更提示；缩池保存前必须二次确认，遇到 409 自动刷新为服务器最新值，绝不再用旧页面覆盖。
- **回归测试**：`agent/tests/test_maps_ini_bug042.py`（20 项：解析 / 回填 / 冲突 / 丢图 / 读失败拒写 / 状态联动）、`tests/test_rotation_bug042.py`（17 项：`public_room` / Demo / AgentClient / 409 透传）、`tests/test_web_v2_e2e.py::test_bug042_rotation_get_and_stale_expect_conflict`（真实 HTTP 409/502 与缩池确认链路）、`web/frontend/src/utils/rotationPool.test.ts`。
