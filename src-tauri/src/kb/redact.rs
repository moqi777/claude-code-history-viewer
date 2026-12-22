//! Removing secrets from text before it is indexed or handed to an AI.
//!
//! Search results end up in an agent's context, i.e. they are sent to
//! Anthropic or `OpenAI` — across agents: a key seen in a Claude session could
//! leave through a Codex search. So the text that is *stored* is already
//! redacted (the full-text index never sees the values either). The daily
//! digest of phase 4 reuses [`redact`].

use std::borrow::Cow;

use once_cell::sync::Lazy;
use regex::Regex;

pub const REDACTED: &str = "[REDACTED]";

struct Rule {
    re: Regex,
    /// Replacement template (`$1` etc. refer to the pattern's groups).
    with: &'static str,
}

fn rule(pattern: &str, with: &'static str) -> Rule {
    Rule {
        re: Regex::new(pattern).expect("valid redaction regex"),
        with,
    }
}

/// Sensitive words a key name must END with, so `token_count`, `max_tokens`
/// and `tokens` are left alone but `accessToken`, `DB_PASSWORD` and
/// `client-secret` are caught.
const KEY_WORDS: &str = "password|passwd|pwd|passphrase|secret|token|api[_-]?key|apikey|access[_-]?key|secret[_-]?key|private[_-]?key|auth[_-]?key|client[_-]?secret|credentials?";

static RULES: Lazy<Vec<Rule>> = Lazy::new(|| {
    vec![
        // PEM private keys, up to the END line or the end of the text.
        rule(
            r"(?s)-----BEGIN [A-Z ]*PRIVATE KEY-----.*?(?:-----END [A-Z ]*PRIVATE KEY-----|$)",
            REDACTED,
        ),
        // Authorization header values.
        rule(
            r"(?i)(authorization\s*[:=]\s*)(?:bearer\s+|basic\s+|token\s+)?[A-Za-z0-9._~+/=\-]{8,}",
            "${1}[REDACTED]",
        ),
        rule(
            r"(?i)\bbearer\s+[A-Za-z0-9._~+/=\-]{16,}",
            "Bearer [REDACTED]",
        ),
        // Well-known key shapes.
        rule(r"\bsk-[A-Za-z0-9_\-]{16,}", REDACTED),
        rule(r"\bgh[pousr]_[A-Za-z0-9]{20,}", REDACTED),
        rule(r"\bgithub_pat_[A-Za-z0-9_]{20,}", REDACTED),
        rule(r"\b(?:AKIA|ASIA)[0-9A-Z]{16}\b", REDACTED),
        rule(r"\bxox[baprs]-[A-Za-z0-9\-]{10,}", REDACTED),
        rule(r"\bAIza[0-9A-Za-z_\-]{35}", REDACTED),
        // JWT.
        rule(
            r"\beyJ[A-Za-z0-9_\-]{8,}\.eyJ[A-Za-z0-9_\-]{8,}\.[A-Za-z0-9_\-]{8,}",
            REDACTED,
        ),
        // user:password@host inside URLs.
        rule(
            r"([A-Za-z][A-Za-z0-9+.\-]*://)[^/\s:@]+:[^/\s@]+@",
            "${1}[REDACTED]@",
        ),
        // `--password hunter2`, `--api-key=abc`.
        rule(
            r"(?i)(--(?:password|passwd|token|secret|api-?key|access-?key|client-?secret)(?:=|\s+))(?:[^\s\-][^\s]*)",
            "${1}[REDACTED]",
        ),
        // key = value / "key": "value" (the key must end with a sensitive word).
        rule(
            &format!(
                r#"(?i)\b([A-Za-z0-9_.\-]*(?:{KEY_WORDS}))\b(\\?["']?\s*[:=]\s*(?:\\?["'])?)((?:[^\s"'\\&,;)\]}}\[]|\\[^"'\s])(?:[^\s"'\\&,;)\]}}]|\\[^"'\s]){{2,}})"#
            ),
            "${1}${2}[REDACTED]",
        ),
    ]
});

