//! Per-harness quota, rate-limit, and local usage collection on a `turnoutd` node.
//!
//! Answers [`turnout_protocol::rpc::HubRequest::GetHarnessUsage`].
//!
//! Security & reliability invariants:
//! * Every HTTP client is built with [`crate::tls::http`] (never `reqwest::Client::new()`).
//! * Tight timeouts (8 s) on all network and CLI probes so a slow endpoint never stalls the Hub.
//! * Raw tokens, API keys, and credential files NEVER leave this module or appear in any field of
//!   [`HarnessUsage`] (including `account`, `plan`, `extra`, and `error`).
//! * Never fabricate numbers: harnesses without a client quota API return [`UsageStatus::Unsupported`]
//!   with an honest explanation.

use base64::Engine as _;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, SystemTime};
use turnout_protocol::{
    agent_setup,
    model::HarnessKind,
    now_ms,
    usage::{HarnessUsage, LocalUsageStats, UsageCredits, UsageFact, UsageStatus, UsageWindow},
};

const PROBE_TIMEOUT: Duration = Duration::from_secs(8);
const KEYRING_TIMEOUT: Duration = Duration::from_secs(2);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// Whether `harness` is installed (or explicitly configured via `TURNOUT_HARNESS_CMD_*`) here.
pub fn is_installed(harness: HarnessKind) -> bool {
    crate::runner::acp::configured_command(harness).is_some()
        || crate::capabilities::harness_binaries(harness)
            .iter()
            .any(|b| crate::capabilities::which(b).is_some())
}

/// Query usage for one harness on this node.
pub async fn fetch(harness: HarnessKind) -> HarnessUsage {
    if !is_installed(harness) {
        return HarnessUsage::not_installed(harness);
    }
    let home = crate::agent_config::home();
    match harness {
        HarnessKind::ClaudeCode => fetch_claude(home.as_deref()).await,
        HarnessKind::Codex => fetch_codex(home.as_deref()).await,
        HarnessKind::Antigravity => fetch_antigravity().await,
        HarnessKind::Copilot => fetch_copilot(home.as_deref()).await,
        HarnessKind::Opencode => fetch_opencode(home.as_deref()).await,
        HarnessKind::Kimi => fetch_kimi(home.as_deref()).await,
        HarnessKind::Grok => fetch_grok(home.as_deref()),
        HarnessKind::Qwen => fetch_qwen(home.as_deref()),
    }
}

fn http_client() -> Result<reqwest::Client, String> {
    crate::tls::http()
        .timeout(PROBE_TIMEOUT)
        .connect_timeout(CONNECT_TIMEOUT)
        .build()
        .map_err(|e| format!("failed to build HTTP client: {e}"))
}

fn sanitize_err(s: &str) -> String {
    let first = s.lines().next().unwrap_or(s).trim();
    let clipped: String = first.chars().take(240).collect();
    agent_setup::mask_text(&clipped).0
}

