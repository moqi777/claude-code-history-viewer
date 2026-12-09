# P7 第 10 项：重启登录后定时收集自动恢复

**结论：证据不足，暂不标记通过。** 本机最近 30 天没有查到开机或登录事件，最近一次开机在 10 月 11 日。正式任务在当前登录会话中确有定时触发和收集成功，但留存记录无法确认曾在一次重启登录后、用户首次手动打开 AgentKB 前成功收集。10 月安排的专项登录验收仍是 `pending`。

检查对象为 Windows 上安装在 `D:\AgentKB` 的 AgentKB 0.7.6。最近 30 天的检查窗口为 **2026-10-22 19:48:40 至 2026-11-21 19:48:40**，下文时间统一为北京时间（UTC+08:00）。

## 开机、登录与收集时间对照

| 时间 | 来源 | 观察结果 |
| --- | --- | --- |
| 10-11 23:24:35.496 | System / Kernel-General 12，记录 126944 | 最近一次系统启动事件，窗口外。 |
| 10-11 23:24:47.833 | `Win32_OperatingSystem.LastBootUpTime` | 本次开机的 CIM 时间，窗口外。 |
| 10-11 23:24:51.672 | System / EventLog 6005，记录 126935 | 同次开机的事件日志服务启动。 |
| 10-11 23:25:02.666 / 23:25:07.513 | System / Winlogon 7001，记录 127030；LocalSessionManager 21，记录 446 | 启动后首次查到的本地会话登录，对应同一会话的 Shell 启动事件 22 在 23:25:15.626。 |
| 10-12 13:53:15.405 / 13:53:19.883 | System / Winlogon 7001，记录 127702；LocalSessionManager 21，记录 455 | 同次开机后再次本地登录。与 `quser` 显示的当前控制台会话 2（10-12 13:53 登录）一致。 |
| 10-18 23:26:58.577 | 临时目录 `logon-result.json` | `pending`，结果文件明确记录执行时没有发生重启。 |
| 10-19 00:01:00.183 | 临时目录 `midnight-result.json` | 隔离的跨日用例 `passed`，收集 `trigger=schedule`、`status=ok`，仍在 10 月 11 日的开机周期内。 |
| 10-22 19:48:40 至 11-21 19:48:40 | System、LocalSessionManager | 窗口内没有可列出的开机或登录记录，因此没有窗口内的开机可与第一次任务触发及第一次 `schedule` 收集配对。 |
| 11-07 00:00:01.970 → 00:00:02.292 | 正式数据目录 `logs\sync-2026-11-07.log` | 最早留存的收集日志显示 `schedule`、`status=ok`，距开机已近 27 天。 |
| 11-17 23:50:02.573 → 23:50:02.992 | TaskScheduler/Operational，记录 285540–285544 | 正式任务最早留存的实例从进程创建事件 129 开始，动作结果为 `0`。该实例的触发事件已不在留存范围内。 |
| 11-17 23:55:02.536 → 23:55:02.954 | TaskScheduler/Operational，记录 285545–285550 | 正式任务最早留存的时间触发（107），动作结果（201）为 `0`。同次正式收集日志于 23:55:02.896 记为 `status=ok`。 |
| 11-20 02:15:02.734 → 02:15:03.047 | 正式 `kb.db`，`sync_runs.id=9360` | 首次读取时，当前开机周期内最早**留存**的 `schedule` 行，`ok=1`。对应任务事件 107（295440）及 201（295444，返回 `0`）。 |
| 11-21 19:45:01.636 → 19:45:02.169 | 正式 `kb.db`，`sync_runs.id=9859` | 截止窗口结束时最新的收集，`schedule`、`ok=1`，与事件 107（303881，19:45:01.569）及 201（303885，19:45:02.220，返回 `0`）吻合。 |

System 日志保留到至少 7 月，30 天内没有匹配的 EventLog 6005/6006、Winlogon 7001/7002 或 Kernel-General 12/13，亦未查到 Kernel-Boot 事件。LocalSessionManager 日志已启用，30 天内无会话登录、Shell 启动或重连（21/22/25），末条为 10 月 12 日的事件 22。当前权限无法读取 Security 4624，登录时间来自 Winlogon、LocalSessionManager 和 `quser`。

