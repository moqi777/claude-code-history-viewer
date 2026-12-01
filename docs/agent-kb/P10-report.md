# P10 报告：接入 Antigravity（0.9.0，步骤 3，Mac）

基线是 `c0bdcae`（设计和审核意见）。共 3 个提交：

| 提交 | 内容 |
|---|---|
| `1d2afbb` | 功能本体：新来源 `antigravity`（桌面版和 CLI）、共用的步骤解析和工具调用配对、元信息表、schema v7、续聊命令、skill、界面、5 种语言、版本号 0.9.0 |
| `f6092d8` | **真实数据上发现的问题**：每条用户输入都被包在 `<USER_REQUEST>…</USER_REQUEST>` 里，后面还跟着 `<ADDITIONAL_METADATA>`。因为以 `<` 开头，被当成了"注入的文本"，用户提问一条都没进索引，也没能当标题。现在索引、消息提取、查看器三处都只取 `USER_REQUEST` 里的内容 |
| `64bae39` | 计时用的忽略测试（`P10_OPEN`），只有测试代码 |

**包**
- 路径：`src-tauri/target/release/bundle/macos/AgentKB.app`，在 `64bae39` 上打的。
- 签名：ad-hoc，`codesign --verify --deep --strict` 通过。
- 主程序 SHA-256 `9f2a9485bbafb71c8b4108b34960617ef6e693b10c367eb504ff1e84920b0b93`，62,112,224 字节。
- 真实数据验证用的是 `f6092d8` 打的包；`64bae39` 只多了测试代码。
- **没有装到 /Applications。**

**只读和清理**
- 真实 `~/AgentKB`：库用 `sqlite3 mode=ro .backup` 复制，其他用 `cp -c` 克隆。
- 真实 `~/.gemini`：这一步只用 `cp -c` 复制过，没有运行 `agy`，也没放过任何东西。
- skill 的安装只在测试里的临时 HOME 做。
- 副本放在 `/private/tmp/p10work`，做完已删除。

**7 项检查**（在 `64bae39` 上跑，去掉了代理变量）：tsc、vitest（150 个文件 1599 个测试）、lint、i18n、fmt、clippy 全过；`cargo test -- --test-threads=1` 共 1589 + 18 个通过，0 个失败。

## 1. 和设计的出入

- **用户输入要拆包**（`f6092d8`）。这个包装调查时没发现，因为当时不看原文。真实数据里 26 条用户输入全是 `USER_REQUEST` + `ADDITIONAL_METADATA`（当地时间）的格式，其中 9 条还多一个 `USER_SETTINGS_CHANGE`。每条都恰好只有一个 `USER_REQUEST`，标签外没有文字。共用函数是 `antigravity_steps::user_text`，没有包装的文本原样返回。
- **默认根目录**：只有 `~/.gemini` 下面真有 `antigravity` 或 `antigravity-cli` 时才启用。否则（没装 Antigravity，或者只装了 gemini-cli）就没有根目录，不扫描也不报错。在设置里明确指定了根目录的除外。
- **"只在变了才复制"的判断依据**：`.db` 和 `-wal` 的大小加修改时间，读成功后记到 `kb.db` 的 `meta` 表里（键 `antigravity_summaries_seen:<store>`）。没读成功就不记，下次会重读。`annotations/*.pbtxt` 文件很小，每次都读。
- **元信息怎么覆盖**：
  - 写会话记录时，用 `antigravity_meta` 盖在索引器的结果上，三处写会话的地方都这么做，所以重建索引、恢复补尾也都带上；
  - 收集结束时再整体对齐一次；
  - 合并导入时，按 `seen_at` 新的为准合进来。
  - 新加 `sessions.fallback_title` 的写入规则：有原生标题时，第一句用户输入存进这里。
- **工具调用配对**：遇到新的带工具调用的步骤时，前面还没等到结果的调用直接作废（调查里那种"被中断的步骤"）。索引和查看器用的是同一个 `ToolPairing`。
- **v7 迁移**：外键检查不过就整个回滚，库保持 v6。代价是这样的库在 0.9.0 下打不开，会报 "broken references"。真实库副本检查结果是 0 条坏引用。

## 2. 真实数据副本上的验证

**副本内容**：真实库（v6，469 个会话：Claude 150、Codex 319），加上 `~/.claude/projects`、`~/.codex` 和两个 Antigravity 目录（`brain`、`annotations`、`conversation_summaries.db*`）。库里的源路径改写成了副本的路径。先用已装的 0.8.0 收集一次，让库和源文件对齐：状态 ok，1 个文件有变化，用时 21.9 秒。

