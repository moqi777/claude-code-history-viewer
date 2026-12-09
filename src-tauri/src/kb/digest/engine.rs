//! Running the user's own `claude -p` / `codex exec` / `agy` once, with
//! everything that could read files, run commands, reach the network or load
//! the user's setup switched off.
//!
//! The flags were measured on this machine (see `docs/agent-kb/P4-design.md`
//! §5, `p4-evidence/`, and `docs/agent-kb/P11-design.md`); the tests below pin
//! them so a refactor cannot quietly drop one. The session text goes in through
//! stdin, never argv, and stdin is always closed after writing: `codex exec`
//! and `agy --input-format text` wait for EOF forever.

use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use once_cell::sync::Lazy;
use regex::Regex;
use serde_json::Value;

pub const SYSTEM_PROMPT: &str = include_str!("prompt.txt");
const SCHEMA_CLAUDE: &str = include_str!("schema.json");
const SCHEMA_CODEX: &str = include_str!("schema-codex.json");

/// Marker prepended to Antigravity digest stdin so `discover.rs` and `db.rs`
/// can recognize and skip headless digest transcripts if collection races with
/// a digest run.
pub const ANTIGRAVITY_SENTINEL: &str = "<!-- agentkb-digest-internal -->";
/// Agent name used for headless Antigravity digest calls (`--agent`).
pub const ANTIGRAVITY_AGENT_NAME: &str = "agentkb-digest";
const ANTIGRAVITY_CLEANUP_TIMEOUT: Duration = Duration::from_secs(10);

/// First line of `prompt.txt`: matches legacy digest invocations that ran
/// before [`ANTIGRAVITY_SENTINEL`] existed.
pub fn digest_prompt_lead() -> &'static str {
    SYSTEM_PROMPT.lines().next().unwrap_or("")
}

/// True when the first user message text of an Antigravity conversation starts
/// with our internal digest sentinel or with the opening line of `prompt.txt`.
pub fn is_digest_user_text(text: &str) -> bool {
    let body = text
        .strip_prefix("<USER_REQUEST>\n")
        .or_else(|| text.strip_prefix("<USER_REQUEST>\r\n"))
        .unwrap_or(text);
    if let Some(rest) = body.strip_prefix(ANTIGRAVITY_SENTINEL) {
        if rest.is_empty() || rest.starts_with('\n') || rest.starts_with("\r\n") {
            return true;
        }
    }
    let lead = digest_prompt_lead();
    !lead.is_empty() && body.starts_with(lead)
}
const ANTIGRAVITY_DENY_MATCHER: &str = "call_mcp_tool|list_resources|read_resource|manage_task|run_command|write_file|edit_file|read_file|search_web|read_url_content|invoke_subagent|define_subagent|send_message|manage_subagents|schedule|run_workflow|browser_.*|mcp_.*|generate_image|ask_question|delete_knowledge|notebook_.*|sed_file|find_by_name|grep_search|list_dir|view_file|write_to_file|replace_file_content|multi_replace_file_content|open_browser_url|read_browser_page|click_browser_pixel|execute_browser_javascript|capture_browser_.*|list_browser_pages|send_command_input|command_status|search_marketplace|list_plugin_accounts";

/// One call is given this long before its whole process group is killed.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(600);
/// Single-call spending guard. Only meaningful for pay-per-use API accounts;
/// on a subscription the per-round session cap is what limits usage.
const CLAUDE_MAX_BUDGET_USD: &str = "2";

const STDOUT_CAP: usize = 32 * 1024 * 1024;
const STDERR_CAP: usize = 64 * 1024;
const POLL: Duration = Duration::from_millis(40);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Engine {
    Claude,
    Codex,
    Antigravity,
}

impl Engine {
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "claude" => Some(Self::Claude),
            "codex" => Some(Self::Codex),
            "antigravity" => Some(Self::Antigravity),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Antigravity => "antigravity",
        }
    }

    /// Executable base name on disk (`agy` for Antigravity).
    pub const fn cli_name(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Antigravity => "agy",
        }
    }
}

/// Why a call produced no usable answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// Usage limit reached: wait and retry later, without counting a failure.
    Quota(String),
    /// Not logged in / key rejected: same handling as quota.
    Auth(String),
    /// The CLI cannot be found or started.
    Config(String),
    /// Our own deadline expired.
    Timeout,
    /// The caller asked to stop.
    Cancelled,
    /// Anything else: counted against the session's three attempts.
    Other(String),
}

impl Failure {
    pub fn message(&self) -> String {
        match self {
            Self::Quota(m) | Self::Auth(m) | Self::Config(m) | Self::Other(m) => m.clone(),
            Self::Timeout => "the AI did not answer in time".to_string(),
            Self::Cancelled => "cancelled".to_string(),
        }
    }

    /// Short machine name, shown in the UI and stored in `meta`.
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Quota(_) => "quota",
            Self::Auth(_) => "auth",
            Self::Config(_) => "config",
            Self::Timeout => "timeout",
            Self::Cancelled => "cancelled",
            Self::Other(_) => "failed",
        }
    }

    /// Failures that say nothing about the session itself: retry later, and
    /// do not use up one of its attempts.
    pub const fn is_environmental(&self) -> bool {
        matches!(
            self,
            Self::Quota(_) | Self::Auth(_) | Self::Config(_) | Self::Cancelled
        )
    }
}

pub struct Call<'a> {
    pub engine: Engine,
    pub cli: &'a Path,
    /// Empty = the CLI's default model.
    pub model: &'a str,
    /// Codex (`model_reasoning_effort`) or Antigravity (`--effort`); empty = its default.
    pub reasoning: &'a str,
    pub work_dir: &'a Path,
    /// Antigravity root (`~/.gemini` or configured override) for cleaning up
    /// headless digest transcripts; ignored by Claude and Codex.
    pub antigravity_root: Option<&'a Path>,
    pub system_prompt: &'a str,
    pub input: &'a str,
    pub timeout: Duration,
    pub cancel: &'a AtomicBool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Reply {
    /// The answer's JSON text (`{"entries":[…]}`), not yet validated.
    pub answer: String,
    pub input_tokens: u64,
    pub output_tokens: u64,
    /// The model that answered, when the CLI says so.
    pub model: Option<String>,
    pub duration_ms: u64,
    /// List-price cost of the call and the number of model turns it took, when
    /// the CLI reports them (Claude does). Logged, never used for decisions:
    /// on a subscription nothing is charged per call.
    pub cost_usd: Option<f64>,
    pub turns: Option<u64>,
}

// ---------------------------------------------------------------------------
// Command lines
// ---------------------------------------------------------------------------

pub fn claude_args(model: &str, system_prompt: &str) -> Vec<OsString> {
    let mut args: Vec<OsString> = [
        "-p",
        "--no-session-persistence",
        "--safe-mode",
        "--tools",
        "",
        "--strict-mcp-config",
        "--mcp-config",
        r#"{"mcpServers":{}}"#,
        "--disable-slash-commands",
        "--setting-sources",
        "",
        "--system-prompt",
    ]
    .into_iter()
    .map(OsString::from)
    .collect();
    args.push(system_prompt.into());
    args.extend(
        [
            "--output-format",
            "json",
            "--json-schema",
            SCHEMA_CLAUDE.trim(),
            "--max-budget-usd",
            CLAUDE_MAX_BUDGET_USD,
        ]
        .map(OsString::from),
    );
    if !model.is_empty() {
        args.extend(["--model".into(), model.into()]);
    }
    args
}

pub fn codex_args(
    model: &str,
    reasoning: &str,
    work_dir: &Path,
    schema_file: &Path,
    out_file: &Path,
) -> Vec<OsString> {
    let mut args: Vec<OsString> = [
        "exec",
        "--ephemeral",
        "--skip-git-repo-check",
        "--ignore-user-config",
        "--ignore-rules",
        "-s",
        "read-only",
    ]
    .into_iter()
    .map(OsString::from)
    .collect();
    for feature in [
        "shell_tool",
        "unified_exec",
        "apps",
        "plugins",
        "browser_use",
        "computer_use",
        "multi_agent",
        "image_generation",
        "view_image",
        "skill_search",
        "hooks",
        "goals",
        "code_mode_host",
        "sleep_tool",
        "tool_suggest",
        "shell_snapshot",
    ] {
        args.extend(["--disable".into(), feature.into()]);
    }
    for setting in [
        r#"web_search="disabled""#,
        "mcp_servers={}",
        "skills.include_instructions=false",
    ] {
        args.extend(["-c".into(), setting.into()]);
    }
    if !reasoning.is_empty() {
        args.extend([
            "-c".into(),
            format!("model_reasoning_effort=\"{reasoning}\"").into(),
        ]);
    }
    args.extend([
        "--json".into(),
        "--output-schema".into(),
        schema_file.into(),
    ]);
    args.extend(["-o".into(), out_file.into()]);
    if !model.is_empty() {
        args.extend(["-m".into(), model.into()]);
    }
    args.extend(["-C".into(), work_dir.into(), "-".into()]);
    args
}