/// A sensitive key followed by `=`/`:` and the start of a JSON object or
/// array (possibly written with escaped quotes), e.g. `password={\"a\":1}`.
static BLOCK_START: Lazy<Regex> = Lazy::new(|| {
    Regex::new(&format!(
        r#"(?i)\b([A-Za-z0-9_.\-]*(?:{KEY_WORDS}))\b(\\?["']?\s*[:=]\s*)([{{\[])"#
    ))
    .expect("valid redaction regex")
});

/// Longest bracketed value that is swallowed in one go.
const MAX_BLOCK_BYTES: usize = 20_000;

/// Byte length of the bracketed value starting at `text[0]` (an opening `{`
/// or `[`): up to the matching close, or to the end of the text / the size cap
/// when it is cut off.
fn bracketed_len(text: &str) -> usize {
    let mut depth = 0usize;
    for (i, ch) in text.char_indices() {
        if i >= MAX_BLOCK_BYTES {
            return i;
        }
        match ch {
            '{' | '[' => depth += 1,
            '}' | ']' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return i + 1;
                }
            }
            _ => {}
        }
    }
    text.len()
}

fn redact_blocks(text: &str) -> Cow<'_, str> {
    if !BLOCK_START.is_match(text) {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0;
    while let Some(caps) = BLOCK_START.captures_at(text, cursor) {
        let whole = caps.get(0).expect("group 0");
        let opener = caps.get(3).expect("opener group");
        let end = opener.start() + bracketed_len(&text[opener.start()..]);
        out.push_str(&text[cursor..whole.start()]);
        out.push_str(&caps[1]);
        out.push_str(&caps[2]);
        out.push_str(REDACTED);
        cursor = end;
    }
    out.push_str(&text[cursor..]);
    Cow::Owned(out)
}

// Do this before individual token rules: a previously masked token at the
// start of a Cookie header must not hide the remaining name/value pairs.
static COOKIE_START: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r#"(?ix)
        \b(?:
            (?P<header>(?:set-)?cookie[\t\x20]*:)
          | [a-z0-9_.-]*cookie(?:str)?(?:\\?["'])?[\t\x20]*[:=]
          | (?:tsign\.session\.[\w.-]+|middle_session)[\t\x20]*=
        )[\t\x20]*
    "#,
    )
    .expect("cookie prefix")
});

// Only recognize curl in command position, including prompts, paths,
// quoted commands in JSON, and commands following shell separators.
static CURL_START: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r#"(?imx)
        (?:^|[;&|($>`:："'])[\t\x20]*
        (?:(?:sudo|command|env|bash|exec_command|run_command|powershell)[\t\x20]+
          | \w+=\S+[\t\x20]+)*
        (?:[^\s;&|"']*[/\\])?curl(?:\.exe)?[\t\x20]+
    "#,
    )
    .expect("curl command")
});

/// Delimiters are kept, including backslash-escaped quotes in JSON logs.
const QUOTES: [&str; 4] = [r#"\""#, r"\'", "\"", "'"];

fn quote(text: &str) -> Option<&str> {
    QUOTES.into_iter().find(|q| text.starts_with(q))
}

fn quoted_len(value: &str, delim: &str) -> usize {
    let mut pos = 0;
    while let Some(i) = value[pos..].find(delim) {
        pos += i;
        if delim == "'"
            || value[..pos]
                .bytes()
                .rev()
                .take_while(|&b| b == b'\\')
                .count()
                % 2
                == 0
        {
            return pos;
        }
        pos += delim.len();
    }
    value.len()
}

/// Read just the shell words of this command. Skip quoted arguments as a
/// unit (including semicolons), and continue onto explicitly joined lines.
fn curl_values(text: &str, mut pos: usize, ranges: &mut Vec<std::ops::Range<usize>>) {
    let mut cookie = false;
    while pos < text.len() {
        let rest = &text[pos..];
        if rest.starts_with(['\\', '`', '^'])
            && (rest[1..].starts_with('\n') || rest[1..].starts_with("\r\n"))
        {
            pos += if rest[1..].starts_with('\n') { 2 } else { 3 };
        } else if rest.starts_with([' ', '\t']) {
            pos += 1;
        } else if rest.starts_with([';', '&', '|', '\r', '\n', ')', '#']) {
            break;
        } else if let Some(delim) = quote(rest) {
            let start = pos + delim.len();
            let end = start + quoted_len(&text[start..], delim);
            if cookie {
                ranges.push(start..end);
            }
            pos = end + delim.len();
            cookie = false;
        } else if cookie {
            let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
            let value = rest[..end].trim_end_matches([';', '&', '|', ')']);
            ranges.push(pos..pos + value.len());
            pos += value.len();
            cookie = false;
        } else if rest.starts_with("--cookie=") {
            pos += "--cookie=".len();
            cookie = true;
        } else {
            let len = rest
                .find([' ', '\t', '\r', '\n', ';', '&', '|', ')', '"', '\''])
                .unwrap_or(rest.len());
            let word = &rest[..len];
            if word == "--" {
                break;
            }
            cookie = matches!(word, "-b" | "--cookie");
            pos += len;
        }
    }
}

// Avoid running the more expensive prefix and shell patterns on ordinary
// messages, particularly while upgrading a large library.
static COOKIE_HINT: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i-u:cookie|tsign\.session\.|middle_session|curl)").expect("cookie hint")
});