### 2.1 升级后第一次收集（审核第 3 节第 3 条）

| 用时 | 结果 |
|---|---|
| **1.59 秒**（收集本身 792 ms），峰值内存 93.4 MB | v6 → v7，迁移前自动留了副本 `kb.db.pre-v7-*`；扫描 474 个文件，新收 **11 个会话**，复制 1,671,882 字节；0 个错误，0 种未知类型，0 个坏行 |

- 11 个会话：CLI 10 个，桌面版 1 个。消息数合计 52，消息行 318 条（user 26、assistant 26、tool_use 133、tool_result 127、tool_error 6）。
- 每个会话都和按设计规则从 `transcript_full` 手算的结果对比过，**11 个会话全部一致**：消息数一致，每种行的条数也一致。
- 标题：原生标题 5 个，`research: …` 5 个，第一句用户输入 1 个（就是那个测试会话）。
- 工作目录 10/11（桌面版那个本来就没有）；子会话 5 个。

### 2.2 旧题前后对比（16 道旧题和 P6 的题，同 P8b）

用 `p8b-evidence/eval.py` 跑 62 次搜索，0.8.0 结果在升级前取，0.9.0 结果在升级后取：
- **59/62 完全相同**。笔记里 `show` 命令带的程序路径不一样（`/Applications/...` 和 `target/release/...`），比较前先替换掉了。
- **另外 3 道**（new04 整句、old08 整句、old14 整句）只有命中总数各多 1。前 10 条结果和其他内容都完全相同。把这 3 道题限定到 `--source claude` 或 `--source codex` 后，新旧程序输出的 JSON 逐字节相同；多出来的命中来自 Antigravity 会话。

### 2.3 测试会话 `7c44d2f5…` 和续聊

- 搜它聊过的内容，排第一；`client=cli`；标题是第一句用户输入。
- 续聊命令是 `cd '<工作目录>' && agy -r 7c44d2f5-…`。
- `--kb-show` 显示 6 条（3 问 3 答）。
- 桌面版那个会话：`available=false`，提示 "This conversation was made in the Antigravity app; open it there…"，没有命令。

### 2.4 追加、重建索引、压缩、导出导入

| 项 | 做法 | 结果 |
|---|---|---|
| 追加 | 把最大的会话（106 步）复制成一个新会话，先放前一半收集，再补上后一半收集 | 先 51 行，补完 119 行；前一半没有任何变化；和原会话的 119 行逐条相同；备份大小等于源文件大小 |
| 重建 | `--kb-reindex` 重建整个库 | 这个会话逐条相同；原生标题、工作目录、子会话一个没丢 |
| 压缩 | 副本设成满 1 天就压缩，把源文件时间改到 11-25 | 8 个 Antigravity 备份压缩成 `.packed.zst`。另建一个不压缩的对照库比较：12 个会话的消息行全部相同，`--kb-show --full` 从备份读出的原文 12/12 相同 |
| 导出→导入空库 | 用只含 Antigravity 的对照库导出（636,011 字节），导入到一个没装 Antigravity 的空库 | `all_match`：会话 12/12，备份文件 12/12；标题、工作目录、子会话都在。在那边再 `--kb-reindex`，也都还在 |
| 合并导入 | 把同一个包合并进大副本 | `all_match`：会话 481/481，笔记 1771/1771，备份文件 492/492，笔记文件 214/214 |
| 0.8.0 遇到 v7 库 | 0.8.0 跑收集，再跑只读搜索 | 收集被拒："kb.db schema v7 is newer than this program supports (v6)"，库没被改动；只读搜索正常 |

**从备份恢复**：真实数据上没做，因为命令行没有恢复入口（只能在 App 里点）。单元测试 `restore::tests::antigravity_titles_and_folders_come_back_with_a_restore` 覆盖了：恢复后标题和工作目录都在，在没有 Antigravity 的机器上重建索引也还在。

### 2.5 App 打开备份的会话

计时测试 `open_a_real_antigravity_backup` 和 App 走同一个读取函数：
- 最大的会话（906,219 字节），解析出 93 条消息，**1–4 ms**；
- 一个压缩过的备份（37,062 字节），27 条，**不到 1 ms**；用压缩前的文件名也能打开。

## 3. 新增和改过的测试