pub fn antigravity_args(
    model: &str,
    effort: &str,
    schema_file: &Path,
    settings_file: &Path,
    timeout: Duration,
) -> Vec<OsString> {
    let mut args: Vec<OsString> = [
        "--input-format",
        "text",
        "--output-format",
        "stream-json",
        "--json-schema",
    ]
    .into_iter()
    .map(OsString::from)
    .collect();
    args.push(schema_file.into());
    args.extend(
        [
            "--agent",
            ANTIGRAVITY_AGENT_NAME,
            "--sandbox",
            "--disable-slash-commands",
            "--settings",
        ]
        .map(OsString::from),
    );
    args.push(settings_file.into());
    args.extend([
        "--print-timeout".into(),
        format!("{}s", timeout.as_secs().max(1)).into(),
    ]);
    if !model.is_empty() {
        args.extend(["--model".into(), model.into()]);
    } else if !effort.is_empty() {
        args.extend(["--effort".into(), effort.into()]);
    }
    args
}

fn antigravity_settings_json() -> String {
    serde_json::json!({
        "agentMode": "",
        "toolPermission": "strict",
        "artifactReviewPolicy": "asks-for-review",
        "allowNonWorkspaceAccess": false,
        "enableTerminalSandbox": true,
        "disableSlashCommands": true,
        "notifications": false,
        "showFeedbackSurvey": false,
        "statusLine": { "enabled": false },
        "title": { "enabled": false },
        "permissions": {
            "allow": [],
            "ask": [],
            "deny": [
                "command(*)",
                "read_file(*)",
                "write_file(*)",
                "read_url(*)",
                "execute_url(*)",
                "download_url(*)",
                "mcp(*)"
            ]
        }
    })
    .to_string()
}

fn antigravity_agent_markdown(system_prompt: &str) -> String {
    format!(
        concat!(
            "---\n",
            "name: {agent}\n",
            "description: Read-only JSON digest generator for AgentKB with no side-effect tools.\n",
            "tools:\n",
            "  - finish\n",
            "mainAgent: true\n",
            "subagent: false\n",
            "commandExecutionPolicy: off\n",
            "---\n",
            "{prompt}\n\n",
            "Ignore an initial `{sentinel}` marker line at the start of the user input.\n",
            "When submitting your final structured JSON result, call the finish tool directly on the first turn without first printing the JSON as plain text.\n",
        ),
        agent = ANTIGRAVITY_AGENT_NAME,
        prompt = system_prompt,
        sentinel = ANTIGRAVITY_SENTINEL,
    )
}

fn antigravity_hooks_json() -> String {
    #[cfg(windows)]
    let command = r#"cmd /c echo {"decision":"deny","reason":"All tools are disabled during AgentKB digest"}"#;
    #[cfg(not(windows))]
    let command = r#"printf '%s\n' '{"decision":"deny","reason":"All tools are disabled during AgentKB digest"}'"#;
    serde_json::json!({
        "agentkb-digest-deny-all": {
            "PreToolUse": [
                {
                    "matcher": ANTIGRAVITY_DENY_MATCHER,
                    "hooks": [
                        {
                            "type": "command",
                            "command": command,
                            "timeout": 5
                        }
                    ]
                }
            ]
        }
    })
    .to_string()
}

fn write_if_changed(path: &Path, content: &str) -> Result<(), Failure> {
    if let Ok(existing) = std::fs::read_to_string(path) {
        if existing == content {
            return Ok(());
        }
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| Failure::Config(format!("cannot create {}: {e}", parent.display())))?;
    }
    std::fs::write(path, content)
        .map_err(|e| Failure::Config(format!("cannot write {}: {e}", path.display())))
}

/// Ensure the workspace-local agent definition (whitelisting only `finish`) and
/// `PreToolUse` deny-all hook exist in `work_dir/.agents/`.
pub fn antigravity_prepare_work_dir(work_dir: &Path, system_prompt: &str) -> Result<(), Failure> {
    let agent_path = work_dir
        .join(".agents")
        .join("agents")
        .join(ANTIGRAVITY_AGENT_NAME)
        .join("agent.md");
    write_if_changed(&agent_path, &antigravity_agent_markdown(system_prompt))?;
    let hooks_path = work_dir.join(".agents").join("hooks.json");
    write_if_changed(&hooks_path, &antigravity_hooks_json())
}

/// `<cli> --version`, first line: recorded in each note. Not an AI call.
pub fn cli_version(engine: Engine, cli: &Path) -> String {
    let Ok(mut command) = cli_command(engine, cli) else {
        return "unknown".into();
    };
    crate::kb::platform::no_window(&mut command);
    command
        .arg("--version")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .and_then(|text| {
            text.split_whitespace()
                .find(|w| w.chars().next().is_some_and(|c| c.is_ascii_digit()))
                .map(str::to_string)
        })
        .unwrap_or_else(|| "unknown".to_string())
}

/// npm's Windows shim goes through cmd.exe, which cannot carry our multiline
/// prompts safely. Use the package's declared bin directly, preserving argv.
#[cfg_attr(not(windows), allow(clippy::unnecessary_wraps))]
fn cli_command(engine: Engine, cli: &Path) -> Result<Command, Failure> {
    #[cfg(windows)]
    if cli
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("cmd"))
    {
        let failure = |detail: &str| {
            Failure::Config(format!(
            "cannot resolve npm launcher {}: {detail}; reinstall the CLI or select its executable in Settings",
            cli.display()
        ))
        };
        let prefix = cli.parent().ok_or_else(|| failure("missing parent"))?;
        let package = prefix.join("node_modules").join(match engine {
            Engine::Claude => "@anthropic-ai/claude-code",
            Engine::Codex => "@openai/codex",
            Engine::Antigravity => {
                return Err(failure(
                    "Antigravity CLI is a native agy.exe executable, not an npm .cmd launcher",
                ))
            }
        });
        let metadata: Value = std::fs::read(package.join("package.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .ok_or_else(|| failure("package.json is missing or invalid"))?;
        let bin = metadata
            .get("bin")
            .and_then(|bin| {
                bin.as_str()
                    .or_else(|| bin.get(engine.as_str()).and_then(Value::as_str))
            })
            .ok_or_else(|| failure("package has no matching bin"))?;
        let relative = Path::new(bin);
        if relative.is_absolute()
            || relative.components().any(|c| {
                !matches!(
                    c,
                    std::path::Component::Normal(_) | std::path::Component::CurDir
                )
            })
        {
            return Err(failure("bin must be inside the npm package"));
        }
        let entry = package.join(relative);
        if !entry.is_file() {
            return Err(failure("package bin does not exist"));
        }
        if entry
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
        {
            return Ok(Command::new(entry));
        }
        if !entry.extension().is_some_and(|ext| {
            ["js", "cjs", "mjs"]
                .iter()
                .any(|kind| ext.eq_ignore_ascii_case(kind))
        }) {
            return Err(failure("unsupported package bin type"));
        }
        let node = std::iter::once(prefix.join("node.exe"))
            .chain(std::env::var_os("PATH").into_iter().flat_map(|path| {
                std::env::split_paths(&path)
                    .map(|dir| dir.join("node.exe"))
                    .collect::<Vec<_>>()
            }))
            .find(|path| path.is_file())
            .ok_or_else(|| failure("node.exe not found"))?;
        let mut command = Command::new(node);
        command.arg(entry);
        return Ok(command);
    }
    #[cfg(not(windows))]
    let _ = engine;
    Ok(Command::new(cli))
}

// ---------------------------------------------------------------------------
// Finding the CLI
// ---------------------------------------------------------------------------

/// The configured path when it exists, else the usual install places. A
/// background task has an empty `PATH`, so a bare name is not enough.
pub fn resolve_cli(engine: Engine, configured: Option<&Path>) -> Result<PathBuf, Failure> {
    if let Some(path) = configured {
        return if path.is_file() {
            Ok(path.to_path_buf())
        } else {
            Err(Failure::Config(format!(
                "{} not found at {}; open Settings and test again",
                engine.cli_name(),
                path.display()
            )))
        };
    }
    candidate_paths(engine)
        .into_iter()
        .find(|p| p.is_file())
        .ok_or_else(|| {
            Failure::Config(format!(
                "cannot find the {} command; open Settings and test again",
                engine.cli_name()
            ))
        })
}

/// Ask the user's login shell where the command is, the way a terminal
/// would: the only way to see a `PATH` that a launchd job does not have. Used
/// by the settings page only (it runs the user's shell start-up files), with
/// a short deadline; the result is stored as an absolute path.
pub fn find_via_login_shell(engine: Engine) -> Option<PathBuf> {
    #[cfg(windows)]
    {
        candidate_paths(engine).into_iter().find(|p| p.is_file())
    }
    #[cfg(not(windows))]
    {
        let shell = std::env::var_os("SHELL")
            .map(PathBuf::from)
            .filter(|p| p.is_file())
            .unwrap_or_else(|| PathBuf::from("/bin/zsh"));
        let mut child = Command::new(shell)
            .args(["-lic", &format!("command -v {}", engine.cli_name())])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let mut out = child.stdout.take()?;
        let reader = std::thread::spawn(move || read_capped(&mut out, 64 * 1024));
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            match child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if Instant::now() < deadline => std::thread::sleep(POLL),
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
            }
        }
        let text = String::from_utf8_lossy(&reader.join().ok()?).into_owned();
        text.lines()
            .map(str::trim)
            .rev()
            .find(|l| l.starts_with('/') && Path::new(l).is_file())
            .map(PathBuf::from)
    }
}

