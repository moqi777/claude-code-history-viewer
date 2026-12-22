# 第 12 期验收：Cookie 整段脱敏 + `--kb-show --tail`（0.9.3）

## 1. Mac（`7e48fe2`，报告 `P12-report.md`，由 Codex 在后台执行）

- 7 项全过（vitest 1601、cargo test 1624）；主程序 SHA-256 `a4d80969…b571`
- 另改了两处测试环境：一个写死的测试日期过期了，一个 macOS 本机回环连接超时；都只动测试，leader 看过

## 2. leader 独立核查（2026-12-22，真实库副本，Claude/Codex/Antigravity 来源指向真实目录只读，做完已删副本和提取出的值）

| 项 | 升级前 | 升级后 |
|---|---:|---:|
| `messages` 里 `TSIGN.SESSION.*=` / `middle_session=` 后跟明文值的条数 | 39（29 个不同值） | 0 |
| `Cookie:` / `cookie=` 后跟明文的条数 | 129 | 0 |
| 升级前那 29 个值在 `messages.text` / `messages_fts` / `notes` 里的命中 | — / 4（真实库只读核对）/ — | 0 / 0 / 0 |

- 升级收集 ok、0 错误，36.8 秒（一次性迁移）
- 4 道常用搜索（关键词模式）：0.9.2 真实库和 0.9.3 副本的结果数、前 5 条完全相同
- `--tail 3` 在 5000+ 条消息的会话上正常，用法说明里写了 `--tail`

## 3. 待办

- [x] 2026-12-22 Mac 安装 0.9.3：签名通过、和包逐字节相同；收集 ok、0 错误；真实库 cookie 明文值 0、Cookie 头明文 0（`cookie_redaction_version=1`）；搜索正常。已删旧 App 和 `src-tauri/target`
- [ ] 用户在设置页更新三个 skill
- [ ] Windows：合并、7 项、Windows 写法实测、打包、安装（用户已预先批准测完直接装，第 5 节）
