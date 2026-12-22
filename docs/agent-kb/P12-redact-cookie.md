# 第 12 期：Cookie 脱敏补漏 + `--kb-show --tail` 看完整内容（0.9.3）

> 2026-12-22 用户发现：`--kb-show` 展示会话时，用户贴过的 curl 里 `access_token` 遮掉了，`TSIGN.SESSION.COMMON`、`TSIGN.SESSION.SANDBOX`、`middle_session` 是明文。Mac、Windows 都要修。

## 1. leader 查到的（只读，值没打印）

- `kb/redact.rs` 只按"键名以敏感词结尾"逐个匹配，值遇到 `;` 就停。所以 `access_token=…; TSIGN.SESSION.COMMON=…` 只遮掉第一个
- 真实库 `messages` 里 228 条提到 `TSIGN`、11 条提到 `middle_session`，值是明文。典型形态：
  - `-H "Cookie: access_token=…; TSIGN.SESSION.COMMON=…"`
  - `-b 'TSIGN.SESSION.SANDBOX=…'`
  - `COOKIE = 'TSIGN.SESSION.SANDBOX=…'`（代码里的变量）
- `notes` 里没有这些值；向量库 `chunks` 不存正文（只有 sha 和向量）
- `--kb-show` 输出时会再跑一遍 `redact`（`search.rs` 约 2057 行），所以规则改好后 `--kb-show` 立刻生效；但**已存进库里的正文和全文索引**要另外处理
- `--tail N` 其实已经有了（`cli.rs`），但用法说明和 skill 里都没写；而且每条消息默认截到 2000 字

## 2. 要做的

1. **整段遮掉，不按名字逐个匹配**。值从开头到结束整段换成 `[REDACTED]`：
   - HTTP 请求头 `Cookie:`（含 `-H "Cookie: …"`、`-H 'cookie: …'`、原始请求头文本），值到这一行结束或到引号结束
   - curl 的 `-b` / `--cookie` 参数，引号里的整段，或者到下一个空白为止
   - `Set-Cookie:` 同样处理
   - 键名以 `cookie` 结尾的赋值（`COOKIE = '…'`、`"cookie": "…"`、`cookieStr=…`），引号里的整段
   - 不能误伤：`getCookie('TSIGN.SESSION.COMMON')`、`TOKEN_KEY: 'TSIGN.SESSION.COMMON'` 这类只有名字没有值的写法不遮；`-b` 只认 curl 命令里的（别把 `git branch -b`、`tar -b` 之类遮了，设计里说清楚怎么判断）
2. **已有的数据一起处理**：升级后第一次收集时，用新规则把库里已存的 `messages.text`、`notes` 各文本字段重新脱敏一遍，全文索引跟着更新（`messages_fts`、`notes_fts`）；向量按现有机制，正文变了的块下次建索引时重算。做成一次性迁移，记下版本，只跑一次。原始备份 `raw/` 不动（备份就是要原样）
3. **`--kb-show --tail N`**：最后 N 条，**完整内容**（存的时候被截断的去备份里读全文，不再截到 2000 字），照样脱敏；默认只给用户和助手消息，`--kinds` 可以加工具消息。用法说明写上；三个 skill 模板写明"想看最后几条完整内容用 `--tail N`"，模板版本号加 1

## 3. 测试

- 单元测试覆盖第 2 节第 1 条的每种形态和"不能误伤"的例子；Windows 写法（PowerShell `-Headers @{Cookie=…}`、`curl.exe -b`）也测
- 迁移：旧库里有明文 cookie → 升级收集后 `messages`、`notes`、两个全文索引里都搜不到原值；只跑一次；其他消息不变
- 真实库副本（仓库外临时目录，Claude/Codex/Antigravity 来源指向真实目录只读，**不要换 HOME**，P10 的教训）：升级前后统计 `TSIGN.SESSION.*=`、`middle_session=` 后面跟着非 `[REDACTED]` 值的条数，报告里只写条数，**不打印值**；升级后必须是 0；抽 5 道常用搜索，结果数和前 10 条除脱敏外不变
- `--tail` 在 5000 条消息的长会话上试，给出耗时和输出大小

## 4. 交付

版本 0.9.3。7 项检查全过；Mac 打包；写 `P12-report.md`；推送 `origin/agent-kb` 后**停下**。不装 `/Applications`；真实 `~/AgentKB` 只读；删除命令带变量时用 `"${VAR:?}"` 并先核对路径在临时目录下；不动 `agent-kb-win`；只推 origin。

## 5. Windows（0.9.3）

照 `P11-windows.md` 的做法：
1. `agent-kb-win` 快进合并 `origin/agent-kb`；7 项全过
2. Windows 写法实测：PowerShell `Invoke-WebRequest -Headers @{Cookie="…"}`、`curl.exe -b "…"`、`cmd` 里 `curl -H "Cookie: …"` 都被整段遮掉；`git checkout -b`、`tar -b` 不受影响（用合成文本测，单元测试或隔离库）
3. 隔离库副本（来源指向真实目录只读）升级收集：统计 cookie 明文条数，升级前后（只写条数，不打印值），升级后必须是 0；常用搜索结果不变
4. 打 NSIS 包（标 0.9.3），给 SHA-256
5. 用户批准后安装（照 P11：核哈希 → 无进程、锁可得 → 导出任务 XML → 覆盖安装 → `--kb-sync` 一次 → 搜索 → 任务 XML 对比一致），然后在真实库上再数一次明文条数，必须是 0
6. 记录写进 `docs/agent-kb/P12-windows.md`，推送 `origin agent-kb-win`，停下