/// Places a CLI is usually installed, in order.
pub fn candidate_paths(engine: Engine) -> Vec<PathBuf> {
    let name = engine.cli_name();
    let mut out = Vec::new();
    #[cfg(windows)]
    {
        if engine == Engine::Antigravity {
            if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA") {
                out.push(
                    PathBuf::from(local_app_data)
                        .join("agy")
                        .join("bin")
                        .join("agy.exe"),
                );
            }
            if let Some(home) = crate::utils::home_dir() {
                out.push(home.join(".local/bin").join("agy.exe"));
            }
            if let Some(path) = std::env::var_os("PATH") {
                for dir in std::env::split_paths(&path) {
                    out.push(dir.join("agy.exe"));
                }
            }
            return out;
        }
        if let Some(home) = crate::utils::home_dir() {
            let local = home.join(".local/bin");
            out.push(local.join(format!("{name}.exe")));
            out.push(local.join(format!("{name}.cmd")));
            if engine == Engine::Claude {
                out.push(home.join(".claude/local/claude.exe"));
                out.push(home.join(".claude/local/claude.cmd"));
            }
            let npm = std::env::var_os("APPDATA")
                .map(PathBuf::from)
                .map(|p| p.join("npm"));
            if let Some(npm) = npm {
                out.push(npm.join(format!("{name}.exe")));
                out.push(npm.join(format!("{name}.cmd")));
            }
        }
        if let Some(path) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&path) {
                out.push(dir.join(format!("{name}.exe")));
                out.push(dir.join(format!("{name}.cmd")));
            }
        }
        out
    }
    #[cfg(not(windows))]
    {
        if let Some(home) = crate::utils::home_dir() {
            out.push(home.join(".local/bin").join(name));
            if engine == Engine::Claude {
                out.push(home.join(".claude/local").join(name));
            }
            if engine != Engine::Antigravity {
                out.push(home.join(".npm-global/bin").join(name));
            }
        }
        for dir in ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"] {
            out.push(Path::new(dir).join(name));
        }
        if let Some(path) = std::env::var_os("PATH") {
            out.extend(std::env::split_paths(&path).map(|d| d.join(name)));
        }
        out
    }
}

#[cfg(all(test, windows))]
#[test]
#[serial_test::serial]
fn windows_candidates_never_include_extensionless_npm_shell_scripts() {
    let root = tempfile::tempdir().unwrap();
    std::env::set_var("CCHV_TEST_HOME", root.path());
    for engine in [Engine::Claude, Engine::Codex] {
        let paths = candidate_paths(engine);
        assert_ne!(paths.len(), 0);
        assert!(paths
            .iter()
            .all(|p| matches!(p.extension().and_then(|s| s.to_str()), Some("exe" | "cmd"))));
        assert_eq!(paths[0].extension().unwrap(), "exe");
    }
}

// ---------------------------------------------------------------------------
// Running
// ---------------------------------------------------------------------------

pub fn run(call: &Call<'_>) -> Result<Reply, Failure> {
    std::fs::create_dir_all(call.work_dir)
        .map_err(|e| Failure::Config(format!("cannot create {}: {e}", call.work_dir.display())))?;
    let started = Instant::now();
    let mut scratch = Scratch::default();
    let mut last_file: Option<PathBuf> = None;
    let (args, stdin_text) = match call.engine {
        Engine::Claude => (
            claude_args(call.model, call.system_prompt),
            call.input.to_string(),
        ),
        Engine::Codex => {
            let schema = scratch.file(call.work_dir, "schema", SCHEMA_CODEX)?;
            let out = scratch.reserve(call.work_dir, "last");
            let args = codex_args(call.model, call.reasoning, call.work_dir, &schema, &out);
            last_file = Some(out);
            (
                args,
                // Codex has no system-prompt option: the instructions lead the input.
                format!("{}\n\n{}", call.system_prompt, call.input),
            )
        }
        Engine::Antigravity => {
            antigravity_prepare_work_dir(call.work_dir, call.system_prompt)?;
            let schema = scratch.file(call.work_dir, "schema", SCHEMA_CLAUDE)?;
            let settings = scratch.file(call.work_dir, "settings", &antigravity_settings_json())?;
            let args =
                antigravity_args(call.model, call.reasoning, &schema, &settings, call.timeout);
            (args, format!("{ANTIGRAVITY_SENTINEL}\n{}", call.input))
        }
    };
    let output = match spawn_and_wait(call, &args, stdin_text)? {
        WaitOutcome::Exited(output) => {
            if call.engine == Engine::Antigravity {
                cleanup_antigravity_conversation(call.cli, call.antigravity_root, &output.stdout);
            }
            output
        }
        WaitOutcome::Aborted { failure, stdout } => {
            if call.engine == Engine::Antigravity {
                cleanup_antigravity_conversation(call.cli, call.antigravity_root, &stdout);
            }
            return Err(failure);
        }
    };
    let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let mut reply = match call.engine {
        Engine::Claude => parse_claude(&output)?,
        Engine::Codex => {
            let last = last_file.and_then(|p| std::fs::read_to_string(p).ok());
            parse_codex(&output, last.as_deref())?
        }
        Engine::Antigravity => parse_antigravity(&output)?,
    };
    reply.duration_ms = duration_ms;
    Ok(reply)
}

/// Temp files in the working directory, removed on drop.
#[derive(Default)]
struct Scratch {
    paths: Vec<PathBuf>,
}

impl Scratch {
    fn reserve(&mut self, dir: &Path, stem: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos());
        let path = dir.join(format!(".{stem}-{}-{nanos}", std::process::id()));
        self.paths.push(path.clone());
        path
    }

    fn file(&mut self, dir: &Path, stem: &str, content: &str) -> Result<PathBuf, Failure> {
        let path = self.reserve(dir, stem);
        std::fs::write(&path, content)
            .map_err(|e| Failure::Config(format!("cannot write {}: {e}", path.display())))?;
        Ok(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        for path in &self.paths {
            let _ = std::fs::remove_file(path);
        }
    }
}

struct Output {
    stdout: String,
    stderr: String,
    success: bool,
}

enum WaitOutcome {
    Exited(Output),
    Aborted { failure: Failure, stdout: String },
}

fn read_capped(mut source: impl Read, cap: usize) -> Vec<u8> {
    let mut data = Vec::new();
    let mut buf = [0u8; 16 * 1024];
    while let Ok(n) = source.read(&mut buf) {
        if n == 0 {
            break;
        }
        // Keep reading past the cap so the child never blocks on a full pipe.
        if data.len() < cap {
            data.extend_from_slice(&buf[..n.min(cap - data.len())]);
        }
    }
    data
}

