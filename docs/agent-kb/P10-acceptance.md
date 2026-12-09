# 第 10 期验收：接入 Antigravity（0.9.0）

## 1. Mac 步骤 3（`1d2afbb`、`f6092d8`、`64bae39`，报告 `P10-report.md`）

- 执行 AI：7 项全过（vitest 1599、cargo test 1589 + 18 跳过）；真实数据副本上 11 个会话、消息数和手算一致；`<USER_REQUEST>` 包裹的问题已修
- 包：主程序 SHA-256 `9f2a9485…0b93`，签名通过，leader 核对一致

## 2. leader 独立核查（2026-12-01）

临时 HOME，复制 `~/AgentKB` 和 `~/.gemini` 的 Antigravity 记录；Claude、Codex 来源指向真实目录（只读）。做完已删除。

| 项 | 结果 |
|---|---|
| 0.8.0 先收集一次 | ok，0 错误 |
| 0.9.0 升级后第一次收集 | ok，0 错误，新收 11 个会话，843 ms；库升 v7 |
| Antigravity 会话 | 11 个：CLI 10、桌面版 1；子会话 5；有工作目录 10；`antigravity_meta` 11 行 |
| 7 道旧题（不限来源） | 升级前后 Claude、Codex 结果数、顺序完全一致，matched 数相同 |
| 搜 Antigravity | "企业连续订阅 详设评审"排第 1，续聊 `cd '/Users/mo7/Dev/JavaCode' && agy -r <ID>`；"1+1 等于几"测试会话排第 1 |
| 桌面版会话 | 能搜到；续聊不可用，提示到 App 会话列表里打开 |
| `--kb-show` 测试会话 | 6 条（3 轮问答），提问文字正确 |

注：第一次核查把 HOME 换成临时目录，Claude、Codex 的源路径跟着变了，出现 396 个 `UNIQUE constraint failed: files.mirror_rel`。这是核查方法的问题（库里存的是绝对路径），改为指向真实源目录后 0 错误，不是 0.9.0 的问题。

## 3. 待办

- [x] 2026-12-01 用户批准后安装：App 已退出且库无人占用，换上后签名通过、和包逐字节相同；收集一次 ok、0 错误、新收 12 个会话（含 11 个 Antigravity），2.2 秒；库升 v7，留 `kb.db.pre-v7-20261130T183444Z`；"电池 耗电"21 个命中照旧，Antigravity 会话能搜到并给出 `agy -r`。已删旧 App 和 `src-tauri/target`（1.7 GB）
- [ ] 用户在设置页更新 Claude、Codex 的 skill，安装 Antigravity 的 skill
- [ ] 在 Antigravity 里问一个以前的问题，确认它通过 skill 搜到（第一次调命令时点确认）
- [ ] Windows 步骤（报告第 4 节四项实测）
- [ ] 验收完删测试会话 `7c44d2f5…`

## 4. 0.9.1 小改（步骤 4，`34f5eae`，由 Antigravity CLI 执行）

- 用户要求改由 Antigravity 当执行 AI：leader 用 agent-call 开前台会话 `09d853b4…`，约 22 分钟完成
- 执行方：7 项全过（vitest 1599、cargo test 1592 + 18）；主程序 SHA-256 `3621f826…4c54`；状态栏数字没算错（排除目录的 30 个会话不计入，含原文件已删的）
- leader 核查：哈希、签名一致，工作区干净；5 种语言标题副文字都加了 Antigravity；三个 skill 模板 template 7，都有 `--outline`，Antigravity 版写明 `BypassSandbox`；真实库上 `--outline` 打开 159 条消息的会话 0.01 秒、输出 7.7 KB，超出时给出 `--from` 和 `--tail` 的继续办法
- [x] 2026-12-01 安装 0.9.1：签名通过、和包逐字节相同；收集一次 ok、0 错误；搜索正常。已删旧 App 和 `src-tauri/target`
- [ ] 用户在设置页更新三个 skill

## 5. Windows 步骤 5（`8392610`、`2a4da57`，报告 `P10-windows.md`，由 Windows 上的 Antigravity 执行）

- 6 项实测全部通过：两个记录目录、skill 装 `config\skills`（CLI 和桌面版都能看到）、`agy.exe` 续聊、summaries 库被占用时跳过或退回、`file:///c%3A` 转换、旧 Claude/Codex 搜索 16/16 一致
- 代码修复：Windows PowerShell 5.1 不认 `&&`，Antigravity 续聊改成 `cd '<目录>'; agy -r <ID>`（PowerShell 引号转义），实测续聊成功；另修 2 处 clippy、1 处 Windows 测试
- 安装包 `D:\AgentKB-build\p91\AgentKB_0.9.1_x64-setup.exe`，SHA-256 `0D8DFA62…FDB1C`，未运行
- leader 看过改动；`agent-kb` 快进到 `2a4da57`，Mac 上 7 项重跑全过
- 留意：Claude 在 Windows 上的续聊命令仍是 `cd '…' && claude --resume`，PowerShell 7 能跑、5.1 不能；P7 已验收，暂不改，记一笔
- 每日整理：Windows 上引擎是 Codex，Codex 暂不可用，12-01 有 1 个会话 3 次失败；之后每天按时跑但无待整理。装 0.9.1 后 Antigravity 新会话会进待整理，仍会因 Codex 不可用失败
- [ ] 用户批准后在 Windows 安装 0.9.1
