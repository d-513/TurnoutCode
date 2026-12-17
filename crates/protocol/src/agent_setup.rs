//! What Hub and daemon must agree on about coding agents' config files: which MCP servers
//! they define ([`mcp_servers`]), when two entries are the same ([`mcp_hash`]), and how to
//! show one without its secrets ([`mask_file`], [`mask_value`]).

use crate::model::HarnessKind;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

pub const MASK: &str = "•••";

/// `AgentConfigItem::path` / `ImportAgentConfigRequest::paths` prefix for one MCP server
/// (`mcp:github`) instead of a whole file.
pub const MCP_PREFIX: &str = "mcp:";

/// Name of the one `AgentEntryKind::Instructions` entry.
pub const INSTRUCTIONS: &str = "instructions";

/// Variables that log an agent in.
pub fn login_vars(harness: HarnessKind) -> &'static [&'static str] {
    match harness {
        HarnessKind::ClaudeCode => &[
            "ANTHROPIC_API_KEY",
            "ANTHROPIC_AUTH_TOKEN",
            "CLAUDE_CODE_OAUTH_TOKEN",
            "CLAUDE_CODE_USE_BEDROCK",
            "CLAUDE_CODE_USE_VERTEX",
        ],
        HarnessKind::Codex => &["CODEX_API_KEY", "OPENAI_API_KEY"],
        HarnessKind::Antigravity => &["GEMINI_API_KEY", "AGY_ADC_AUTH"],
        // Keys of the providers it talks to; most people have its own `auth login` file instead.
        HarnessKind::Opencode => &[
            "ANTHROPIC_API_KEY",
            "OPENAI_API_KEY",
            "OPENROUTER_API_KEY",
            "GEMINI_API_KEY",
        ],
        HarnessKind::Kimi => &["KIMI_API_KEY"],
        // GitHub tokens (a fine-grained one with "Copilot Requests"); `gh auth token` works too.
        HarnessKind::Copilot => &["COPILOT_GITHUB_TOKEN", "GH_TOKEN", "GITHUB_TOKEN"],
        HarnessKind::Grok => &["XAI_API_KEY"],
        // Whatever OpenAI-compatible provider is set up (`~/.qwen/settings.json`), most often these.
        HarnessKind::Qwen => &[
            "OPENAI_API_KEY",
            "DASHSCOPE_API_KEY",
            "ANTHROPIC_API_KEY",
            "GEMINI_API_KEY",
        ],
        HarnessKind::Cursor => &["CURSOR_API_KEY"],
    }
}

/// Files holding an agent's login, relative to the home directory.
pub fn login_files(harness: HarnessKind) -> &'static [&'static str] {
    match harness {
        HarnessKind::ClaudeCode => &[".claude/.credentials.json"],
        HarnessKind::Codex => &[".codex/auth.json"],
        // Only where there is no system keyring, which is where `agy` prefers to keep it.
        HarnessKind::Antigravity => &[".gemini/antigravity-cli/antigravity-oauth-token"],
        HarnessKind::Opencode => &[".local/share/opencode/auth.json"],
        // Where `kimi login` keeps its OAuth token (the key `oauth/kimi-code`).
        HarnessKind::Kimi => &[".kimi-code/credentials/oauth/kimi-code.json"],
        // Its sign-in is in `config.json`, unless the system has a keyring.
        HarnessKind::Copilot => &[".copilot/config.json"],
        HarnessKind::Grok => &[".grok/auth.json"],
        HarnessKind::Qwen => &[".qwen/oauth_creds.json"],
        // `.config/cursor/` on Linux, `.cursor/` on macOS.
        HarnessKind::Cursor => &[".config/cursor/auth.json", ".cursor/auth.json"],
    }
}

/// Whether the agent has to be signed in to work. opencode ships free models and may be set up
/// with a local one, so it doesn't.
pub fn needs_login(harness: HarnessKind) -> bool {
    harness != HarnessKind::Opencode
}

/// Files an agent reads its MCP servers from; later ones win.
pub fn mcp_files(harness: HarnessKind) -> &'static [&'static str] {
    match harness {
        HarnessKind::ClaudeCode => &[".claude/settings.json", ".claude.json"],
        HarnessKind::Codex => &[".codex/config.toml"],
        HarnessKind::Antigravity => &[".gemini/config/mcp_config.json"],
        HarnessKind::Opencode => &[
            ".config/opencode/opencode.json",
            ".config/opencode/opencode.jsonc",
        ],
        HarnessKind::Kimi => &[".kimi-code/mcp.json"],
        HarnessKind::Copilot => &[".copilot/mcp-config.json"],
        HarnessKind::Grok => &[".grok/config.toml"],
        HarnessKind::Qwen => &[".qwen/settings.json"],
        HarnessKind::Cursor => &[".cursor/mcp.json"],
    }
}

