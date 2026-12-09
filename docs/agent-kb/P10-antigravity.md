# 第 10 期：接入 Antigravity（先做调查）

> 状态：2026-11-30 用户确认要做，**排在第 9 期团队共享之前**。先只读调查，结果交 leader 定方案后再动代码。
> 范围：Mac 和 Windows 都接入（11-30 用户改为 Windows 也要，Windows 上会装 Antigravity）；要把 AgentKB 的搜索 skill 也装进 Antigravity。

## 1. 已知情况（leader 11-30 只读查的）

- 底座已有解析：`providers/antigravity.rs`（桌面版）、`antigravity_cli.rs`（CLI）、`antigravity_state_sync.rs`，共约 3000 行；`antigravity_cli.rs` 开头注释写了它认的目录结构
- 本机数据：`~/.gemini/antigravity-cli` 9 个会话（11-24 起），`~/.gemini/antigravity` 1 个
- 可读记录：`brain/<会话ID>/.system_generated/logs/transcript_full.jsonl`，一行一步，字段有 `source`、`type`、`content`、`thinking`、`tool_calls`、`created_at` 等；同目录有 `chunks/`
- 完整存储在 `conversations/<会话ID>.db`（protobuf SQLite，最大 473 MB），leader 倾向不备份它

## 2. 步骤 1：调查，写 `docs/agent-kb/P10-survey.md` 【检查点】

一页以内，回答：

1. **记录怎么写**：`transcript_full.jsonl` 是不是只往后追加（同一个进行中的会话，隔一段时间比大小和前面部分的哈希）；`chunks/` 什么时候出现、怎么分片；`transcript.jsonl` 和 `transcript_full.jsonl` 差在哪；桌面版和 CLI 格式是否一样；Antigravity 会不会自己删旧会话
2. **够不够用**：`transcript_full.jsonl` 有没有漏掉对话内容、有没有截断（对照 App 里或 db 里看到的）；会话标题、工作目录、时间从哪取
3. **解析能否复用**：底座解析器能不能直接给 AgentKB 建索引用，要补什么
4. **继续会话**：CLI 和桌面版怎么接着一个旧会话继续（给出命令或做法）
5. **skill**：Antigravity（CLI 和桌面版）支不支持 skill / 自定义指令 / MCP，放哪个目录、什么格式，能不能调本机命令；我们现有 skill 要改什么才能装进去
6. **改动清单粗估**和**要 leader 决定的事**

写完提交推送到 `origin/agent-kb`，**停下**。

## 3. 注意

- `~/.gemini` 和 `~/AgentKB` 只读；不改 Antigravity 的设置，不装 skill
- 要观察追加时，可以在临时目录用 CLI 开一个测试会话说两三句，报告里写明会话 ID
- 报告和仓库里只写结构、字段名、数量，不抄会话原文

## 4. leader 对调查的决定（2026-11-30，看过 `P10-survey.md`）

| # | 决定 |
|---|---|
| 1 | 第一版**只备份 `transcript_full.jsonl`**。`steps/*/output.txt` 不备份：只影响 16 处工具输出的中间部分，搜索和笔记用不到，而且会让一个会话对应多个文件。以后真需要再加 |
| 2 | **桌面版一起接入**，两个根目录同一套代码 |
| 3 | **可以只读**打开 `conversation_summaries.db` 取标题、工作目录、`agent_name`：用只读 + `immutable` 或先复制再读；打不开、被锁、表结构变了都跳过，不能让收集失败。取到的值存进我们自己的库，备份恢复后不再依赖它 |
| 4 | `research` 子会话当**独立会话**，标成子会话（`is_subagent`），用 `agent_name` 做标题前缀；不解析父会话的 db |
| 5 | skill 目录在设计阶段**实测决定**：执行 AI 可以在候选目录各放一个临时测试 skill，用 CLI 和桌面版各确认一次谁能看到，测完删掉。**不改 Antigravity 的权限设置**，第一次调命令时让用户确认一次 |
| 6 | 测试会话 `7c44d2f5…` **先留着**，接入后当验收数据用，验收完由用户在 App 里删 |

