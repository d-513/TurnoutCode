//! Human-readable rendering of API types.

use turnout_protocol::api::{BlockDetail, HealthResponse, JoinTokenResponse};
use turnout_protocol::model::{Block, Node, Project, SessionEvent, SessionPayload};

/// Left-aligned table with a header row; columns sized to content.
pub fn table(headers: &[&str], rows: &[Vec<String>]) -> String {
    let mut widths: Vec<usize> = headers.iter().map(|h| h.chars().count()).collect();
    for r in rows {
        for (i, c) in r.iter().enumerate() {
            if i < widths.len() {
                widths[i] = widths[i].max(c.chars().count());
            }
        }
    }
    let line = |cells: Vec<&str>| {
        let mut s = String::new();
        for (i, c) in cells.iter().enumerate() {
            if i + 1 == cells.len() {
                s.push_str(c);
            } else {
                s.push_str(c);
                s.push_str(&" ".repeat(widths[i] - c.chars().count() + 2));
            }
        }
        s.trim_end().to_owned() + "\n"
    };
    let mut out = line(headers.to_vec());
    for r in rows {
        out.push_str(&line(r.iter().map(String::as_str).collect()));
    }
    out
}

/// `12s ago`, `5m ago`, `3h ago`, `2d ago` relative to `now_ms`.
pub fn age(ts_ms: i64, now_ms: i64) -> String {
    if ts_ms <= 0 {
        return "-".into();
    }
    let s = ((now_ms - ts_ms) / 1000).max(0);
    match s {
        0..60 => format!("{s}s ago"),
        60..3600 => format!("{}m ago", s / 60),
        3600..86400 => format!("{}h ago", s / 3600),
        _ => format!("{}d ago", s / 86400),
    }
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn opt(s: &Option<String>) -> String {
    s.clone().unwrap_or_else(|| "-".into())
}

pub fn health(h: &HealthResponse, hub: &str) -> String {
    format!(
        "Hub {hub}: {}\nversion:     {}\nendpoint_id: {}\n",
        if h.ok { "ok" } else { "NOT OK" },
        h.version,
        opt(&h.endpoint_id)
    )
}

pub fn projects(ps: &[Project], now: i64) -> String {
    if ps.is_empty() {
        return "No projects.\n".into();
    }
    let rows = ps
        .iter()
        .map(|p| {
            vec![
                p.id.to_string(),
                p.name.clone(),
                p.default_branch.clone(),
                opt(&p.origin_url),
                age(p.created_at, now),
            ]
        })
        .collect::<Vec<_>>();
    table(&["ID", "NAME", "DEFAULT", "ORIGIN", "CREATED"], &rows)
}

pub fn project(p: &Project, now: i64) -> String {
    let gh = match (&p.github_owner, &p.github_repo) {
        (Some(o), Some(r)) => format!("{o}/{r}"),
        _ => "-".into(),
    };
    format!(
        "id:             {}\nname:           {}\ndefault_branch: {}\norigin:         {}\ngithub:         {gh}\nbare_repo:      {}\ncreated:        {}\n",
        p.id,
        p.name,
        p.default_branch,
        opt(&p.origin_url),
        p.bare_repo_path,
        age(p.created_at, now)
    )
}

pub fn nodes(ns: &[Node], now: i64) -> String {
    if ns.is_empty() {
        return "No nodes.\n".into();
    }
    // Roots first, children indented under their parent.
    let mut rows = Vec::new();
    let mut push = |n: &Node, depth: usize| {
        let providers: Vec<_> = n
            .capabilities
            .providers
            .iter()
            .map(|p| p.kind.as_str())
            .collect();
        rows.push(vec![
            n.id.to_string(),
            format!("{}{}", "  └ ".repeat(depth.min(1)), n.name),
            n.status.to_string(),
            n.isolation_tier.to_string(),
            if n.capabilities.runner.is_some() {
                "runner".into()
            } else {
                "-".into()
            },
            if providers.is_empty() {
                "-".into()
            } else {
                providers.join(",")
            },
            age(n.last_seen_at, now),
        ]);
    };
    let ids: std::collections::HashSet<_> = ns.iter().map(|n| n.id).collect();
    for root in ns
        .iter()
        .filter(|n| n.parent_node_id.is_none_or(|p| !ids.contains(&p)))
    {
        push(root, 0);
        for child in ns.iter().filter(|c| c.parent_node_id == Some(root.id)) {
            push(child, 1);
        }
    }
    table(
        &[
            "ID",
            "NAME",
            "STATUS",
            "TIER",
            "RUNNER",
            "PROVIDERS",
            "SEEN",
        ],
        &rows,
    )
}

pub fn node(n: &Node, now: i64) -> String {
    let mut s = format!(
        "id:        {}\nname:      {}\nstatus:    {}\ntier:      {}\nparent:    {}\nendpoint:  {}\ninstance:  {}\nlast_seen: {}\n",
        n.id,
        n.name,
        n.status,
        n.isolation_tier,
        n.parent_node_id
            .map(|p| p.to_string())
            .unwrap_or("-".into()),
        opt(&n.endpoint_id),
        opt(&n.provider_instance),
        age(n.last_seen_at, now)
    );
    if let Some(r) = &n.capabilities.runner {
        let h: Vec<_> = r.harnesses.iter().map(|h| h.as_str()).collect();
        s.push_str(&format!(
            "runner:    {}/{} git={} gui={} harnesses=[{}]\n",
            r.os,
            r.arch,
            r.git_version.as_deref().unwrap_or("-"),
            r.gui,
            h.join(",")
        ));
    }
    for p in &n.capabilities.providers {
        s.push_str(&format!(
            "provider:  {} {}\n",
            p.kind,
            p.detail.as_deref().unwrap_or("")
        ));
    }
    s
}

pub fn blocks(bs: &[Block], now: i64) -> String {
    if bs.is_empty() {
        return "No blocks.\n".into();
    }
    let rows = bs
        .iter()
        .map(|b| {
            vec![
                b.id.to_string(),
                b.kind.to_string(),
                b.status.to_string(),
                b.branch.clone(),
                b.harness.to_string(),
                format!(
                    "{}f +{} -{}",
                    b.files_changed, b.lines_added, b.lines_deleted
                ),
                age(b.updated_at, now),
                b.title.clone(),
            ]
        })
        .collect::<Vec<_>>();
    table(
        &[
            "ID", "KIND", "STATUS", "BRANCH", "HARNESS", "DIFF", "UPDATED", "TITLE",
        ],
        &rows,
    )
}

pub fn block(b: &Block, now: i64) -> String {
    format!(
        "id:         {}\ntitle:      {}\nkind:       {}\nstatus:     {}\nbranch:     {}{}\nharness:    {}\npermission: {}\nnode:       {}\nplan_mode:  {}\ndiff:       {} files, +{} -{}\ncreated:    {}\nupdated:    {}\n",
        b.id,
        b.title,
        b.kind,
        b.status,
        b.branch,
        b.parent_branch
            .as_ref()
            .map(|p| format!(" (from {p})"))
            .unwrap_or_default(),
        b.harness,
        b.permission_mode,
        b.target_node_id
            .map(|n| n.to_string())
            .unwrap_or("-".into()),
        b.plan_mode,
        b.files_changed,
        b.lines_added,
        b.lines_deleted,
        age(b.created_at, now),
        age(b.updated_at, now),
    )
}

pub fn block_detail(d: &BlockDetail, now: i64) -> String {
    let mut s = block(&d.block, now);
    for dep in &d.dependencies {
        let rel = if dep.child_block_id == d.block.id {
            format!("depends on {}", dep.parent_block_id)
        } else {
            format!("required by {}", dep.child_block_id)
        };
        s.push_str(&format!(
            "dependency: {rel}{}\n",
            if dep.require_approval {
                " (approval)"
            } else {
                ""
            }
        ));
    }
    if let Some(l) = &d.lease {
        s.push_str(&format!(
            "lease:      epoch {} holder {} seq {}\n",
            l.lease_epoch,
            l.holder_node_id
                .map(|n| n.to_string())
                .unwrap_or("-".into()),
            l.latest_seq
        ));
    }
    if let Some(w) = &d.workspace {
        s.push_str(&format!(
            "workspace:  {} ({}, slot {})\n",
            w.path, w.kind, w.slot_id
        ));
    }
    if let Some(pr) = &d.pr {
        s.push_str(&format!(
            "pr:         #{} {} [{}] ci={} unresolved={}\n",
            pr.pr_number,
            pr.title,
            pr.state,
            pr.ci_status.map(|c| c.to_string()).unwrap_or("-".into()),
            pr.unresolved_cnt
        ));
    }
    s
}

pub fn event(e: &SessionEvent) -> String {
    let body = match &e.payload {
        SessionPayload::UserPrompt { text } => format!("user> {text}"),
        SessionPayload::AgentMsg { text, harness } => format!("{harness}> {text}"),
        SessionPayload::ToolCall { title, status, .. } => format!("tool  {title} [{status}]"),
        SessionPayload::Diff {
            files_changed,
            lines_added,
            lines_deleted,
            stat,
            ..
        } => {
            let mut s = format!("diff  {files_changed} files +{lines_added} -{lines_deleted}");
            for l in stat.lines() {
                s.push_str("\n      ");
                s.push_str(l);
            }
            s
        }
        SessionPayload::Handoff { from, to, .. } => format!("handoff {from} -> {to}"),
        SessionPayload::Moved {
            to_branch, to_node, ..
        } => match to_node {
            Some(n) => format!("moved to {to_branch} on {n}"),
            None => format!("moved to {to_branch}"),
        },
        SessionPayload::ApprovalReq {
            request_id,
            title,
            options,
        } => format!(
            "approval? {title} [{}] (request {request_id})",
            options.join(" | ")
        ),
        SessionPayload::ApprovalRes { request_id, choice } => {
            format!("approval  {request_id} -> {choice}")
        }
    };
    format!("#{:<4} {body}\n", e.seq)
}

pub fn join_token(t: &JoinTokenResponse) -> String {
    format!(
        "node_id:  {}\ntoken:    {}\nhub:      {}\nexpires:  in {}s\n\nOn the new machine run:\n  turnoutd --hub {} --join-token {}\n",
        t.node_id,
        t.token,
        t.hub_endpoint_id,
        ((t.expires_at - now_ms()) / 1000).max(0),
        t.hub_endpoint_id,
        t.token
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use turnout_protocol::ids::{BlockId, NodeId, ProjectId, SessionEventId};
    use turnout_protocol::model::*;

    #[test]
    fn table_alignment() {
        let t = table(
            &["ID", "NAME"],
            &[
                vec!["1".into(), "alpha".into()],
                vec!["200".into(), "b".into()],
            ],
        );
        assert_eq!(t, "ID   NAME\n1    alpha\n200  b\n");
    }

    #[test]
    fn ages() {
        let now = 1_700_000_000_000;
        assert_eq!(age(now - 5_000, now), "5s ago");
        assert_eq!(age(now - 120_000, now), "2m ago");
        assert_eq!(age(now - 7_200_000, now), "2h ago");
        assert_eq!(age(0, now), "-");
        assert_eq!(age(now - 3 * 86_400_000, now + 1), "3d ago");
    }

    fn node(name: &str, parent: Option<NodeId>) -> Node {
        Node {
            id: NodeId::new(),
            parent_node_id: parent,
            name: name.into(),
            endpoint_id: None,
            isolation_tier: if parent.is_some() {
                IsolationTier::Sandboxed
            } else {
                IsolationTier::Host
            },
            capabilities: NodeCapabilities {
                runner: Some(RunnerCapabilities::default()),
                providers: vec![ProviderCapability {
                    kind: ProviderKind::Incus,
                    detail: None,
                }],
            },
            provider_instance: None,
            status: NodeStatus::Online,
            last_seen_at: 1,
        }
    }

    #[test]
    fn node_tree_nests_children() {
        let host = node("laptop", None);
        let child = node("vm1", Some(host.id));
        let out = nodes(&[child, host], 2000);
        let lines: Vec<_> = out.lines().collect();
        assert!(lines[0].starts_with("ID"));
        assert!(lines[1].contains("laptop") && lines[1].contains("host"));
        assert!(lines[2].contains("└ vm1") && lines[2].contains("sandboxed"));
        assert!(lines[1].contains("incus"));
    }

    #[test]
    fn renders_blocks_and_events() {
        let b = Block {
            id: BlockId::new(),
            project_id: ProjectId::new(),
            branch: "feat/x".into(),
            parent_branch: Some("main".into()),
            title: "Add login".into(),
            kind: BlockKind::Task,
            status: BlockStatus::Running,
            harness: HarnessKind::ClaudeCode,
            permission_mode: PermissionMode::Auto,
            target_node_id: None,
            effort: None,
            plan_mode: false,
            files_changed: 3,
            lines_added: 10,
            lines_deleted: 2,
            created_at: 1,
            updated_at: 1,
        };
        let t = blocks(std::slice::from_ref(&b), 1);
        assert!(t.contains("running") && t.contains("3f +10 -2") && t.contains("Add login"));
        assert!(block(&b, 1).contains("branch:     feat/x (from main)"));

        let e = SessionEvent {
            id: SessionEventId::new(),
            block_id: b.id,
            seq: 4,
            event_type: SessionEventType::ApprovalReq,
            payload: SessionPayload::ApprovalReq {
                request_id: "r1".into(),
                title: "Run rm?".into(),
                options: vec!["allow".into(), "deny".into()],
            },
            created_at: 1,
        };
        assert_eq!(
            event(&e),
            "#4    approval? Run rm? [allow | deny] (request r1)\n"
        );
        let d = SessionPayload::Diff {
            files_changed: 1,
            lines_added: 2,
            lines_deleted: 0,
            stat: " a.rs | 2 ++".into(),
            patch: None,
        };
        let e = SessionEvent { payload: d, ..e };
        assert_eq!(event(&e), "#4    diff  1 files +2 -0\n       a.rs | 2 ++\n");
        assert_eq!(blocks(&[], 0), "No blocks.\n");
    }
}
