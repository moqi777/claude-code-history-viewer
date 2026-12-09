# 第 11 期验收：Antigravity 当整理引擎（0.9.2）

## 1. Mac 步骤 2（`ac7248a`、`327c296`，报告 `P11-report.md`，由 Mac 上的 Antigravity 执行）

- 7 项全过（vitest 1601、cargo test 1601 + 18）；主程序 SHA-256 `b878ef2d…2547`
- 防回流三重都实测过；3 个真实会话用 Antigravity 整理，9 条笔记全部通过校验，和 Codex 笔记质量基本持平，输入少约 29%

## 2. leader 独立核查（2026-12-09）

| 项 | 结果 |
|---|---|
| 包 | 哈希、签名一致，工作区干净 |
| 实现阶段的 5 个测试调用 | 真实库里 0 条，`~/.gemini/antigravity-cli/brain` 里 0 个残留 |
| 真实库副本升级后第一次收集 | ok、0 错误；自动排除的正好 14 个（`827d7f11` + 13 个 `agentkb-digest` 子会话），其余 Antigravity 会话、Claude 197、Codex 463 个可搜会话数不变 |

## 3. 待办

- [x] 2026-12-10 Mac 安装 0.9.2：签名通过、和包逐字节相同；收集 ok、0 错误；真实库自动排除 14 个自产会话；搜索正常。已删旧 App 和 `src-tauri/target`。用户已预先批准 Windows 测完全过后直接安装并切引擎
- [ ] Windows 步骤：合并、7 项、`PreToolUse` 钩子在 Windows 上的写法实测、打包、安装、整理引擎切到 Antigravity
