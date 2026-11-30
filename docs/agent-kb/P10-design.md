# P10 设计：接入 Antigravity（0.9.0，步骤 2）

基线 `20d6fbc`。依据：`P10-survey.md`（调查）和 `P10-antigravity.md` 第 4 节（leader 的决定）。来源名就叫 `antigravity`，一份代码同时管 CLI 和桌面版两个根目录。

## 1. 数据流

- **发现**：来源根目录是 `~/.gemini`（设置里可以改）。只扫两个目录：`antigravity/brain/*` 和 `antigravity-cli/brain/*`，每个会话只取 `<ID>/.system_generated/logs/transcript_full.jsonl`。
  - `chunks/`、`transcript.jsonl`、`steps/`、`media/`、`.db` 都不碰。
  - 符号链接跳过。目录不存在就当作空的，算列完整（和 Codex 的做法一样）。
- **备份**：备份路径是 `antigravity/<antigravity|antigravity-cli>/brain/<ID>/.system_generated/logs/transcript_full.jsonl`，也就是源路径去掉 `~/.gemini/` 后原样照搬。
  - 文件名人人相同，**会话 ID 一律从路径里 `brain/` 后面那一段取**，不看文件名。
  - 文件只追加、每次写整行，所以直接沿用 Claude 那条"只追加"的备份路线（判断追加还是重写、`mirror_offset`、头部哈希），不用改。
- **索引**：新写 `index/antigravity.rs`，从上次读到的字节位置接着读。消息转换写在 `messages.rs` 里，新增 `antigravity_line`：

| 步骤 `type` | 存成 | 说明 |
|---|---|---|
| `USER_INPUT` | `user` | 取 `content` |
| `PLANNER_RESPONSE` | `content` → `assistant`；`tool_calls[]` 每个 → `tool_use` | 工具文本 = 工具名 + 参数摘要；`run_command` 的 `CommandLine` 用来识别"自己搜自己"的调用。**思考不存**，和 Claude 一样 |
| `GENERIC` | `tool_result`；`status=ERROR` 时存 `tool_error` | 没有调用 ID，按先后顺序和前面的工具调用配对（待配对的调用队列存进索引状态） |
| `SYSTEM_MESSAGE` / `ERROR_MESSAGE` / `CHECKPOINT` | 不存 | 认得这些类型，不算未知 |
| 其他类型、坏行 | 跳过 | 计入 `unknown_types` / `bad_lines`，不报错 |

  - 每条消息的 `msg_key` = `step-<step_index>`，时间取 `created_at`。
  - `seq` 的编号规则和现有一样：被跳过的也占号。
- **标题、工作目录、时间**：
  - 时间：开始和最后活动时间取第一行和最后一行的 `created_at`。
  - 标题兜底：第一句用户输入（`first_message`）。
  - 来自 Antigravity 自己的信息（标题、工作目录、`agent_name`）由第 2 节的 `antigravity_meta` 补上：
    - 有原生标题时用它，`title_source=antigravity`；
    - 子会话标成 `is_subagent=1`，标题写成 `research: <第一句>`；
    - 工作目录取 `workspace_uris` 的第一个，`file://` 转成本机路径（Windows 要解码 `%3A`）；
    - `project_name` 和"排除的工作目录"标记按这个工作目录重新算。
  - `client` 字段写 `cli` 或 `desktop`。

## 2. 和现有模块的接口