## 正式任务与数据库留存

- 正式收集任务为 `\io.github.moqi777.agentkb.sync`，状态 `Ready`。任务 XML 配有指定用户登录触发，以及每天从 00:00 开始、每 5 分钟重复、持续一天的日历触发。任务在交互式登录会话中运行，`StartWhenAvailable=true`，执行 `D:\AgentKB\AgentKB.exe --kb-sync --scheduled`。这个命令走后台收集入口，无需打开 GUI。
- 11 月 21 日约 19:49 查询 `Get-ScheduledTaskInfo`，报告的 `LastRunTime` 为 **19:45:45**，`LastTaskResult=0`，错过次数为 0。该接口报告的时间与 Operational 对同一时段记录的 19:45:01–02 有差异，表中按事件与数据库时间对照。
- `Microsoft-Windows-TaskScheduler/Operational` 已启用，约 10 MiB，滚动覆盖。查询时最早事件为 11 月 17 日 23:50:02.573，已晚于最近一次开机。正式任务留存的触发记录均为时间触发（107），没有覆盖开机后的首次触发。
- 用 SQLite URI `mode=ro` 和 `PRAGMA query_only=ON` 查询正式库 `D:\AgentKB\kb.db`，读取含 WAL 的实时数据库，按 `started_at` 排序并换算本地时间。复查时 500 条留存记录均为 `trigger='schedule'`、`ok=1`，范围为 11 月 20 日 02:20:02.611（`id=9361`）至 11 月 21 日 19:50:01.628（窗口后）。在 19:50 的收集写入后，首查见到的 `id=9360` 已滚出，符合 [源码保留最近 500 条的设置](../../src-tauri/src/kb/db.rs#L178)。10 月 11 日开机后首个 24 小时在表内没有留存行，无法确定当时实际第一条 `schedule` 的时间与结果。
- 任务事件与 `sync_runs` 能确认表中的近期收集由日历触发。现有留存记录也无法确定该开机周期内用户首次手动打开 GUI 的时间。仅凭近期收集成功不能补齐验收所需的开机、登录和首次手动打开的先后关系。

## 10 月 19 日延期验收

[P7 验收记录](P7-acceptance.md#5-安装版补测和自动验收准备2026-10-18-晚间)对应的 `D:\AgentKB-build\tmp\agentkb-p7-deferred-zksf03k5` 仍在，包含 `state.json`、任务 XML 和两份结果 JSON。登录结果停在 10 月 18 日的 `pending`，原因为 `Login occurred without reboot; keep waiting for actual reboot/login`，没有 `sync` 或正式任务观察字段，也没有后续通过记录。跨日结果的 `passed` 来自隔离的测试数据目录。

`logon.xml` 的触发器截止于 10 月 25 日 23:25:47，配置为过期 1 小时后删除。按 `state.json` 中的两个任务名查询，任务计划程序均返回找不到任务。跨日结果自身也记录 `task_deleted=true`。

本次只读取既有记录，未重启、启动 AgentKB、运行任务、修改任务或配置、安装或卸载程序，也未写入 `kb.db`。

---

## 复核补充（2026-12-09，AgentKB 0.8.0）

**结论：通过。** 2026-12-09 14:41–14:48 本机完成一次关机再开机与全新用户登录（Windows 默认快速启动 / 混合关机，控制台会话由旧会话 2 切至新会话 3）。在用户未手动打开 AgentKB GUI 的情况下，任务计划程序于桌面 Shell 启动后 78 ms 由登录触发器（Event 119）自动拉起 `\io.github.moqi777.agentkb.sync` 并完成首次收集（`trigger=schedule`、`ok=1`），随后从 14:50 起每 5 分钟时间触发（Event 107）自动恢复并持续成功。

检查对象为安装在 `D:\AgentKB` 的 AgentKB 0.8.0，检查时间为 **2026-12-09 16:19–16:21**，下文时间统一为北京时间（UTC+08:00）。

### 关机、开机登录与收集时间对照

| 时间 | 来源 | 观察结果 |
| --- | --- | --- |
| 12-09 14:40:02.147 → 14:40:02.601 | TaskScheduler/Operational（记录 386583–386588）；`kb.db` `sync_runs.id=15001` | 关机前最后一次时间触发（107），动作结果（201）返回 `0`，`trigger=schedule`、`ok=1`。 |
| 12-09 14:41:58.245 | System / Winlogon 7002（记录 142796） | 用户注销，结束此前 10 月 12 日登录的旧控制台会话。 |
| 12-09 14:41:59.031 / 14:42:02.126 | System / Kernel-Power 187（记录 142798，`winlogon.exe`，`SystemAction=3`）与 42（记录 142802，`TargetState=6`、`EffectiveState=5`） | 系统执行 Windows 快速启动（混合关机，先注销全部用户会话再将内核状态休眠关机）。 |
| 12-09 14:46:15.504 | TaskScheduler/Operational 332（记录 386622） | 开机后用户尚未登录，任务计划程序记录因用户 `HZ\moqing` 未登录而未启动 `\io.github.moqi777.agentkb.sync`。 |
| 12-09 14:46:17.744 | System / Kernel-Boot 25、27（记录 142813–142814，`BootType=0x1`） | 快速启动引导开机（Hybrid Boot）。因快速启动特性，`Win32_OperatingSystem.LastBootUpTime` 仍显示 `2026-10-11 23:24:54.003`，未写 Kernel-General 12 / EventLog 6005。 |
| 12-09 14:47:35.556 | System / Winlogon 7001（记录 142843） | 开机后首次用户登录。 |
| 12-09 14:48:04.127 / 14:48:04.187 | LocalSessionManager 21、22（记录 464、465）；`quser` | 全新控制台会话 3 登录成功并收到 Shell 启动通知，与 `quser` 显示的 `ID=3`、`LOGON TIME 2026/12/9 14:48` 一致。 |
| 12-09 14:48:04.265 → 14:48:12.798 | TaskScheduler/Operational 119、129、100、200、201、102（记录 386655、386664–386666、386707–386708） | **登录后首次自动触发**：Shell 启动 78 ms 后由用户登录触发器（119）启动 `\io.github.moqi777.agentkb.sync`（实例 `{ee09bc7e-d13e-4ac1-817a-e4649beaef52}`，PID 20068，`D:\AgentKB\AgentKB.exe`），返回代码 `0`。 |
| 12-09 14:48:05.427 → 14:48:12.596 | `D:\AgentKB\logs\sync-2026-12-09.log`；`kb.db` `sync_runs.id=15002`（`06:48:05.461Z → 06:48:12.626Z`） | 与登录触发器实例一一对应：`trigger='schedule'`、`ok=1`、`status="ok"`、`errors=[]`；随后 `embed-2026-12-09.log` 于 14:48:19.121 记为完成。 |
| 12-09 14:50:02.154 → 14:50:04.933 | TaskScheduler/Operational 107、201（记录 386754–386759）；`kb.db` `sync_runs.id=15003` | 登录后首次时间触发（107）按计划接续，返回 `0`，`trigger='schedule'`、`ok=1`。 |
| 12-09 14:55:02 → 16:20:02 | TaskScheduler/Operational、`sync-2026-12-09.log`、`kb.db` `sync_runs.id=15004..15021` | 每 5 分钟定时收集持续自动运行且全部 `ok=1`；`Get-ScheduledTaskInfo` 报告任务状态 `Ready`、`LastTaskResult=0`、`NumberOfMissedRuns=0`。 |

### 未先手动打开 GUI 的核对

- 登录触发（14:48:04.265）发生在桌面 Shell 启动（14:48:04.187）后 78 ms，由任务计划程序事件 119 直接拉起后台同步入口，早于任何用户手动打开 GUI 的可能。
- 检查时系统进程列表中不存在运行中的 `AgentKB.exe`。
- 只读查询 `D:\AgentKB\kb.db`（`mode=ro` + `PRAGMA query_only=ON`），留存的全部 500 条 `sync_runs`（`id=14522..15021`，2026-12-07 22:55 至 2026-12-09 16:20）以及 `sync-2026-12-09.log` 当日全量记录均为 `trigger='schedule'`，无任何手动/GUI 触发记录。

本次复核只读取既有系统日志、任务历史、日志文件和只读模式数据库，未重启、未启动 AgentKB、未修改任务计划或配置、未写入 `kb.db`。
