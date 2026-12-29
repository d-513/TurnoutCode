//! Per-harness usage aggregation across a user's online `turnoutd` nodes.
//!
//! Algorithm:
//! * Strictly scoped to `auth.user_id`'s online runner nodes.
//! * Runs all [`HarnessKind::ALL`] harnesses in parallel.
//! * For each harness, walks candidate nodes sequentially (preferring host nodes that advertise
//!   the harness in `capabilities.runner.harnesses` over sandboxes) until the **first** node
//!   with that harness returns usage (`Ok` or `Unsupported`), then stops querying other nodes
//!   for that harness.
//! * Short per-user in-memory cache (60 s TTL), bypassed by `?refresh=1`.

use crate::{db, error::ApiResult, scheduler::Scheduler, state::AppState};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use turnout_protocol::{
    ids::UserId,
    model::{HarnessKind, IsolationTier, Node, NodeStatus},
    now_ms,
    rpc::{DaemonResponse, HubRequest},
    usage::{HarnessUsage, UsageResponse, UsageStatus},
};

/// How long an aggregate usage snapshot stays warm in memory per user.
pub const CACHE_TTL: Duration = Duration::from_secs(60);

/// Max time to wait for one node's `GetHarnessUsage` RPC.
const NODE_RPC_TIMEOUT: Duration = Duration::from_secs(12);

/// Per-user in-memory cache of the most recent [`UsageResponse`].
#[derive(Clone, Default)]
pub struct UsageCache {
    entries: Arc<Mutex<HashMap<UserId, (Instant, UsageResponse)>>>,
}

impl UsageCache {
    pub fn get(&self, user_id: UserId) -> Option<UsageResponse> {
        self.get_at(user_id, Instant::now())
    }

    fn get_at(&self, user_id: UserId, now: Instant) -> Option<UsageResponse> {
        let guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let (stored_at, resp) = guard.get(&user_id)?;
        if now.duration_since(*stored_at) < CACHE_TTL {
            let mut cached = resp.clone();
            cached.cached = true;
            Some(cached)
        } else {
            None
        }
    }

    pub fn put(&self, user_id: UserId, resp: UsageResponse) {
        self.put_at(user_id, Instant::now(), resp);
    }

    fn put_at(&self, user_id: UserId, now: Instant, resp: UsageResponse) {
        let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        guard.insert(user_id, (now, resp));
    }
}

/// Rank and split online runner nodes for `harness` into:
/// 1. Nodes advertising `harness` in their runner capabilities.
/// 2. Remaining online runner nodes (fallback only if tier 1 finds nothing installed).
///
/// Within each tier: host computers before sandboxes, `online` before `draining`, then by name/id.
pub(crate) fn candidates_for(
    online_runners: &[Node],
    harness: HarnessKind,
) -> (Vec<&Node>, Vec<&Node>) {
    let mut advertised = Vec::new();
    let mut others = Vec::new();
    for n in online_runners {
        let has = n
            .capabilities
            .runner
            .as_ref()
            .is_some_and(|r| r.harnesses.contains(&harness));
        if has {
            advertised.push(n);
        } else {
            others.push(n);
        }
    }
    let sort_cmp = |a: &&Node, b: &&Node| {
        (
            a.isolation_tier != IsolationTier::Host,
            a.status != NodeStatus::Online,
            a.name.as_str(),
            a.id,
        )
            .cmp(&(
                b.isolation_tier != IsolationTier::Host,
                b.status != NodeStatus::Online,
                b.name.as_str(),
                b.id,
            ))
    };
    advertised.sort_by(sort_cmp);
    others.sort_by(sort_cmp);
    (advertised, others)
}

fn fallback_rank(status: UsageStatus) -> u8 {
    match status {
        UsageStatus::Ok => 5,
        UsageStatus::Unsupported => 4,
        UsageStatus::Error => 3,
        UsageStatus::NotSignedIn => 2,
        UsageStatus::NotInstalled => 1,
    }
}

fn better_fallback(current: Option<HarnessUsage>, candidate: HarnessUsage) -> Option<HarnessUsage> {
    match current {
        None => Some(candidate),
        Some(prev) if fallback_rank(candidate.status) > fallback_rank(prev.status) => {
            Some(candidate)
        }
        Some(prev) => Some(prev),
    }
}

