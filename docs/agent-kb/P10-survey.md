# P10 调查：Antigravity 的记录（步骤 1）

调查时间：11-30，基线 `186700b`，Mac。环境：CLI `agy` 1.5.17，桌面版 2.35.1。只读方式：数据库先 `cp -c` 到临时目录，再用 `immutable=1` 打开。报告里只有结构、字段名和数量。
测试会话 `7c44d2f5-936f-49c4-a437-c98abf440796`：在临时目录用 `agy -p` 开的，再用 `agy -r` 续了一轮，共 2 轮、7 步。它留在 `~/.gemini/antigravity-cli` 里，我没有删。
本机共 11 个会话：CLI 10 个（含测试会话），桌面版 1 个。其中 5 个是 `research` 子会话。

## 1. 记录怎么写

- **只往后追加，一次写整行。** 测试会话续聊时，每 50 ms 记一次文件大小，并核对之前的内容有没有变。结果：文件长了 4 次，前面的内容每次都没变，每次都停在整行。
  一步做完才写入，而且之后不再改。旧会话里有 3 行状态停在 `RUNNING`、7 行停在 `ERROR`，都没有被后来的写入改过。
- **`chunks/`**：会话一开始就有，分 `transcript/` 和 `transcript_full/` 两个子目录。文件名是 `00000000.jsonl` 这样的序号，每片正好 100 KiB，会切在一行中间。把各片按序拼起来，和原文件逐字节相同（20 对文件全部一致）。它是冗余副本，不用备份。
- **`transcript.jsonl` 和 `transcript_full.jsonl` 的区别**：两者行数和步骤号完全一样。精简版有两点不同：
  - 长字段被截短，并用 `truncated_fields` 标出是哪些（共 `content` 82 次、`tool_calls` 12 次、`thinking` 7 次）；
  - 工具参数被转成了字符串。

  所以只用 `_full`。
- **桌面版和 CLI 格式一样**：都是 `brain/<会话ID>/.system_generated/logs/` 这个结构，字段也相同。桌面版的根目录是 `~/.gemini/antigravity`，CLI 是 `~/.gemini/antigravity-cli`。另外，桌面版的会话列表库里也列出了那 9 个 CLI 会话，但它们的数据只在 CLI 目录下存了一份。
- **会不会自己删旧会话**：文档、`agy` 二进制、设置里都没找到保留期一类的设置。只有手动删（界面操作或 `DeleteConversation` 接口）。11-24 以来的会话都还在。

## 2. 够不够用

拿 `transcript_full.jsonl` 和 `conversations/<ID>.db` 的 `steps` 表逐步对照，覆盖 10 个旧会话、285 步：

- **漏了 7 步**：4 步是子会话被一起停掉时没说完的最后一句回复（db 里步骤类型是 15、状态是 6）；3 步是报错提示，其中 1 步在会话中间。
- **文字基本都在**：把 db 里能读出的英文和中文词，和整个会话的 transcript 比对。回复的词 99.4% 都在，工具输出 98.9%。缺的主要是 db 里的内部 ID，以及每轮附带的系统配置清单（启用了哪些 skill、提醒等），不是对话内容。
- **工具输出有截断**：共 16 处，标记是 `<truncated N of M bytes from the middle of the output>`。db 里也是截断后的样子。完整原文在同目录的 `steps/<步骤号>/output.txt`：16 处都对上了，文件字节数和标记里的 M 一致。这类文件共 73 个、436 KB。
- **其他内容**：
  - `media`：音频，6 个文件、341 MB，有文件链接；
  - `messages/`、`tasks/`：子任务之间的消息和后台任务日志；
  - db 的 `gen_metadata`：每次调用模型的请求记录，最大的会话里有 56 MB；

  这些都不是对话正文。
- **一行有哪些字段**：
  - 每行都有 `step_index`、`source`、`type`、`status`、`created_at`（UTC 时间）；
  - 按需出现 `content`、`thinking`、`tool_calls[{name,args}]`、`model`、`input_tokens`、`output_tokens`、`cache_read_tokens`、`error`、`media[{mime_type,uri}]`。
- **一步是什么**（`type`）：
  - `USER_INPUT`：用户的话；
  - `PLANNER_RESPONSE`：模型回复，可能带思考和工具调用；
  - `GENERIC`：上一步工具的结果，和工具调用一一对应，132 次调用对 132 条结果；
  - `SYSTEM_MESSAGE`、`ERROR_MESSAGE`、`CHECKPOINT`：系统消息、报错、存档点。
- **标题、工作目录、时间从哪取**：

| 项 | 能取到的地方 | 覆盖 |
|---|---|---|
| 标题 | `annotations/<ID>.pbtxt` 的 `title`，和 `conversation_summaries.db` 的 `title` 一致 | 5/11；子会话和 `-p` 打印模式开的会话都没有，只能用第一句用户输入代替 |
| 工作目录 | `conversation_summaries.db` 的 `workspace_uris` | 10/11；桌面版那个会话这一项是空的 |
| | `history.jsonl` 的 `workspace`（底座解析器用的是这个） | 4/10；打印模式和子会话不写这个文件 |
| 时间 | 每行的 `created_at`；库里的 `last_modified_time` | 全有 |
| 子会话属于谁 | 只在父会话的 db 里；transcript 里 5 个只提到 1 个 | 不可靠 |