- **共用解析**：坏行和怪字段的容错；步骤分类；配对，包括过期调用作废、状态写出再读回；会话 ID 从目录取；`USER_REQUEST` 拆包。
- **发现**：两个根目录都扫；只认 `_full`；符号链接跳过；没装 Antigravity 时什么都不报。
- **索引器和消息提取**：各种步骤怎么转换、思考不存、未知类型计数；分几次读并把状态写出再读回，结果和一次读完相同；自己搜自己的回合被丢掉。
- **元信息**：
  - 只在 `-wal` 里的行也能读到；工作用的副本读完即删；没变就不重读；
  - 半截库、表结构变了：静默跳过，也不记"已读"；
  - 只增不删；`pbtxt` 八进制 UTF-8 转义；`file:///c%3A`；
  - 子会话标题前缀。
- **整个收集流程**（`antigravity_tests.rs`）：两个目录都收、标题、目录、子会话、搜索、续聊、`--kb-show`；追加后再重建、元信息还在；summaries 读不出时不报错，下次会重读；压缩后读出来一样，压缩后有新内容时先解压再追加。
- **v7 迁移**：数据和外键完好，第三种来源能写进去；有坏引用时整个回滚，库保持 v6。旧库升级的测试改成 v6 和 v5 各测一次。
- **导出导入和恢复**：导出→导入空库（含在那边重建索引）和合并导入；恢复。
- **其他**：续聊命令 4 种情况；skill 的内容、装到临时 HOME 的 `.gemini/config/skills/agentkb/SKILL.md`、状态、卸载；查看器显示真实的工具调用和结果；从备份打开明文、压缩、导入改名的文件，备份外的路径被拒；恢复时备份路径对应回 `~/.gemini`；导入时 Antigravity 根目录的路径换算。
- **前端**：三个来源的开关（只开 Antigravity 也算开了）；skill 的第三个目标；旧设置文件里没有 `antigravity` 也不出错。

## 4. 留给 Windows 步骤验证（设计第 5 节）

- 两个根目录 `%USERPROFILE%\.gemini\antigravity` 和 `antigravity-cli`；skill 目录 `%USERPROFILE%\.gemini\config\skills\agentkb`。要照 Mac 的做法放一个临时 skill，CLI 和桌面版各确认一次。
- Windows 版 skill 现在按 Codex 的写法生成（PowerShell 的 `& '…'`），要实测 Antigravity 在 Windows 上用什么 shell 跑命令。
- `agy` 在 Windows 上的命令名，以及续聊命令（现在沿用 Claude 那套单引号写法）能不能在 PowerShell 里直接跑。
- Antigravity 开着时复制 summaries 库会不会被文件锁拒绝（被拒时退回 `immutable` 打开），以及 `file:///c%3A/...` 能不能正确转成 `C:\...`。
- 模板版本号：Mac 6，Windows 7，都比原来加了 1。

---

## 5. 步骤 4：0.9.1 小改（Mac）

基线 `d4dba77`，版本号升级至 `0.9.1`（`src-tauri/src/kb/mod.rs`、`src/kb/branding.ts`、`src/kb/fixtures.ts`）。

### 5.1 改动内容

1. **Antigravity 版 skill（`src-tauri/src/kb/skill.rs`）**：明确要求运行 AgentKB 命令时直接使用不带沙箱的方式（`BypassSandbox: true`），不要先在沙箱里试跑，并说明原因（沙箱里读不到 AgentKB 的设置文件和知识库目录，试跑只会报错重跑）。
2. **`--kb-show --outline`（`src-tauri/src/kb/search.rs`、`src-tauri/src/kb/cli.rs`）**：
   - 新增 `--outline` 开关与可选 `--from <seq>` 翻页参数（也兼容 `--head` / `--tail`、`--format json|text`）。
   - 只列出 `user` / `assistant` 消息骨架：保留 `seq`、时间与折叠空白后的前约 200 字（`OUTLINE_MAX_CHARS = 200`）；`tool_use`、`tool_result`、`tool_error` 不输出正文，在顶层 `outline` 给全会话总数，并在对应对话消息后以可选 `tools_after` 给局部计数。
   - 按 compact JSON 实测字节数控制整条输出在 `8 KB`（`OUTLINE_BUDGET_BYTES = 8192`）以内；超出时置 `outline.truncated = true`、给 `next_from_seq`，并在 `outline.note` 中给出继续办法（`--outline --from <seq>`、`--outline --tail 10` 或 `--around <seq>`）。
   - 三个 skill 模板（Claude、Codex、Antigravity）第 4 步均改为：长会话或想先看全貌时先 `--outline`，再按关心的 `seq` 用 `--around` 展开；模板版本号加 1（Mac `6 → 7`，Windows `7 → 8`）。
