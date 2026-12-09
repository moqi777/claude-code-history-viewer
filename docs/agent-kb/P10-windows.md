# P10 Windows 验证与 NSIS 打包（AgentKB 0.9.1）

日期：2026-12-09。分支：`agent-kb-win`。先快进合并 `origin/agent-kb` 至 `38e92982`（含 0.9.1 `34f5eae3` 及步骤 5 文档）。**步骤 5（8.1–8.4）完成。** 范围见 [P10 任务书第 8 节](P10-antigravity.md#8-步骤-5windows091) 与 [P10 报告第 4 节](P10-report.md#4-留给-windows-步骤验证设计第-5-节)；8.1 重启项复核结论（**通过**）已单独写入 [P7-item10-check.md](P7-item10-check.md#复核补充2026-12-09agentkb-080)。

## Windows 适配与修复

在 Windows 上编译、检查及实测中发现并修复了 3 处问题：

1. **Windows 专属测试编译遗漏**（`src-tauri/src/kb/discover.rs`）：仅在 `#[cfg(windows)]` 编译的 `junctions_are_skipped_like_symlinks` 测试构造 `SourceRoots` 时漏了新字段 `antigravity: None`，已补齐。
2. **Rust 1.99 Clippy 新规则**（`src-tauri/src/kb/antigravity_meta.rs`）：2 处 `assert!(….is_empty())` 触发 `clippy::assert_is_empty`，改为 `assert_eq!` 空集合断言。
3. **PowerShell 5.1 续聊命令兼容**（经用户确认本期修复，`src-tauri/src/kb/search.rs`、`src-tauri/src/kb/antigravity_tests.rs`）：原 `cd '<dir>' && agy -r <id>` 在 Windows 系统默认 PowerShell 5.1（也是 Antigravity 自身调用的 shell）中因不支持 `&&` 报语法错误。Windows 下改为 `cd '<dir>'; agy -r <id>` 并使用 PowerShell 单引号转义（`''`），在 Windows PowerShell 5.1 与 PowerShell 7（`pwsh.exe`）下均可直接执行；非 Windows 平台保持原 `cd '…' && agy -r <id>` 不变，并补充了单引号路径转义的单元测试。

## 七项检查

环境：Windows x64、Rust 1.99.1、pnpm 10.13.1、Node v24.16.0。通过 `.cargo/with-build-storage.ps1` 将 Cargo 输出与临时目录放在 `D:\AgentKB-build`，Cargo 使用 `-j 2`，Rust 测试串行运行（`--test-threads=1`），测试进程清除了代理变量并设置 `NO_PROXY=localhost,127.0.0.1,::1`。所有代码修改完成后重新复验通过。

| 检查 | 结果 |
| --- | --- |
| `pnpm.cmd exec tsc --build .` | 通过 |
| `pnpm.cmd exec vitest run` | 150 个文件、1,599 项通过 |
| `pnpm.cmd lint` | 通过 |
| `pnpm.cmd run i18n:validate` | 通过（5 种语言各 1,990 键，含 35 个专有名词疑似未翻译提示） |
| `cargo fmt --all -- --check` | 通过 |
| `cargo clippy --all-targets --all-features -j 2 -- -D warnings` | 通过，0 警告 |
| `cargo test --features windows-cli -j 2 -- --test-threads=1` | 1,563 个库测试 + 18 个集成测试通过，0 失败、18 个 ignored |

额外的 `pnpm.cmd build` 通过（Vite 耗时 18.58 秒，有大 chunk 提示）。检查日志保存在 `D:\AgentKB-build\p91\check-*.log`。

## Windows 六项实测（8.3）

所有涉及知识库写入的测试均在 `D:\AgentKB-build\p91\` 下的隔离副本中进行，通过 `CCHV_TEST_HOME` 指向隔离配置与隔离数据目录，真实 `D:\AgentKB\kb.db` 与来源目录只读（仅用 SQLite `mode=ro` 备份 `kb.db`；Claude、Codex、Antigravity 根目录指向真实只读目录，避免 `UNIQUE constraint failed: files.mirror_rel`）。测完已删除所有隔离副本，核对真实 `D:\AgentKB\kb.db` 仍为 v6。

### 1. Antigravity 两个记录目录与首次升级收集

- 实际目录与设计一致：桌面版为 `%USERPROFILE%\.gemini\antigravity`，CLI 为 `%USERPROFILE%\.gemini\antigravity-cli`（均包含 `brain/<ID>/.system_generated/logs/transcript_full.jsonl`、`annotations/*.pbtxt`、`conversation_summaries.db`）。
- 用 0.9.1 release `AgentKB.exe --kb-sync` 在隔离 v6 副本（原 302 个会话：Claude 8、Codex 294）上执行首次升级收集：`rc=0`、`status="ok"`、耗时 `11,290 ms`（总耗时 12.17 s）、0 错误、0 未知类型、0 坏行；数据库从 v6 升至 v7 并自动保留 `kb.db.pre-v7-20261209T100258Z`。
- 扫描 307 个文件，新收 **5 个 Antigravity 会话**（复制 704,693 字节），与磁盘 `transcript_full.jsonl` 数量完全一致：
  - 桌面版（`antigravity`）：1 个（`client='desktop'`，原生标题 `title_source='antigravity'`，桌面版无 `workspace_uris`）；
  - CLI（`antigravity-cli`）：4 个（3 个已有会话 + 1 个本次实测新建的临时测试会话 `64022fa2-044c-4f9d-b2dc-075424474e1a`），`antigravity_meta` 写入 5 行，两个 store 的 `antigravity_summaries_seen` 签名均正常记录。
- 顺带验证 0.9.1 新特性：`--kb-show <cli_id> --outline` 返回 `rc=0`、5,755 字节（≤ 8 KB，14 条对话与 90 次工具调用/89 次结果/1 次错误压缩为计数）；桌面版会话 `resume.available=false` 并提示在 Antigravity App 会话列表打开；`--kb-skill-print antigravity` 输出 `app 0.9.1 · template 8`，含 PowerShell `& '…agentkb-cli.exe'`、`BypassSandbox: true` 与 `--outline`。

### 2. skill 候选目录实测（CLI 与桌面版）

实测前核对 4 个候选 `skills` 目录均不存在。在各目录放入临时测试 skill（`agentkb-probe-*`）后：
- **CLI**（`agy.exe` 1.5.27）：在临时目录 `D:\AgentKB-build\p91\agy-test` 开新测试会话 `64022fa2-044c-4f9d-b2dc-075424474e1a` 核对系统提示中的 `Available skills`。
- **桌面版**（`Antigravity.exe`）：用户在桌面版 `Customizations → Installed → Skills & Rules` 截图核对（列表共 16 项，仅多出 1 项 `agentkb-probe-config [Global]`）。

| 目录 | CLI | 桌面版 |
| --- | --- | --- |
| `%USERPROFILE%\.gemini\config\skills\` | ✅ | ✅（标 `Global`） |
| `%USERPROFILE%\.gemini\skills\` | ✅ | ✗ |
| `%USERPROFILE%\.gemini\antigravity-cli\skills\` | ✅ | ✗ |
| `%USERPROFILE%\.gemini\antigravity\skills\` | ✗ | ✗ |

与 Mac 结论完全一致：Windows 上也安装到 **`%USERPROFILE%\.gemini\config\skills\agentkb\SKILL.md`**，且 Antigravity CLI 在 Windows 上默认通过 Windows PowerShell 5.1 运行命令，与 0.9.1 模板（PowerShell `& '…'`）匹配。测完已将 4 个临时 `skills` 目录整个删除，核对 `%USERPROFILE%\.gemini` 下 `*agentkb-probe*` 残留为 0。

### 3. CLI 命令名与 PowerShell 续聊命令

- CLI 命令名为 `agy.exe`（位于 `C:\Users\moqing\AppData\Local\agy\bin\agy.exe`，版本 1.5.27），在 PowerShell 中可直接用 `agy` 调用。
- 使用临时测试会话 `64022fa2-044c-4f9d-b2dc-075424474e1a`（工作目录 `D:\AgentKB-build\p91\agy-test`，未续用户真实会话）实测：
  - 修复前 `cd 'D:\AgentKB-build\p91\agy-test' && agy -r <id>`：在 PowerShell 7（`pwsh.exe`）下成功（`rc=0`），在 **Windows PowerShell 5.1（`powershell.exe`）** 下因 `&&` 报语法错误（`rc=1`）。
  - 修复后最终 0.9.1 `agentkb-cli.exe` 生成 `cd 'D:\AgentKB-build\p91\agy-test'; agy -r 64022fa2-044c-4f9d-b2dc-075424474e1a`，将该精确字符串送入 **Windows PowerShell 5.1**（追加 `--output-format json -p '回复OK'`）直接续聊成功（`rc=0`、`status="SUCCESS"`、`num_turns=4`）。

### 4. Antigravity 运行中复制 `conversation_summaries.db` 与文件锁退回

- **真实运行态**：在 `Antigravity.exe`（桌面版）与 `agy.exe`（CLI）同时运行期间，直接复制两个真实 `conversation_summaries.db`（桌面版含 37,112 字节活跃 `-wal`）均未被文件锁拒绝；0.9.1 隔离收集 `rc=0`、`status="ok"`、耗时 357 ms、0 错误，5 行 `antigravity_meta` 全部写入。
- **Windows 独占锁探针**（隔离目录 `D:\AgentKB-build\p91\lock-test`，独立 Python 子进程以 Win32 `CreateFileW(dwShareMode=0)` 持锁，确认触发 `WinError 32 / ERROR_SHARING_VIOLATION`）：
  1. 主库被独占锁住：`copy` 与 `immutable=1` 均被锁拒绝，收集仍 `rc=0`、`status="ok"`、0 错误（标题回落为 `first_message`），不写入 `antigravity_summaries_seen`；释放锁后下一次收集（25 ms）自动补齐原生标题与工作目录。
  2. 仅 `-wal` 被独占锁住导致复制阶段失败：0.9.1 触发设计的 `immutable=1` 退回路径，只读打开主库成功补齐原生标题与工作目录，`rc=0`、`status="ok"`。

### 5. `workspace_uris` 路径转换

- 真实数据中 `agy` 写入的 `["file:///C:/Users/moqing"]` 与 `["file:///D:/AgentKB-build/p91/agy-test"]` 分别正确转为 `C:\Users\moqing`、`D:\AgentKB-build\p91\agy-test`。
- 隔离测试中显式构造的编码形式 `["file:///c%3A/Users/moqing/test%20dir"]`（小写盘符 + `%3A` + `%20`）正确转为 `C:\Users\moqing\test dir`（`project_name='test dir'`）。

### 6. 旧的 Claude、Codex 搜索对比（0.8.0 vs 0.9.1）

在相同隔离库副本上（启用语义模型，`semantic.state="used"`），分别用已安装的 0.8.0 `D:\AgentKB\agentkb-cli.exe`（升级前）与 0.9.1 `agentkb-cli.exe`（升级收集后）对 8 组常用查询（`手机连接电脑控制那个事`、`NSIS`、`AgentKB`、`PowerShell`、`with-build-storage`、`digest`、`sqlite`、`zst`）执行 `--kb-search --limit 10` 并对比 JSON（归一化程序路径与 `data_as_of`）：

- **限定 `--source claude`（8 组）与 `--source codex`（8 组）**：**16/16 全部完全一致（EXACT MATCH）**。
- **不限来源（8 组）**：多出的命中全部来自新收集的 Antigravity 会话，既有 Claude/Codex 结果与笔记逻辑一致。

## NSIS 安装包

使用 `pnpm.cmd tauri build --config D:/AgentKB-build/p91/package-config.json`（临时配置仅将 `beforeBuildCommand` 置空，沿用已通过的前端构建与 `tauri.windows.conf.json` 的 NSIS + `windows-cli` 配置），增量 release 编译耗时 6 分 31 秒（首次冷编译 20 分 12 秒）。PE 校验确认主程序为 x64 GUI，CLI 为 x64 Console。

- 交付安装包：**`D:\AgentKB-build\p91\AgentKB_0.9.1_x64-setup.exe`**（25,978,995 字节，未签名）
- 安装包 SHA-256：`0D8DFA62B0988FFA82496F47C1C89BD1D520A647A4031268AB56752DCEBFDB1C`（与原始 `D:\AgentKB-build\target\release\bundle\nsis\AgentKB_1.32.0_x64-setup.exe` 逐字节一致）
- Release 主程序 `AgentKB.exe`（57,221,632 字节，x64 GUI）SHA-256：`8F63D684573A1F08306018B10BC7059AC777DC54C16E0FF8A5AAEB127ABEA297`
- Release CLI `agentkb-cli.exe`（31,816,704 字节，x64 Console）SHA-256：`EAC63F5DE98B16688C557752B34FD1610DC93E55CDB44FF71F246FB4962D33EA`
- 校验记录：`D:\AgentKB-build\p91\package-result.json`、`D:\AgentKB-build\p91\nsis-build.log`。

本次**未运行安装包**，未安装或升级 `D:\AgentKB`，未写真实 `kb.db`，未修改任务计划，未修改 Antigravity 设置，未重启电脑。注：实测第 2、3 项在临时目录创建了 1 个 CLI 测试会话 `64022fa2-044c-4f9d-b2dc-075424474e1a`（位于 `antigravity-cli`），未触碰任何用户真实会话。

## 每日整理当前状态（只读报告）

检查 `C:\Users\moqing\AppData\Roaming\agent-kb\config.json`、只读 `D:\AgentKB\kb.db` 及 `D:\AgentKB\logs\digest-*.log`：

- **配置**：每日整理仍为开启状态（`digest.enabled = true`，`engine = "codex"`，`cli_path = C:\Users\moqing\AppData\Local\Programs\OpenAI\Codex\bin\codex.exe`，每日 `03:00` 触发，`recent_days = 7`，`min_messages = 4`）。
- **最近产出**：最后一次成功整理在 **2026-11-23 03:00**（`round_id = 2026-11-23`，`notes` 总数维持 580 条、`digest_sessions` 193 条）。
- **12 月 1 日失败**：`2026-12-01` 轮次发现 `codex:01a1fde7-d878-7b83-aa6c-be11b32aacaf` 在 11-30 有增量消息（seq 318–342），于 03:00、03:15、03:30 连续重试 3 次，均因 Codex 不可用失败（`workspace routing discovery failed`），该项记为 `state='failed'`（`attempts=3`）。
- **12 月 2 日至 12 月 9 日**：每天 03:00 自动定时触发仍正常运行，但因期间无新的待整理对话，每日均直接以 `status=idle`（`done=0, failed=0, remaining=0, calls=0`）结束，未产生报错也未新增笔记。若后续升级 0.9.1 纳入新的 Antigravity 会话而 `digest.engine` 仍指向不可用的 `codex`，下次 03:00 自动整理将会再次尝试调用 Codex 并失败。
