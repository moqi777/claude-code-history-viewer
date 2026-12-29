# P13 报告 · 整理失败分类和重试（Mac 0.9.4）

2026-12-29，macOS 26.5.2 arm64，分支 `agent-kb`。执行 `git pull --ff-only origin agent-kb` 后基线为 `6dc65ca`。依据 [P13 任务书](P13-digest-retry.md) 实现。

## 失败怎么判断

`src-tauri/src/kb/digest/store.rs` 的 `FailureKind::from_error` 是唯一分类入口。沿用 P7.5 对未解决失败的判定，按来源和会话 ID 分组，取最后一次失败的 `last_error`。按 `finished_at` 倒序，同秒取较大的 `rowid`。不修改历史行，不迁移数据库。

| 分类 | 识别条件 | 自动整理 |
| --- | --- | --- |
| 内容问题 | 以 `invalid answer:` 开头的校验错误，包括 JSON 结构、证据区间、关键词长度等，或整条为 `the answer is not JSON` | 常规轮次三次失败后搁置，直到有新的可输入消息 |
| 环境问题 | 其余全部。包括路由、DNS、网络、登录、令牌、组织停用、超时、CLI 启动失败、未收到回答、空错误和未知错误 | 当轮用完三次机会后记失败，下轮可再选。连续 7 个本地自然日失败后搁置 |

- `digest/mod.rs`、`engine.rs` 复用原来的两种错误标记。保留轮内重试间隔 10 分钟。引擎明确识别的额度、认证和 CLI 配置错误仍按既有规则整轮暂停 1 小时，不扣会话次数。`--once` 仍只尝试一次。分类用于已落库的 `failed`，暂停中的 `pending` 不记为失败日。
- 用整理任务的时区偏移把失败时间转成本地日期，从最近一次失败往回算。同日多次只算一天，日期断开或中间遇到内容问题就停止。出现新可输入消息或整理游标覆盖所有可输入消息后，旧失败不再计入。仅新增 `tool_result` 不解除搁置。清理 60 轮以外的历史时保留含未解决失败的轮次，防止大量手动操作清掉搁置依据。解决后恢复正常清理。
- `digest/plan.rs` 和 `status.rs` 共用上述判断。等待重试的环境失败不受最近活跃天数限制，仍遵守安静期、消息门槛、排除规则和每日上限。“整理全部未整理的”和确认框估算均包含已搁置会话。
- `src/kb/types.ts` 接收后端的 `kind` 和 `held`。`digestFormat.ts`、`KbHome.tsx`、`KbDigestCard.tsx` 将首页摘要和展开卡片分成内容失败、等待重试、环境问题连续七天后暂停三项。列表保留原始脱敏原因和单条重试按钮，在环境问题下说明自动重试或暂停原因。`src/i18n/locales/{en,zh-CN,zh-TW,ja,ko}/kb.json` 已补齐文案。
- `src-tauri/src/kb/mod.rs`、`src/kb/branding.ts`、`src/kb/fixtures.ts` 均更新至 0.9.4。

## 验证

`digest/tests.rs` 和 `plan.rs` 用模拟 AI、可控时钟和旧格式记录验证分类。两个会话每次交替返回不同错误，第三次分别为进程失败和证据越界。次日已超出设定的 1 天活跃窗口，自动整理只处理前者，手动估算和执行均包含后者。另一个用例连续七天共调用 21 次，第八天自动调用 0 次，手动整理成功。覆盖本地午夜、同日多次、日期断开、新消息、历史清理和读时不改行。`KbDigestCard.test.tsx` 与 `digestFormat.test.ts` 验证摘要、详情、计数及重试入口。

所有检查和打包前均执行 `unset http_proxy https_proxy all_proxy HTTP_PROXY HTTPS_PROXY ALL_PROXY`。使用 Node 22.23.1、pnpm 10.13.1、Cargo 1.97.0。Rust 检查在 `src-tauri` 执行，设置 `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0`。

| 命令 | 最终结果 |
| --- | --- |
| `pnpm tsc --build .` | 通过 |
| `pnpm exec vitest run` | 150 个文件，1603 通过，0 失败 |
| `pnpm lint` | 通过 |
| `pnpm run i18n:validate` | 通过，基准 1990 键，保留已有疑似未翻译提示 |
| `cargo fmt --all -- --check` | 通过 |
| `cargo clippy --all-targets --all-features -- -D warnings` | 通过 |
| `cargo test -- --test-threads=1` | 1628 通过（库 1610、集成 18），16 忽略，0 失败 |

Clippy 首次发现冗余闭包，改用 `Iterator::collect` 后全量重跑通过。Vitest 有 jsdom 导航未实现的提示。仓库 i18n 校验脚本的命名空间列表未包含 `kb.json`，另用 Python 逐语言核对该文件，五份均为 555 个唯一键，键集和插值占位符完全一致。

## 真实库只读副本

2026-12-29 14:49:24（UTC+8）使用 SQLite `mode=ro` 在线备份 `~/AgentKB/kb.db` 到仓库外的临时目录。用 `rustc` 链接本次测试生成的项目库，对副本调用首页实际使用的 `digest::status::status`，按默认规则调用 `plan::candidates`，未调用 AI。副本主库文件读取前后 SHA-256 一致。

```text
0.9.4 total=107 environment=106 content=1 environment_held=0
Environment automatic=106 manual=106
Content automatic=0 manual=1
```

表中候选数只统计这 107 个会话，未套用每日轮次的数量上限。独立 SQL 核对，环境问题包括路由 84、令牌 13、组织停用 2、网络或超时 7。内容问题 1 个，为关键词超过 40 字。快照采集时后台正在补跑，与任务书最初 113 个相比，组织停用少 6 个。结果只代表上述时刻。

## Mac 交付

- `pnpm exec tauri build --bundles app` 通过，产物在 `src-tauri/target/release/bundle/macos/AgentKB.app`。Vite 提示部分模块同时静态和动态导入，部分分块超过 1000 kB。
- `codesign --verify --deep --strict` 通过，ad-hoc 签名，未公证。包内 `Contents/MacOS/AgentKB` 为 arm64，共 62,287,440 字节。
- 主程序 SHA-256 为 `658035365d2ab683a47ef6f024fc56e9eb380ef56b6970df561a1af9865244ec`。
- 包内程序执行 `--kb-skill-print`，Claude、Codex、Antigravity 三个目标均输出 `app 0.9.4 · template 8`。未安装应用或技能，未写入真实库。仓库外的临时副本、核验程序和日志均已删除。