3. **App 标题副文字**：`common.appDescription` 5 种语言（`en`、`zh-CN`、`zh-TW`、`ja`、`ko`）全部加上 `Antigravity`。
4. **单元测试**：
   - `sync.rs` 新增 3 个 `--outline` 测试：长会话骨架与工具计数/不泄露工具正文、空会话与仅工具消息会话、超长输出 8 KB 上限与 `--from` 全量翻页 / `--tail` 行为；
   - `skill.rs` 补充三目标模板 `--outline` / `--around` / `--from` 及 Antigravity `BypassSandbox`（且 Claude/Codex 不含）断言；
   - `cli.rs` 补充 `--outline`、`--from` 参数解析断言。

### 5.2 状态栏“已备份 452 个会话”核对结论

**没有算错，无需改代码。**

- **计算口径**：前端 `src/layouts/AppLayout.tsx`（第 159–163、885–886 行）在未选项目时，将 `overview.sessions_by_source` 各来源计数求和显示为“已备份 N 个会话”；后端 `src-tauri/src/kb/status.rs`（第 104 行）查询语句为：
  `SELECT source, COUNT(*) FROM sessions WHERE cwd_excluded = 0 GROUP BY source`
- **与 `files` 未删、`sessions` 全表的差异来源**：
  1. `sessions` 全表与 `files` 全表 1:1 对应，包含两类特殊行：一是被 `exclude_cwd_prefixes` 排除的目录会话（`cwd_excluded = 1`，真实库当前共 30 条，均来自 `.../claude-code-history-viewer/scratch`：Claude 15 + Codex 15）；二是源文件已删除但备份仍在库里的会话（`source_status = 'deleted'`，真实库当前共 6 条，均未被排除）。
  2. `files` 未删 = `sessions` 全表 − 6 条已删源会话（当时 `483 − 6 = 477`；当前实查 `536 − 6 = 530`）。
  3. 状态栏口径与首页状态卡片 `sessions_by_source` 保持一致：计入已删源但备份仍在库里的会话，同时排除 `cwd_excluded = 1` 的隐藏测试目录（当前实查 `536 − 30 = 506`：Antigravity 29 + Claude 150 + Codex 327；当时 `483 − 452 = 31`，差额主要即这 30 条排除目录会话，另 1 条为界面状态尚未刷新期间后台新收 1 条或当时排除目录多 1 条所致）。

### 5.3 检查、打包与只读核验

- **7 项检查**（已 `unset` 大小写 `http_proxy` / `https_proxy` / `all_proxy`）：
  - `pnpm tsc --build .`：通过
  - `pnpm exec vitest run`：通过（150 个文件，1599 passed）
  - `pnpm lint`：通过
  - `pnpm run i18n:validate`：通过（5 种语言各 1990 键）
  - `cargo fmt --all -- --check`：通过
  - `cargo clippy --all-targets --all-features -- -D warnings`：通过
  - `cargo test -- --test-threads=1`：通过（lib 1592 passed + 集成测试 18 passed，0 failed，16 ignored）
- **Mac 打包**（`pnpm exec tauri build --bundles app`）：
  - 路径：`src-tauri/target/release/bundle/macos/AgentKB.app`
  - 签名：ad-hoc，`codesign --verify --deep --strict` 通过
  - 主程序 SHA-256：`3621f8263061daeb0e33201fe9935b1403a37301f1cf3bdcda9ca8a96bc84c54`（62,016,128 字节）
  - **未安装到 `/Applications`**；真实 `~/AgentKB` 与 `~/.gemini` 保持只读。
- **真实库副本端到端核验**：用 `sqlite3 mode=ro .backup` 将 `kb.db` 备份到 `/private/tmp/p10step4_ro`，对最长会话（6,293 条消息、1,755 条对话、4,478 条工具行）实测新包 `--kb-show <id> --outline`：第 1 页返回 23 条对话、8,070 字节（≤ 8 KB），`next_from_seq = 94`；按提示 `--from 94` 翻第 2 页返回 23 条对话、8,024 字节。测完已删除 `/private/tmp/p10step4_ro`。