## 3. 解析能否复用

现有代码分两块：
- `antigravity_cli.rs` 读 CLI 的 `transcript_full`；
- 桌面版的 `antigravity.rs` 和 `antigravity_state_sync.rs` 读的是旧格式（`state.vscdb` 和加密的 `.pb`），不读桌面版的 `brain/`。

直接拿来给 AgentKB 建索引不够用：
- **读法**：每次读整个文件，没法从上次读到的位置接着读；
- **丢内容**：跳过只有工具调用、没有正文的步骤，所以工具参数和思考都丢了；工具结果被显示成名叫 "GENERIC" 的工具调用；
- **取不到工作目录**：只从 `history.jsonl` 取工作目录，10 个 CLI 会话里有 6 个只能归到 "unknown"；
- **打不开备份**：打开会话前会检查路径必须在 `~/.gemini/.../brain` 下，所以没法打开 `~/AgentKB` 里的备份。

能复用的是：目录结构、字段名，还有容错的读法（坏行直接跳过）。AgentKB 要按 Codex 的做法，新写一个能接着读的索引器，再给 App 加一个能打开备份的入口。

## 4. 继续会话

- **CLI**：`cd <工作目录> && agy -r <会话ID>` 进入交互继续；加 `-p "<话>"` 是不进交互、只说一句。也可以用 `-c` 继续最近一次。测试会话用 `-r` 续聊，ID 没变，记录接在原文件后面。
- **桌面版**：没有命令行入口。`antigravity://` 链接只用在登录和远程窗口，没找到能直接打开某个会话的路径。只能打开 App，在会话列表里点。没在界面上实际试过。

## 5. skill

- **Antigravity 支持 skill**：格式和我们的一样，是 `skills/<名>/SKILL.md`，开头写 `name` 和 `description`。CLI 和桌面版共用一套。
  - 平时只把名字和描述交给模型，用到时才读全文；
  - 自定义指令写在 `GEMINI.md` / `AGENTS.md`；
  - MCP 配在 `~/.gemini/config/mcp_config.json`（本机已有一个），也可以用 `agy mcp add`；
  - 还有 plugin、hooks，`agy plugin import` 能导入 Claude 的插件。
- **放哪个目录**：
  - 文档写的全局目录是 `~/.gemini/config/skills/<名>/`；
  - 项目内是 `.agents/skills/`；
  - 但测试会话里实际挂上的 skill 目录是 `~/.gemini/antigravity-cli/skills` 和 `~/.gemini/skills`；
  - 二进制里还认 `.claude/skills` 和 `.cursor/skills`。
  - 哪个目录能被 CLI 和桌面版都读到，要装一个试过才能确定。
- **能调本机命令**：有 `run_command` 工具，但第一次会问用户。
  - SKILL.md 里**不认 `allowed-tools`**；
  - 预先放行要写 `command(<前缀>)` 形式的权限，放在 hooks 或设置里，这就要改 Antigravity 的设置。
- **我们的 skill 要改的地方**：
  - 新增一个装在 Antigravity 下的版本（照 Codex 版写，不带 `allowed-tools`）；
  - 写明 `--source antigravity`；
  - 禁止读取的目录里加上 `~/.gemini`；
  - 续聊命令换成 `agy -r`，桌面版的会话说明"到 App 里打开"。

## 6. 改动清单（粗估）和要 leader 决定的事

**改动**（后端约 12 个文件、新增约 600 行，加测试；前端约 6 个文件，加 5 种语言的翻译）：
- 新增来源 `antigravity`：配置、扫描两个根目录的 `brain/*`、状态显示；
- 备份 `transcript_full.jsonl`：沿用 Claude 那种"只追加"的备份方式。所有会话的文件**都叫这个名**，所以备份路径要带上会话 ID，按文件名推会话的地方（合并时的重命名、去重、恢复）都要改；
- 新写索引器，从上次位置接着读，按第 2 节的步骤类型转成消息；标题和工作目录从 summaries 库只读取；
- 搜索结果里的续聊命令、`--kb-show`、AI 笔记的输入、语义分块、导出和导入；
- App 打开备份的入口；
- skill 新增 Antigravity 版本，加安装、状态检查、卸载。

**要定的事**：
1. 备份范围：只备份 `transcript_full`，还是连 `steps/*/output.txt` 一起（436 KB，有那 16 处被截断工具输出的完整原文）？我建议一起备份。db、`chunks/`、`transcript.jsonl`、`media` 都不备份。
2. 桌面版 `~/.gemini/antigravity`（目前 1 个会话）要不要一起接入？格式一样，接入成本很低。
3. 能不能只读打开 Antigravity 的 `conversation_summaries.db` 拿标题和工作目录？不读的话，10 个 CLI 会话里有 6 个没有工作目录。
4. `research` 子会话（10 个里有 5 个）：当独立会话处理，只用 summaries 库的 `agent_name` 标一下；还是去解析父会话的 db，挂到父会话下面？
5. skill 装到哪个目录（第 5 节那几个候选，要实测），以及要不要去改 Antigravity 的权限设置来免掉第一次确认？
6. 这个测试会话留着，还是由你在 App 里删掉？