另外：
- 格式没有官方文档：认不出的行和字段跳过并计数，不报错；`unknown_types` 照现有做法记下
- 所有会话的文件都叫 `transcript_full.jsonl`，备份路径必须带会话 ID；`dedupe`、`merge`、`restore`、`shrink` 里按文件名推会话的地方都要核对
- **Windows 也接入**（11-30 用户改的）：Windows 上的目录、读 summaries 库、续聊命令、skill 安装都要有；Antigravity 没装时目录不存在就跳过。Mac 做完、leader 审过后，照 P8b 的做法由 Windows 执行 AI 合并、实测、出 0.9.0 安装包
- 版本号 0.9.0

## 5. 步骤 2：设计 `docs/agent-kb/P10-design.md` 【检查点】

一页半以内：

1. 数据流：发现 → 备份 → 索引（接着读）→ 消息怎么映射（第 2 节那几种 `type`，思考、工具调用、工具结果分别怎么存）→ 标题、工作目录、时间
2. 和现有模块的接口：`discover`、`mirror`、`sync`、`dedupe`、`merge`、`restore`、`shrink`、`export`、`digest`、语义分块、`--kb-show`、`--kb-search` 的续聊命令；哪些要改、怎么改；要不要动 schema
3. App 里怎么打开备份的 Antigravity 会话
4. skill：实测结果（哪个目录 CLI 和桌面版都能看到）、Antigravity 版 skill 的差异、安装/状态/卸载
5. Windows：Antigravity 在 Windows 上的目录（查文档和二进制，Mac 上无法实测的标出来留给 Windows 步骤验证）、和 Mac 不同的地方
6. 测试清单；在真实数据副本（临时 HOME，仓库外，做完删除）上怎么验
7. 要 leader 决定的事

写完提交推送，**停下**。真实 `~/AgentKB` 只读；`~/.gemini` 只允许放和删测试 skill。

## 6. 步骤 3：实现和测试（Mac）

按 `P10-design.md` 和 `P10-design-review.md` 做：

- 设计第 6 节的单元测试全部写上，加上审核意见第 3 节的
- 真实数据副本（仓库外临时 HOME，做完删除）上按设计第 6 节验一遍，另外核对：旧的 Claude、Codex 搜索结果升级前后一致（16 道旧题的 JSON 对比，同 P8b）
- 7 项检查全过；Mac 打包；写 `P10-report.md`，推送后**停下**

不要安装到 `/Applications`；真实 `~/AgentKB` 只读；`~/.gemini` 只读（不再放测试 skill，skill 安装放到临时 HOME 里测）。

## 7. 步骤 4：0.9.1 小改（Mac，Windows 步骤之前）

12-01 Mac 装了 0.9.0，用户在 Antigravity CLI 里用 skill 实测：能找到，但一轮回答花了约 2.5 分钟。leader 查了那次的记录（`~/.gemini/antigravity-cli/brain/de659e59…`）：

- AgentKB 本身不慢：本机 `--kb-show` 0.03 秒、`--kb-search` 1.8 秒
- 第一次搜索在沙箱里跑，读不到 `~/Library/Application Support/agent-kb/config.json`，报错后才用 `BypassSandbox` 重跑
- 一个 119 条消息的会话分 4 次 `--around` 才看全，每次输出 15–22 KB 被截断，还要再读落盘文件
- 其余等待多半是用户逐条确认命令（并行 3 条约 7 秒一条回来），已让用户选"总是允许"，不用改代码

要做的：

1. **Antigravity 版 skill**：写明运行 AgentKB 命令时直接用不带沙箱的方式（`BypassSandbox`），并说明原因（沙箱里读不到设置）
2. **`--kb-show --outline`**：只列会话的骨架，每条用户提问和助手回复给 `seq`、时间和前约 200 字，工具调用和结果只计数，不给正文；整个输出控制在约 8 KB 以内，超出时说明并给出继续的办法。三个 skill 模板都改成：会话较长时先 `--outline` 再按 `--around` 展开。模板版本号加 1
3. **App 标题副文字**：`common.appDescription` 5 种语言都加上 Antigravity
4. **顺手核对**：0.9.0 状态栏写"已备份 452 个会话"，库里 `files` 477 个未删、`sessions` 483 个。查清这个数是怎么算的；算错了就改，没错就在报告里说明