| 模块 | 改动 |
|---|---|
| `Source` 枚举、`config`（`SourcesConfig.antigravity`、`SourceRoots`）、`probe`、`status` | 加第三种来源。旧设置文件里没有这项时默认打开；两个子目录都不存在时视为没装 |
| `discover` | 按上面的规则扫两个根目录 |
| `sync` | `move_key` 不处理这个来源（它的文件不会挪地方）；收集结束时加一轮"刷新 Antigravity 元信息"，做法照抄 `refresh_codex_titles` |
| 读 summaries 库（新增 `index/antigravity_meta.rs`） | 把 `conversation_summaries.db`（连同 `-wal`）**复制**到数据目录的临时文件夹里，再只读打开；复制失败时退回 `immutable=1` 打开。打不开、被锁、缺表或缺列都跳过，记一条 `stage=antigravity_meta` 的警告，收集照常完成。标题另外再读 `annotations/<ID>.pbtxt` 的 `title:` |
| **schema v7** | 新表 `antigravity_meta(session_id PK, title, cwd, agent_name, seen_at)`：只增加、只更新，**从不删除**。写会话记录时如果这张表里有对应的行，就用它的值覆盖。这张表放在 `kb.db` 里，所以导出、恢复都会带上；重建索引后也不会丢 |
| | `files.source` 和 `notes.source` 上有 `CHECK IN ('claude','codex')`，SQLite 改不了约束，只能按标准做法重建这两张表（关掉外键 → 建新表 → 复制数据 → 改名 → `foreign_key_check`）。新约束写成三种来源，还是去掉约束，见第 7 节 |
| `dedupe` / `shrink` / `restore` | 规则只按"同一目录下 `X.jsonl` 和 `X.jsonl.packed.zst`"判断，目录本身带会话 ID，**不用改**，只加测试。`restore::local_source_path` 加一条：以 `antigravity/` 开头就接到 `~/.gemini` 后面 |
| `merge` | `imported_name` 会生成 `transcript_full.imported-xx.jsonl`，目录不变，会话 ID 照样取得到。`apply_merge_db` 把导入包里的 `antigravity_meta` 合进本机（以 `seen_at` 新的为准） |
| `export` / `import` / `digest` / 语义分块 | 都不按来源区分，不用改。只需 `paths::notes_file` 允许 `antigravity` |
| `--kb-search` / `--kb-show` | `--source antigravity`、`antigravity:<ID>` 靠 `Source::parse` 自动支持，只改用法说明 |
| 续聊命令 `resume_for` | 见下面 |
| 前端 | `types.ts` 的来源类型、设置里的来源开关、首次引导、首页、来源筛选，加 5 种语言的翻译。底座已有 `antigravity` 这个 provider 的图标和名字，直接用 |

续聊命令 `resume_for` 新增的分支：
- **CLI 会话**：`cd <工作目录> && agy -r <ID>`；
- **没有工作目录的 CLI 会话**：`agy -r <ID>`，并说明"工作目录不明"；
- **桌面版会话**：`available=false`，提示"在 Antigravity App 的会话列表里打开：<标题>"；
- **子会话**：给出同样的命令，但提示这是子会话，续聊可能不可用。

## 3. App 里打开备份的会话

前端不用改：现有 `openKbSession` 走 `provider=antigravity`，把备份文件的路径传进去。后端要改两处：

- 在 `kb/paths.rs` 加 `antigravity_mirror_roots_canonical()`，和 Codex 那个一样；
- 在 `providers/antigravity_cli.rs` 里，路径落在备份根目录下（明文、压缩或导入改名的文件都算）就直接读这个文件。读的时候走 `stored::read_all`，压缩过的备份也能打开。会话 ID 从路径里的 `brain/<ID>` 取。其他路径照旧拒绝。

## 4. skill

**实测**（11-30，`agy` 1.5.17，桌面版 2.35.1）：在 4 个候选目录各放了一个临时 skill，CLI 让模型列出能看到的 skill，桌面版看 Customizations → Installed → Skills & Rules：

| 目录 | CLI | 桌面版 |
|---|---|---|
| `~/.gemini/config/skills/` | ✅ | ✅（标 Global） |
| `~/.gemini/skills/` | ✅ | ✗ |
| `~/.gemini/antigravity-cli/skills/` | ✅ | ✗ |
| `~/.gemini/antigravity/skills/` | ✗ | ✗ |
| `~/.claude/skills/agentkb`（本来就有，没动） | ✗ | — |

所以装在 **`~/.gemini/config/skills/agentkb/SKILL.md`**。

**清理**：放过的 4 个目录 `~/.gemini/config/skills`、`~/.gemini/skills`、`~/.gemini/antigravity-cli/skills`、`~/.gemini/antigravity/skills`，原本都不存在，测完已**整个删掉**。桌面版的列表随即从 16 个变回 15 个，`find ~/.gemini -name '*agentkb-probe*'` 结果为 0。

**副作用**：CLI 那次检查是接着测试会话 `7c44d2f5…` 问的，没有新开会话，这个测试会话因此多了第 3 轮。

**Antigravity 版 skill 和现有版本的区别**（`skill.rs` 新增 `Target::Antigravity`）：
- 照 Codex 版写，不带 `allowed-tools`（Antigravity 不认）；
- 写明 `--source antigravity`，续聊说 `agy -r`，桌面版的会话说"到 App 里打开"；
- 禁止读取的目录里加上 `~/.gemini`；
- 第一次调命令时 Antigravity 会问用户，我们不改它的权限设置。