// ---------------------------------------------------------------------------
// MCP servers
// ---------------------------------------------------------------------------

/// The MCP servers defined in `text`, one of `harness`'s [`mcp_files`], as [`canonical_mcp`].
pub fn mcp_servers(harness: HarnessKind, text: &str) -> BTreeMap<String, Value> {
    let root = match harness {
        HarnessKind::Codex | HarnessKind::Grok => toml::from_str::<toml::Table>(text)
            .ok()
            .and_then(|t| serde_json::to_value(t).ok()),
        _ => parse_jsonc(text),
    }
    .unwrap_or_default();
    let servers = match harness {
        HarnessKind::Codex | HarnessKind::Grok => &root["mcp_servers"],
        HarnessKind::Opencode => {
            // opencode 2 nests them under `servers`.
            let nested = &root["mcp"]["servers"];
            if nested.is_object() && nested["type"].is_null() {
                nested
            } else {
                &root["mcp"]
            }
        }
        _ => &root["mcpServers"],
    };
    let Some(servers) = servers.as_object() else {
        return BTreeMap::new();
    };
    servers
        .iter()
        .filter_map(|(name, def)| Some((name.clone(), canonical_mcp(def)?)))
        .collect()
}

/// One server definition, whatever agent's dialect it is written in, as
/// `{command, args?, env?, cwd?}` or `{type: "http"|"sse", url, headers?}` (plus
/// `disabled: true`). References to variables become `${NAME}`. `None`: not a definition.
pub fn canonical_mcp(def: &Value) -> Option<Value> {
    let def = def.as_object()?;
    let text = |keys: &[&str]| {
        keys.iter()
            .find_map(|k| def.get(*k)?.as_str())
            .filter(|s| !s.is_empty())
            .map(var_refs)
    };
    let table = |keys: &[&str]| -> Map<String, Value> {
        let t = keys.iter().find_map(|k| def.get(*k)?.as_object());
        t.into_iter()
            .flatten()
            .filter_map(|(k, v)| {
                let v = match v {
                    Value::String(s) => var_refs(s),
                    Value::Number(_) | Value::Bool(_) => v.to_string(),
                    _ => return None,
                };
                Some((k.clone(), Value::String(v)))
            })
            .collect()
    };
    let mut out = Map::new();
    if let Some(url) = text(&["url", "serverUrl", "httpUrl"]) {
        let sse = def.get("type").and_then(Value::as_str) == Some("sse");
        out.insert("type".into(), json!(if sse { "sse" } else { "http" }));
        out.insert("url".into(), json!(url));
        let mut headers = table(&["headers", "http_headers"]);
        for (k, v) in def
            .get("env_http_headers")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
        {
            if let Some(v) = v.as_str() {
                headers.insert(k.clone(), json!(format!("${{{v}}}")));
            }
        }
        if let Some(v) = text(&["bearer_token_env_var"]) {
            headers.insert("Authorization".into(), json!(format!("Bearer ${{{v}}}")));
        }
        if !headers.is_empty() {
            out.insert("headers".into(), Value::Object(headers));
        }
    } else {
        let strings = |v: Option<&Value>| -> Vec<String> {
            v.and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|a| match a {
                    Value::String(s) => Some(var_refs(s)),
                    Value::Number(_) | Value::Bool(_) => Some(a.to_string()),
                    _ => None,
                })
                .collect()
        };
        let mut words = strings(def.get("command"));
        if let Some(c) = text(&["command"]) {
            words = vec![c];
        }
        words.extend(strings(def.get("args")));
        if words.is_empty() {
            return None;
        }
        out.insert("command".into(), json!(words.remove(0)));
        if !words.is_empty() {
            out.insert("args".into(), json!(words));
        }
        let mut env = table(&["env", "environment"]);
        for name in strings(def.get("env_vars")) {
            let value = json!(format!("${{{name}}}"));
            env.entry(name).or_insert(value);
        }
        if !env.is_empty() {
            out.insert("env".into(), Value::Object(env));
        }
        if let Some(cwd) = text(&["cwd"]) {
            out.insert("cwd".into(), json!(cwd));
        }
    }
    if def.get("enabled") == Some(&json!(false)) || def.get("disabled") == Some(&json!(true)) {
        out.insert("disabled".into(), json!(true));
    }
    Some(Value::Object(out))
}

/// opencode's `{env:NAME}` and Cursor's `${env:NAME}` -> `${NAME}`.
fn var_refs(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find("{env:") {
        let Some(end) = rest[i..].find('}') else {
            break;
        };
        // Cursor writes `${env:NAME}`.
        out.push_str(rest[..i].strip_suffix('$').unwrap_or(&rest[..i]));
        out.push_str(&format!("${{{}}}", &rest[i + 5..i + end]));
        rest = &rest[i + end + 1..];
    }
    out + rest
}