fn env_var(name: &str) -> Option<String> {
    let private = crate::child_env::private_names();
    if private.iter().any(|p| p == name) {
        return None;
    }
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

async fn run_cli(
    bin: &str,
    args: &[&str],
    timeout: Duration,
) -> Result<std::process::Output, String> {
    let mut cmd = tokio::process::Command::new(bin);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    for k in crate::child_env::private_names() {
        cmd.env_remove(k);
    }
    tokio::time::timeout(timeout, cmd.output())
        .await
        .map_err(|_| format!("`{bin}` timed out after {}s", timeout.as_secs()))?
        .map_err(|e| format!("failed to run `{bin}`: {e}"))
}

fn read_small_file(path: &Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > 2 * 1024 * 1024 {
        return None;
    }
    std::fs::read_to_string(path).ok()
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

fn num_f64(v: &Value) -> Option<f64> {
    v.as_f64()
        .or_else(|| v.as_i64().map(|n| n as f64))
        .or_else(|| v.as_u64().map(|n| n as f64))
        .or_else(|| v.as_str().and_then(|s| s.trim().parse::<f64>().ok()))
}

// ---------------------------------------------------------------------------
// Claude Code
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
struct ClaudeCreds {
    access_token: Option<String>,
    plan: Option<String>,
}

fn format_claude_plan(sub_type: Option<&str>, rate_tier: Option<&str>) -> Option<String> {
    if let Some(tier) = rate_tier {
        let low = tier.to_ascii_lowercase();
        if low.contains("max_20x") || low.contains("max-20x") {
            return Some("Claude Max (20x)".into());
        }
        if low.contains("max_5x") || low.contains("max-5x") {
            return Some("Claude Max (5x)".into());
        }
        if low.contains("max") {
            return Some("Claude Max".into());
        }
        if low.contains("enterprise") {
            return Some("Claude Enterprise".into());
        }
        if low.contains("team") {
            return Some("Claude Team".into());
        }
        if low.contains("pro") {
            return Some("Claude Pro".into());
        }
    }
    let sub = sub_type?.trim();
    if sub.is_empty() {
        return None;
    }
    Some(match sub.to_ascii_lowercase().as_str() {
        "pro" => "Claude Pro".into(),
        "max" => "Claude Max".into(),
        "team" => "Claude Team".into(),
        "enterprise" => "Claude Enterprise".into(),
        "free" => "Claude Free".into(),
        other => format!("Claude {}", title_word(other)),
    })
}

fn parse_claude_credentials(text: &str) -> Option<ClaudeCreds> {
    let v: Value = serde_json::from_str(text).ok()?;
    let oauth = v.get("claudeAiOauth").unwrap_or(&v);
    let access_token = oauth
        .get("accessToken")
        .or_else(|| oauth.get("access_token"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let plan = format_claude_plan(
        oauth.get("subscriptionType").and_then(Value::as_str),
        oauth.get("rateLimitTier").and_then(Value::as_str),
    );
    if access_token.is_none() && plan.is_none() {
        return None;
    }
    Some(ClaudeCreds { access_token, plan })
}

async fn load_claude_creds(home: Option<&Path>) -> Option<ClaudeCreds> {
    if let Some(tok) = env_var("CLAUDE_CODE_OAUTH_TOKEN") {
        return Some(ClaudeCreds {
            access_token: Some(tok),
            plan: None,
        });
    }
    let cred_path = env_var("CLAUDE_CONFIG_DIR")
        .map(|d| PathBuf::from(d).join(".credentials.json"))
        .or_else(|| home.map(|h| h.join(".claude/.credentials.json")));
    if let Some(path) = cred_path
        && let Some(text) = read_small_file(&path)
        && let Some(creds) = parse_claude_credentials(&text)
        && creds.access_token.is_some()
    {
        return Some(creds);
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(out) = run_cli(
            "security",
            &[
                "find-generic-password",
                "-s",
                "Claude Code-credentials",
                "-w",
            ],
            KEYRING_TIMEOUT,
        )
        .await
            && out.status.success()
        {
            let text = String::from_utf8_lossy(&out.stdout);
            if let Some(creds) = parse_claude_credentials(text.trim())
                && creds.access_token.is_some()
            {
                return Some(creds);
            }
        }
    }
    let _ = KEYRING_TIMEOUT;
    None
}

async fn fetch_claude(home: Option<&Path>) -> HarnessUsage {
    let Some(creds) = load_claude_creds(home).await else {
        if env_var("CLAUDE_CODE_USE_BEDROCK").is_some() {
            return HarnessUsage::unsupported(
                HarnessKind::ClaudeCode,
                Some("Amazon Bedrock".into()),
                "Usage for Amazon Bedrock is billed and tracked in AWS Billing.",
            );
        }
        if env_var("CLAUDE_CODE_USE_VERTEX").is_some() {
            return HarnessUsage::unsupported(
                HarnessKind::ClaudeCode,
                Some("Google Vertex AI".into()),
                "Usage for Google Vertex AI is billed and tracked in Google Cloud Console.",
            );
        }
        if env_var("ANTHROPIC_API_KEY").is_some() || env_var("ANTHROPIC_AUTH_TOKEN").is_some() {
            let mut u = HarnessUsage::unsupported(
                HarnessKind::ClaudeCode,
                Some("Anthropic API key".into()),
                "Anthropic API key usage is tracked in console.anthropic.com.",
            );
            u.extra.push(UsageFact {
                label: "Dashboard".into(),
                value: "console.anthropic.com".into(),
            });
            return u;
        }
        return HarnessUsage::not_signed_in(
            HarnessKind::ClaudeCode,
            "Claude Code is installed but not signed in on this node.",
        );
    };

    let Some(token) = creds.access_token else {
        return HarnessUsage::not_signed_in(
            HarnessKind::ClaudeCode,
            "Claude Code has no OAuth access token on this node.",
        );
    };

    let client = match http_client() {
        Ok(c) => c,
        Err(e) => return HarnessUsage::error(HarnessKind::ClaudeCode, e),
    };

    let resp = client
        .get("https://api.anthropic.com/api/oauth/usage")
        .header("Authorization", format!("Bearer {token}"))
        .header("anthropic-beta", "oauth-2025-04-20")
        .header("User-Agent", "claude-code/2.1.0")
        .header("Accept", "application/json")
        .send()
        .await;

    let resp = match resp {
        Ok(r) => r,
        Err(e) => {
            return HarnessUsage::error(
                HarnessKind::ClaudeCode,
                format!(
                    "Could not reach Anthropic usage API: {}",
                    sanitize_err(&e.to_string())
                ),
            );
        }
    };

    let status = resp.status();
    if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
        return HarnessUsage::error(
            HarnessKind::ClaudeCode,
            "Claude Code OAuth token was rejected or expired. Run `claude login` to refresh.",
        );
    }
    if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
        return HarnessUsage::error(
            HarnessKind::ClaudeCode,
            "Rate-limited by Anthropic usage API (HTTP 429). Try refreshing again in a minute.",
        );
    }
    if !status.is_success() {
        return HarnessUsage::error(
            HarnessKind::ClaudeCode,
            format!("Anthropic usage API returned HTTP {}", status.as_u16()),
        );
    }

    let body = match resp.text().await {
        Ok(t) => t,
        Err(e) => {
            return HarnessUsage::error(
                HarnessKind::ClaudeCode,
                format!(
                    "Failed reading Anthropic response: {}",
                    sanitize_err(&e.to_string())
                ),
            );
        }
    };

    match parse_claude_usage(&body, creds.plan, now_ms()) {
        Ok(u) => u,
        Err(e) => HarnessUsage::error(HarnessKind::ClaudeCode, e),
    }
}

pub(crate) fn parse_claude_usage(
    body: &str,
    plan: Option<String>,
    now: i64,
) -> Result<HarnessUsage, String> {
    let v: Value =
        serde_json::from_str(body).map_err(|e| format!("Invalid Anthropic usage JSON: {e}"))?;
    let mut windows = Vec::new();

    let mut push_window = |key: &str, label: &str| {
        if let Some(obj) = v.get(key).and_then(Value::as_object)
            && let Some(util) = obj.get("utilization").and_then(num_f64)
        {
            let resets_at = obj
                .get("resets_at")
                .and_then(Value::as_str)
                .and_then(parse_rfc3339_ms);
            windows.push(UsageWindow {
                label: label.to_owned(),
                group: None,
                used_percent: Some(round1(util.clamp(0.0, 100.0))),
                used: None,
                limit: None,
                unit: None,
                unlimited: false,
                resets_at,
                detail: None,
            });
        }
    };

    push_window("five_hour", "5-hour session");
    push_window("seven_day", "Weekly (all models)");
    push_window("seven_day_sonnet", "Weekly (Sonnet)");
    push_window("seven_day_opus", "Weekly (Opus)");

    let credits = v.get("extra_usage").and_then(Value::as_object).map(|ex| {
        let enabled = ex
            .get("is_enabled")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        // Anthropic reports extra_usage used_credits and monthly_limit in USD cents.
        let used = ex
            .get("used_credits")
            .and_then(num_f64)
            .map(|c| c.round() / 100.0);
        let limit = ex
            .get("monthly_limit")
            .and_then(num_f64)
            .map(|c| c.round() / 100.0);
        let currency = ex
            .get("currency")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned)
            .or_else(|| (used.is_some() || limit.is_some()).then(|| "USD".into()));
        let note = if !enabled {
            Some("Extra usage disabled".into())
        } else {
            None
        };
        UsageCredits {
            enabled,
            unlimited: false,
            used,
            limit,
            balance: None,
            currency,
            note,
        }
    });

    Ok(HarnessUsage {
        harness: HarnessKind::ClaudeCode,
        status: UsageStatus::Ok,
        installed: true,
        node_id: None,
        node_name: None,
        plan,
        account: None,
        windows,
        credits,
        local_stats: None,
        extra: Vec::new(),
        error: None,
        fetched_at: now,
    })
}

// ---------------------------------------------------------------------------
// Codex
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
struct CodexAuth {
    access_token: Option<String>,
    account_id: Option<String>,
    email: Option<String>,
    plan: Option<String>,
    has_api_key: bool,
}

fn codex_home(home: Option<&Path>) -> Option<PathBuf> {
    env_var("CODEX_HOME")
        .map(PathBuf::from)
        .or_else(|| home.map(|h| h.join(".codex")))
}

fn decode_jwt_claims(jwt: &str) -> Option<Value> {
    let payload_b64 = jwt.split('.').nth(1)?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload_b64)
        .or_else(|_| base64::engine::general_purpose::URL_SAFE.decode(payload_b64))
        .ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn format_codex_plan(plan: &str) -> String {
    match plan.trim().to_ascii_lowercase().as_str() {
        "free" => "ChatGPT Free".into(),
        "plus" => "ChatGPT Plus".into(),
        "pro" => "ChatGPT Pro".into(),
        "team" => "ChatGPT Team".into(),
        "enterprise" => "ChatGPT Enterprise".into(),
        "edu" => "ChatGPT Edu".into(),
        other => format!("ChatGPT {}", title_word(other)),
    }
}

fn parse_codex_auth(text: &str) -> CodexAuth {
    let Ok(v) = serde_json::from_str::<Value>(text) else {
        return CodexAuth::default();
    };
    let tokens = v.get("tokens");
    let access_token = tokens
        .and_then(|t| t.get("access_token"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let account_id = tokens
        .and_then(|t| t.get("account_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let claims = tokens
        .and_then(|t| t.get("id_token"))
        .and_then(Value::as_str)
        .and_then(decode_jwt_claims);
    let email = claims
        .as_ref()
        .and_then(|c| c.get("email"))
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let plan = claims
        .as_ref()
        .and_then(|c| {
            c.get("https://api.openai.com/auth")
                .and_then(|a| a.get("chatgpt_plan_type"))
                .or_else(|| c.get("chatgpt_plan_type"))
        })
        .and_then(Value::as_str)
        .map(format_codex_plan);
    let has_api_key = v
        .get("OPENAI_API_KEY")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty());
    CodexAuth {
        access_token,
        account_id,
        email,
        plan,
        has_api_key,
    }
}

fn format_window_seconds(secs: i64, fallback: &str) -> String {
    if secs <= 0 {
        return fallback.to_owned();
    }
    if secs % 604_800 == 0 {
        let weeks = secs / 604_800;
        return if weeks == 1 {
            "Weekly".into()
        } else {
            format!("{weeks}-week window")
        };
    }
    if secs % 86_400 == 0 {
        let days = secs / 86_400;
        return if days == 1 {
            "Daily".into()
        } else {
            format!("{days}-day window")
        };
    }
    if secs % 3_600 == 0 {
        let hours = secs / 3_600;
        return format!("{hours}-hour window");
    }
    if secs % 60 == 0 {
        return format!("{}-minute window", secs / 60);
    }
    fallback.to_owned()
}

fn parse_codex_window(
    obj: &serde_json::Map<String, Value>,
    default_label: &str,
    group: Option<String>,
    now: i64,
) -> Option<UsageWindow> {
    let used_percent = obj.get("used_percent").and_then(num_f64)?;
    let window_secs = obj
        .get("limit_window_seconds")
        .and_then(Value::as_i64)
        .or_else(|| {
            obj.get("window_minutes")
                .and_then(Value::as_i64)
                .map(|m| m * 60)
        });
    let label = window_secs
        .map(|s| format_window_seconds(s, default_label))
        .unwrap_or_else(|| default_label.to_owned());
    let resets_at = obj
        .get("reset_at")
        .or_else(|| obj.get("resets_at"))
        .and_then(Value::as_i64)
        .map(|ts| if ts > 100_000_000_000 { ts } else { ts * 1000 })
        .or_else(|| {
            obj.get("reset_after_seconds")
                .and_then(Value::as_i64)
                .map(|s| now + s * 1000)
        });
    Some(UsageWindow {
        label,
        group,
        used_percent: Some(round1(used_percent.clamp(0.0, 100.0))),
        used: None,
        limit: None,
        unit: None,
        unlimited: false,
        resets_at,
        detail: None,
    })
}

pub(crate) fn parse_codex_usage(
    body: &str,
    fallback_account: Option<String>,
    fallback_plan: Option<String>,
    now: i64,
) -> Result<HarnessUsage, String> {
    let v: Value =
        serde_json::from_str(body).map_err(|e| format!("Invalid Codex usage JSON: {e}"))?;
    let plan = v
        .get("plan_type")
        .and_then(Value::as_str)
        .map(format_codex_plan)
        .or(fallback_plan);
    let account = v
        .get("email")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
        .or(fallback_account);

    let mut windows = Vec::new();
    if let Some(rl) = v.get("rate_limit").and_then(Value::as_object) {
        if let Some(pw) = rl.get("primary_window").and_then(Value::as_object)
            && let Some(w) = parse_codex_window(pw, "Primary window", None, now)
        {
            windows.push(w);
        }
        if let Some(sw) = rl.get("secondary_window").and_then(Value::as_object)
            && let Some(w) = parse_codex_window(sw, "Secondary window", None, now)
        {
            windows.push(w);
        }
    }

    if let Some(extra_limits) = v.get("additional_rate_limits").and_then(Value::as_array) {
        for item in extra_limits {
            let group = item
                .get("title")
                .or_else(|| item.get("limit_name"))
                .or_else(|| item.get("id"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let rl = item.get("rate_limit").unwrap_or(item);
            if let Some(pw) = rl.get("primary_window").and_then(Value::as_object)
                && let Some(w) = parse_codex_window(pw, "Primary window", group.clone(), now)
            {
                windows.push(w);
            }
            if let Some(sw) = rl.get("secondary_window").and_then(Value::as_object)
                && let Some(w) = parse_codex_window(sw, "Secondary window", group, now)
            {
                windows.push(w);
            }
        }
    }

    if let Some(cr) = v
        .get("code_review_rate_limit")
        .and_then(|c| c.get("primary_window"))
        .and_then(Value::as_object)
        && let Some(mut w) = parse_codex_window(cr, "Code review", None, now)
    {
        w.label = "Code review".into();
        windows.push(w);
    }

    let credits = v.get("credits").and_then(Value::as_object).map(|c| {
        let enabled = c
            .get("has_credits")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let unlimited = c.get("unlimited").and_then(Value::as_bool).unwrap_or(false);
        let balance = c.get("balance").and_then(num_f64);
        let overage_reached = c
            .get("overage_limit_reached")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        UsageCredits {
            enabled: enabled || unlimited || balance.is_some(),
            unlimited,
            used: None,
            limit: None,
            balance,
            currency: balance.map(|_| "USD".into()),
            note: if overage_reached {
                Some("Overage limit reached".into())
            } else {
                None
            },
        }
    });

    Ok(HarnessUsage {
        harness: HarnessKind::Codex,
        status: UsageStatus::Ok,
        installed: true,
        node_id: None,
        node_name: None,
        plan,
        account,
        windows,
        credits,
        local_stats: None,
        extra: Vec::new(),
        error: None,
        fetched_at: now,
    })
}

/// Fallback for Codex: read the most recent local session JSONL tail for a `rate_limits` snapshot.
pub(crate) fn parse_codex_session_tail(
    text: &str,
    account: Option<String>,
    plan: Option<String>,
    now: i64,
) -> Option<HarnessUsage> {
    for line in text.lines().rev() {
        let trimmed = line.trim();
        if !trimmed.contains("rate_limits") {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        let rl = v
            .get("payload")
            .and_then(|p| p.get("rate_limits"))
            .or_else(|| v.get("rate_limits"))
            .and_then(Value::as_object);
        let Some(rl) = rl else { continue };
        let mut windows = Vec::new();
        if let Some(p) = rl.get("primary").and_then(Value::as_object)
            && let Some(w) = parse_codex_window(p, "Primary window", None, now)
        {
            windows.push(w);
        }
        if let Some(s) = rl.get("secondary").and_then(Value::as_object)
            && let Some(w) = parse_codex_window(s, "Secondary window", None, now)
        {
            windows.push(w);
        }
        if !windows.is_empty() {
            return Some(HarnessUsage {
                harness: HarnessKind::Codex,
                status: UsageStatus::Ok,
                installed: true,
                node_id: None,
                node_name: None,
                plan,
                account,
                windows,
                credits: None,
                local_stats: None,
                extra: vec![UsageFact {
                    label: "Source".into(),
                    value: "Latest local session".into(),
                }],
                error: None,
                fetched_at: now,
            });
        }
    }
    None
}

fn read_latest_codex_session(
    base: &Path,
    account: Option<String>,
    plan: Option<String>,
) -> Option<HarnessUsage> {
    let sessions_dir = base.join("sessions");
    if !sessions_dir.is_dir() {
        return None;
    }
    let mut files: Vec<(SystemTime, PathBuf)> = Vec::new();
    collect_recent_jsonl(&sessions_dir, 0, &mut files);
    files.sort_by_key(|b| std::cmp::Reverse(b.0));
    let now = now_ms();
    for (_, path) in files.into_iter().take(3) {
        if let Some(tail) = read_tail(&path, 128 * 1024)
            && let Some(u) = parse_codex_session_tail(&tail, account.clone(), plan.clone(), now)
        {
            return Some(u);
        }
    }
    None
}

fn collect_recent_jsonl(dir: &Path, depth: usize, out: &mut Vec<(SystemTime, PathBuf)>) {
    if depth > 4 || out.len() > 200 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let p = entry.path();
        if let Ok(ft) = entry.file_type() {
            if ft.is_dir() {
                collect_recent_jsonl(&p, depth + 1, out);
            } else if ft.is_file()
                && p.extension().is_some_and(|e| e == "jsonl")
                && let Ok(m) = entry.metadata()
                && let Ok(mt) = m.modified()
            {
                out.push((mt, p));
            }
        }
    }
}

fn read_tail(path: &Path, max_bytes: u64) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let start = len.saturating_sub(max_bytes);
    f.seek(SeekFrom::Start(start)).ok()?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf).ok()?;
    Some(String::from_utf8_lossy(&buf).into_owned())
}

async fn fetch_codex(home: Option<&Path>) -> HarnessUsage {
    let base = codex_home(home);
    let auth = base
        .as_ref()
        .and_then(|d| read_small_file(&d.join("auth.json")))
        .map(|text| parse_codex_auth(&text))
        .unwrap_or_default();

    let Some(token) = auth.access_token else {
        if auth.has_api_key
            || env_var("CODEX_API_KEY").is_some()
            || env_var("OPENAI_API_KEY").is_some()
        {
            let mut u = HarnessUsage::unsupported(
                HarnessKind::Codex,
                Some("OpenAI API key".into()),
                "OpenAI API key usage is tracked in platform.openai.com/usage.",
            );
            u.extra.push(UsageFact {
                label: "Dashboard".into(),
                value: "platform.openai.com/usage".into(),
            });
            return u;
        }
        return HarnessUsage::not_signed_in(
            HarnessKind::Codex,
            "Codex is installed but not signed in on this node.",
        );
    };

    let client = match http_client() {
        Ok(c) => c,
        Err(e) => return HarnessUsage::error(HarnessKind::Codex, e),
    };

    let mut req = client
        .get("https://chatgpt.com/backend-api/wham/usage")
        .header("Authorization", format!("Bearer {token}"))
        .header("Accept", "application/json")
        .header("User-Agent", "codex-cli");
    if let Some(acct) = &auth.account_id {
        req = req.header("ChatGPT-Account-Id", acct);
    }

    let api_err = match req.send().await {
        Ok(resp) if resp.status().is_success() => match resp.text().await {
            Ok(body) => {
                match parse_codex_usage(&body, auth.email.clone(), auth.plan.clone(), now_ms()) {
                    Ok(u) => return u,
                    Err(e) => e,
                }
            }
            Err(e) => format!(
                "Failed reading Codex response: {}",
                sanitize_err(&e.to_string())
            ),
        },
        Ok(resp) if resp.status() == reqwest::StatusCode::UNAUTHORIZED => {
            "Codex OAuth session expired. Run `codex login` to refresh.".into()
        }
        Ok(resp) => format!("Codex usage API returned HTTP {}", resp.status().as_u16()),
        Err(e) => format!(
            "Could not reach Codex usage API: {}",
            sanitize_err(&e.to_string())
        ),
    };

    // Fallback to latest local Codex session JSONL `rate_limits` if present.
    if let Some(base) = base {
        let email = auth.email;
        let plan = auth.plan;
        if let Ok(Some(local)) =
            tokio::task::spawn_blocking(move || read_latest_codex_session(&base, email, plan)).await
        {
            return local;
        }
    }

    HarnessUsage::error(HarnessKind::Codex, api_err)
}

// ---------------------------------------------------------------------------
// Antigravity (`agy usage --json`)
// ---------------------------------------------------------------------------

async fn fetch_antigravity() -> HarnessUsage {
    let bin = crate::runner::acp::configured_command(HarnessKind::Antigravity)
        .and_then(|s| s.split_whitespace().next().map(ToOwned::to_owned))
        .unwrap_or_else(|| "agy".into());

    let out = match run_cli(&bin, &["usage", "--json"], PROBE_TIMEOUT).await {
        Ok(o) => o,
        Err(e) => return HarnessUsage::error(HarnessKind::Antigravity, e),
    };

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    if !out.status.success() {
        let combined = format!("{stderr} {stdout}").to_ascii_lowercase();
        if env_var("GEMINI_API_KEY").is_some() {
            return HarnessUsage::unsupported(
                HarnessKind::Antigravity,
                Some("Gemini API key".into()),
                "Using GEMINI_API_KEY — quota is tracked in Google AI Studio.",
            );
        }
        if combined.contains("login")
            || combined.contains("sign in")
            || combined.contains("unauthenticated")
            || combined.contains("not authenticated")
        {
            return HarnessUsage::not_signed_in(
                HarnessKind::Antigravity,
                "Antigravity is installed but not signed in on this node.",
            );
        }
        let reason = if !stderr.trim().is_empty() {
            sanitize_err(&stderr)
        } else {
            format!("`agy usage --json` exited with status {}", out.status)
        };
        return HarnessUsage::error(HarnessKind::Antigravity, reason);
    }

    match parse_agy_usage(&stdout, now_ms()) {
        Ok(u) => u,
        Err(e) => HarnessUsage::error(HarnessKind::Antigravity, e),
    }
}

pub(crate) fn parse_agy_usage(stdout: &str, now: i64) -> Result<HarnessUsage, String> {
    let v: Value = serde_json::from_str(stdout.trim())
        .map_err(|e| format!("Invalid `agy usage --json` output: {e}"))?;

    if let Some(status) = v.get("status").and_then(Value::as_str)
        && !status.eq_ignore_ascii_case("SUCCESS")
    {
        let msg = v
            .get("response")
            .or_else(|| v.get("error"))
            .and_then(Value::as_str)
            .map(sanitize_err)
            .unwrap_or_else(|| format!("agy usage returned status {status}"));
        return Err(msg);
    }

    let mut windows = Vec::new();
    let plan = v
        .get("account_type")
        .or_else(|| v.pointer("/command/data/account_type"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(|s| format!("Antigravity {}", title_word(s)));

    // Primary live schema: `command.data.groups[].buckets[]`
    if let Some(groups) = v.pointer("/command/data/groups").and_then(Value::as_array) {
        for g in groups {
            let group_name = g.get("name").and_then(Value::as_str).map(ToOwned::to_owned);
            let group_detail = g
                .get("description")
                .and_then(Value::as_str)
                .map(|d| {
                    d.strip_prefix("Models within this group:")
                        .unwrap_or(d)
                        .trim()
                        .to_owned()
                })
                .filter(|s| !s.is_empty());

            let Some(buckets) = g.get("buckets").and_then(Value::as_array) else {
                continue;
            };
            for (idx, b) in buckets.iter().enumerate() {
                let remaining_frac = b.get("remaining_fraction").and_then(num_f64);
                let used_percent =
                    remaining_frac.map(|r| round1(((1.0 - r) * 100.0).clamp(0.0, 100.0)));
                let label = match b.get("window").and_then(Value::as_str) {
                    Some("5h") => "5-hour window".into(),
                    Some("weekly") => "Weekly".into(),
                    Some("daily") | Some("24h") => "Daily".into(),
                    Some(other) if !other.is_empty() => title_word(other),
                    _ => b
                        .get("name")
                        .and_then(Value::as_str)
                        .map(|n| n.replace(" Limit Remaining", ""))
                        .unwrap_or_else(|| "Quota".into()),
                };
                let resets_at = b
                    .get("reset_time")
                    .and_then(Value::as_str)
                    .and_then(parse_rfc3339_ms);
                windows.push(UsageWindow {
                    label,
                    group: group_name.clone(),
                    used_percent,
                    used: None,
                    limit: None,
                    unit: None,
                    unlimited: false,
                    resets_at,
                    detail: if idx == 0 { group_detail.clone() } else { None },
                });
            }
        }
    } else if let Some(quotas) = v.get("quotas").and_then(Value::as_array) {
        // Alternate schema: `quotas[]` with `remaining_percentage`
        for q in quotas {
            let group = q
                .get("model_family")
                .or_else(|| q.get("group"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let label = match q.get("window_duration").and_then(Value::as_str) {
                Some("5h") => "5-hour window".into(),
                Some("1w") | Some("weekly") => "Weekly".into(),
                Some("24h") | Some("1d") => "Daily".into(),
                Some(w) if !w.is_empty() => format!("{w} window"),
                _ => "Quota".into(),
            };
            let used_percent = q
                .get("remaining_percentage")
                .and_then(num_f64)
                .map(|rem| round1((100.0 - rem).clamp(0.0, 100.0)));
            let resets_at = q
                .get("reset_time")
                .and_then(Value::as_str)
                .and_then(parse_rfc3339_ms)
                .or_else(|| {
                    q.get("reset_in_seconds")
                        .and_then(Value::as_i64)
                        .map(|s| now + s * 1000)
                });
            windows.push(UsageWindow {
                label,
                group,
                used_percent,
                used: None,
                limit: None,
                unit: None,
                unlimited: false,
                resets_at,
                detail: None,
            });
        }
    }

    if windows.is_empty() {
        return Err("Antigravity returned no quota windows.".into());
    }

    Ok(HarnessUsage {
        harness: HarnessKind::Antigravity,
        status: UsageStatus::Ok,
        installed: true,
        node_id: None,
        node_name: None,
        plan,
        account: None,
        windows,
        credits: None,
        local_stats: None,
        extra: Vec::new(),
        error: None,
        fetched_at: now,
    })
}

// ---------------------------------------------------------------------------
// GitHub Copilot
// ---------------------------------------------------------------------------

pub(crate) fn parse_copilot_token_from_json(text: &str) -> Option<String> {
    let v: Value = serde_json::from_str(text).ok()?;
    for key in ["oauth_token", "token", "github_token"] {
        if let Some(s) = v
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(s.to_owned());
        }
    }
    if let Some(obj) = v.as_object() {
        // `apps.json` / `hosts.json`: keyed by `"github.com"` or `"github.com:<app_id>"`
        for (k, entry) in obj {
            if k.contains("github")
                && let Some(s) = entry
                    .get("oauth_token")
                    .or_else(|| entry.get("token"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            {
                return Some(s.to_owned());
            }
        }
        for entry in obj.values() {
            if let Some(s) = entry
                .get("oauth_token")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return Some(s.to_owned());
            }
        }
    }
    None
}

async fn load_copilot_token(home: Option<&Path>) -> Option<String> {
    for var in ["COPILOT_GITHUB_TOKEN", "GH_TOKEN", "GITHUB_TOKEN"] {
        if let Some(tok) = env_var(var) {
            return Some(tok);
        }
    }

    let mut candidates = Vec::new();
    if let Some(xdg) = env_var("XDG_CONFIG_HOME") {
        let dir = PathBuf::from(xdg).join("github-copilot");
        candidates.push(dir.join("apps.json"));
        candidates.push(dir.join("hosts.json"));
    }
    if let Some(h) = home {
        candidates.push(h.join(".config/github-copilot/apps.json"));
        candidates.push(h.join(".config/github-copilot/hosts.json"));
    }
    if let Some(ch) = env_var("COPILOT_HOME") {
        candidates.push(PathBuf::from(ch).join("config.json"));
    } else if let Some(h) = home {
        candidates.push(h.join(".copilot/config.json"));
    }

    for path in candidates {
        if let Some(text) = read_small_file(&path)
            && let Some(tok) = parse_copilot_token_from_json(&text)
        {
            return Some(tok);
        }
    }

    if crate::capabilities::which("gh").is_some()
        && let Ok(out) = run_cli("gh", &["auth", "token"], Duration::from_secs(3)).await
        && out.status.success()
    {
        let tok = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        if !tok.is_empty() {
            return Some(tok);
        }
    }

    None
}

async fn fetch_copilot(home: Option<&Path>) -> HarnessUsage {
    let Some(token) = load_copilot_token(home).await else {
        return HarnessUsage::not_signed_in(
            HarnessKind::Copilot,
            "GitHub Copilot is installed but no GitHub token was found on this node.",
        );
    };

    let client = match http_client() {
        Ok(c) => c,
        Err(e) => return HarnessUsage::error(HarnessKind::Copilot, e),
    };

    let resp = client
        .get("https://api.github.com/copilot_internal/user")
        .header("Authorization", format!("Bearer {token}"))
        .header("Accept", "application/json")
        .header("User-Agent", "GithubCopilot/1.300.0")
        .header("Editor-Version", "vscode/1.99.0")
        .header("Editor-Plugin-Version", "copilot-chat/0.25.0")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .send()
        .await;

    let resp = match resp {
        Ok(r) => r,
        Err(e) => {
            return HarnessUsage::error(
                HarnessKind::Copilot,
                format!(
                    "Could not reach GitHub Copilot API: {}",
                    sanitize_err(&e.to_string())
                ),
            );
        }
    };

    let status = resp.status();
    if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
        return HarnessUsage::error(
            HarnessKind::Copilot,
            "GitHub token does not have access to Copilot usage (HTTP 401/403).",
        );
    }
    if !status.is_success() {
        return HarnessUsage::error(
            HarnessKind::Copilot,
            format!("GitHub Copilot API returned HTTP {}", status.as_u16()),
        );
    }

    let body = match resp.text().await {
        Ok(t) => t,
        Err(e) => {
            return HarnessUsage::error(
                HarnessKind::Copilot,
                format!(
                    "Failed reading Copilot response: {}",
                    sanitize_err(&e.to_string())
                ),
            );
        }
    };

    match parse_copilot_usage(&body, now_ms()) {
        Ok(u) => u,
        Err(e) => HarnessUsage::error(HarnessKind::Copilot, e),
    }
}

fn format_copilot_plan(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "free" | "free_limited_user" => "Copilot Free".into(),
        "individual" | "individual_pro" => "Copilot Pro".into(),
        "individual_pro_plus" => "Copilot Pro+".into(),
        "business" => "Copilot Business".into(),
        "enterprise" => "Copilot Enterprise".into(),
        other => format!("Copilot {}", title_word(&other.replace('_', " "))),
    }
}

pub(crate) fn parse_copilot_usage(body: &str, now: i64) -> Result<HarnessUsage, String> {
    let v: Value =
        serde_json::from_str(body).map_err(|e| format!("Invalid Copilot usage JSON: {e}"))?;
    let account = v
        .get("login")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let plan = v
        .get("copilot_plan")
        .or_else(|| v.get("access_type_sku"))
        .and_then(Value::as_str)
        .map(format_copilot_plan);
    let resets_at = v
        .get("quota_reset_date_utc")
        .or_else(|| v.get("quota_reset_date"))
        .or_else(|| v.get("limited_user_reset_date"))
        .and_then(Value::as_str)
        .and_then(parse_rfc3339_ms);

    let mut windows = Vec::new();
    let mut credits: Option<UsageCredits> = None;

    if let Some(snaps) = v.get("quota_snapshots").and_then(Value::as_object) {
        let entries = [
            ("premium_interactions", "Premium requests", Some("requests")),
            ("chat", "Chat", Some("messages")),
            ("completions", "Completions", Some("completions")),
        ];
        for (key, label, unit) in entries {
            let Some(q) = snaps.get(key).and_then(Value::as_object) else {
                continue;
            };
            let unlimited = q.get("unlimited").and_then(Value::as_bool).unwrap_or(false);
            let entitlement = q.get("entitlement").and_then(num_f64);
            let remaining = q
                .get("quota_remaining")
                .or_else(|| q.get("remaining"))
                .and_then(num_f64);
            let used = match (entitlement, remaining) {
                (Some(e), Some(r)) => Some((e - r).max(0.0)),
                _ => None,
            };
            let used_percent = if unlimited {
                None
            } else if let Some(pr) = q.get("percent_remaining").and_then(num_f64) {
                Some(round1((100.0 - pr).clamp(0.0, 100.0)))
            } else if let (Some(e), Some(u)) = (entitlement, used) {
                (e > 0.0).then(|| round1((u / e * 100.0).clamp(0.0, 100.0)))
            } else {
                None
            };
            let overage_permitted = q
                .get("overage_permitted")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let overage_count = q.get("overage_count").and_then(num_f64);
            if key == "premium_interactions"
                && (overage_permitted || overage_count.is_some_and(|c| c > 0.0))
            {
                credits = Some(UsageCredits {
                    enabled: overage_permitted,
                    unlimited: false,
                    used: overage_count,
                    limit: None,
                    balance: None,
                    currency: Some("requests".into()),
                    note: Some(if overage_permitted {
                        "Paid overage enabled".into()
                    } else {
                        "Overage disabled".into()
                    }),
                });
            }
            windows.push(UsageWindow {
                label: label.to_owned(),
                group: None,
                used_percent,
                used: if unlimited { None } else { used },
                limit: if unlimited { None } else { entitlement },
                unit: unit.map(ToOwned::to_owned),
                unlimited,
                resets_at: if unlimited { None } else { resets_at },
                detail: None,
            });
        }
    } else if let (Some(monthly), Some(limited)) = (
        v.get("monthly_quotas").and_then(Value::as_object),
        v.get("limited_user_quotas").and_then(Value::as_object),
    ) {
        // Legacy Copilot Free fields
        for (key, label) in [("chat", "Chat"), ("completions", "Completions")] {
            if let (Some(limit), Some(rem)) = (
                monthly.get(key).and_then(num_f64),
                limited.get(key).and_then(num_f64),
            ) {
                let used = (limit - rem).max(0.0);
                let pct = (limit > 0.0).then(|| round1((used / limit * 100.0).clamp(0.0, 100.0)));
                windows.push(UsageWindow {
                    label: label.to_owned(),
                    group: None,
                    used_percent: pct,
                    used: Some(used),
                    limit: Some(limit),
                    unit: Some("requests".into()),
                    unlimited: false,
                    resets_at,
                    detail: None,
                });
            }
        }
    }

    Ok(HarnessUsage {
        harness: HarnessKind::Copilot,
        status: UsageStatus::Ok,
        installed: true,
        node_id: None,
        node_name: None,
        plan,
        account,
        windows,
        credits,
        local_stats: None,
        extra: Vec::new(),
        error: None,
        fetched_at: now,
    })
}

// ---------------------------------------------------------------------------
// OpenCode (`opencode stats --days 7 --cost --models --json`)
// ---------------------------------------------------------------------------

fn opencode_providers(home: Option<&Path>) -> Vec<String> {
    let path = env_var("XDG_DATA_HOME")
        .map(|d| PathBuf::from(d).join("opencode/auth.json"))
        .or_else(|| home.map(|h| h.join(".local/share/opencode/auth.json")));
    let Some(text) = path.as_deref().and_then(read_small_file) else {
        return Vec::new();
    };
    let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&text) else {
        return Vec::new();
    };
    // Only return provider keys (e.g. "anthropic", "openai"), NEVER their token values!
    let mut keys: Vec<String> = map.keys().cloned().collect();
    keys.sort();
    keys
}

async fn fetch_opencode(home: Option<&Path>) -> HarnessUsage {
    let bin = crate::runner::acp::configured_command(HarnessKind::Opencode)
        .and_then(|s| s.split_whitespace().next().map(ToOwned::to_owned))
        .unwrap_or_else(|| "opencode".into());

    let providers = opencode_providers(home);
    let out = match run_cli(
        &bin,
        &["stats", "--days", "7", "--cost", "--models", "--json"],
        PROBE_TIMEOUT,
    )
    .await
    {
        Ok(o) => o,
        Err(e) => return HarnessUsage::error(HarnessKind::Opencode, e),
    };

    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let reason = if !stderr.trim().is_empty() {
            sanitize_err(&stderr)
        } else {
            format!("`opencode stats` exited with status {}", out.status)
        };
        return HarnessUsage::error(HarnessKind::Opencode, reason);
    }

    let stdout = String::from_utf8_lossy(&out.stdout);
    match parse_opencode_stats(&stdout, providers, now_ms()) {
        Ok(u) => u,
        Err(e) => HarnessUsage::error(HarnessKind::Opencode, e),
    }
}

pub(crate) fn parse_opencode_stats(
    stdout: &str,
    providers: Vec<String>,
    now: i64,
) -> Result<HarnessUsage, String> {
    let v: Value = serde_json::from_str(stdout.trim())
        .map_err(|e| format!("Invalid `opencode stats --json` output: {e}"))?;

    let sessions = v.get("sessions").and_then(Value::as_i64).unwrap_or(0);
    let prompts = v.get("prompts").and_then(Value::as_i64).unwrap_or(0);
    let tokens = v.get("tokens");
    let input_tokens = tokens
        .and_then(|t| t.get("input"))
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let output_tokens = tokens
        .and_then(|t| t.get("output"))
        .and_then(Value::as_i64)
        .unwrap_or(0)
        + tokens
            .and_then(|t| t.get("reasoning"))
            .and_then(Value::as_i64)
            .unwrap_or(0);
    let cache_read_tokens = tokens
        .and_then(|t| t.get("cache"))
        .and_then(|c| c.get("read"))
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let cost_usd = v.get("cost").and_then(num_f64);

    let mut extra = Vec::new();
    if !providers.is_empty() {
        extra.push(UsageFact {
            label: "Connected providers".into(),
            value: providers.join(", "),
        });
    }
    if let Some(models) = v.get("models").and_then(Value::as_array) {
        let names: Vec<String> = models
            .iter()
            .filter_map(|m| {
                m.get("model")
                    .or_else(|| m.get("id"))
                    .or_else(|| m.get("name"))
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned)
            })
            .take(3)
            .collect();
        if !names.is_empty() {
            extra.push(UsageFact {
                label: "Top models (7d)".into(),
                value: names.join(", "),
            });
        }
    }

    Ok(HarnessUsage {
        harness: HarnessKind::Opencode,
        status: UsageStatus::Ok,
        installed: true,
        node_id: None,
        node_name: None,
        plan: Some("Local stats (7 days)".into()),
        account: None,
        windows: Vec::new(),
        credits: None,
        local_stats: Some(LocalUsageStats {
            period: "Last 7 days".into(),
            sessions,
            prompts,
            input_tokens,
            output_tokens,
            cache_read_tokens,
            cost_usd,
        }),
        extra,
        error: None,
        fetched_at: now,
    })
}

// ---------------------------------------------------------------------------
// Kimi Code
// ---------------------------------------------------------------------------

fn load_kimi_token(home: Option<&Path>) -> Option<String> {
    if let Some(key) = env_var("KIMI_API_KEY") {
        return Some(key);
    }
    let base = env_var("KIMI_CODE_HOME")
        .map(PathBuf::from)
        .or_else(|| home.map(|h| h.join(".kimi-code")))?;

    if let Some(text) = read_small_file(&base.join("credentials/oauth/kimi-code.json"))
        && let Ok(v) = serde_json::from_str::<Value>(&text)
    {
        for key in ["access_token", "accessToken", "token"] {
            if let Some(s) = v
                .get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return Some(s.to_owned());
            }
        }
    }
    if let Some(text) = read_small_file(&base.join("config.toml"))
        && let Ok(tbl) = toml::from_str::<toml::Table>(&text)
        && let Some(s) = tbl
            .get("api_key")
            .and_then(toml::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        return Some(s.to_owned());
    }
    None
}

async fn fetch_kimi(home: Option<&Path>) -> HarnessUsage {
    let Some(token) = load_kimi_token(home) else {
        return HarnessUsage::not_signed_in(
            HarnessKind::Kimi,
            "Kimi Code is installed but not signed in on this node.",
        );
    };

    let client = match http_client() {
        Ok(c) => c,
        Err(e) => return HarnessUsage::error(HarnessKind::Kimi, e),
    };

    let mut last_err = String::new();
    for url in [
        "https://api.kimi.com/coding/v1/usages",
        "https://api.kimi.ai/coding/v1/usages",
    ] {
        match client
            .get(url)
            .header("Authorization", format!("Bearer {token}"))
            .header("Accept", "application/json")
            .header("User-Agent", "kimi-cli/1.0")
            .send()
            .await
        {
            Ok(resp) if resp.status().is_success() => match resp.text().await {
                Ok(body) => match parse_kimi_usage(&body, now_ms()) {
                    Ok(u) => return u,
                    Err(e) => last_err = e,
                },
                Err(e) => last_err = sanitize_err(&e.to_string()),
            },
            Ok(resp) if resp.status() == reqwest::StatusCode::UNAUTHORIZED => {
                last_err = "Kimi Code credentials were rejected or expired.".into();
            }
            Ok(resp) => {
                last_err = format!("Kimi usage API returned HTTP {}", resp.status().as_u16());
            }
            Err(e) => {
                last_err = format!(
                    "Could not reach Kimi usage API: {}",
                    sanitize_err(&e.to_string())
                );
            }
        }
    }

    HarnessUsage::error(HarnessKind::Kimi, last_err)
}

pub(crate) fn parse_kimi_usage(body: &str, now: i64) -> Result<HarnessUsage, String> {
    let v: Value =
        serde_json::from_str(body).map_err(|e| format!("Invalid Kimi usage JSON: {e}"))?;
    let plan = v
        .pointer("/user/membership/level")
        .and_then(Value::as_str)
        .map(|s| {
            let trimmed = s.strip_prefix("LEVEL_").unwrap_or(s);
            format!(
                "Kimi {}",
                title_word(&trimmed.to_ascii_lowercase().replace('_', " "))
            )
        });

    let mut windows = Vec::new();
    let parse_detail =
        |obj: &serde_json::Map<String, Value>, label: String| -> Option<UsageWindow> {
            let limit = obj.get("limit").and_then(num_f64);
            let used = obj.get("used").and_then(num_f64).or_else(|| {
                let l = limit?;
                let rem = obj.get("remaining").and_then(num_f64)?;
                Some((l - rem).max(0.0))
            });
            let used_percent = match (used, limit) {
                (Some(u), Some(l)) if l > 0.0 => Some(round1((u / l * 100.0).clamp(0.0, 100.0))),
                _ => None,
            };
            let resets_at = obj
                .get("resetTime")
                .or_else(|| obj.get("reset_time"))
                .and_then(Value::as_str)
                .and_then(parse_rfc3339_ms);
            if used_percent.is_none() && used.is_none() {
                return None;
            }
            Some(UsageWindow {
                label,
                group: None,
                used_percent,
                used,
                limit,
                unit: None,
                unlimited: false,
                resets_at,
                detail: None,
            })
        };

    if let Some(limits) = v.get("limits").and_then(Value::as_array) {
        for item in limits {
            let dur = item
                .pointer("/window/duration")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            let unit = item
                .pointer("/window/timeUnit")
                .and_then(Value::as_str)
                .unwrap_or("");
            let secs = match unit {
                "TIME_UNIT_SECOND" => dur,
                "TIME_UNIT_MINUTE" => dur * 60,
                "TIME_UNIT_HOUR" => dur * 3600,
                "TIME_UNIT_DAY" => dur * 86400,
                _ => dur * 60,
            };
            let label = format_window_seconds(secs, "Rate limit");
            if let Some(detail) = item.get("detail").and_then(Value::as_object)
                && let Some(w) = parse_detail(detail, label)
            {
                windows.push(w);
            }
        }
    }

    if let Some(usage) = v.get("usage").and_then(Value::as_object)
        && let Some(w) = parse_detail(usage, "Periodic quota".into())
    {
        windows.push(w);
    }

    let mut extra = Vec::new();
    if let Some(p) = v.pointer("/parallel/limit").and_then(num_f64) {
        extra.push(UsageFact {
            label: "Parallel limit".into(),
            value: format!("{}", p as i64),
        });
    }

    Ok(HarnessUsage {
        harness: HarnessKind::Kimi,
        status: UsageStatus::Ok,
        installed: true,
        node_id: None,
        node_name: None,
        plan,
        account: None,
        windows,
        credits: None,
        local_stats: None,
        extra,
        error: None,
        fetched_at: now,
    })
}

// ---------------------------------------------------------------------------
// Grok Build & Qwen Code (honest unsupported / not-signed-in reporting)
// ---------------------------------------------------------------------------

fn fetch_grok(home: Option<&Path>) -> HarnessUsage {
    let has_env = env_var("XAI_API_KEY").is_some();
    let has_file = env_var("GROK_HOME")
        .map(|d| PathBuf::from(d).join("auth.json").is_file())
        .or_else(|| home.map(|h| h.join(".grok/auth.json").is_file()))
        .unwrap_or(false);
    if !has_env && !has_file {
        return HarnessUsage::not_signed_in(
            HarnessKind::Grok,
            "Grok Build is installed but no xAI credentials were found on this node.",
        );
    }
    let mut u = HarnessUsage::unsupported(
        HarnessKind::Grok,
        Some("xAI API".into()),
        "Grok Build does not expose a client-side quota endpoint. Check balance and spend in the xAI Console.",
    );
    u.extra.push(UsageFact {
        label: "Dashboard".into(),
        value: "console.x.ai".into(),
    });
    u
}

fn fetch_qwen(home: Option<&Path>) -> HarnessUsage {
    let has_env = [
        "DASHSCOPE_API_KEY",
        "OPENAI_API_KEY",
        "ANTHROPIC_API_KEY",
        "GEMINI_API_KEY",
    ]
    .iter()
    .any(|k| env_var(k).is_some());
    let base = env_var("QWEN_HOME")
        .map(PathBuf::from)
        .or_else(|| home.map(|h| h.join(".qwen")));
    let has_file = base
        .as_ref()
        .is_some_and(|d| d.join("oauth_creds.json").is_file() || d.join("settings.json").is_file());
    if !has_env && !has_file {
        return HarnessUsage::not_signed_in(
            HarnessKind::Qwen,
            "Qwen Code is installed but no credentials or settings were found on this node.",
        );
    }
    let mut u = HarnessUsage::unsupported(
        HarnessKind::Qwen,
        Some("Model Studio / API".into()),
        "Qwen Code does not expose a local quota API. Check token usage in Alibaba Cloud Model Studio or your configured provider console.",
    );
    u.extra.push(UsageFact {
        label: "Dashboard".into(),
        value: "Model Studio Console".into(),
    });
    u
}

// ---------------------------------------------------------------------------
// Timestamp & formatting helpers (zero extra dependencies)
// ---------------------------------------------------------------------------

fn title_word(s: &str) -> String {
    let mut out = String::new();
    for (i, part) in s.split_whitespace().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        let mut chars = part.chars();
        if let Some(first) = chars.next() {
            out.extend(first.to_uppercase());
            out.push_str(chars.as_str());
        }
    }
    out
}

/// Parse an ISO-8601 / RFC-3339 timestamp (or `YYYY-MM-DD` date) into Unix epoch milliseconds.
pub(crate) fn parse_rfc3339_ms(raw: &str) -> Option<i64> {
    let s = raw.trim();
    if s.len() < 10 {
        return None;
    }
    let year: i64 = s.get(0..4)?.parse().ok()?;
    if s.as_bytes().get(4) != Some(&b'-') || s.as_bytes().get(7) != Some(&b'-') {
        return None;
    }
    let month: u32 = s.get(5..7)?.parse().ok()?;
    let day: u32 = s.get(8..10)?.parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let days = days_from_civil(year, month, day);
    if s.len() == 10 {
        return Some(days * 86_400_000);
    }
    let sep = *s.as_bytes().get(10)?;
    if sep != b'T' && sep != b't' && sep != b' ' {
        return None;
    }
    let rest = s.get(11..)?;
    if rest.len() < 8 {
        return None;
    }
    let hour: i64 = rest.get(0..2)?.parse().ok()?;
    if rest.as_bytes().get(2) != Some(&b':') || rest.as_bytes().get(5) != Some(&b':') {
        return None;
    }
    let min: i64 = rest.get(3..5)?.parse().ok()?;
    let sec: i64 = rest.get(6..8)?.parse().ok()?;
    if !(0..=23).contains(&hour) || !(0..=59).contains(&min) || !(0..=60).contains(&sec) {
        return None;
    }
    let mut rem = rest.get(8..)?;
    let mut millis: i64 = 0;
    if let Some(after_dot) = rem.strip_prefix('.') {
        let digits: String = after_dot
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        rem = &after_dot[digits.len()..];
        if !digits.is_empty() {
            let mut padded = digits;
            while padded.len() < 3 {
                padded.push('0');
            }
            millis = padded[..3].parse().ok()?;
        }
    }
    let tz_offset_secs: i64 = if rem.is_empty() || rem.eq_ignore_ascii_case("Z") {
        0
    } else if rem.starts_with('+') || rem.starts_with('-') {
        let sign = if rem.starts_with('-') { -1 } else { 1 };
        let tz = rem.get(1..)?;
        let (h, m) = if tz.len() >= 5 && tz.as_bytes().get(2) == Some(&b':') {
            (
                tz.get(0..2)?.parse::<i64>().ok()?,
                tz.get(3..5)?.parse::<i64>().ok()?,
            )
        } else if tz.len() >= 4 {
            (
                tz.get(0..2)?.parse::<i64>().ok()?,
                tz.get(2..4)?.parse::<i64>().ok()?,
            )
        } else {
            return None;
        };
        sign * (h * 3600 + m * 60)
    } else {
        return None;
    };

    let total_secs = days * 86_400 + hour * 3600 + min * 60 + sec - tz_offset_secs;
    Some(total_secs * 1000 + millis)
}

/// Howard Hinnant's civil-from-days inverse: days since 1970-01-01.
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - if month <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = month as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + day as u64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc3339_parsing() {
        assert_eq!(parse_rfc3339_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            parse_rfc3339_ms("2026-06-06T22:00:00Z"),
            Some(1_780_783_200_000)
        );
        assert_eq!(
            parse_rfc3339_ms("2026-04-11T07:00:00.528743+00:00"),
            Some(1_775_890_800_528)
        );
        assert_eq!(
            parse_rfc3339_ms("2026-06-06T20:00:00-02:00"),
            Some(1_780_783_200_000)
        );
        assert_eq!(
            parse_rfc3339_ms("2027-01-01"),
            parse_rfc3339_ms("2027-01-01T00:00:00Z")
        );
        assert_eq!(parse_rfc3339_ms("not-a-date"), None);
        // Non-ASCII bytes in timezone offset must return None without panicking.
        assert_eq!(parse_rfc3339_ms("2026-06-06T20:00:00+éé:00"), None);
        assert_eq!(parse_rfc3339_ms("2026-06-06T20:00:00-🚀00"), None);
    }

    #[test]
    fn parses_claude_credentials_and_usage() {
        let creds = parse_claude_credentials(
            r#"{
                "claudeAiOauth": {
                    "accessToken": "sk-ant-oat01-secret",
                    "subscriptionType": "max",
                    "rateLimitTier": "default_claude_max_5x"
                }
            }"#,
        )
        .unwrap();
        assert_eq!(creds.access_token.as_deref(), Some("sk-ant-oat01-secret"));
        assert_eq!(creds.plan.as_deref(), Some("Claude Max (5x)"));

        let usage = parse_claude_usage(
            r#"{
                "five_hour": { "utilization": 33.4, "resets_at": "2026-04-11T07:00:00+00:00" },
                "seven_day": { "utilization": 13.0, "resets_at": "2026-04-17T00:59:59+00:00" },
                "seven_day_sonnet": { "utilization": 1.0, "resets_at": "2026-04-16T03:00:00+00:00" },
                "seven_day_opus": null,
                "extra_usage": {
                    "is_enabled": true,
                    "monthly_limit": 50000,
                    "used_credits": 12345,
                    "currency": "USD"
                }
            }"#,
            creds.plan,
            1000,
        )
        .unwrap();

        assert_eq!(usage.status, UsageStatus::Ok);
        assert_eq!(usage.plan.as_deref(), Some("Claude Max (5x)"));
        assert_eq!(usage.windows.len(), 3);
        assert_eq!(usage.windows[0].label, "5-hour session");
        assert_eq!(usage.windows[0].used_percent, Some(33.4));
        assert!(usage.windows[0].resets_at.is_some());
        let credits = usage.credits.unwrap();
        assert!(credits.enabled);
        assert_eq!(credits.used, Some(123.45));
        assert_eq!(credits.limit, Some(500.0));
        assert_eq!(credits.currency.as_deref(), Some("USD"));
    }

    #[test]
    fn parses_codex_usage_and_session_fallback() {
        let usage = parse_codex_usage(
            r#"{
                "email": "dev@example.com",
                "plan_type": "pro",
                "rate_limit": {
                    "allowed": true,
                    "primary_window": {
                        "used_percent": 15,
                        "limit_window_seconds": 18000,
                        "reset_at": 1784530149
                    },
                    "secondary_window": {
                        "used_percent": 42,
                        "limit_window_seconds": 604800,
                        "reset_at": 1784800000
                    }
                },
                "credits": { "has_credits": true, "unlimited": false, "balance": 12.5 }
            }"#,
            None,
            None,
            1000,
        )
        .unwrap();

        assert_eq!(usage.status, UsageStatus::Ok);
        assert_eq!(usage.plan.as_deref(), Some("ChatGPT Pro"));
        assert_eq!(usage.account.as_deref(), Some("dev@example.com"));
        assert_eq!(usage.windows.len(), 2);
        assert_eq!(usage.windows[0].label, "5-hour window");
        assert_eq!(usage.windows[0].used_percent, Some(15.0));
        assert_eq!(usage.windows[0].resets_at, Some(1_784_530_149_000));
        assert_eq!(usage.windows[1].label, "Weekly");
        assert_eq!(usage.credits.unwrap().balance, Some(12.5));

        let fallback = parse_codex_session_tail(
            r#"{"type":"event_msg","payload":{"type":"token_count","rate_limits":{"primary":{"used_percent":28,"window_minutes":300,"resets_at":1784530149},"secondary":{"used_percent":60,"window_minutes":10080,"resets_at":1784800000}}}}"#,
            Some("dev@example.com".into()),
            Some("ChatGPT Plus".into()),
            2000,
        )
        .unwrap();
        assert_eq!(fallback.windows.len(), 2);
        assert_eq!(fallback.windows[0].used_percent, Some(28.0));
        assert_eq!(fallback.extra[0].value, "Latest local session");
    }

    #[test]
    fn parses_agy_live_json_schema() {
        let sample = r#"{
            "status": "SUCCESS",
            "command": {
                "name": "usage",
                "data": {
                    "groups": [
                        {
                            "name": "Gemini Models",
                            "description": "Models within this group: Gemini Neon, Gemini Carbon",
                            "buckets": [
                                {
                                    "id": "gemini-weekly",
                                    "name": "Weekly Limit Remaining",
                                    "window": "weekly",
                                    "remaining_fraction": 0.72,
                                    "reset_time": "2027-01-04T11:17:00Z"
                                },
                                {
                                    "id": "gemini-5h",
                                    "name": "Five Hour Limit Remaining",
                                    "window": "5h",
                                    "remaining_fraction": 0.69,
                                    "reset_time": "2026-12-29T13:32:20Z"
                                }
                            ]
                        }
                    ]
                }
            }
        }"#;
        let usage = parse_agy_usage(sample, 1000).unwrap();
        assert_eq!(usage.status, UsageStatus::Ok);
        assert_eq!(usage.windows.len(), 2);
        assert_eq!(usage.windows[0].group.as_deref(), Some("Gemini Models"));
        assert_eq!(usage.windows[0].label, "Weekly");
        assert_eq!(usage.windows[0].used_percent, Some(28.0));
        assert_eq!(
            usage.windows[0].detail.as_deref(),
            Some("Gemini Neon, Gemini Carbon")
        );
        assert_eq!(usage.windows[1].label, "5-hour window");
        assert_eq!(usage.windows[1].used_percent, Some(31.0));
    }

    #[test]
    fn parses_copilot_usage() {
        let sample = r#"{
            "login": "octocat",
            "copilot_plan": "individual",
            "quota_reset_date_utc": "2027-01-01T00:00:00.000Z",
            "quota_snapshots": {
                "premium_interactions": {
                    "entitlement": 1500,
                    "quota_remaining": 1420,
                    "percent_remaining": 94.6,
                    "unlimited": false,
                    "overage_permitted": true,
                    "overage_count": 0
                },
                "completions": {
                    "unlimited": true
                }
            }
        }"#;
        let usage = parse_copilot_usage(sample, 1000).unwrap();
        assert_eq!(usage.account.as_deref(), Some("octocat"));
        assert_eq!(usage.plan.as_deref(), Some("Copilot Pro"));
        assert_eq!(usage.windows.len(), 2);
        assert_eq!(usage.windows[0].label, "Premium requests");
        assert_eq!(usage.windows[0].used, Some(80.0));
        assert_eq!(usage.windows[0].limit, Some(1500.0));
        assert_eq!(usage.windows[0].used_percent, Some(5.4));
        assert!(usage.windows[1].unlimited);
        assert!(usage.credits.unwrap().enabled);
    }

    #[test]
    fn parses_opencode_stats() {
        let sample = r#"{
            "sessions": 12,
            "prompts": 48,
            "tokens": { "input": 120000, "output": 35000, "reasoning": 5000, "cache": { "read": 90000, "write": 10000 } },
            "cost": 2.45,
            "models": [{ "model": "claude-sonnet-4" }, { "model": "gpt-5" }]
        }"#;
        let usage =
            parse_opencode_stats(sample, vec!["anthropic".into(), "openai".into()], 1000).unwrap();
        assert_eq!(usage.status, UsageStatus::Ok);
        let stats = usage.local_stats.unwrap();
        assert_eq!(stats.sessions, 12);
        assert_eq!(stats.prompts, 48);
        assert_eq!(stats.output_tokens, 40000);
        assert_eq!(stats.cost_usd, Some(2.45));
        assert_eq!(usage.extra.len(), 2);
    }

    #[test]
    fn parses_kimi_usage() {
        let sample = r#"{
            "user": { "membership": { "level": "LEVEL_ADVANCED" } },
            "usage": { "limit": "100", "used": "2", "remaining": "98", "resetTime": "2026-08-20T07:05:56Z" },
            "limits": [
                {
                    "window": { "duration": 300, "timeUnit": "TIME_UNIT_MINUTE" },
                    "detail": { "limit": "100", "used": "7", "remaining": "93", "resetTime": "2026-08-14T07:05:56Z" }
                }
            ],
            "parallel": { "limit": "30" }
        }"#;
        let usage = parse_kimi_usage(sample, 1000).unwrap();
        assert_eq!(usage.plan.as_deref(), Some("Kimi Advanced"));
        assert_eq!(usage.windows.len(), 2);
        assert_eq!(usage.windows[0].label, "5-hour window");
        assert_eq!(usage.windows[0].used_percent, Some(7.0));
        assert_eq!(usage.windows[1].label, "Periodic quota");
        assert_eq!(usage.windows[1].used_percent, Some(2.0));
        assert_eq!(usage.extra[0].value, "30");
    }

    #[test]
    fn parses_copilot_token_from_apps_json() {
        let tok = parse_copilot_token_from_json(
            r#"{"github.com:copilot":{"user":"alice","oauth_token":"gho_abc123"}}"#,
        );
        assert_eq!(tok.as_deref(), Some("gho_abc123"));
    }

    #[test]
    fn parses_codex_auth_jwt_claims_and_api_key() {
        let header = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(r#"{"alg":"none"}"#);
        let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(
            r#"{"email":"coder@example.com","https://api.openai.com/auth":{"chatgpt_plan_type":"plus"}}"#,
        );
        let jwt = format!("{header}.{payload}.sig");
        let auth = parse_codex_auth(&format!(
            r#"{{"auth_mode":"chatgpt","OPENAI_API_KEY":null,"tokens":{{"access_token":"tok","account_id":"acct_1","id_token":"{jwt}"}}}}"#
        ));
        assert_eq!(auth.access_token.as_deref(), Some("tok"));
        assert_eq!(auth.account_id.as_deref(), Some("acct_1"));
        assert_eq!(auth.email.as_deref(), Some("coder@example.com"));
        assert_eq!(auth.plan.as_deref(), Some("ChatGPT Plus"));
        assert!(!auth.has_api_key);

        let key_auth = parse_codex_auth(r#"{"OPENAI_API_KEY":"sk-test"}"#);
        assert!(key_auth.access_token.is_none());
        assert!(key_auth.has_api_key);
    }
}