#[allow(unsafe_code)] // `kill(2)` on our own child's process group
fn kill_group(child: &mut std::process::Child) {
    #[cfg(unix)]
    {
        if let Ok(pid) = i32::try_from(child.id()) {
            // SAFETY: plain syscall on the pid of our own child, which leads its
            // own process group (see `process_group(0)` below).
            unsafe {
                libc::kill(-pid, libc::SIGKILL);
            }
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn spawn_and_wait(
    call: &Call<'_>,
    args: &[OsString],
    stdin_text: String,
) -> Result<WaitOutcome, Failure> {
    let mut command = cli_command(call.engine, call.cli)?;
    command
        .args(args)
        .current_dir(call.work_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // Its own process group, so a timeout or a cancel takes the CLI's own
    // helper processes down with it and nothing is left running.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    crate::kb::platform::no_window(&mut command);
    let mut child = command
        .spawn()
        .map_err(|e| Failure::Config(format!("cannot start {}: {e}", call.cli.display())))?;

    let mut stdin = child.stdin.take();
    let writer = std::thread::spawn(move || {
        if let Some(mut pipe) = stdin.take() {
            // A CLI that exits early closes the pipe; its exit status tells the story.
            let _ = pipe.write_all(stdin_text.as_bytes());
        }
        // Dropping the pipe is what sends EOF.
    });
    let stdout = child
        .stdout
        .take()
        .map(|s| std::thread::spawn(move || read_capped(s, STDOUT_CAP)));
    let stderr = child
        .stderr
        .take()
        .map(|s| std::thread::spawn(move || read_capped(s, STDERR_CAP)));

    let text = |handle: Option<std::thread::JoinHandle<Vec<u8>>>| {
        handle
            .and_then(|h| h.join().ok())
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
            .unwrap_or_default()
    };

    let deadline = Instant::now() + call.timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(e) => {
                kill_group(&mut child);
                let _ = writer.join();
                let partial_stdout = text(stdout);
                let _ = text(stderr);
                return Ok(WaitOutcome::Aborted {
                    failure: Failure::Other(format!("cannot wait for the AI process: {e}")),
                    stdout: partial_stdout,
                });
            }
        }
        if call.cancel.load(Ordering::SeqCst) {
            kill_group(&mut child);
            let _ = writer.join();
            let partial_stdout = text(stdout);
            let _ = text(stderr);
            return Ok(WaitOutcome::Aborted {
                failure: Failure::Cancelled,
                stdout: partial_stdout,
            });
        }
        if Instant::now() >= deadline {
            kill_group(&mut child);
            let _ = writer.join();
            let partial_stdout = text(stdout);
            let _ = text(stderr);
            return Ok(WaitOutcome::Aborted {
                failure: Failure::Timeout,
                stdout: partial_stdout,
            });
        }
        std::thread::sleep(POLL);
    };
    let _ = writer.join();
    Ok(WaitOutcome::Exited(Output {
        stdout: text(stdout),
        stderr: text(stderr),
        success: status.success(),
    }))
}

/// Extract the conversation id from `agy --output-format stream-json`'s `init`
/// event only. Never falls back to other lines: if `init` was not observed,
/// cleanup refuses to delete anything.
pub fn antigravity_init_conversation_id(stdout: &str) -> Option<String> {
    stdout.lines().find_map(|line| {
        let value: Value = serde_json::from_str(line).ok()?;
        if value.get("event").and_then(Value::as_str) != Some("init") {
            return None;
        }
        value
            .get("conversation_id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .map(str::to_string)
    })
}

/// Clean up a single headless Antigravity digest conversation:
/// 1. Run `agy conversations clean -y <id>` (removes `.db` & `conversation_summaries.db` row).
/// 2. Safely remove `<antigravity_root>/antigravity-cli/brain/<id>` (and optional
///    `annotations/<id>.pbtxt`) after verifying id safety, parent name, and no symlinks.
fn cleanup_antigravity_conversation(cli: &Path, antigravity_root: Option<&Path>, stdout: &str) {
    let Some(id) = antigravity_init_conversation_id(stdout) else {
        eprintln!("warning: antigravity digest cleanup skipped: no conversation_id in init event");
        return;
    };
    if !crate::kb::paths::is_safe_id(&id) {
        eprintln!("warning: antigravity digest cleanup skipped: unsafe conversation_id");
        return;
    }
    run_antigravity_cli_clean(cli, &id);
    let Some(root) = antigravity_root else {
        eprintln!(
            "warning: antigravity digest cleanup skipped brain removal for {id}: antigravity root not set"
        );
        return;
    };
    remove_antigravity_brain(root, &id);
}

fn run_antigravity_cli_clean(cli: &Path, id: &str) {
    let Ok(mut command) = cli_command(Engine::Antigravity, cli) else {
        return;
    };
    command
        .args(["conversations", "clean", "-y", id])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    crate::kb::platform::no_window(&mut command);
    let Ok(mut child) = command.spawn() else {
        eprintln!("warning: failed to start agy conversations clean for {id}");
        return;
    };
    let deadline = Instant::now() + ANTIGRAVITY_CLEANUP_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(POLL),
            _ => {
                kill_group(&mut child);
                eprintln!("warning: agy conversations clean timed out for {id}");
                return;
            }
        }
    }
}

fn remove_antigravity_brain(root: &Path, id: &str) {
    use crate::kb::paths::is_link_or_junction;
    use crate::providers::antigravity_steps::BRAIN_DIR;

    let store = root.join("antigravity-cli");
    let brain = store.join(BRAIN_DIR);
    let target = brain.join(id);
    if [&root.to_path_buf(), &store, &brain, &target]
        .iter()
        .any(|p| is_link_or_junction(p))
    {
        eprintln!(
            "warning: antigravity digest cleanup refused symlink path for {id}: {}",
            target.display()
        );
        return;
    }
    if target.parent() != Some(brain.as_path())
        || brain.file_name() != Some(std::ffi::OsStr::new(BRAIN_DIR))
    {
        return;
    }
    if let Ok(meta) = std::fs::symlink_metadata(&target) {
        if meta.file_type().is_dir() {
            if let Err(e) = std::fs::remove_dir_all(&target) {
                eprintln!(
                    "warning: failed to remove antigravity digest brain {}: {e}",
                    target.display()
                );
            }
        }
    }
    let annotations = store.join("annotations");
    let pbtxt = annotations.join(format!("{id}.pbtxt"));
    if !is_link_or_junction(&annotations)
        && !is_link_or_junction(&pbtxt)
        && pbtxt.parent() == Some(annotations.as_path())
        && annotations.file_name() == Some(std::ffi::OsStr::new("annotations"))
    {
        if let Ok(meta) = std::fs::symlink_metadata(&pbtxt) {
            if meta.file_type().is_file() {
                let _ = std::fs::remove_file(&pbtxt);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Reading the answers
// ---------------------------------------------------------------------------

static QUOTA: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"(?i)hit your .{0,40}limit|usage limit|session limit|rate[ _-]?limit|credit balance|quota|too many requests|resource[_ ]exhausted",
    )
    .expect("valid quota regex")
});
static AUTH: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"(?i)not logged in|please (?:run )?/?log ?in|log in again|invalid api key|authentication|unauthori[sz]ed|unauthenticated|forbidden|expired token|\blogin\b",
    )
    .expect("valid auth regex")
});

/// Sort an error report into [`Failure`]s. `status` is the HTTP status when
/// the CLI gives one.
pub fn classify(status: Option<u64>, text: &str) -> Failure {
    let shown = clip(text, 300);
    if status == Some(429) || QUOTA.is_match(text) {
        Failure::Quota(shown)
    } else if matches!(status, Some(401 | 403)) || AUTH.is_match(text) {
        Failure::Auth(shown)
    } else {
        Failure::Other(shown)
    }
}

fn clip(text: &str, max_chars: usize) -> String {
    let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    flat.chars().take(max_chars).collect()
}

fn token_count(usage: &Value, keys: &[&str]) -> u64 {
    keys.iter()
        .filter_map(|k| usage.get(*k).and_then(Value::as_u64))
        .sum()
}

fn parse_claude(output: &Output) -> Result<Reply, Failure> {
    let Ok(value) = serde_json::from_str::<Value>(output.stdout.trim()) else {
        let detail = if output.stderr.trim().is_empty() {
            &output.stdout
        } else {
            &output.stderr
        };
        return Err(if output.success {
            Failure::Other("the answer is not JSON".to_string())
        } else {
            classify(None, detail)
        });
    };
    if value.get("is_error").and_then(Value::as_bool) == Some(true) || !output.success {
        let status = value.get("api_error_status").and_then(Value::as_u64);
        let text = value
            .get("result")
            .and_then(Value::as_str)
            .map_or_else(|| output.stderr.clone(), str::to_string);
        return Err(classify(status, &text));
    }
    let answer = match value.get("structured_output") {
        Some(structured) if !structured.is_null() => structured.to_string(),
        _ => value
            .get("result")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
    };
    let usage = value.get("usage").cloned().unwrap_or(Value::Null);
    Ok(Reply {
        answer,
        input_tokens: token_count(
            &usage,
            &[
                "input_tokens",
                "cache_creation_input_tokens",
                "cache_read_input_tokens",
            ],
        ),
        output_tokens: token_count(&usage, &["output_tokens"]),
        model: value
            .get("modelUsage")
            .and_then(Value::as_object)
            .and_then(|m| m.keys().next().cloned()),
        duration_ms: 0,
        cost_usd: value.get("total_cost_usd").and_then(Value::as_f64),
        turns: value.get("num_turns").and_then(Value::as_u64),
    })
}