pub(super) fn redact_cookies(text: &str) -> Cow<'_, str> {
    if !COOKIE_HINT.is_match(text) {
        return Cow::Borrowed(text);
    }
    let mut ranges = Vec::new();
    if text.contains("-b") || text.contains("--cookie") {
        for command in CURL_START.find_iter(text) {
            curl_values(text, command.end(), &mut ranges);
        }
    }
    for caps in COOKIE_START.captures_iter(text) {
        let prefix = caps.get(0).expect("prefix");
        let mut start = prefix.end();
        let value = &text[start..];
        let length = if let Some(delim) = quote(value) {
            start += delim.len();
            quoted_len(&text[start..], delim)
        } else if caps.name("header").is_some() {
            // In serialized tool output a line break is often still escaped.
            let line = value.split(['\r', '\n']).next().unwrap_or_default();
            let line = line.split(r"\n").next().unwrap_or_default();
            let line = line.strip_suffix(r"\r").unwrap_or(line);
            let before = &text[..prefix.start()];
            if let Some(delim) = QUOTES.into_iter().find(|q| before.ends_with(q)) {
                quoted_len(line, delim)
            } else {
                line.len()
            }
        } else {
            value
                .find(|c: char| c.is_whitespace() || ";\"',})&`".contains(c))
                .unwrap_or(value.len())
        };
        ranges.push(start..start + length);
    }
    if ranges.is_empty() {
        return Cow::Borrowed(text);
    }
    ranges.sort_unstable_by_key(|r| r.start);
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0;
    // Known keys can also occur inside a whole header/argument. Keep the
    // outer span so nested matches cannot consume its closing quote.
    for range in ranges {
        if range.start >= cursor {
            out.push_str(&text[cursor..range.start]);
            out.push_str(REDACTED);
            cursor = range.end;
        }
    }
    out.push_str(&text[cursor..]);
    Cow::Owned(out)
}

