//! Per-harness quota, rate-limit, and local usage reporting across `turnoutd` nodes.
//!
//! Each node answers [`crate::rpc::HubRequest::GetHarnessUsage`] with a [`HarnessUsage`]
//! containing ONLY non-sensitive metrics (utilization percentages, reset timestamps, plan tier,
//! account label, local token/cost totals). Raw tokens, API keys, and credential file contents
//! must never appear in any field here.

use crate::{ids::NodeId, model::HarnessKind, now_ms};
use serde::{Deserialize, Serialize};

/// HTTP route constants relative to [`crate::api::API_PREFIX`].
pub mod routes {
    /// `GET ?refresh=1`: per-harness usage queried across the user's online nodes.
    pub const USAGE: &str = "/usage";
}

/// Outcome of querying usage for a harness.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum UsageStatus {
    /// Usage data (rate-limit windows, credits, and/or local stats) was fetched successfully.
    Ok,
    /// Harness is installed/configured, but does not expose a local/client quota API.
    Unsupported,
    /// Harness is installed on a node, but is not signed in / has no credentials configured.
    NotSignedIn,
    /// Harness was not found installed on any online node.
    NotInstalled,
    /// Harness is present on a node, but querying its usage API or CLI failed.
    Error,
}

/// One rate-limit or quota window (e.g. "5-hour session", "Weekly", "Premium requests").
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct UsageWindow {
    /// Human-readable label, e.g. `"5-hour window"`, `"Weekly"`, `"Premium requests"`.
    pub label: String,
    /// Optional grouping label (e.g. `"Gemini Models"`, `"Claude and GPT models"`).
    pub group: Option<String>,
    /// Percentage of this window's quota consumed (`0.0..=100.0`).
    /// `None` when unlimited or when only raw counts are known.
    pub used_percent: Option<f64>,
    /// Discrete units used, when reported (e.g. `80.0` premium requests).
    pub used: Option<f64>,
    /// Discrete allowance/entitlement, when reported (e.g. `1500.0` premium requests).
    pub limit: Option<f64>,
    /// Unit for `used` / `limit` (e.g. `"requests"`, `"credits"`).
    pub unit: Option<String>,
    /// Whether this category is unlimited on the current plan.
    pub unlimited: bool,
    /// When this window resets (Unix epoch milliseconds).
    #[specta(type = Option<specta_typescript::Number>)]
    pub resets_at: Option<i64>,
    /// Optional short secondary detail (e.g. model list or overage note).
    pub detail: Option<String>,
}

/// Extra usage / credit balance (e.g. Claude extra usage, Codex credits, Copilot overage).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct UsageCredits {
    /// Whether extra usage / credits are enabled on the account.
    pub enabled: bool,
    /// Whether credits are unlimited.
    pub unlimited: bool,
    /// Amount consumed in `currency` (or units).
    pub used: Option<f64>,
    /// Monthly or total spending cap, if configured.
    pub limit: Option<f64>,
    /// Remaining credit balance, when reported directly.
    pub balance: Option<f64>,
    /// Currency or unit code (e.g. `"USD"`, `"credits"`).
    pub currency: Option<String>,
    /// Optional human-readable note (e.g. `"Overage permitted"`).
    pub note: Option<String>,
}

/// Local CLI activity / token stats (e.g. from `opencode stats --days 7 --cost --models --json`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct LocalUsageStats {
    /// Time period label (e.g. `"Last 7 days"`).
    pub period: String,
    #[specta(type = specta_typescript::Number)]
    pub sessions: i64,
    #[specta(type = specta_typescript::Number)]
    pub prompts: i64,
    #[specta(type = specta_typescript::Number)]
    pub input_tokens: i64,
    #[specta(type = specta_typescript::Number)]
    pub output_tokens: i64,
    #[specta(type = specta_typescript::Number)]
    pub cache_read_tokens: i64,
    pub cost_usd: Option<f64>,
}

/// Additional non-sensitive fact pair (e.g. `"Parallel limit"` -> `"30"`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct UsageFact {
    pub label: String,
    pub value: String,
}

/// Usage report for one harness.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct HarnessUsage {
    pub harness: HarnessKind,
    pub status: UsageStatus,
    /// Whether the answering node has this harness installed/configured.
    pub installed: bool,
    /// Node that answered for this harness (`None` if no online node had it).
    pub node_id: Option<NodeId>,
    pub node_name: Option<String>,
    /// Subscription plan / tier name (e.g. `"Max (5x)"`, `"ChatGPT Pro"`, `"Copilot Individual"`).
    pub plan: Option<String>,
    /// Non-sensitive account identifier (email or username — never a token).
    pub account: Option<String>,
    /// Rate-limit / quota windows.
    pub windows: Vec<UsageWindow>,
    /// Extra usage / credit balance, when applicable.
    pub credits: Option<UsageCredits>,
    /// Local CLI session/token statistics, when available.
    pub local_stats: Option<LocalUsageStats>,
    /// Additional non-sensitive metadata pairs.
    pub extra: Vec<UsageFact>,
    /// Honest explanation when status is not `Ok`.
    pub error: Option<String>,
    /// Unix epoch ms when this snapshot was collected.
    #[specta(type = specta_typescript::Number)]
    pub fetched_at: i64,
}

impl HarnessUsage {
    pub fn not_installed(harness: HarnessKind) -> Self {
        Self {
            harness,
            status: UsageStatus::NotInstalled,
            installed: false,
            node_id: None,
            node_name: None,
            plan: None,
            account: None,
            windows: Vec::new(),
            credits: None,
            local_stats: None,
            extra: Vec::new(),
            error: None,
            fetched_at: now_ms(),
        }
    }

    pub fn not_signed_in(harness: HarnessKind, reason: impl Into<String>) -> Self {
        Self {
            harness,
            status: UsageStatus::NotSignedIn,
            installed: true,
            node_id: None,
            node_name: None,
            plan: None,
            account: None,
            windows: Vec::new(),
            credits: None,
            local_stats: None,
            extra: Vec::new(),
            error: Some(reason.into()),
            fetched_at: now_ms(),
        }
    }

    pub fn unsupported(
        harness: HarnessKind,
        plan: Option<String>,
        reason: impl Into<String>,
    ) -> Self {
        Self {
            harness,
            status: UsageStatus::Unsupported,
            installed: true,
            node_id: None,
            node_name: None,
            plan,
            account: None,
            windows: Vec::new(),
            credits: None,
            local_stats: None,
            extra: Vec::new(),
            error: Some(reason.into()),
            fetched_at: now_ms(),
        }
    }

    pub fn error(harness: HarnessKind, reason: impl Into<String>) -> Self {
        Self {
            harness,
            status: UsageStatus::Error,
            installed: true,
            node_id: None,
            node_name: None,
            plan: None,
            account: None,
            windows: Vec::new(),
            credits: None,
            local_stats: None,
            extra: Vec::new(),
            error: Some(reason.into()),
            fetched_at: now_ms(),
        }
    }
}

/// Response of `GET /api/v1/usage`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct UsageResponse {
    /// One entry per [`HarnessKind`], in canonical order.
    pub harnesses: Vec<HarnessUsage>,
    /// Number of the user's online runner nodes considered.
    pub online_nodes: u32,
    /// Unix epoch ms when this aggregate snapshot was produced.
    #[specta(type = specta_typescript::Number)]
    pub fetched_at: i64,
    /// `true` when served from the Hub's short in-memory cache.
    pub cached: bool,
}