**安装、状态、卸载**：和现有一样，靠文件里的标记行判断，只在用户点按钮时写入 `skills/agentkb/`。Claude 版和 Codex 版的模板也要把 `--source` 的可选值加上 `antigravity`，所以模板版本号要加 1，已经装过的人会看到"有更新"。

## 5. Windows

| 项 | 推断 | 怎么来的 | 需要在 Windows 上验证 |
|---|---|---|---|
| 根目录 | `%USERPROFILE%\.gemini\antigravity` 和 `\antigravity-cli` | 底座用 `home_dir().join(".gemini")`；`agy` 二进制里写着 `%USERPROFILE%\.gemini\config\…` | ✔ |
| skill 目录 | `%USERPROFILE%\.gemini\config\skills\agentkb` | 同上 | ✔ 照 Mac 的方法放临时 skill，CLI 和桌面版各确认一次 |
| CLI 命令名和位置 | `agy` / `agy.exe` | Mac 上没法确认 | ✔ |
| 续聊命令格式 | 沿用 Claude 在 Windows 上的格式和引号写法 | 现有 `shell_quote` | ✔ PowerShell 里能不能直接运行 |
| summaries 库 | Antigravity 开着时复制可能被拒（文件被占用） | Windows 的文件锁 | ✔ 那就退回 `immutable` 打开；还不行就跳过 |
| `workspace_uris` | `file:///c%3A/...` 的形式 | VS Code 系的写法 | ✔ 解码成 `C:\...` |

另外两点：Antigravity 没装时目录不存在，直接跳过。备份路径最长约 110 个字符，加上数据目录也在 260 字符的上限以内。

## 6. 测试

**单元测试**：
- 发现只认 `_full`、两个根目录都扫、符号链接跳过；
- 每种类型的转换规则、工具调用和结果的配对、未知类型的计数；
- 分几次读和一次读完，编号相同；
- "自己搜自己"的回合被丢掉；
- 元信息：summaries 库打不开、被锁、缺列时跳过；`annotations` 的标题；子会话的标题前缀；重建索引后元信息还在；
- 导出→导入（空库和合并两种）、恢复之后，元信息还在；
- v7 迁移：数据和外键完好，旧 0.8.0 程序打开新库会拒绝收集；
- 文件名相同和带 `imported`、`packed` 后缀时，`dedupe`、`shrink`、`restore`、`merge` 都正常；
- 续聊命令的 4 种情况；
- skill：生成内容、装在临时 HOME、状态、卸载；
- App：从备份打开明文、压缩、导入改名的文件都行，备份外的路径被拒；
- 前端：来源开关、skill 的第三个目标、5 种语言的翻译。

**真实数据副本**（仓库外的临时 HOME，做完删掉）：
- 准备：用 `cp -c` 复制 `~/.gemini/antigravity{,-cli}` 里的 `brain`、`annotations`、`conversation_summaries.db*`，再复制一份 `~/AgentKB`。
- 跑一次收集，核对：
  - 会话 11 个；
  - 消息数和按第 1 节规则从 `transcript_full` 手算的数一致；
  - 原生标题 5 个，工作目录 10/11，子会话 5 个。
- 用测试会话 `7c44d2f5` 验证搜索、`--kb-show`、续聊命令。
- 模拟追加：把一个会话先截掉后半，收集后再把后半接回去，再收集，结果和一次性重建逐条相同。
- 把这些备份压缩后，搜索结果不变。
- 导出→导入到空库、从备份恢复，标题和工作目录都还在。
- 用 `open_a_real_session` 那个测试量一下 App 打开会话的速度。
- 7 项检查、打 Mac 包。

## 7. 要 leader 决定的事

1. v7 重建 `files` 和 `notes` 时，约束写成三种来源，还是**去掉约束**、由代码里的 `Source::parse` 把关？我建议去掉：下次再加来源就不用再重建表。
2. 桌面版会话的续聊：只给"到 App 里打开"的提示（我的建议），还是也给 `agy -r`？CLI 能不能续桌面版的会话没试过，因为试了会改动你真实的会话。
3. App 里显示 Antigravity 会话时，底座现在把工具结果显示成名叫 "GENERIC" 的调用，也不显示工具参数。这一期要不要顺手改成显示真实的工具调用和结果？这样实时查看 Antigravity 会话也会一起变。
4. Claude 版和 Codex 版的 skill 模板升版本号，已经装过的人会看到"有更新"。可以吗？
5. 备份路径保留 `.system_generated/logs` 这两层：好处是恢复时的对应规则统一，代价是路径长一些。
