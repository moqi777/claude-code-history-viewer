# 第 10 期：接入 Antigravity（先做调查）

> 状态：2026-11-30 用户确认要做，**排在第 9 期团队共享之前**。先只读调查，结果交 leader 定方案后再动代码。
> 范围：只做 Mac（用户 Windows 上还没用 Antigravity）；要把 AgentKB 的搜索 skill 也装进 Antigravity。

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