/// Fill in `${NAME}` and `${NAME:-default}`. Unknown names stay as they are.
pub fn expand_vars(s: &str, lookup: &dyn Fn(&str) -> Option<String>) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find("${") {
        let Some(end) = rest[i..].find('}') else {
            break;
        };
        out.push_str(&rest[..i]);
        let body = &rest[i + 2..i + end];
        let (name, default) = match body.split_once(":-") {
            Some((n, d)) => (n, Some(d.to_owned())),
            None => (body, None),
        };
        match lookup(name).filter(|v| !v.is_empty()).or(default) {
            Some(v) => out.push_str(&v),
            None => out.push_str(&rest[i..=i + end]),
        }
        rest = &rest[i + end + 1..];
    }
    out + rest
}

/// Equal for definitions that start the same server. `nonce` is made up per report, so the
/// result says nothing on its own.
pub fn mcp_hash(nonce: &[u8; 32], def: &Value) -> String {
    let def = canonical_mcp(def).unwrap_or_else(|| def.clone());
    content_hash(nonce, &stable_json(&def))
}

pub fn content_hash(nonce: &[u8; 32], content: &str) -> String {
    blake3::keyed_hash(nonce, content.as_bytes())
        .to_hex()
        .to_string()
}

/// Sorted keys, whether or not `serde_json` was built with `preserve_order`.
fn stable_json(v: &Value) -> String {
    match v {
        Value::Object(m) => {
            let sorted: BTreeMap<_, _> = m.iter().collect();
            let items: Vec<String> = sorted
                .iter()
                .map(|(k, v)| format!("{}:{}", json!(k), stable_json(v)))
                .collect();
            format!("{{{}}}", items.join(","))
        }
        Value::Array(a) => {
            let items: Vec<String> = a.iter().map(stable_json).collect();
            format!("[{}]", items.join(","))
        }
        _ => v.to_string(),
    }
}

