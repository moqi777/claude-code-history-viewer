# 第 11 期：Antigravity 也能当整理引擎（0.9.2）

> 2026-12-09 用户要求三个 AI 一视同仁：每日整理现在只能选 Claude 或 Codex，要加 Antigravity。Mac 和 Windows 都做。
> 起因：Windows 上 Claude、Codex 暂时不能用，只有 Antigravity，整理一直失败。Windows 先不装 0.9.1，等 0.9.2 一次装好并把引擎切到 Antigravity。

## 1. 现状

- `kb/digest/engine.rs`：`Engine` 只有 `Claude`、`Codex`。Claude 用 `--no-session-persistence`、`--tools ""`（不留会话、不给工具）；Codex 用 `--ephemeral`、`-s read-only`、`--output-schema`。都在 `work_dir` 里跑，输入走 stdin
- `agy`（Mac `~/.local/bin/agy`，Windows `%LOCALAPPDATA%\agy\bin\agy.exe`）有：`-p` 非交互、`--output-format json`、`--json-schema`、`--model`、`--effort`、`--print-timeout`、`--mode plan`、`--sandbox`、`--settings`（只对本次生效的设置）、`--disable-slash-commands`；**没有**"不留会话"的开关
- 用户的 Antigravity 设置是权限全开（`toolPermission: always-proceed`、桌面版 TURBO）

## 2. 必须做到

1. 整理时 Antigravity **不能执行命令、不能改文件、不能联网查东西**，只读输入、出 JSON。用户的全局权限是全开的，必须用本次调用自己的设置压住（`--settings`、`--mode`、`--sandbox` 等，实测哪种真的管用）
2. 整理调用产生的 Antigravity 会话**不能被 AgentKB 当成用户会话收进来再去整理**（会自己整理自己）。可选：调用后删掉（`agy conversations`）、放在排除目录、或收集时认出来跳过。设计里实测后定
3. 输出用 `--json-schema` 约束，校验和 Claude、Codex 走同一套 `validate`
4. 设置页"每日整理"多一个 Antigravity 选项，和另外两个一样有"测试"按钮；找不到 `agy` 时给出明确提示
5. 失败、超时、额度用完的处理和另外两个引擎一致

## 3. 步骤 1：调查 + 设计 `docs/agent-kb/P11-design.md` 【检查点】

- 用**合成的**测试文本（不要用真实会话）实测：上面第 2 节第 1、2 条怎么做到（给出命令行和实测结果：让它尝试执行一条命令、写一个文件，看是否被拦住）；`--json-schema` 是否严格；输出 JSON 的结构；耗时；模型和推理强度怎么选
- 改动清单、测试清单、要 leader 决定的事
- 写完提交推送 `origin/agent-kb`，**停下**

## 4. 注意

- 真实 `~/AgentKB` 只读；实测产生的 Antigravity 会话在报告里列出 ID，做完删掉（只删你自己产生的）
- 不改用户的 Antigravity 全局设置