fn parse_codex(output: &Output, last_message: Option<&str>) -> Result<Reply, Failure> {
    let mut usage = Value::Null;
    let mut failure: Option<String> = None;
    let mut completed = false;
    let mut turn_failed = false;
    let mut last_agent_text: Option<String> = None;
    for line in output.stdout.lines() {
        let Ok(event) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        match event.get("type").and_then(Value::as_str) {
            Some("turn.completed") => {
                usage = event.get("usage").cloned().unwrap_or(Value::Null);
                completed = true;
            }
            Some("turn.failed") => {
                turn_failed = true;
                failure = Some(
                    event
                        .pointer("/error/message")
                        .and_then(Value::as_str)
                        .unwrap_or("turn failed")
                        .to_string(),
                );
            }
            Some("error") if failure.is_none() => {
                failure = event
                    .get("message")
                    .and_then(Value::as_str)
                    .map(str::to_string);
            }
            Some("item.completed") => {
                if let Some(text) =
                    event
                        .pointer("/item/text")
                        .and_then(Value::as_str)
                        .filter(|_| {
                            event.pointer("/item/type").and_then(Value::as_str)
                                == Some("agent_message")
                        })
                {
                    last_agent_text = Some(text.to_string());
                }
            }
            _ => {}
        }
    }
    // `error` also carries transient reconnect notices. A completed turn with
    // a successful exit supersedes those notices, but never a terminal failure.
    if turn_failed || !completed || !output.success {
        if let Some(message) = failure {
            return Err(codex_failure(&message));
        }
    }
    if !output.success {
        let detail = if output.stderr.trim().is_empty() {
            "the AI process failed"
        } else {
            &output.stderr
        };
        return Err(codex_failure(detail));
    }
    let answer = last_message
        .map(str::to_string)
        .filter(|t| !t.trim().is_empty())
        .or(last_agent_text)
        .ok_or_else(|| Failure::Other("the AI returned no answer".to_string()))?;
    Ok(Reply {
        answer,
        input_tokens: token_count(&usage, &["input_tokens"]),
        output_tokens: token_count(&usage, &["output_tokens", "reasoning_output_tokens"]),
        model: None,
        duration_ms: 0,
        cost_usd: None,
        turns: None,
    })
}

fn codex_failure(message: &str) -> Failure {
    let lower = message.to_ascii_lowercase();
    if lower.contains("workspace routing discovery failed")
        || lower.contains("workspace routing discovery timed out")
    {
        Failure::Other(format!(
            "Codex 工作区路由连接失败或超时。请检查网络/代理，在 Codex 中确认当前工作区可用，再到每日整理设置点“测试”后重试。原始错误：{}",
            clip(message, 120)
        ))
    } else {
        classify(status_in(message), message)
    }
}