/// `text` with secrets replaced by `[REDACTED]`. Borrows when nothing matched.
pub fn redact(text: &str) -> Cow<'_, str> {
    let mut current = redact_cookies(text);
    if let Cow::Owned(done) = redact_blocks(&current) {
        current = Cow::Owned(done);
    }
    for rule in RULES.iter() {
        if !rule.re.is_match(&current) {
            continue;
        }
        let replaced = rule.re.replace_all(&current, rule.with).into_owned();
        current = Cow::Owned(replaced);
    }
    current
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(text: &str) -> String {
        redact(text).into_owned()
    }

    #[test]
    fn cookie_headers_and_assignments_mask_whole_values() {
        for (input, expected) in [
            (
                r"Cookie: a=b; c=d\r\nNext: ok",
                r"Cookie: [REDACTED]\r\nNext: ok",
            ),
            (
                "Cookie: a=1; b=2\r\nNext: ok",
                "Cookie: [REDACTED]\r\nNext: ok",
            ),
            (
                "Set-Cookie: x=y; Path=/; HttpOnly",
                "Set-Cookie: [REDACTED]",
            ),
            (
                r#"curl -H "Cookie: access_token=[REDACTED]; extra=y" x"#,
                r#"curl -H "Cookie: [REDACTED]" x"#,
            ),
            ("-H 'cookie: a=1; b=2' x", "-H 'cookie: [REDACTED]' x"),
            (
                r#"-H \"COOKIE: a=b; c=d\" x"#,
                r#"-H \"COOKIE: [REDACTED]\" x"#,
            ),
            ("COOKIE = 'a=1; b=2'", "COOKIE = '[REDACTED]'"),
            (
                r#"{"cookie": "a=1; b=2", "ok": true}"#,
                r#"{"cookie": "[REDACTED]", "ok": true}"#,
            ),
            (
                r#"{\"cookie\":\"a=b; c=d\"}"#,
                r#"{\"cookie\":\"[REDACTED]\"}"#,
            ),
            ("cookieStr='a=b; c=d' end", "cookieStr='[REDACTED]' end"),
            ("my_cookie='a=b; c=d", "my_cookie='[REDACTED]"),
            (
                "-Headers @{Cookie='a=1; b=2'; X=1}",
                "-Headers @{Cookie='[REDACTED]'; X=1}",
            ),
            ("-Headers @{Cookie=a=b}", "-Headers @{Cookie=[REDACTED]}"),
            (
                "TSIGN.SESSION.COMMON=a; middle_session=b",
                "TSIGN.SESSION.COMMON=[REDACTED]; middle_session=[REDACTED]",
            ),
        ] {
            assert_eq!(r(input), expected);
            assert_eq!(r(expected), expected);
        }
    }

    #[test]
    fn cookie_flags_are_scoped_to_the_curl_command() {
        for (input, expected) in [
            ("curl -b 'a=1; b=2' url", "curl -b '[REDACTED]' url"),
            ("curl -b a=b; tar -b 8", "curl -b [REDACTED]; tar -b 8"),
            ("curl.exe -b a=b url", "curl.exe -b [REDACTED] url"),
            (
                r#"curl --cookie "a=b; c=d" url"#,
                r#"curl --cookie "[REDACTED]" url"#,
            ),
            ("curl --cookie a=b url", "curl --cookie [REDACTED] url"),
            (
                "sudo /usr/bin/curl --cookie='a=b; c=d' url",
                "sudo /usr/bin/curl --cookie='[REDACTED]' url",
            ),
            (
                "curl -H 'Accept: a;b' \\\n -b 'a=1' && git branch -b feature",
                "curl -H 'Accept: a;b' \\\n -b '[REDACTED]' && git branch -b feature",
            ),
            (
                "curl.exe `\r\n -b 'a=b; c=d' | tar -b 2",
                "curl.exe `\r\n -b '[REDACTED]' | tar -b 2",
            ),
        ] {
            assert_eq!(r(input), expected);
            assert_eq!(r(expected), expected);
        }
        for text in [
            "getCookie('TSIGN.SESSION.COMMON')",
            "TOKEN_KEY: 'TSIGN.SESSION.COMMON'",
            "git branch -b feature",
            "tar -b 8",
            "echo curl -b example",
            "mycurl -b example",
            "curl url; tar -b 8",
            "curl url\ngit checkout -b work",
            "curl -B url",
            "curl -d 'git branch -b feature' url",
            "curl -- -b example",
        ] {
            assert_eq!(r(text), text);
        }
    }

    #[test]
    fn key_value_pairs_lose_their_value_but_keep_the_key() {
        assert_eq!(r("password=hunter2"), "password=[REDACTED]");
        assert_eq!(r("DB_PASSWORD: s3cr3t!"), "DB_PASSWORD: [REDACTED]");
        assert_eq!(r(r#"{"passwd": "abc123"}"#), r#"{"passwd": "[REDACTED]"}"#);
        assert_eq!(r("export API_KEY=abcdef"), "export API_KEY=[REDACTED]");
        assert_eq!(r("accessToken = 'xyz789'"), "accessToken = '[REDACTED]'");
        assert_eq!(r("client-secret=foo123"), "client-secret=[REDACTED]");
        assert_eq!(
            r("curl --password hunter2 https://x"),
            "curl --password [REDACTED] https://x"
        );
        assert_eq!(r("tool --api-key=abc123"), "tool --api-key=[REDACTED]");
    }

    #[test]
    fn authorization_headers_and_bearer_tokens() {
        assert_eq!(
            r("Authorization: Bearer abcdef1234567890xyz"),
            "Authorization: [REDACTED]"
        );
        assert_eq!(
            r("curl -H 'Authorization: Basic dXNlcjpwYXNz' x"),
            "curl -H 'Authorization: [REDACTED]' x"
        );
        assert_eq!(
            r("send Bearer abcdefghijklmnop1234 now"),
            "send Bearer [REDACTED] now"
        );
    }

    #[test]
    fn well_known_key_shapes() {
        assert_eq!(
            r("key sk-ant-api03-AbCdEfGhIjKlMnOp1234 end"),
            "key [REDACTED] end"
        );
        assert_eq!(r("ghp_abcdefghijklmnopqrstuvwx"), "[REDACTED]");
        assert_eq!(r("github_pat_11ABCDEFG0abcdefghijklmn"), "[REDACTED]");
        assert_eq!(r("id AKIAIOSFODNN7EXAMPLE."), "id [REDACTED].");
        assert_eq!(r("xoxb-1234567890-abcdefghij"), "[REDACTED]");
        assert_eq!(
            r(&format!("k={}", "AIza".to_string() + &"aB3_-".repeat(7))),
            "k=[REDACTED]"
        );
    }

    #[test]
    fn jwt_private_key_blocks_and_url_credentials() {
        assert_eq!(
            r("t=eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.abcDEF123456_-xyz!"),
            "t=[REDACTED]!"
        );
        let pem = "before\n-----BEGIN RSA PRIVATE KEY-----\nMIIEow\nabc\n-----END RSA PRIVATE KEY-----\nafter";
        assert_eq!(r(pem), "before\n[REDACTED]\nafter");
        // Cut off before the END line (the text was truncated).
        assert_eq!(r("x -----BEGIN PRIVATE KEY-----\nMIIE"), "x [REDACTED]");
        assert_eq!(
            r("git clone https://alice:pa55word@github.com/o/r.git"),
            "git clone https://[REDACTED]@github.com/o/r.git"
        );
    }

    #[test]
    fn bracketed_and_json_escaped_values_are_redacted() {
        // The shape found in a real session (fake data): an escaped JSON object.
        assert_eq!(
            r(r#"cfg password={\"kmsKeyId\":\"k1\",\"cipherText\":\"abc==\"} next"#),
            "cfg password=[REDACTED] next"
        );
        assert_eq!(
            r(r#"{"secret": {"a": [1, 2], "b": "x"}, "ok": 1}"#),
            r#"{"secret": [REDACTED], "ok": 1}"#
        );
        assert_eq!(r("token: [\"a\", \"b\"] end"), "token: [REDACTED] end");
        // Escaped quotes around an ordinary value.
        assert_eq!(
            r(r#"{\"password\":\"hunter22\",\"user\":\"bob\"}"#),
            r#"{\"password\":\"[REDACTED]\",\"user\":\"bob\"}"#
        );
        // Cut off before the closing bracket: everything after is dropped.
        assert_eq!(r("api_key={\"a\":\"b"), "api_key=[REDACTED]");
        // Two blocks in one text.
        assert_eq!(
            r("password={a} and secret=[b]"),
            "password=[REDACTED] and secret=[REDACTED]"
        );
    }

    #[test]
    fn look_alikes_are_left_alone() {
        for text in [
            "token_count: 1234",
            "token_counts = {\"a\": 1}",
            "max_tokens: [1, 2]",
            "max_tokens=4096",
            "the tokens were counted",
            "a secret garden",
            "password: ",
            "passwordless login",
            "see https://example.com/a/b?x=1",
            "sk-short",
            "user@example.com",
            "Version: 2.1.296",
        ] {
            assert_eq!(r(text), text, "{text}");
        }
    }

    #[test]
    fn text_without_secrets_is_borrowed_not_copied() {
        assert!(matches!(redact("nothing to see"), Cow::Borrowed(_)));
    }
}