/// JSON with comments and trailing commas.
pub fn parse_jsonc(text: &str) -> Option<Value> {
    let text = text.trim_start_matches('\u{feff}');
    if let Ok(v) = serde_json::from_str(text) {
        return Some(v);
    }
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut in_string = false;
    while let Some(c) = chars.next() {
        if in_string {
            out.push(c);
            match c {
                '\\' => out.extend(chars.next()),
                '"' => in_string = false,
                _ => {}
            }
            continue;
        }
        match (c, chars.peek()) {
            ('"', _) => {
                in_string = true;
                out.push(c);
            }
            ('/', Some('/')) => while chars.next_if(|c| *c != '\n').is_some() {},
            ('/', Some('*')) => {
                chars.next();
                let mut last = ' ';
                for c in chars.by_ref() {
                    if last == '*' && c == '/' {
                        break;
                    }
                    last = c;
                }
            }
            (']' | '}', _) => {
                let end = out.trim_end().len();
                if out[..end].ends_with(',') {
                    out.truncate(end - 1);
                }
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    serde_json::from_str(&out).ok()
}

// ---------------------------------------------------------------------------
// Masking
// ---------------------------------------------------------------------------

/// `text` (the file at `path`) with everything that may be a secret replaced by [`MASK`].
/// Structured files are parsed and printed again, so comments are gone. Errs on the side of
/// hiding too much.
pub fn mask_file(path: &str, text: &str) -> (String, bool) {
    if path.ends_with(".json") || path.ends_with(".jsonc") {
        return match parse_jsonc(text) {
            Some(v) => mask_json(&v),
            None => mask_unparsed(text),
        };
    }
    if path.ends_with(".toml") {
        let masked = toml::from_str::<toml::Table>(text).ok().and_then(|t| {
            let (v, masked) = mask_value(&serde_json::to_value(t).ok()?);
            let table: toml::Table = serde_json::from_value(v).ok()?;
            Some((toml::to_string_pretty(&table).ok()?, masked))
        });
        return masked.unwrap_or_else(|| mask_unparsed(text));
    }
    if path.ends_with(".md") {
        mask_text(text)
    } else {
        mask_unparsed(text)
    }
}

/// [`mask_value`], printed.
pub fn mask_json(v: &Value) -> (String, bool) {
    let (v, masked) = mask_value(v);
    (serde_json::to_string_pretty(&v).unwrap_or_default(), masked)
}

pub fn mask_value(v: &Value) -> (Value, bool) {
    let mut masked = false;
    let v = mask_node(v, false, &mut masked);
    (v, masked)
}

/// `hide`: inside something whose values are all secret (`env`, `headers`).
fn mask_node(v: &Value, hide: bool, masked: &mut bool) -> Value {
    match v {
        Value::Object(m) => Value::Object(
            m.iter()
                .map(|(k, v)| {
                    let hide = hide || hides_values(k) || secret_name(k);
                    (mask_words(k, false, masked), mask_node(v, hide, masked))
                })
                .collect(),
        ),
        Value::Array(a) => {
            let mut next_is_secret = false;
            Value::Array(
                a.iter()
                    .map(|v| {
                        let hide = hide || std::mem::take(&mut next_is_secret);
                        if let Value::String(s) = v {
                            next_is_secret = secret_flag(s);
                            if !hide {
                                return Value::String(mask_lines(s, true, masked));
                            }
                        }
                        mask_node(v, hide, masked)
                    })
                    .collect(),
            )
        }
        Value::Null | Value::Bool(_) => v.clone(),
        Value::String(s) if s.is_empty() => v.clone(),
        _ if hide => {
            *masked = true;
            json!(MASK)
        }
        Value::String(s) => Value::String(mask_lines(s, false, masked)),
        Value::Number(_) => v.clone(),
    }
}

/// Prose, Markdown, YAML front matter.
pub fn mask_text(text: &str) -> (String, bool) {
    let mut masked = false;
    let out = mask_lines(text, false, &mut masked);
    (out, masked)
}

/// A config file we can't parse: no value in it is shown.
fn mask_unparsed(text: &str) -> (String, bool) {
    let lines: Vec<String> = text
        .lines()
        .map(|l| match l.find([':', '=']) {
            Some(i) if !l[i + 1..].trim().is_empty() => {
                let mut ignored = false;
                format!("{} {MASK}", mask_words(&l[..=i], false, &mut ignored))
            }
            Some(_) => l.to_owned(),
            None if l.trim().len() > 2 => MASK.to_owned(),
            None => l.to_owned(),
        })
        .collect();
    (lines.join("\n"), true)
}

fn plain(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn hides_values(key: &str) -> bool {
    let k = plain(key);
    ["env", "environment", "headers", "httpheaders", "envvars"].contains(&k.as_str())
        || k.ends_with("headers")
        || k.ends_with("environment")
}

/// Does something called `name` hold a secret?
fn secret_name(name: &str) -> bool {
    let k = plain(name);
    if k.is_empty() || k.ends_with("envvar") || k.ends_with("tokens") || k.ends_with("tokenlimit") {
        // `bearer_token_env_var` names a variable, `max_tokens` is a number.
        return k.ends_with("accesstokens") || k.ends_with("authtokens");
    }
    const PARTS: &[&str] = &[
        "token",
        "secret",
        "passw",
        "passphrase",
        "apikey",
        "accesskey",
        "privatekey",
        "credential",
        "authorization",
        "bearer",
        "cookie",
        "signature",
        "webhook",
        "dsn",
        "connectionstring",
    ];
    const ENDS: &[&str] = &["key", "keys", "auth", "pat", "pwd", "pass", "pin", "jwt"];
    const WORDS_WITH_ENDS: &[&str] = &["monkey", "hotkey", "keyspass", "bypass", "compat", "spin"];
    PARTS.iter().any(|p| k.contains(p))
        || (ENDS.iter().any(|e| k.ends_with(e)) && !WORDS_WITH_ENDS.iter().any(|w| k.ends_with(w)))
}

/// A command line flag whose value is the next argument.
fn secret_flag(arg: &str) -> bool {
    let Some(name) = arg.strip_prefix('-') else {
        return false;
    };
    if arg.contains('=') {
        return false;
    }
    let long = name.trim_start_matches('-');
    secret_name(long)
        || hides_values(long)
        || ["header", "user", "u", "H", "e", "p", "k"].contains(&long)
}

/// `in_args`: every `NAME=value` is an assignment (`docker run -e NAME=value`).
fn mask_lines(text: &str, in_args: bool, masked: &mut bool) -> String {
    let mut out = Vec::new();
    let mut in_key = false;
    // Indentation of a YAML `env:` / `headers:` block we are inside.
    let mut block: Option<usize> = None;
    for line in text.split('\n') {
        if in_key || (line.contains("-----BEGIN") && line.contains("PRIVATE")) {
            let begin = line.rfind("-----BEGIN");
            let ended = line.rfind("-----END").is_some_and(|e| begin < Some(e));
            in_key = !ended;
            *masked = true;
            out.push(MASK.to_owned());
            continue;
        }
        let trimmed = line.trim_start();
        let indent = line.len() - trimmed.len();
        if !trimmed.is_empty() && block.is_some_and(|b| indent <= b) {
            block = None;
        }
        if block.is_some() && !trimmed.is_empty() {
            *masked = true;
            let key = trimmed
                .split(':')
                .next()
                .filter(|k| k.len() < trimmed.len());
            out.push(match key {
                Some(k) => format!("{}{k}: {MASK}", &line[..indent]),
                None => format!("{}{MASK}", &line[..indent]),
            });
            continue;
        }
        if let Some(key) = trimmed.trim_end().strip_suffix(':')
            && !key.contains(char::is_whitespace)
            && (hides_values(key) || secret_name(key))
        {
            block = Some(indent);
        }
        out.push(mask_words(line, in_args, masked));
    }
    out.join("\n")
}

const QUOTES: &[char] = &['"', '\'', '`'];

/// One line of text.
fn mask_words(line: &str, in_args: bool, masked: &mut bool) -> String {
    let mut out = String::new();
    let mut rest = line;
    // `Bearer`, `--token`, `password is`: the next word is the secret.
    let mut hide_next = false;
    while !rest.is_empty() {
        let gap = rest.len() - rest.trim_start().len();
        out.push_str(&rest[..gap]);
        rest = &rest[gap..];
        if rest.is_empty() {
            break;
        }
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        let word = &rest[..end];

        // `NAME=value`, `"name": "value"`, `name: value`; the first one that is a secret.
        let assignment = word
            .match_indices(['=', ':'])
            .filter(|(i, _)| !word[*i..].starts_with("://"))
            .find_map(|(i, sep)| {
                let name = word[..i].trim_end_matches(QUOTES);
                let start = name
                    .rfind(|c: char| !(c.is_alphanumeric() || "_-.".contains(c)))
                    .map_or(0, |s| {
                        s + name[s..].chars().next().map_or(1, char::len_utf8)
                    });
                // A quote opened before the name.
                let quote = word[..start].chars().next_back();
                let name = &name[start..];
                let secret = secret_name(name) || (in_args && sep == "=" && !name.is_empty());
                let in_url = word[..start].contains("://");
                (secret && !in_url).then_some((i, quote.filter(|q| QUOTES.contains(q))))
            });
        if let Some((i, quote)) = assignment {
            let value = &rest[i + 1..];
            let start = value.len() - value.trim_start().len();
            let stop = value_end(&value[start..], quote);
            if stop > 0 {
                *masked = true;
                out.push_str(&mask_word(&rest[..i], masked));
                out.push_str(&rest[i..i + 1 + start]);
                out.push_str(MASK);
                rest = &value[start + stop..];
                hide_next = false;
                continue;
            }
        }
        let core = word.trim_matches(|c: char| QUOTES.contains(&c) || "(),;[]{}<>".contains(c));
        if hide_next && !core.is_empty() && !core.eq_ignore_ascii_case("is") {
            *masked = true;
            out.push_str(&word.replacen(core, MASK, 1));
            hide_next = false;
        } else {
            out.push_str(&mask_word(word, masked));
            let w = core.trim_end_matches([':', '=']);
            let lower = w.to_ascii_lowercase();
            hide_next = (hide_next && core.eq_ignore_ascii_case("is"))
                || ["bearer", "basic"].contains(&lower.as_str())
                || (w.starts_with("--") && secret_flag(w))
                || ["password", "passwd", "passphrase"].contains(&lower.as_str());
        }
        rest = &rest[end..];
    }
    out
}

/// Length of a value that starts at `v`: up to its closing quote, or the one that closes
/// `open` (`-H 'Authorization: Bearer x'`), else the word or the whole `Bearer …`.
fn value_end(v: &str, open: Option<char>) -> usize {
    let Some(first) = v.chars().next() else {
        return 0;
    };
    let closing = |quote: char, from: usize| {
        let mut escaped = false;
        v.char_indices().skip(from).find(|(_, c)| {
            let hit = *c == quote && !escaped;
            escaped = *c == '\\' && !escaped;
            hit
        })
    };
    if QUOTES.contains(&first) {
        return closing(first, 1).map_or(v.len(), |(i, c)| i + c.len_utf8());
    }
    if let Some((i, _)) = open.and_then(|q| closing(q, 0)) {
        return i;
    }
    let lower = v.to_ascii_lowercase();
    if ["bearer ", "basic ", "token "]
        .iter()
        .any(|s| lower.starts_with(s))
    {
        return v.len();
    }
    v.find(char::is_whitespace).unwrap_or(v.len())
}

fn mask_word(word: &str, masked: &mut bool) -> String {
    if let Some(i) = word.find("://") {
        return mask_url(word, i + 3, masked);
    }
    if looks_secret(word) {
        *masked = true;
        // Keep the punctuation around it.
        let core = word.trim_matches(|c: char| QUOTES.contains(&c) || "(),;[]{}<>".contains(c));
        return word.replacen(core, MASK, 1);
    }
    word.to_owned()
}

/// Hides credentials before the `@`, every query value, the fragment, and path segments
/// that look like keys (`https://hooks.example.com/T0/B0/a8f…`).
fn mask_url(word: &str, host_at: usize, masked: &mut bool) -> String {
    let (scheme, after) = word.split_at(host_at);
    let tail = after
        .find(|c: char| QUOTES.contains(&c) || "<>)]},".contains(c))
        .unwrap_or(after.len());
    let (url, tail) = after.split_at(tail);
    let (url, fragment) = url
        .split_once('#')
        .map_or((url, None), |(u, f)| (u, Some(f)));
    let (base, query) = url
        .split_once('?')
        .map_or((url, None), |(u, q)| (u, Some(q)));
    // The password may itself contain `/` or `@`.
    let host_start = base.rfind('@').map_or(0, |i| i + 1);
    let mut out = scheme.to_owned();
    if host_start > 0 {
        *masked = true;
        out.push_str(MASK);
        out.push('@');
    }
    let segments: Vec<String> = base[host_start..]
        .split('/')
        .map(|s| {
            if looks_secret(s) {
                *masked = true;
                MASK.to_owned()
            } else {
                s.to_owned()
            }
        })
        .collect();
    out.push_str(&segments.join("/"));
    if let Some(q) = query {
        *masked = true;
        let pairs: Vec<String> = q
            .split('&')
            .map(|p| match p.split_once('=') {
                Some((k, _)) => format!("{k}={MASK}"),
                None => MASK.to_owned(),
            })
            .collect();
        out.push('?');
        out.push_str(&pairs.join("&"));
    }
    if fragment.is_some_and(|f| !f.is_empty()) {
        *masked = true;
        out.push('#');
        out.push_str(MASK);
    }
    // Something may follow the URL without a space.
    out + &mask_tail(tail, masked)
}

fn mask_tail(tail: &str, masked: &mut bool) -> String {
    if looks_secret(tail) {
        *masked = true;
        return MASK.to_owned();
    }
    tail.to_owned()
}

/// Well-known key prefixes, and long runs of letters mixed with digits.
pub fn looks_secret(word: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "sk-",
        "sk_",
        "pk_",
        "rk_",
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
        "github_pat_",
        "glpat-",
        "xoxb-",
        "xoxp-",
        "xoxa-",
        "xapp-",
        "AIza",
        "ya29.",
        "AKIA",
        "ASIA",
        "npm_",
        "hf_",
        "pypi-",
        "eyJ",
        "gsk_",
        "tvly-",
        "ctx7sk",
        "lin_api_",
        "ntn_",
        "1//0",
    ];
    word.split(|c: char| !(c.is_ascii_alphanumeric() || "_-.+/".contains(c)))
        .any(|run| {
            PREFIXES
                .iter()
                .any(|p| run.len() >= p.len() + 8 && run.starts_with(p))
                || run.split(['-', '_', '.', '/', '+']).any(|piece| {
                    let digits = piece.bytes().filter(u8::is_ascii_digit).count();
                    (piece.len() >= 16 && digits > 0 && digits < piece.len()) || piece.len() >= 32
                })
                || is_uuid(run)
        })
}

fn is_uuid(s: &str) -> bool {
    s.len() == 36
        && s.split('-').map(str::len).eq([8, 4, 4, 4, 12])
        && s.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: &str = "hunter2secret";

    fn hidden(path: &str, text: &str) -> String {
        let (out, masked) = mask_file(path, text);
        assert!(masked, "nothing masked in {out}");
        for s in [S, "hunter2", "2secret"] {
            assert!(!out.contains(s), "{s} leaked from {text:?}:\n{out}");
        }
        out
    }

    #[test]
    fn masks_json() {
        for t in [
            format!(r#"{{"env":{{"FOO":"{S}"}}}}"#),
            format!(r#"{{"env":{{"FOO":{{"nested":["{S}"]}}}}}}"#),
            format!(r#"{{"headers":{{"X-Anything":"{S}"}}}}"#),
            format!(r#"{{"mcpServers":{{"a":{{"headers":{{"Authorization":"Bearer {S}"}}}}}}}}"#),
            format!(r#"{{"args":["--api-key","{S}"]}}"#),
            format!(r#"{{"args":["--api-key={S}"]}}"#),
            format!(r#"{{"args":["run","-e","ANY={S}","img"]}}"#),
            format!(r#"{{"args":["--header","Authorization: Bearer {S}"]}}"#),
            format!(r#"{{"args":["mcp-remote","https://x.io/mcp","--header","X-K:{S}"]}}"#),
            format!(r#"{{"args":["--header=Authorization: Bearer {S}"]}}"#),
            format!(r#"{{"args":["-u","me:{S}"]}}"#),
            format!(r#"{{"args":["postgres://me:{S}@db/x"]}}"#),
            format!(r#"{{"args":["postgres://me:a/b@{S}@db/x"]}}"#),
            format!(r#"{{"url":"https://x.io/mcp?key={S}&b={S}#{S}"}}"#),
            format!(r#"{{"url":"https://{S}@x.io/mcp"}}"#),
            format!(r#"{{"url":"https://x.io/{S}0123456789/mcp"}}"#),
            format!(r#"{{"client_secret":"{S}"}}"#),
            format!(r#"{{"clientSecret":["{S}"]}}"#),
            format!(r#"{{"password":{{"value":"{S}"}}}}"#),
            format!(r#"{{"apiKeyHelper":"echo {S}"}}"#),
            format!(r#"{{"command":"sh -c 'API_KEY={S} run'"}}"#),
            format!(r#"{{"command":"curl -H \"Authorization: Bearer {S}\" https://x.io"}}"#),
            format!(r#"{{"command":"curl -H 'X-Api-Key: {S}' x"}}"#),
            format!(r#"{{"allow":["Bash(TOKEN='{S} a b' x)"]}}"#),
            format!("{{// token {S}\n\"password\":\"{S}\",}}"),
            format!(r#"{{"env":{{"K":"{S}"}}, broken"#),
            format!(r#"{{"command":"x '{{\"a\":1,\"password\":\"{S}\"}}'"}}"#),
            format!(r#"{{"command":"A=1;DB_PASSWORD={S};run"}}"#),
            format!(r#"{{"command":"mysql --password {S} --user={S}x"}}"#)
                .replace(&format!("--user={S}x"), ""),
        ] {
            hidden("a.json", &t);
        }
        let out = hidden(
            ".claude/settings.json",
            &format!(r#"{{"model":"opus","max_tokens":4096,"env":{{"FOO":"{S}"}}}}"#),
        );
        assert!(out.contains("\"opus\"") && out.contains("4096") && out.contains("FOO"));
    }

    #[test]
    fn masks_toml_and_text() {
        let out = hidden(
            ".codex/config.toml",
            &format!(
                "model = \"gpt-6\" # {S}\n[mcp_servers.gh]\ncommand = \"npx\"\nargs = [\"--token\", \"{S}\"]\n\
                 bearer_token_env_var = \"GH_VAR\"\n[mcp_servers.gh.env]\nX = \"{S}\"\n\
                 [mcp_servers.b.http_headers]\nX-Y = \"{S}\"\n"
            ),
        );
        assert!(
            out.contains("gpt-6") && out.contains("npx") && out.contains("GH_VAR"),
            "{out}"
        );
        hidden("x.toml", &format!("a = \"{S}\"\nb = [\n\"{S}\"\n"));
        for t in [
            format!("export GITHUB_TOKEN={S}"),
            format!("export GITHUB_TOKEN=\"{S} with spaces {S}\""),
            format!("The password is {S}."),
            format!("password: {S}"),
            format!("Use `Authorization: Bearer {S}`"),
            format!("curl -H 'Authorization: token {S}' https://api.github.com"),
            format!("see <https://me:{S}@git.io/x>"),
            format!("[docs](https://x.io/?t={S})"),
            format!(
                "-----BEGIN OPENSSH PRIVATE KEY-----\n{S}\n{S}\n-----END OPENSSH PRIVATE KEY-----"
            ),
            format!(
                "---\nmcpServers:\n  a:\n    env:\n      FOO: {S}\n      B: {S}\n    command: npx\n---"
            ),
            format!("run --api-key {S} now"),
        ] {
            hidden("CLAUDE.md", &t);
        }
        for key in [
            "sk-ant-api03-abcdefgh",
            "ghp_abcdefghijklmnop",
            "AIzaSyAbcdefghij",
            "eyJhbGciOi.eyJzdWIi.abc",
            "0190a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b",
            "9f86d081884c7d659a2feaa0c55ad015",
        ] {
            let (out, masked) = mask_text(&format!("use \"{key}\", ok"));
            assert!(masked && !out.contains(key), "{out}");
            assert!(out.ends_with("\", ok"), "{out}");
        }
    }

    #[test]
    fn leaves_ordinary_text_readable() {
        for t in [
            "# Rules\n\n- Run `make lint test` before committing: it must pass.\n- Files live in crates/hub/src/api/access.rs\n",
            "Use gemini-3.1-flash-lite-preview, see https://example.com/docs/getting-started",
            "monkey: yes\nNote: keys are sorted",
        ] {
            assert_eq!(mask_text(t), (t.to_owned(), false));
        }
    }

    #[test]
    fn mcp_dialects_agree() {
        let stdio = json!({"command": "npx", "args": ["-y", "x"], "env": {"A": "1"}});
        let http = json!({"type": "http", "url": "https://x/mcp", "headers": {"Authorization": "Bearer ${T}"}});
        for (h, text) in [
            (
                HarnessKind::ClaudeCode,
                r#"{"mcpServers":{"s":{"type":"stdio","command":"npx","args":["-y","x"],"env":{"A":"1"}},
                   "h":{"type":"http","url":"https://x/mcp","headers":{"Authorization":"Bearer ${T}"}}}}"#,
            ),
            (
                HarnessKind::Codex,
                "[mcp_servers.s]\ncommand=\"npx\"\nargs=[\"-y\",\"x\"]\nstartup_timeout_sec=20\nenv={A=\"1\"}\n\
                 [mcp_servers.h]\nurl=\"https://x/mcp\"\nbearer_token_env_var=\"T\"\n",
            ),
            (
                HarnessKind::Antigravity,
                r#"{"mcpServers":{"s":{"command":"npx","args":["-y","x"],"env":{"A":"1"}},
                   "h":{"serverUrl":"https://x/mcp","headers":{"Authorization":"Bearer ${T}"}}}}"#,
            ),
            (
                HarnessKind::Opencode,
                r#"{"mcp":{"s":{"type":"local","command":["npx","-y","x"],"environment":{"A":"1"}},
                   "h":{"type":"remote","url":"https://x/mcp","headers":{"Authorization":"Bearer {env:T}"},},}}"#,
            ),
            (
                HarnessKind::Opencode,
                r#"{"mcp":{"servers":{"s":{"type":"local","command":["npx","-y","x"],"environment":{"A":"1"}},
                   "h":{"type":"remote","url":"https://x/mcp","headers":{"Authorization":"Bearer {env:T}"}}}}}"#,
            ),
            (
                HarnessKind::Grok,
                "[mcp_servers.s]\ncommand=\"npx\"\nargs=[\"-y\",\"x\"]\nenv={A=\"1\"}\n\
                 [mcp_servers.h]\nurl=\"https://x/mcp\"\nbearer_token_env_var=\"T\"\n",
            ),
            (
                HarnessKind::Cursor,
                r#"{"mcpServers":{"s":{"command":"npx","args":["-y","x"],"env":{"A":"1"}},
                   "h":{"url":"https://x/mcp","headers":{"Authorization":"Bearer ${env:T}"}}}}"#,
            ),
            (
                HarnessKind::Qwen,
                r#"{"mcpServers":{"s":{"command":"npx","args":["-y","x"],"env":{"A":"1"}},
                   "h":{"httpUrl":"https://x/mcp","headers":{"Authorization":"Bearer ${T}"}}}}"#,
            ),
            (
                HarnessKind::Kimi,
                r#"{"mcpServers":{"s":{"command":"npx","args":["-y","x"],"env":{"A":"1"}},
                   "h":{"url":"https://x/mcp","headers":{"Authorization":"Bearer ${T}"}}}}"#,
            ),
            (
                HarnessKind::Copilot,
                r#"{"mcpServers":{"s":{"type":"local","command":"npx","args":["-y","x"],"env":{"A":"1"},"tools":["*"]},
                   "h":{"type":"http","url":"https://x/mcp","headers":{"Authorization":"Bearer ${T}"}}}}"#,
            ),
        ] {
            let got = mcp_servers(h, text);
            assert_eq!(got.get("s"), Some(&stdio), "{h}");
            assert_eq!(got.get("h"), Some(&http), "{h}");
            assert_eq!(got.len(), 2);
        }
        let sse = mcp_servers(
            HarnessKind::ClaudeCode,
            r#"{"mcpServers":{"a":{"type":"sse","url":"https://x/sse"}}}"#,
        );
        assert_eq!(sse["a"]["type"], "sse");
        let off = mcp_servers(
            HarnessKind::Codex,
            "[mcp_servers.a]\ncommand=\"x\"\nenabled=false",
        );
        assert_eq!(off["a"]["disabled"], true);
        assert!(mcp_servers(HarnessKind::ClaudeCode, "{nope").is_empty());

        let n = [7; 32];
        assert_eq!(
            mcp_hash(&n, &stdio),
            mcp_hash(
                &n,
                &json!({"env": {"A": "1"}, "type": "stdio", "args": ["-y", "x"], "command": "npx"})
            )
        );
        assert_ne!(mcp_hash(&n, &stdio), mcp_hash(&n, &http));
        assert_ne!(mcp_hash(&n, &stdio), mcp_hash(&[8; 32], &stdio));
    }

    #[test]
    fn expands_variables() {
        let get = |n: &str| (n == "T").then(|| "v".to_owned());
        assert_eq!(expand_vars("a ${T} ${U:-d} ${U} ${", &get), "a v d ${U} ${");
    }
}