版本 0.9.1。测试补上 `--outline`（长会话、空会话、超长输出）和 skill 模板的生成；7 项检查全过；Mac 打包；结果追加到 `P10-report.md`，推送后**停下**。不装 `/Applications`，真实 `~/AgentKB`、`~/.gemini` 只读。

## 8. 步骤 5：Windows（0.9.1）

Mac 已装 0.9.1（`34f5eae`）。Windows 现在由 Antigravity 当执行 AI（11 月底起 Windows 上 Claude、Codex 暂时不能用）。用户 12 月初重启过 Windows。

### 8.1 先做：重启后定时收集是否自动恢复（只读）

补 `P7-item10-check.md` 当时证据不足的那项。只读查：
- 最近一次开机时间、开机后第一次登录时间（System 日志、`Win32_OperatingSystem.LastBootUpTime`）
- 任务 `\io.github.moqi777.agentkb.sync` 的历史和 `D:\AgentKB\kb.db` 的 `sync_runs`：登录后第一次收集是什么时候、`trigger`、`ok`；用户手动打开 AgentKB 是在这之前还是之后（看 `AgentKB.exe` 进程启动时间或日志）
- 结论写进 `P7-item10-check.md` 末尾新的一节：通过 / 不通过 / 仍证据不足，附时间对照表

### 8.2 合并和检查

- `agent-kb-win` 上合并 `origin/agent-kb`（应能快进到包含 `34f5eae` 及之后文档的提交）
- 照以前的做法：`.cargo/with-build-storage.ps1` 把 Cargo 输出和临时文件放到 `D:\AgentKB-build`，Cargo `-j 2`，Rust 测试 `--test-threads=1`；7 项检查全过

### 8.3 Windows 上实测（`P10-report.md` 第 4 节留下的）

用本次 release 的 `AgentKB.exe` 和隔离的临时库（`D:\AgentKB-build\p91\` 下；真实 `D:\AgentKB` 只读）：
1. Antigravity 在 Windows 上的两个记录目录实际在哪，0.9.1 能不能都扫到、会话数对不对
2. skill 目录：照 Mac 的做法在候选目录各放一个临时测试 skill，CLI 和桌面版各确认一次谁能看到，测完删干净（允许写 `%USERPROFILE%\.gemini` 下这几个测试目录，别的不动）
3. CLI 命令名（`agy` / `agy.exe`），续聊命令在 PowerShell 里能不能直接运行：在临时目录开一个新的测试会话来试，不要续用户真实的会话
4. Antigravity 开着时复制 `conversation_summaries.db` 会不会被文件锁拒绝，0.9.1 是否照设计退回或跳过、收集不失败
5. `workspace_uris` 的 `file:///c%3A/...` 是否正确转成 `C:\...`
6. 旧的 Claude、Codex 搜索：升级前后结果一致（用 0.8.0 和 0.9.1 各搜几句以前常用的话，JSON 对比）

注意：库里存的是源文件的绝对路径，隔离测试时 Claude、Codex 的来源目录要指向真实目录（只读），只换数据目录，否则会出现大量 `UNIQUE constraint failed: files.mirror_rel`，那是测试方法问题。

### 8.4 打包和报告

- 出 NSIS 安装包，文件名标 0.9.1，给出 SHA-256；**不运行安装包**
- 写 `docs/agent-kb/P10-windows.md`（8.1 的结论单独写进 `P7-item10-check.md`），提交推送到 `origin/agent-kb-win`，**停下**
- 顺带说明：Windows 上 Claude、Codex 不能用时，每日整理现在是什么状态（只报告，不处理）

### 8.5 不能做的

不安装、不重启、不改任务计划、不写真实 `D:\AgentKB\kb.db`、不改 Antigravity 的设置；只推 `origin`，不推 upstream；删除命令带变量时先核对路径确实在 `D:\AgentKB-build` 下。
