//! Human-readable rendering of API types.

use turnout_protocol::api::{
    BlockDetail, BranchUsage, DeleteBranchesResponse, HealthResponse, JoinTokenResponse,
};
use turnout_protocol::model::{Block, Node, Project, SessionEvent, SessionPayload};
use turnout_protocol::questions::{AnswerAction, FieldInput, QuestionField};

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

pub fn user(u: &turnout_protocol::users::User) -> String {
    format!(
        "id:       {}\nusername: {}\nname:     {}\nemail:    {}\nrole:     {}\n",
        u.id,
        u.username,
        opt(&u.display_name),
        opt(&u.email),
        u.role.as_str(),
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
    let host = match (&p.forge, &p.repo) {
        (Some(f), Some(r)) => format!("{f} {r}"),
        _ => "-".into(),
    };
    format!(
        "id:             {}\nname:           {}\ndefault_branch: {}\norigin:         {}\ngit host:       {host}\nbare_repo:      {}\ncreated:        {}\n",
        p.id,
        p.name,
        p.default_branch,
        opt(&p.origin_url),
        p.bare_repo_path,
        age(p.created_at, now)
    )
}

/// `1.5 GB`; one digit is enough to decide what to delete.
pub fn size(bytes: i64) -> String {
    let mut n = bytes as f64;
    let mut unit = "B";
    for next in ["kB", "MB", "GB", "TB"] {
        if n < 1000.0 {
            break;
        }
        (n, unit) = (n / 1000.0, next);
    }
    match n < 10.0 && unit != "B" {
        true => format!("{n:.1} {unit}"),
        false => format!("{n:.0} {unit}"),
    }
}

/// The largest first.
pub fn artifacts(l: &turnout_protocol::artifacts::ArtifactList, now: i64) -> String {
    if l.files.is_empty() {
        return "No artifacts.\n".into();
    }
    let rows: Vec<_> = l
        .files
        .iter()
        .map(|a| {
            let kind = serde_json::to_value(a.kind)
                .ok()
                .and_then(|v| v.as_str().map(str::to_owned))
                .unwrap_or_default();
            vec![
                a.path.clone(),
                kind,
                size(a.size),
                opt(&a.title),
                opt(&a.branch),
                age(a.updated_at, now),
            ]
        })
        .collect();
    let mut s = table(
        &["PATH", "KIND", "SIZE", "TITLE", "BRANCH", "CHANGED"],
        &rows,
    );
    s.push_str(&format!("{} files, {}\n", l.files.len(), size(l.bytes)));
    s
}

pub fn branch_usage(us: &[BranchUsage], now: i64) -> String {
    if us.is_empty() {
        return "No branches.\n".into();
    }
    let total = |u: &BranchUsage| u.folders.iter().filter_map(|f| f.bytes).sum::<i64>();
    let mut us: Vec<_> = us.iter().collect();
    us.sort_by_key(|u| std::cmp::Reverse(total(u)));
    let rows: Vec<_> = us
        .iter()
        .map(|u| {
            let folders: Vec<String> = u
                .folders
                .iter()
                .map(|f| {
                    let size = f.bytes.map_or_else(|| "?".into(), size);
                    let off = if f.node_online { "" } else { ", offline" };
                    format!("{} ({size}{off})", f.node_name)
                })
                .collect();
            let or = |s: String| if s.is_empty() { "-".into() } else { s };
            vec![
                u.branch.clone(),
                or(folders.join(", ")),
                u.own_commits.to_string(),
                u.uncommitted_files.to_string(),
                u.chats.to_string(),
                opt(&u.merged_into),
                age(u.last_activity_at, now),
                opt(&u.blocked),
            ]
        })
        .collect();
    table(
        &[
            "BRANCH",
            "FOLDERS",
            "OWN COMMITS",
            "UNCOMMITTED",
            "CHATS",
            "MERGED INTO",
            "ACTIVE",
            "IN THE WAY",
        ],
        &rows,
    )
}

pub fn deleted_branches(r: &DeleteBranchesResponse) -> String {
    let mut out = String::new();
    for d in &r.deleted {
        out.push_str(&format!(
            "{}: deleted, {} freed",
            d.branch,
            size(d.freed_bytes)
        ));
        if let Some(n) = &d.note {
            out.push_str(&format!(". {n}"));
        }
        out.push('\n');
    }
    for d in &r.refused {
        let force = if d.can_force {
            " (--force does it anyway)"
        } else {
            ""
        };
        out.push_str(&format!("{}: not deleted: {}{force}\n", d.branch, d.reason));
    }
    out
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
            .built_in
            .iter()
            .filter(|e| e.available)
            .map(|e| e.kind.as_str())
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
            "SANDBOXES",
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
    if let Some(b) = &n.sandbox_backend {
        s.push_str(&format!("backend:   {b}\n"));
    }
    for e in &n.capabilities.built_in {
        s.push_str(&format!(
            "built-in:  {} {} {}\n",
            e.kind,
            if e.available {
                "available"
            } else {
                "unavailable"
            },
            e.detail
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
            "ID", "STATUS", "BRANCH", "HARNESS", "DIFF", "UPDATED", "TITLE",
        ],
        &rows,
    )
}

pub fn block(b: &Block, now: i64) -> String {
    format!(
        "id:         {}\ntitle:      {}\nstatus:     {}\nbranch:     {}{}\nharness:    {}\npermission: {}\nnode:       {}\ndiff:       {} files, +{} -{}\ncreated:    {}\nupdated:    {}\n",
        b.id,
        b.title,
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
        s.push_str(&format!("workspace:  {} ({})\n", w.path, w.kind));
    }
    if let Some(pr) = &d.pr {
        s.push_str(&format!(
            "pr:         {} #{} {} [{}] ci={} unresolved={}\n",
            pr.forge,
            pr.number,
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
        SessionPayload::UserPrompt {
            text,
            attachments,
            step,
        } => {
            let mut s = match step {
                Some(k) => format!("user> /{k} {text}"),
                None => format!("user> {text}"),
            };
            if !attachments.is_empty() {
                s.push_str(&format!("\n      + {}", attachments.join(", ")));
            }
            s
        }
        SessionPayload::Verdict { ok: true, .. } => "verdict: good".into(),
        SessionPayload::Verdict { problems, .. } => {
            format!("verdict: problems\n      - {}", problems.join("\n      - "))
        }
        SessionPayload::AgentMsg { text, harness } => format!("{harness}> {text}"),
        SessionPayload::ToolCall { title, status, .. } => format!("tool  {title} [{status}]"),
        SessionPayload::Subagent { title, state, .. } => format!("subagent {title} [{state}]"),
        SessionPayload::SubagentMsg { text, .. } => format!("  sub> {text}"),
        SessionPayload::AgentMessage {
            from_title,
            to_title,
            text,
            kind,
            steered,
            ..
        } => format!(
            "chat  {kind}: \"{from_title}\" -> \"{to_title}\"{}> {text}",
            if *steered { " (steered)" } else { "" }
        ),
        SessionPayload::Plan { entries, .. } => {
            let done = entries
                .iter()
                .filter(|e| e.status == turnout_protocol::plans::PlanStatus::Completed)
                .count();
            format!("plan  {done}/{}", entries.len())
        }
        SessionPayload::Cleared {} => "clear (new session from here)".to_string(),
        SessionPayload::StepBrief { brief, .. } => format!("      told the agent: {brief}"),
        SessionPayload::SubagentTool { title, status, .. } => {
            format!("  sub tool {title} [{status}]")
        }
        SessionPayload::Check {
            command,
            state,
            exit_code,
            ..
        } => match exit_code {
            Some(code) => format!("check {command} [{state}, exit {code}]"),
            None => format!("check {command} [{state}]"),
        },
        SessionPayload::Artifact { path, deleted } => {
            format!("file  {path}{}", if *deleted { " (deleted)" } else { "" })
        }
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
        SessionPayload::Media {
            name, hash, mime, ..
        } => match hash {
            Some(h) => format!("media {name} ({mime}, {h})"),
            None => format!("media {name}"),
        },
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
            options
                .iter()
                .map(|o| o.id.as_str())
                .collect::<Vec<_>>()
                .join(" | ")
        ),
        SessionPayload::ApprovalRes { request_id, choice } => {
            format!("approval  {request_id} -> {choice}")
        }
        SessionPayload::CredentialReq {
            request_id,
            name,
            reason,
            ..
        } => format!("credential? {name}: {reason} (request {request_id})"),
        SessionPayload::CredentialRes {
            request_id,
            allowed,
        } => format!(
            "credential  {request_id} -> {}",
            if *allowed { "allowed" } else { "denied" }
        ),
        SessionPayload::Question {
            request_id,
            message,
            fields,
            url,
            ..
        } => {
            let mut s = format!("question? {message} (request {request_id})");
            if let Some(u) = url {
                s.push_str(&format!("\n      open {u}"));
            }
            for f in fields {
                s.push_str(&format!("\n      {}", question_field(f)));
            }
            s
        }
        SessionPayload::Answer {
            request_id,
            answer,
            note,
        } => {
            let mut s = format!("answer    {request_id} -> {}", answer_action(answer.action));
            for (k, v) in &answer.values {
                s.push_str(&format!(
                    " {k}={}",
                    serde_json::to_string(v).unwrap_or_default()
                ));
            }
            if let Some(n) = note {
                s.push_str(&format!(" ({n})"));
            }
            s
        }
    };
    format!("#{:<4} {body}\n", e.seq)
}

fn answer_action(a: AnswerAction) -> &'static str {
    match a {
        AnswerAction::Accept => "answered",
        AnswerAction::Decline => "declined",
        AnswerAction::Cancel => "closed",
    }
}

/// `id  what to give: ...`, as `turnout block answer` takes it.
fn question_field(f: &QuestionField) -> String {
    let what = match &f.input {
        FieldInput::Choice {
            options,
            multiple,
            other,
            ..
        } => {
            let all: Vec<&str> = options.iter().map(|o| o.value.as_str()).collect();
            format!(
                "{} {}{}",
                if *multiple { "any of" } else { "one of" },
                all.join(" | "),
                if other.is_some() {
                    ", or own words"
                } else {
                    ""
                }
            )
        }
        FieldInput::Text { format, .. } => format.as_deref().unwrap_or("text").to_owned(),
        FieldInput::Number { integer: true, .. } => "whole number".into(),
        FieldInput::Number { .. } => "number".into(),
        FieldInput::Boolean { .. } => "yes | no".into(),
    };
    let about = f.description.as_deref().or(f.title.as_deref());
    format!(
        "{}{}: {what}{}",
        f.id,
        if f.required { " (required)" } else { "" },
        about.map(|a| format!("  # {a}")).unwrap_or_default()
    )
}

pub fn join_token(t: &JoinTokenResponse, hub_url: &str) -> String {
    format!(
        "node_id:  {}\ntoken:    {}\nexpires:  in {}s\n\nOn the new computer run (it keeps running in the background; `turnoutd leave` removes it):\n  turnoutd join {} --join-token {}\n",
        t.node_id,
        t.token,
        ((t.expires_at - now_ms()) / 1000).max(0),
        hub_url,
        t.token
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use turnout_protocol::ids::{BlockId, NodeId, ProjectId, SessionEventId};
    use turnout_protocol::model::*;

    #[test]
    fn sizes() {
        let all = [0, 999, 1000, 9_940_000, 12_300_000, 1_500_000_000];
        let all = all.map(size);
        assert_eq!(all, ["0 B", "999 B", "1.0 kB", "9.9 MB", "12 MB", "1.5 GB"]);
    }

    #[test]
    fn branches_by_size() {
        use turnout_protocol::api::{BranchFolder, DeletedBranch, RefusedBranch};
        let usage = |branch: &str, bytes| BranchUsage {
            branch: branch.into(),
            folders: vec![BranchFolder {
                node_id: NodeId::new(),
                node_name: "laptop".into(),
                node_online: true,
                path: "/code/x".into(),
                bytes,
                stashes: vec![],
            }],
            own_commits: 2,
            uncommitted_files: 0,
            chats: 1,
            merged_into: None,
            on_origin: false,
            last_activity_at: 0,
            blocked: None,
        };
        let out = branch_usage(&[usage("a", None), usage("b", Some(5_000_000))], 0);
        let lines: Vec<_> = out.lines().skip(1).collect();
        assert!(lines[0].starts_with("b ") && lines[0].contains("laptop (5.0 MB)"));
        assert!(lines[1].contains("laptop (?)"), "{out}");

        let out = deleted_branches(&DeleteBranchesResponse {
            deleted: vec![DeletedBranch {
                branch: "a".into(),
                freed_bytes: 2000,
                note: Some("a is still on origin.".into()),
            }],
            refused: vec![RefusedBranch {
                branch: "b".into(),
                reason: "1 commit is in no other branch".into(),
                can_force: true,
            }],
        });
        assert!(out.contains("a: deleted, 2.0 kB freed. a is still on origin.\n"));
        assert!(out.contains("b: not deleted: 1 commit") && out.contains("--force"));
    }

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
                build: None,
                runner: Some(RunnerCapabilities::default()),
                built_in: vec![turnout_protocol::sandboxes::BuiltInCapability {
                    kind: turnout_protocol::sandboxes::SandboxBackendKind::Oci,
                    available: true,
                    capabilities: Default::default(),
                    detail: String::new(),
                    hint: None,
                }],
            },
            sandbox_backend: None,
            provider_instance: None,
            project_id: None,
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
        assert!(lines[1].contains("oci"));
    }

    #[test]
    fn renders_blocks_and_events() {
        let b = Block {
            id: BlockId::new(),
            project_id: ProjectId::new(),
            branch: "feat/x".into(),
            parent_branch: Some("main".into()),
            title: "Add login".into(),
            status: BlockStatus::Running,
            harness: HarnessKind::ClaudeCode,
            permission_mode: PermissionMode::Auto,
            target_node_id: None,
            model: None,
            effort: turnout_protocol::model::Effort::DEFAULT,
            use_browser: true,
            desktop_mode: turnout_protocol::desktop::DesktopMode::Isolated,
            files_changed: 3,
            lines_added: 10,
            lines_deleted: 2,
            created_at: 1,
            updated_at: 1,
            pinned_at: None,
            work: None,
            reconciling: false,
            task: None,
            reviewer: false,
            started_by: None,
            family_paused: false,
            plan: None,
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
                options: [
                    ("allow", ApprovalKind::AllowOnce),
                    ("deny", ApprovalKind::RejectOnce),
                ]
                .map(|(id, kind)| ApprovalOption {
                    id: id.into(),
                    name: id.into(),
                    kind,
                })
                .into(),
            },
            turn: None,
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
