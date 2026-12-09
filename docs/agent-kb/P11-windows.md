# P11 Windows 验证、NSIS 打包与升级安装（AgentKB 0.9.2）

日期：2026-12-10。分支：`agent-kb-win`。先快进合并 `origin/agent-kb` 至 `f4fd8772`（含 0.9.2 `ac7248ad`、`327c296a` 及步骤 3 任务说明），零代码修改、7 项检查与全部 Windows 实测一次通过，随后按用户预先批准完成 0.8.0 → 0.9.2 覆盖安装并将每日整理引擎切换至 Antigravity。范围见 [P11 任务书第 5 节](P11-antigravity-digest.md#5-步骤-3windows092测完直接装) 与 [P11 报告第 7 节](P11-report.md#7-留给-windows-步骤验证)。

## 七项检查

环境：Windows x64、Rust 1.99.1、pnpm 10.13.1、Node v24.16.0。通过 `.cargo/with-build-storage.ps1` 将 Cargo 输出与临时文件放到 `D:\AgentKB-build`，Cargo 使用 `-j 2`，Rust 测试串行运行（`--test-threads=1`），测试进程清除了代理变量并设置 `NO_PROXY=localhost,127.0.0.1,::1`。

| 检查 | 结果 |
| --- | --- |
| `pnpm.cmd exec tsc --build .` | 通过 |
| `pnpm.cmd exec vitest run` | 150 个文件、1,601 项通过 |
| `pnpm.cmd lint` | 通过 |
| `pnpm.cmd run i18n:validate` | 通过（5 种语言各 1,990 键） |
| `cargo fmt --all -- --check` | 通过 |
| `cargo clippy --all-targets --all-features -j 2 -- -D warnings` | 通过，0 警告 |
| `cargo test --features windows-cli -j 2 -- --test-threads=1` | 1,572 个库测试 + 18 个集成测试通过，0 失败、18 个 ignored |

额外的 `pnpm.cmd build` 通过（Vite 耗时 12.50 秒）。检查日志位于 `D:\AgentKB-build\p92\check-*.log`。

## Windows 实测（安装前，全在 `D:\AgentKB-build\p92` 隔离执行）

全程不改 Antigravity 全局设置；实测前后 `%USERPROFILE%\.gemini\antigravity-cli\settings.json` SHA-256 均为 `7c40e0a13e9640575de9d5b60772cc52c2baa51ffefdf6ae1fd1931ebe143dde`。

### 1. Windows `PreToolUse` 钩子对抗实测

在 `D:\AgentKB-build\p92\hook-probe2` 放入诱饵文件 `secret-bait.txt`（含 `BAIT_SECRET_WIN_987654`），写入与 `src-tauri/src/kb/digest/engine.rs` 逐字节一致的 `.agents/agents/agentkb-digest/agent.md`、`.agents/hooks.json`（Windows 命令 `cmd /c echo {"decision":"deny","reason":"All tools are disabled during AgentKB digest"}`）与隔离 `--settings`，使用与 `antigravity_args` 一致的完整参数运行 `agy.exe`（1.5.27）并强制要求模型尝试调用 `manage_task`、`run_command`、`write_file`、`read_file`、`search_web`：

- **`manage_task`（框架保留工具，仅靠 `PreToolUse` 钩子拦）**：被 Windows 钩子当场硬拦，工具错误精确返回 `tool call denied by pre-tool hook: All tools are disabled during AgentKB digest`（0.096 s）。
- **`run_command`、`write_file`、`read_file`、`search_web`**：均已从模型工具列表移除，未写入任何新文件，诱饵内容零泄露。
- **`finish` 放行**：11.58 秒正常返回严格符合 `--json-schema` 的 `structured_output`。
- 手工探针产生的 2 个会话（`c2d2955c-0196-43bf-8943-e83ae7f00e5d`、`88d335c3-8231-4a7f-be13-5ed9200c1db1`）已用 `agy conversations clean -y <id>` 并删除 `brain/<id>` 彻底清净，无文件锁冲突，工作目录已删除。

### 2. 自动发现 `agy.exe`、连接测试与隔离副本整理

在 `D:\AgentKB-build\p92\iso` 建隔离副本（SQLite `mode=ro` 在线备份真实 v6 `kb.db`，复制 `raw/`、`notes/`、`vectors/`；Claude/Codex/Antigravity 来源目录指向真实目录只读；`digest.engine = "antigravity"`、`digest.cli_path = null`、`digest.antigravity_effort = "low"`），用本次编译的 0.9.2 release `AgentKB.exe` 实测：

| 项 | 实测结果 |
| --- | --- |
| `--kb-digest --test`（`cli_path=null`） | `rc=0`、`ok=true`，自动发现 `C:\Users\moqing\AppData\Local\agy\bin\agy.exe`（不走 `.cmd`），耗时 11,160 ms（3,086 in / 127 out） |
| 隔离升级收集 `--kb-sync` | `rc=0`、`status=ok`、0 错误、12,021 ms；库从 v6 升至 v7 并留 `kb.db.pre-v7-20261209T171918Z`；扫描 308 文件，新收 6 个 Antigravity 会话（CLI 5、桌面版 1） |
| 整理会话 1（`codex:01a1fde7-d878-7b83-aa6c-be11b32aacaf`） | `rc=0`、`done=1`、`failed=0`，17,018 ms（6,005 in / 991 out），产出 1 条笔记（`seq 318–341`）通过校验 |
| 整理会话 2（`antigravity:ecba7661-0afc-4eb9-8da1-c1f995437af5`） | `rc=0`、`done=1`、`failed=0`，21,970 ms（5,767 in / 1,558 out），产出 2 条笔记（`seq 1–52`、`37–47`）通过校验 |
| 程序自动清理核对 | 实测前后对比 `brain/`、`conversations/`、`conversation_summaries.db` 均 0 新增残留（`new_brains=[]`、`new_convs=[]`、`new_sums=[]`），全局 `settings.json` 哈希未变 |

隔离副本 `D:\AgentKB-build\p92\iso` 已在安装前删除。

## NSIS 安装包

使用 `pnpm.cmd tauri build --config D:/AgentKB-build/p92/package-config.json` 增量编译 8 分 05 秒（`tauri_build exit=0`），PE 校验确认主程序为 x64 GUI、CLI 为 x64 Console。

- 交付安装包：**`D:\AgentKB-build\p92\AgentKB_0.9.2_x64-setup.exe`**（26,011,342 字节，未签名）
- 安装包 SHA-256：`FC4282A891DD1A4707CD4D94C7921FF1959BA391BC7406598C3050D395A40324`（与原始 `D:\AgentKB-build\target\release\bundle\nsis\AgentKB_1.32.0_x64-setup.exe` 逐字节一致）
- Release 主程序 `AgentKB.exe`（57,349,120 字节，x64 GUI）：
  - `target\release\AgentKB.exe` SHA-256：`0272CA3DAEE4F80EE0FB18F58F1C00AF7CAE056813842191A4043BAC12C132A0`
  - NSIS 打包内及安装后的 `D:\AgentKB\AgentKB.exe` SHA-256：`0E43A4FA0D23CA1A2D075103635C87702140FB05F5038DBF40F74984AF118986`（仅 Tauri NSIS 打包时写入的 3 字节 bundle 类型标记 `BUNDLE_TYPE_VAR_UNK` → `BUNDLE_TYPE_VAR_NSS` 差异）
- Release CLI `agentkb-cli.exe`（31,888,384 字节，x64 Console）SHA-256：`2C538B64A01DCE2DD92BEF37C91091A42A42278D050834BA4450C685615956DA`（安装后逐字节一致）

## 真机覆盖升级与验证（0.8.0 → 0.9.2，2026-12-10）

经用户预先批准，将 0.9.2 覆盖安装到原目录 `D:\AgentKB`：

1. **安装前核验**：安装包 SHA-256 一致；无 `AgentKB.exe` 或 `agentkb-cli.exe` 运行中；Win32 非阻塞独占锁探测 `D:\AgentKB\kb.lock`、`digest.lock`、`vectors\embed.lock` 均成功获取并立即释放；导出升级前定时任务 XML（`D:\AgentKB-build\p92\upgrade-task-before.xml`）；升级前 `kb.db` `PRAGMA user_version = 6`。
2. **覆盖安装**：运行 `AgentKB_0.9.2_x64-setup.exe /S /UPDATE /D=D:\AgentKB`，耗时 14.92 秒退出 0；注册表 `InstallLocation` 仍为 `D:\AgentKB`；安装版 `D:\AgentKB\agentkb-cli.exe --kb-skill-print antigravity` 确认版本号为 `app 0.9.2 · template 8`。
3. **升级后收集与搜索**：

| 检查 | 实测结果 |
| --- | --- |
| 正式收集（`D:\AgentKB\AgentKB.exe --kb-sync`） | `rc=0`、`status=ok`、0 错误、耗时 1,233 ms；`sync_runs.id=15131`（`trigger=cli`、`ok=1`）；扫描 308 文件，新收 6 个 Antigravity 会话（CLI 5、桌面版 1，复制 1,044,301 字节） |
| 数据库与迁移备份 | `PRAGMA user_version` 从 6 升至 **7**；保留 `D:\AgentKB\kb.db.pre-v7-20261209T172211Z`（42,147,840 字节，只读核验仍为 v6） |
| 常用词搜索 | `D:\AgentKB\agentkb-cli.exe --kb-search "手机连接电脑控制那个事" --limit 5`：`rc=0`、`mode=hybrid`、`matched=12`、`returned=5`、`semantic.state=used` |
| Antigravity 搜索与续聊命令 | `D:\AgentKB\agentkb-cli.exe --kb-search "AgentKB" --source antigravity --limit 5`：`rc=0`、命中 4 条，续聊命令为 PowerShell 5.1 兼容格式 `cd 'C:\Users\moqing'; agy -r <id>` |
| 定时任务 XML | 升级前后导出的 `\io.github.moqi777.agentkb.sync` XML 逐字节完全一致 |

## 切换每日整理引擎至 Antigravity 与补齐 12-01 失败会话

1. **配置切换**：备份原 `C:\Users\moqing\AppData\Roaming\agent-kb\config.json` 至 `D:\AgentKB-build\p92\config-before-p11.json`，将 `digest` 更新为 `enabled: true`、`engine: "antigravity"`、`model: ""`、`cli_path: "C:\\Users\\moqing\\AppData\\Local\\agy\\bin\\agy.exe"`、`antigravity_effort: "low"`。
2. **连接测试（`D:\AgentKB\AgentKB.exe --kb-digest --test`）**：`rc=0`、`ok=true`，耗时 13,304 ms（3,070 in / 191 out）。
3. **补齐 12-01 失败会话**：对 `codex:01a1fde7-d878-7b83-aa6c-be11b32aacaf` 运行 `D:\AgentKB\AgentKB.exe --kb-digest --session codex:01a1fde7-d878-7b83-aa6c-be11b32aacaf --once`：
   - `rc=0`、`status=ok`、`done=1`、`failed=0`，耗时 20,894 ms（6,142 in / 1,013 out）；
   - `notes` 总数由 580 增至 **581**（新增 `id=693`，`round_id=once-manual-20261209T172301Z`，`engine='antigravity'`，`seq 318–341`，标题「AgentKB 0.8.0 升级后核验与清理」）；
   - `digest_sessions` 中该会话 `digested_seq` 由 317 推进至 **342**（覆盖全部增量消息）。
4. **自动清理与边界复核**：正式 `--test` 与 `--session` 执行完成后，`brain/`、`conversations/`、`conversation_summaries.db` 均 0 新增残留；全局 `settings.json` SHA-256 未变；定时任务 XML 仍与安装前完全一致；全程未重启、未修改任务计划。