/// Walk `nodes` sequentially for `harness`, stopping as soon as the first node with `harness`
/// answers `Ok` or `Unsupported`.
async fn query_harness(
    sched: &Scheduler,
    online_runners: &[Node],
    harness: HarnessKind,
) -> HarnessUsage {
    if online_runners.is_empty() {
        return HarnessUsage::not_installed(harness);
    }

    let (advertised, others) = candidates_for(online_runners, harness);
    let mut fallback: Option<HarnessUsage> = None;
    let mut saw_installed = false;

    for tier in [advertised, others] {
        if saw_installed {
            break;
        }
        for node in tier {
            let ask = sched.ask_node(node.id, HubRequest::GetHarnessUsage { harness });
            let reply = tokio::time::timeout(NODE_RPC_TIMEOUT, ask).await;
            match reply {
                Ok(Ok(DaemonResponse::HarnessUsage(mut usage))) => {
                    if !usage.installed && usage.status == UsageStatus::NotInstalled {
                        continue;
                    }
                    saw_installed = true;
                    usage.node_id = Some(node.id);
                    usage.node_name = Some(node.name.clone());
                    if matches!(usage.status, UsageStatus::Ok | UsageStatus::Unsupported) {
                        return usage;
                    }
                    fallback = better_fallback(fallback, usage);
                }
                Ok(Ok(_)) => {
                    tracing::warn!(node_id = %node.id, ?harness, "unexpected RPC response to GetHarnessUsage");
                }
                Ok(Err(e)) => {
                    tracing::debug!(node_id = %node.id, ?harness, error = %e, "GetHarnessUsage RPC failed");
                }
                Err(_) => {
                    tracing::debug!(node_id = %node.id, ?harness, "GetHarnessUsage RPC timed out");
                }
            }
        }
    }

    fallback.unwrap_or_else(|| HarnessUsage::not_installed(harness))
}

/// Collect usage across all harnesses for `user_id`.
pub async fn collect(
    state: &AppState,
    sched: &Scheduler,
    user_id: UserId,
    refresh: bool,
) -> ApiResult<UsageResponse> {
    if !refresh && let Some(cached) = state.usage.get(user_id) {
        return Ok(cached);
    }

    let all_nodes = db::nodes::list_for_user(&state.db, user_id).await?;
    let online_runners: Vec<Node> = all_nodes
        .into_iter()
        .filter(|n| {
            matches!(n.status, NodeStatus::Online | NodeStatus::Draining)
                && n.capabilities.runner.is_some()
        })
        .collect();

    let futs = HarnessKind::ALL
        .iter()
        .copied()
        .map(|h| query_harness(sched, &online_runners, h));
    let harnesses = futures::future::join_all(futs).await;

    let resp = UsageResponse {
        harnesses,
        online_nodes: online_runners.len() as u32,
        fetched_at: now_ms(),
        cached: false,
    };
    state.usage.put(user_id, resp.clone());
    Ok(resp)
}

#[cfg(test)]
mod tests {
    use super::*;
    use turnout_protocol::{
        ids::NodeId,
        model::{NodeCapabilities, RunnerCapabilities},
    };

    fn make_node(
        name: &str,
        tier: IsolationTier,
        status: NodeStatus,
        harnesses: Vec<HarnessKind>,
    ) -> Node {
        Node {
            id: NodeId::new(),
            parent_node_id: None,
            name: name.into(),
            endpoint_id: Some(format!("ep-{name}")),
            isolation_tier: tier,
            capabilities: NodeCapabilities {
                runner: Some(RunnerCapabilities {
                    os: "linux".into(),
                    arch: "x86_64".into(),
                    harnesses,
                    git_version: None,
                    gui: false,
                    host_gui: false,
                    host_gui_backend: None,
                }),
                built_in: vec![],
                build: None,
            },
            sandbox_backend: None,
            provider_instance: None,
            project_id: None,
            status,
            last_seen_at: 0,
        }
    }

    #[test]
    fn candidates_prefer_advertised_hosts_before_sandboxes() {
        let sandbox_with = make_node(
            "sb-1",
            IsolationTier::Sandboxed,
            NodeStatus::Online,
            vec![HarnessKind::ClaudeCode],
        );
        let host_without = make_node(
            "laptop-a",
            IsolationTier::Host,
            NodeStatus::Online,
            vec![HarnessKind::Codex],
        );
        let host_with_draining = make_node(
            "laptop-b",
            IsolationTier::Host,
            NodeStatus::Draining,
            vec![HarnessKind::ClaudeCode],
        );
        let host_with_online = make_node(
            "desktop-c",
            IsolationTier::Host,
            NodeStatus::Online,
            vec![HarnessKind::ClaudeCode],
        );
        let nodes = vec![
            sandbox_with.clone(),
            host_without.clone(),
            host_with_draining.clone(),
            host_with_online.clone(),
        ];

        let (adv, others) = candidates_for(&nodes, HarnessKind::ClaudeCode);
        let adv_names: Vec<&str> = adv.iter().map(|n| n.name.as_str()).collect();
        let other_names: Vec<&str> = others.iter().map(|n| n.name.as_str()).collect();
        assert_eq!(adv_names, vec!["desktop-c", "laptop-b", "sb-1"]);
        assert_eq!(other_names, vec!["laptop-a"]);
    }

    #[test]
    fn cache_respects_ttl_and_user_isolation() {
        let cache = UsageCache::default();
        let u1 = UserId::new();
        let u2 = UserId::new();
        let t0 = Instant::now();
        let resp = UsageResponse {
            harnesses: vec![],
            online_nodes: 1,
            fetched_at: 1234,
            cached: false,
        };
        cache.put_at(u1, t0, resp);

        assert!(cache.get_at(u2, t0).is_none());
        let hit = cache.get_at(u1, t0 + Duration::from_secs(30)).unwrap();
        assert!(hit.cached);
        assert_eq!(hit.online_nodes, 1);

        assert!(
            cache
                .get_at(u1, t0 + CACHE_TTL + Duration::from_secs(1))
                .is_none()
        );
    }
}