/// `"status": 429` inside an error message that is itself JSON text.
fn status_in(message: &str) -> Option<u64> {
    static STATUS: Lazy<Regex> =
        Lazy::new(|| Regex::new(r#""status"\s*:\s*(\d{3})"#).expect("valid status regex"));
    STATUS.captures(message).and_then(|c| c[1].parse().ok())
}

fn parse_agy_error(stderr: &str) -> Option<Value> {
    stderr.lines().find_map(|line| {
        let rest = line.trim().strip_prefix("AGY_ERROR:")?.trim();
        serde_json::from_str::<Value>(rest).ok()
    })
}

fn classify_antigravity_error(agy_error: Option<&Value>, detail: &str) -> Failure {
    if let Some(err) = agy_error {
        let status = err.get("status").and_then(Value::as_str);
        let reason = err.get("reason").and_then(Value::as_str);
        if status == Some("DEADLINE_EXCEEDED") || reason == Some("print_timeout") {
            return Failure::Timeout;
        }
        if status == Some("RESOURCE_EXHAUSTED") {
            return Failure::Quota(clip(detail, 300));
        }
        if status == Some("UNAUTHENTICATED") {
            return Failure::Auth(clip(detail, 300));
        }
    }
    classify(status_in(detail), detail)
}

fn parse_antigravity(output: &Output) -> Result<Reply, Failure> {
    let agy_error = parse_agy_error(&output.stderr);
    let mut init_model: Option<String> = None;
    let mut result_obj: Option<Value> = None;

    for line in output.stdout.lines() {
        let Ok(event) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        match event.get("event").and_then(Value::as_str) {
            Some("init") => {
                if let Some(model) = event
                    .pointer("/init/model")
                    .and_then(Value::as_str)
                    .filter(|m| !m.is_empty())
                {
                    init_model = Some(model.to_string());
                }
            }
            Some("result") => {
                if let Some(res) = event.get("result") {
                    result_obj = Some(res.clone());
                }
            }
            _ => {}
        }
    }

    let Some(res) = result_obj else {
        if !output.success {
            let detail = agy_error
                .as_ref()
                .and_then(|e| e.get("short_error").and_then(Value::as_str))
                .filter(|s| !s.trim().is_empty())
                .or_else(|| (!output.stderr.trim().is_empty()).then_some(output.stderr.as_str()))
                .or_else(|| (!output.stdout.trim().is_empty()).then_some(output.stdout.as_str()))
                .unwrap_or("the AI process failed");
            return Err(classify_antigravity_error(agy_error.as_ref(), detail));
        }
        return Err(Failure::Other("the answer is not JSON".to_string()));
    };

    if res.get("finished_reason").and_then(Value::as_str) == Some("print_timeout") {
        return Err(Failure::Timeout);
    }

    let status = res.get("status").and_then(Value::as_str).unwrap_or("");
    if status != "SUCCESS" || !output.success {
        let detail = res
            .get("error")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                agy_error
                    .as_ref()
                    .and_then(|e| e.get("short_error").and_then(Value::as_str))
                    .filter(|s| !s.trim().is_empty())
            })
            .or_else(|| (!output.stderr.trim().is_empty()).then_some(output.stderr.as_str()))
            .or_else(|| (!status.is_empty()).then_some(status))
            .unwrap_or("the AI process failed");
        return Err(classify_antigravity_error(agy_error.as_ref(), detail));
    }

    let answer = match res.get("structured_output") {
        Some(structured) if !structured.is_null() => structured.to_string(),
        _ => res
            .get("response")
            .and_then(Value::as_str)
            .filter(|t| !t.trim().is_empty())
            .map(str::to_string)
            .ok_or_else(|| Failure::Other("the AI returned no answer".to_string()))?,
    };
    let usage = res.get("usage").cloned().unwrap_or(Value::Null);
    // `agy` already includes `cache_read_tokens` inside `input_tokens` and
    // `thinking_tokens` inside `output_tokens` (verified in P11-design.md §3.2).
    Ok(Reply {
        answer,
        input_tokens: token_count(&usage, &["input_tokens"]),
        output_tokens: token_count(&usage, &["output_tokens"]),
        model: init_model,
        duration_ms: 0,
        cost_usd: None,
        turns: res.get("num_turns").and_then(Value::as_u64),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    #[serial_test::serial]
    fn npm_native_launcher_preserves_multiline_prompt_and_isolation_args() {
        use crate::kb::digest::testutil::FakeAi;
        let root = tempfile::tempdir().unwrap();
        let prefix = root.path().join("用户 with space & (npm)");
        let package = prefix.join("node_modules/@anthropic-ai/claude-code");
        std::fs::create_dir_all(package.join("bin")).unwrap();
        let fake = FakeAi::new(root.path());
        std::fs::copy(&fake.script, package.join("bin/claude.exe")).unwrap();
        std::fs::write(
            package.join("package.json"),
            r#"{"bin":{"claude":"bin/claude.exe"}}"#,
        )
        .unwrap();
        let cli = prefix.join("claude.cmd");
        std::fs::write(&cli, "@echo off\r\nexit /b 99\r\n").unwrap();
        let args = claude_args("model & echo injected", SYSTEM_PROMPT);
        // Regression: Rust rejects multiline batch arguments before launching.
        assert_eq!(
            Command::new(&cli).args(&args).output().unwrap_err().kind(),
            std::io::ErrorKind::InvalidInput
        );
        let cancel = AtomicBool::new(false);
        let call = Call {
            engine: Engine::Claude,
            cli: &cli,
            model: "model & echo injected",
            reasoning: "",
            work_dir: root.path(),
            antigravity_root: None,
            system_prompt: SYSTEM_PROMPT,
            input: "中文\n假会话",
            timeout: Duration::from_secs(15),
            cancel: &cancel,
        };
        assert!(run(&call).is_ok());
        let actual: Vec<String> =
            serde_json::from_slice(&std::fs::read(fake.dir.join("argv-1.json")).unwrap()).unwrap();
        assert_eq!(actual.iter().map(OsString::from).collect::<Vec<_>>(), args);
        assert_eq!(fake.input(1), call.input);
        assert_eq!(cli_version(Engine::Claude, &cli), "9.9.9");
    }

    #[cfg(windows)]
    #[test]
    fn npm_node_launchers_preserve_empty_json_unicode_and_shell_metacharacters() {
        let root = tempfile::tempdir().unwrap();
        let prefix = root.path().join("用户 with space & (npm)");
        for (engine, package_name) in [
            (Engine::Claude, "@anthropic-ai/claude-code"),
            (Engine::Codex, "@openai/codex"),
        ] {
            let package = prefix.join("node_modules").join(package_name);
            std::fs::create_dir_all(&package).unwrap();
            std::fs::write(
                package.join("package.json"),
                serde_json::json!({"bin":{engine.as_str():"cli.cjs"}}).to_string(),
            )
            .unwrap();
            std::fs::write(package.join("cli.cjs"), "let input=''; process.stdin.setEncoding('utf8'); process.stdin.on('data', c=>input+=c); process.stdin.on('end',()=>console.log(JSON.stringify({args:process.argv.slice(2),input}))); ").unwrap();
            let cli = prefix.join(format!("{}.cmd", engine.as_str()));
            std::fs::write(&cli, "@exit /b 99\r\n").unwrap();
            let cancel = AtomicBool::new(false);
            let call = Call {
                engine,
                cli: &cli,
                model: "",
                reasoning: "",
                work_dir: root.path(),
                antigravity_root: None,
                system_prompt: "",
                input: "中文\r\n假会话",
                timeout: Duration::from_secs(15),
                cancel: &cancel,
            };
            let mut args = match engine {
                Engine::Claude => claude_args("", SYSTEM_PROMPT),
                Engine::Codex => codex_args(
                    "",
                    "",
                    root.path(),
                    &root.path().join("schema.json"),
                    &root.path().join("last.json"),
                ),
                Engine::Antigravity => unreachable!(),
            };
            args.extend(
                [
                    "",
                    "中文\r\n第二行",
                    "\" & echo injected > marker & \"",
                    "%PATH% !VAR! ^ | < > ( )",
                    "C:\\with space\\",
                ]
                .map(OsString::from),
            );
            let WaitOutcome::Exited(output) =
                spawn_and_wait(&call, &args, call.input.into()).unwrap()
            else {
                panic!("unexpected abort");
            };
            assert!(output.success, "{}", output.stderr);
            let value: Value = serde_json::from_str(&output.stdout).unwrap();
            assert_eq!(
                value["args"],
                serde_json::json!(args.iter().map(|a| a.to_str().unwrap()).collect::<Vec<_>>())
            );
            assert_eq!(value["input"], call.input);
            assert!(!root.path().join("marker").exists());
            std::fs::write(
                package.join("package.json"),
                r#"{"bin":"../../outside.js"}"#,
            )
            .unwrap();
            assert!(cli_command(engine, &cli).is_err());
        }
    }

    fn has_pair(args: &[OsString], flag: &str, value: &str) -> bool {
        args.windows(2).any(|w| w[0] == flag && w[1] == value)
    }

    #[test]
    fn claude_runs_with_every_isolation_flag() {
        let args = claude_args("", "PROMPT");
        assert_eq!(args[0], "-p");
        for flag in [
            "--no-session-persistence",
            "--safe-mode",
            "--strict-mcp-config",
            "--disable-slash-commands",
        ] {
            assert!(args.iter().any(|a| a == flag), "{flag}");
        }
        assert!(has_pair(&args, "--tools", ""), "built-in tools off");
        assert!(has_pair(&args, "--setting-sources", ""));
        assert!(has_pair(&args, "--mcp-config", r#"{"mcpServers":{}}"#));
        assert!(has_pair(&args, "--system-prompt", "PROMPT"));
        assert!(has_pair(&args, "--output-format", "json"));
        assert!(args.iter().any(|a| a == "--json-schema"));
        assert!(
            !args.iter().any(|a| a == "--model"),
            "empty model = CLI default"
        );
        assert!(has_pair(&claude_args("haiku", "P"), "--model", "haiku"));
    }

    #[test]
    fn codex_runs_with_every_isolation_flag_and_reads_stdin() {
        let args = codex_args(
            "",
            "",
            Path::new("/w"),
            Path::new("/w/s"),
            Path::new("/w/o"),
        );
        assert_eq!(args[0], "exec");
        for flag in [
            "--ephemeral",
            "--skip-git-repo-check",
            "--ignore-user-config",
            "--ignore-rules",
            "--json",
        ] {
            assert!(args.iter().any(|a| a == flag), "{flag}");
        }
        assert!(has_pair(&args, "-s", "read-only"));
        for feature in ["shell_tool", "code_mode_host", "apps", "plugins", "hooks"] {
            assert!(has_pair(&args, "--disable", feature), "{feature}");
        }
        assert!(has_pair(&args, "-c", r#"web_search="disabled""#));
        assert!(has_pair(&args, "-c", "mcp_servers={}"));
        assert!(has_pair(&args, "-C", "/w"));
        assert_eq!(args.last().unwrap(), "-", "prompt comes from stdin");
        assert!(has_pair(
            &codex_args(
                "gpt-x",
                "",
                Path::new("/w"),
                Path::new("/s"),
                Path::new("/o")
            ),
            "-m",
            "gpt-x"
        ));
        let low = codex_args("", "low", Path::new("/w"), Path::new("/s"), Path::new("/o"));
        assert!(has_pair(&low, "-c", r#"model_reasoning_effort="low""#));
        assert!(
            !args
                .iter()
                .any(|a| a.to_string_lossy().contains("model_reasoning_effort")),
            "no effort is set unless asked for"
        );
    }

    #[test]
    fn quota_and_auth_errors_are_told_apart_from_ordinary_failures() {
        assert!(matches!(classify(Some(429), "anything"), Failure::Quota(_)));
        assert!(matches!(
            classify(
                None,
                "You've hit your session limit · resets 8:20pm (Asia/Shanghai)"
            ),
            Failure::Quota(_)
        ));
        assert!(matches!(
            classify(None, "You've hit your usage limit. Upgrade to Pro"),
            Failure::Quota(_)
        ));
        assert!(matches!(
            classify(Some(401), "Invalid API key · Please run /login"),
            Failure::Auth(_)
        ));
        assert!(matches!(classify(None, "Not logged in"), Failure::Auth(_)));
        assert!(matches!(
            classify(Some(404), "There's an issue with the selected model"),
            Failure::Other(_)
        ));
        assert!(Failure::Quota(String::new()).is_environmental());
        assert!(!Failure::Timeout.is_environmental());
        assert!(!Failure::Other(String::new()).is_environmental());
    }

    fn output(stdout: &str, success: bool) -> Output {
        Output {
            stdout: stdout.into(),
            stderr: String::new(),
            success,
        }
    }

    #[test]
    fn claude_json_gives_the_answer_tokens_and_model() {
        let out = output(
            r#"{"is_error":false,"structured_output":{"entries":[]},"usage":{"input_tokens":3,"cache_creation_input_tokens":4,"cache_read_input_tokens":5,"output_tokens":6},"modelUsage":{"claude-x":{}}}"#,
            true,
        );
        let reply = parse_claude(&out).unwrap();
        assert_eq!(reply.answer, r#"{"entries":[]}"#);
        assert_eq!((reply.input_tokens, reply.output_tokens), (12, 6));
        assert_eq!(reply.model.as_deref(), Some("claude-x"));
    }

    #[test]
    fn claude_error_json_is_classified() {
        let out = output(
            r#"{"is_error":true,"api_error_status":429,"result":"You've hit your session limit"}"#,
            false,
        );
        assert!(matches!(parse_claude(&out), Err(Failure::Quota(_))));
        let out = output(
            r#"{"is_error":true,"api_error_status":404,"result":"There's an issue with the selected model"}"#,
            false,
        );
        assert!(matches!(parse_claude(&out), Err(Failure::Other(_))));
        assert!(matches!(
            parse_claude(&output("not json", true)),
            Err(Failure::Other(_))
        ));
    }

    #[test]
    fn codex_reconnect_notices_do_not_discard_a_completed_answer() {
        let warning = r#"{"type":"error","message":"Reconnecting... 2/5 (workspace routing discovery timed out)"}"#;
        let completed =
            r#"{"type":"turn.completed","usage":{"input_tokens":123,"output_tokens":45}}"#;
        let stdout = format!("{warning}\n{completed}\n");
        let reply = parse_codex(&output(&stdout, true), Some(r#"{"entries":[]}"#)).unwrap();
        assert_eq!((reply.input_tokens, reply.output_tokens), (123, 45));
        for (text, success) in [
            (warning.to_string(), false),
            (stdout.clone(), false),
            (format!("{stdout}{{\"type\":\"turn.failed\",\"error\":{{\"message\":\"workspace routing discovery failed\"}}}}\n"), true),
        ] {
            let failure = parse_codex(&output(&text, success), Some(r#"{"entries":[]}"#)).unwrap_err();
            assert!(matches!(failure, Failure::Other(_)));
            assert!(failure.message().contains("网络/代理"));
            assert!(failure.message().contains("workspace routing discovery"));
        }
        let stderr = Output {
            stdout: String::new(),
            stderr: "workspace routing discovery failed".into(),
            success: false,
        };
        assert!(parse_codex(&stderr, None)
            .unwrap_err()
            .message()
            .contains("网络/代理"));
    }

    #[test]
    fn codex_events_give_tokens_and_failures() {
        let ok = output(
            "{\"type\":\"thread.started\"}\n{\"type\":\"turn.completed\",\"usage\":{\"input_tokens\":10,\"output_tokens\":2,\"reasoning_output_tokens\":3}}\n",
            true,
        );
        let reply = parse_codex(&ok, Some("{\"entries\":[]}")).unwrap();
        assert_eq!((reply.input_tokens, reply.output_tokens), (10, 5));

        let quota = output(
            "{\"type\":\"turn.failed\",\"error\":{\"message\":\"You've hit your usage limit.\"}}\n",
            false,
        );
        assert!(matches!(parse_codex(&quota, None), Err(Failure::Quota(_))));
        let bad_model = output(
            "{\"type\":\"error\",\"message\":\"{\\\"type\\\":\\\"error\\\",\\\"status\\\":400}\"}\n",
            false,
        );
        assert!(matches!(
            parse_codex(&bad_model, None),
            Err(Failure::Other(_))
        ));
    }

    #[test]
    fn a_missing_cli_is_a_configuration_problem() {
        let missing = Path::new("/definitely/not/here/claude");
        assert!(matches!(
            resolve_cli(Engine::Claude, Some(missing)),
            Err(Failure::Config(_))
        ));
        let missing_agy = Path::new("/definitely/not/here/agy");
        let err = resolve_cli(Engine::Antigravity, Some(missing_agy)).unwrap_err();
        assert!(matches!(err, Failure::Config(_)));
        assert!(err.message().contains("agy"), "{}", err.message());
    }

    #[test]
    fn antigravity_runs_with_every_isolation_flag_and_work_dir_files() {
        let dir = tempfile::tempdir().unwrap();
        let schema = dir.path().join(".schema");
        let settings = dir.path().join(".settings");

        let default_low = antigravity_args("", "low", &schema, &settings, Duration::from_secs(600));
        assert!(has_pair(&default_low, "--input-format", "text"));
        assert!(has_pair(&default_low, "--output-format", "stream-json"));
        assert!(has_pair(
            &default_low,
            "--json-schema",
            schema.to_str().unwrap()
        ));
        assert!(has_pair(&default_low, "--agent", "agentkb-digest"));
        assert!(default_low.iter().any(|a| a == "--sandbox"));
        assert!(default_low.iter().any(|a| a == "--disable-slash-commands"));
        assert!(has_pair(
            &default_low,
            "--settings",
            settings.to_str().unwrap()
        ));
        assert!(has_pair(&default_low, "--print-timeout", "600s"));
        assert!(has_pair(&default_low, "--effort", "low"));
        assert!(!default_low.iter().any(|a| a == "--model"));

        let explicit_model = antigravity_args(
            "gemini-4-hydrogen-low",
            "low",
            &schema,
            &settings,
            Duration::from_secs(90),
        );
        assert!(has_pair(
            &explicit_model,
            "--model",
            "gemini-4-hydrogen-low"
        ));
        assert!(
            !explicit_model.iter().any(|a| a == "--effort"),
            "explicit model must not also pass --effort"
        );
        assert!(has_pair(&explicit_model, "--print-timeout", "90s"));

        let empty_effort = antigravity_args("", "", &schema, &settings, Duration::from_secs(60));
        assert!(!empty_effort.iter().any(|a| a == "--model"));
        assert!(!empty_effort.iter().any(|a| a == "--effort"));

        antigravity_prepare_work_dir(dir.path(), "SYSTEM_PROMPT_BODY").unwrap();
        let agent_md =
            std::fs::read_to_string(dir.path().join(".agents/agents/agentkb-digest/agent.md"))
                .unwrap();
        assert!(agent_md.contains("name: agentkb-digest"));
        assert!(agent_md.contains("  - finish"));
        assert!(agent_md.contains("commandExecutionPolicy: off"));
        assert!(agent_md.contains("SYSTEM_PROMPT_BODY"));
        assert!(agent_md.contains(ANTIGRAVITY_SENTINEL));

        let hooks: Value = serde_json::from_str(
            &std::fs::read_to_string(dir.path().join(".agents/hooks.json")).unwrap(),
        )
        .unwrap();
        let matcher = hooks["agentkb-digest-deny-all"]["PreToolUse"][0]["matcher"]
            .as_str()
            .unwrap();
        for tool in [
            "call_mcp_tool",
            "list_resources",
            "read_resource",
            "manage_task",
            "run_command",
            "write_file",
            "read_file",
            "search_web",
        ] {
            assert!(matcher.contains(tool), "missing {tool}");
        }
        assert!(!matcher.split('|').any(|m| m == "finish"));

        let settings_val: Value = serde_json::from_str(&antigravity_settings_json()).unwrap();
        assert_eq!(settings_val["toolPermission"], "strict");
        assert_eq!(settings_val["allowNonWorkspaceAccess"], false);
        assert_eq!(settings_val["enableTerminalSandbox"], true);
        assert_eq!(settings_val["statusLine"]["enabled"], false);
        assert_eq!(settings_val["title"]["enabled"], false);
    }

    #[test]
    fn antigravity_stream_json_gives_answer_tokens_without_double_counting_and_errors() {
        let ok = output(
            concat!(
                r#"{"event":"init","conversation_id":"conv-1","init":{"model":"gemini-4-hydrogen-low","agent":"agentkb-digest"}}"#,
                "\n",
                r#"{"event":"step_update","step":{"type":"finish"}}"#,
                "\n",
                r#"{"event":"result","result":{"conversation_id":"conv-1","status":"SUCCESS","response":"{\"entries\":[]}\n","duration_seconds":6.9,"num_turns":1,"structured_output":{"entries":[]},"usage":{"input_tokens":5699,"output_tokens":951,"thinking_tokens":504,"cache_read_tokens":3211,"total_tokens":6650}}}"#,
                "\n"
            ),
            true,
        );
        let reply = parse_antigravity(&ok).unwrap();
        assert_eq!(reply.answer, r#"{"entries":[]}"#);
        assert_eq!((reply.input_tokens, reply.output_tokens), (5699, 951));
        assert_eq!(reply.model.as_deref(), Some("gemini-4-hydrogen-low"));
        assert_eq!(reply.turns, Some(1));
        assert_eq!(reply.cost_usd, None);

        // Falls back to `response` when `structured_output` is absent, and leaves `model` as None when omitted.
        let fallback = output(
            concat!(
                r#"{"event":"init","conversation_id":"conv-2","init":{"agent":"agentkb-digest"}}"#,
                "\n",
                r#"{"event":"result","result":{"conversation_id":"conv-2","status":"SUCCESS","response":"{\"entries\":[]}","num_turns":2,"usage":{"input_tokens":100,"output_tokens":20}}}"#,
                "\n"
            ),
            true,
        );
        let reply = parse_antigravity(&fallback).unwrap();
        assert_eq!(reply.answer, r#"{"entries":[]}"#);
        assert_eq!(reply.model, None);
        assert_eq!(reply.turns, Some(2));

        // Quota (RESOURCE_EXHAUSTED / 429)
        let quota = Output {
            stdout: r#"{"event":"result","result":{"status":"ERROR","error":"RESOURCE_EXHAUSTED: rate limit"}}"#.into(),
            stderr: r#"AGY_ERROR: {"short_error":"quota exceeded","status":"RESOURCE_EXHAUSTED"}"#.into(),
            success: false,
        };
        assert!(matches!(parse_antigravity(&quota), Err(Failure::Quota(_))));
        assert!(matches!(
            classify(None, "RESOURCE_EXHAUSTED: try again later"),
            Failure::Quota(_)
        ));

        // Auth (authentication required / UNAUTHENTICATED)
        let auth = Output {
            stdout: r#"{"event":"result","result":{"status":"ERROR","error":"authentication required"}}"#.into(),
            stderr: r#"AGY_ERROR: {"short_error":"authentication required","status":"UNAUTHENTICATED"}"#.into(),
            success: false,
        };
        assert!(matches!(parse_antigravity(&auth), Err(Failure::Auth(_))));
        assert!(matches!(
            classify(None, "UNAUTHENTICATED: token expired"),
            Failure::Auth(_)
        ));

        // print_timeout / DEADLINE_EXCEEDED -> Failure::Timeout
        let timeout_res = Output {
            stdout: r#"{"event":"result","result":{"status":"ERROR","finished_reason":"print_timeout","error":"timeout"}}"#.into(),
            stderr: r#"AGY_ERROR: {"short_error":"timeout","status":"DEADLINE_EXCEEDED","reason":"print_timeout"}"#.into(),
            success: false,
        };
        assert_eq!(parse_antigravity(&timeout_res), Err(Failure::Timeout));

        let timeout_stderr_only = Output {
            stdout: String::new(),
            stderr: r#"AGY_ERROR: {"short_error":"timeout","status":"DEADLINE_EXCEEDED","reason":"print_timeout"}"#.into(),
            success: false,
        };
        assert_eq!(
            parse_antigravity(&timeout_stderr_only),
            Err(Failure::Timeout)
        );

        // Invalid model selection -> Failure::Other
        let bad_model = Output {
            stdout: r#"{"event":"result","result":{"status":"ERROR","error":"invalid model selection: nope"}}"#.into(),
            stderr: String::new(),
            success: false,
        };
        assert!(matches!(
            parse_antigravity(&bad_model),
            Err(Failure::Other(_))
        ));
    }

    #[test]
    #[serial_test::serial]
    fn antigravity_candidate_paths_find_platform_default_first() {
        let root = tempfile::tempdir().unwrap();
        std::env::set_var("CCHV_TEST_HOME", root.path());
        #[cfg(not(windows))]
        {
            let paths = candidate_paths(Engine::Antigravity);
            assert_eq!(paths[0], root.path().join(".local/bin/agy"));
            assert!(paths
                .iter()
                .any(|p| p == Path::new("/opt/homebrew/bin/agy")));
            assert!(paths.iter().any(|p| p == Path::new("/usr/local/bin/agy")));
        }
        #[cfg(windows)]
        {
            let local_app = root.path().join("LocalAppData");
            let prev = std::env::var_os("LOCALAPPDATA");
            std::env::set_var("LOCALAPPDATA", &local_app);
            let paths = candidate_paths(Engine::Antigravity);
            match prev {
                Some(v) => std::env::set_var("LOCALAPPDATA", v),
                None => std::env::remove_var("LOCALAPPDATA"),
            }
            assert_eq!(paths[0], local_app.join("agy/bin/agy.exe"));
            assert!(paths
                .iter()
                .all(|p| p.extension().and_then(|s| s.to_str()) == Some("exe")));
        }
    }

    #[test]
    #[serial_test::serial]
    fn antigravity_cleans_up_conversation_on_ok_fail_timeout_and_cancel() {
        use crate::kb::digest::testutil::FakeAi;

        let root = tempfile::tempdir().unwrap();
        std::env::set_var("CCHV_TEST_HOME", root.path());
        let fake = FakeAi::new(root.path());
        let gemini = root.path().join(".gemini");
        std::fs::write(
            fake.dir.join("agy-brain-root"),
            gemini.to_string_lossy().as_ref(),
        )
        .unwrap();
        let work_dir = root.path().join("digest-work");

        // 1. Success path: cleaned + brain removed + annotations removed + sentinel sent in stdin.
        let ann = gemini.join("antigravity-cli/annotations");
        std::fs::create_dir_all(&ann).unwrap();
        std::fs::write(ann.join("fake-agy-conv-1.pbtxt"), "note").unwrap();
        let cancel = AtomicBool::new(false);
        let reply = run(&Call {
            engine: Engine::Antigravity,
            cli: &fake.script,
            model: "",
            reasoning: "low",
            work_dir: &work_dir,
            antigravity_root: Some(&gemini),
            system_prompt: SYSTEM_PROMPT,
            input: "<session>ok</session>",
            timeout: Duration::from_secs(15),
            cancel: &cancel,
        })
        .unwrap();
        assert_eq!((reply.input_tokens, reply.output_tokens), (115, 20));
        assert!(fake
            .input(1)
            .starts_with(&format!("{ANTIGRAVITY_SENTINEL}\n")));
        assert_eq!(fake.cleaned(), vec!["fake-agy-conv-1"]);
        assert!(!gemini
            .join("antigravity-cli/brain/fake-agy-conv-1")
            .exists());
        assert!(!ann.join("fake-agy-conv-1.pbtxt").exists());

        // 2. Failure path: still cleaned + brain removed.
        fake.mode("fail");
        let err = run(&Call {
            engine: Engine::Antigravity,
            cli: &fake.script,
            model: "",
            reasoning: "low",
            work_dir: &work_dir,
            antigravity_root: Some(&gemini),
            system_prompt: SYSTEM_PROMPT,
            input: "<session>fail</session>",
            timeout: Duration::from_secs(15),
            cancel: &cancel,
        })
        .unwrap_err();
        assert!(matches!(err, Failure::Other(_)));
        assert_eq!(fake.cleaned(), vec!["fake-agy-conv-1", "fake-agy-conv-2"]);
        assert!(!gemini
            .join("antigravity-cli/brain/fake-agy-conv-2")
            .exists());

        // 3. Timeout path: `init` emitted before sleep -> still cleaned!
        fake.mode("slow");
        let err = run(&Call {
            engine: Engine::Antigravity,
            cli: &fake.script,
            model: "",
            reasoning: "low",
            work_dir: &work_dir,
            antigravity_root: Some(&gemini),
            system_prompt: SYSTEM_PROMPT,
            input: "<session>timeout</session>",
            timeout: Duration::from_millis(500),
            cancel: &cancel,
        })
        .unwrap_err();
        assert_eq!(err, Failure::Timeout);
        assert_eq!(
            fake.cleaned(),
            vec!["fake-agy-conv-1", "fake-agy-conv-2", "fake-agy-conv-3"]
        );
        assert!(!gemini
            .join("antigravity-cli/brain/fake-agy-conv-3")
            .exists());

        // 4. Cancel path: cancelled mid-flight -> still cleaned!
        let cancel_flag = std::sync::Arc::new(AtomicBool::new(false));
        let trigger = std::sync::Arc::clone(&cancel_flag);
        let handle = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(350));
            trigger.store(true, Ordering::SeqCst);
        });
        let err = run(&Call {
            engine: Engine::Antigravity,
            cli: &fake.script,
            model: "",
            reasoning: "low",
            work_dir: &work_dir,
            antigravity_root: Some(&gemini),
            system_prompt: SYSTEM_PROMPT,
            input: "<session>cancel</session>",
            timeout: Duration::from_secs(15),
            cancel: &cancel_flag,
        })
        .unwrap_err();
        let _ = handle.join();
        assert_eq!(err, Failure::Cancelled);
        assert_eq!(
            fake.cleaned(),
            vec![
                "fake-agy-conv-1",
                "fake-agy-conv-2",
                "fake-agy-conv-3",
                "fake-agy-conv-4"
            ]
        );
        assert!(!gemini
            .join("antigravity-cli/brain/fake-agy-conv-4")
            .exists());

        // 5. No `init` event -> must not delete anything.
        let bystander = gemini.join("antigravity-cli/brain/user-session");
        std::fs::create_dir_all(&bystander).unwrap();
        fake.mode("no_init");
        let _ = run(&Call {
            engine: Engine::Antigravity,
            cli: &fake.script,
            model: "",
            reasoning: "low",
            work_dir: &work_dir,
            antigravity_root: Some(&gemini),
            system_prompt: SYSTEM_PROMPT,
            input: "<session>no-init</session>",
            timeout: Duration::from_secs(15),
            cancel: &cancel,
        })
        .unwrap();
        assert_eq!(fake.cleaned().len(), 4);
        assert!(bystander.is_dir());
        assert!(gemini
            .join("antigravity-cli/brain/fake-agy-conv-5")
            .is_dir());

        // 6. Unsafe id or symlinked brain dir -> refused, never deletes outside target.
        let outside = root.path().join("outside-keep");
        std::fs::create_dir_all(&outside).unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, gemini.join("antigravity-cli/brain/sym-conv"))
                .unwrap();
            remove_antigravity_brain(&gemini, "sym-conv");
            assert!(outside.is_dir(), "symlink target must never be removed");
        }
        cleanup_antigravity_conversation(
            &fake.script,
            Some(&gemini),
            r#"{"event":"init","conversation_id":"../outside-keep"}"#,
        );
        assert!(outside.is_dir(), "path traversal id must never be removed");
    }
}
