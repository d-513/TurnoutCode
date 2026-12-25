//! `turnout` CLI — thin client of the Hub API (`turnout_protocol::api`). OWNER: W1.
//! Reads `TURNOUT_HUB_URL` + `TURNOUT_API_TOKEN` (from `.env` in dev; flags override).
//!
//! Commands: `status`, `projects list|create|get|delete|sync`, `branches usage|delete`,
//! `nodes list|get|drain|delete`, `apps list|run|stop|restart|forget|logs`,
//! `block list|create|get|approve|cancel|merge|logs`, `join-token create`. Every command
//! accepts `--json` to print the raw API response.

mod args;
mod client;
mod forward;
mod output;

use anyhow::bail;
use args::{
    AppsCmd, ArtifactsCmd, BlockCmd, BranchesCmd, Cli, Cmd, CodegraphCmd, CreateBlockArgs,
    DeleteBranchesArgs, JoinTokenCmd, NodesCmd, ProjectsCmd,
};
use clap::Parser;
use client::{HubClient, fill};
use reqwest::Method;
use serde::Serialize;
use std::io::{IsTerminal, Write};
use turnout_protocol::api::{
    AnswerQuestion, BlockAction, BlockActionRequest, BlockDetail, BranchUsage, CreateBlockRequest,
    CreateJoinTokenRequest, CreateProjectRequest, DeleteBranchesRequest, DeleteBranchesResponse,
    DeleteWhat, DependsOn, HealthResponse, JoinTokenResponse, Page, routes,
};
use turnout_protocol::ids::{BlockId, NodeId};
use turnout_protocol::model::{
    Block, HarnessKind, Node, Project, SessionEvent, SessionPayload, StepInput, StepKind,
};
use turnout_protocol::questions::{Answer, AnswerAction};

#[tokio::main]
async fn main() {
    let _ = dotenvy::dotenv();
    let cli = Cli::parse();
    if let Err(e) = run(cli).await {
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
}

async fn archive(
    c: &HubClient,
    json: bool,
    project: turnout_protocol::ids::ProjectId,
    branches: Vec<String>,
    archived: bool,
) -> anyhow::Result<()> {
    let path = fill(
        routes::PROJECT_ARCHIVE,
        &[("project_id", &project.to_string())],
    );
    let body = serde_json::json!({"branches": branches, "archived": archived});
    c.call_value(Method::PUT, &path, Some(&body)).await?;
    emit(json, &body, |_| {
        let verb = if archived { "Archived" } else { "Unarchived" };
        format!("{verb} {}\n", branches.join(", "))
    })
}

async fn artifacts(c: &HubClient, json: bool, cmd: ArtifactsCmd, now: i64) -> anyhow::Result<()> {
    use std::io::Read;
    use turnout_protocol::artifacts::{Artifact, ArtifactList};
    let file = |p: &turnout_protocol::ids::ProjectId| {
        fill(
            routes::PROJECT_ARTIFACT_FILE,
            &[("project_id", &p.to_string())],
        )
    };
    match cmd {
        ArtifactsCmd::Ls { project } => {
            let path = fill(
                routes::PROJECT_ARTIFACTS,
                &[("project_id", &project.to_string())],
            );
            let l: ArtifactList = c.get(&path, &[]).await?;
            emit(json, &l, |l| output::artifacts(l, now))?;
        }
        ArtifactsCmd::Cat { project, path } => {
            let q = [("path", path)];
            let bytes = c.raw(Method::GET, &file(&project), &q, None).await?;
            std::io::stdout().write_all(&bytes)?;
        }
        ArtifactsCmd::Put {
            project,
            path,
            from,
            base,
        } => {
            let body = match from.as_str() {
                "-" => {
                    let mut b = Vec::new();
                    std::io::stdin().read_to_end(&mut b)?;
                    b
                }
                f => std::fs::read(f)?,
            };
            let mut q = vec![("path", path)];
            q.extend(base.map(|b| ("base", b)));
            let out = c.raw(Method::PUT, &file(&project), &q, Some(body)).await?;
            let a: Artifact = serde_json::from_slice(&out)?;
            emit(json, &a, |a| {
                format!("{} {} ({})\n", a.path, a.hash, output::size(a.size))
            })?;
        }
        ArtifactsCmd::Rm { project, path, yes } => {
            confirm(&format!("delete {path} from the artifacts"), yes)?;
            c.raw(Method::DELETE, &file(&project), &[("path", path)], None)
                .await?;
        }
    }
    Ok(())
}

/// Print `v` as pretty JSON (`--json`) or via the human renderer.
async fn apps(c: &HubClient, json: bool, cmd: AppsCmd) -> anyhow::Result<()> {
    use turnout_protocol::apps::{AppOutput, AppRun, ProjectApps, StartAppRequest};
    let run_path =
        |t: &str, id: turnout_protocol::ids::RunId| fill(t, &[("run_id", &id.to_string())]);
    match cmd {
        AppsCmd::List { project, branches } => {
            let q: Vec<(&str, String)> = branches.map(|b| ("branches", b)).into_iter().collect();
            let v: ProjectApps = c
                .get(
                    &fill(
                        routes::PROJECT_APPS,
                        &[("project_id", &project.to_string())],
                    ),
                    &q,
                )
                .await?;
            emit(json, &v, |v| {
                let mut s = String::new();
                for b in &v.branches {
                    let node = b.node_id.map_or("no node".to_owned(), |n| n.to_string());
                    s.push_str(&format!("{}  ({node})\n", b.branch));
                    if let Some(e) = &b.config_error {
                        s.push_str(&format!("  .turnout.toml: {e}\n"));
                    }
                    for cmd in &b.commands {
                        let run = b.runs.iter().find(|r| r.command == cmd.name);
                        let what = run.map_or("-".to_owned(), |r| {
                            format!("{:?} {}", r.state, r.id).to_lowercase()
                        });
                        s.push_str(&format!("  {:<16} {what}\n", cmd.name));
                        let open = run.and_then(|r| r.ports.as_ref()).map(|p| &p.open);
                        for o in open.into_iter().flatten() {
                            s.push_str(&format!("      :{} {}\n", o.port, o.process));
                        }
                    }
                    for chat in &b.chats {
                        for o in &chat.ports.open {
                            s.push_str(&format!(
                                "  chat \"{}\": :{} {}\n",
                                chat.title, o.port, o.process
                            ));
                        }
                    }
                }
                s
            })
        }
        AppsCmd::Run {
            project,
            branch,
            command,
            node,
            move_branch,
        } => {
            let req = StartAppRequest {
                branch,
                command,
                node_id: node,
                move_branch,
            };
            let r: AppRun = c
                .post(
                    &fill(
                        routes::PROJECT_APP_RUNS,
                        &[("project_id", &project.to_string())],
                    ),
                    &req,
                )
                .await?;
            emit(json, &r, |r| {
                format!("{} {}: {:?}\n", r.command, r.id, r.state)
            })
        }
        AppsCmd::Stop { run } => {
            let r: AppRun = c
                .post(&run_path(routes::APP_RUN_STOP, run), &serde_json::json!({}))
                .await?;
            emit(json, &r, |r| format!("{} {:?}\n", r.command, r.state))
        }
        AppsCmd::Restart { run } => {
            let r: AppRun = c
                .post(
                    &run_path(routes::APP_RUN_RESTART, run),
                    &serde_json::json!({}),
                )
                .await?;
            emit(json, &r, |r| {
                format!("{} {}: {:?}\n", r.command, r.id, r.state)
            })
        }
        AppsCmd::Forget { run } => {
            c.call_value(Method::DELETE, &run_path(routes::APP_RUN, run), None)
                .await?;
            Ok(())
        }
        AppsCmd::Logs { run } => {
            let o: AppOutput = c.get(&run_path(routes::APP_RUN_OUTPUT, run), &[]).await?;
            emit(json, &o, |o| o.text.clone())
        }
    }
}

async fn codegraph(c: &HubClient, json: bool, cmd: CodegraphCmd) -> anyhow::Result<()> {
    use std::io::Read;
    use turnout_protocol::codegraph::{
        CodeGraphQueryKind, CodeGraphQueryRequest, CodeGraphQueryResponse, CodeGraphRepoSummary,
        CodeGraphStatus, ImportScipResponse, TriggerCodeGraphIndexRequest,
        UpdateCodeGraphConfigRequest, routes as cg_routes,
    };
    let proj_path = |tmpl: &str, id: turnout_protocol::ids::ProjectId| {
        fill(tmpl, &[("project_id", &id.to_string())])
    };
    let format_status = |s: &CodeGraphStatus| {
        let mut out = format!(
            "State: {:?} (enabled: {}, cross-project: {})\n",
            s.state, s.config.enabled, s.config.cross_project
        );
        if let Some(p) = &s.phase {
            out.push_str(&format!(
                "Phase: {p} ({}/{})\n",
                s.files_done, s.files_total
            ));
        }
        out.push_str(&format!(
            "Indexed: {} files, {} symbols, {} edges ({})\n",
            s.file_count,
            s.symbol_count,
            s.edge_count,
            output::size(s.disk_bytes as i64)
        ));
        if !s.languages.is_empty() {
            let langs: Vec<String> = s
                .languages
                .iter()
                .map(|(k, v)| format!("{k}: {v}"))
                .collect();
            out.push_str(&format!("Languages: {}\n", langs.join(", ")));
        }
        if let Some(scip) = &s.scip {
            out.push_str(&format!(
                "SCIP: {} ({} files, {} edges)\n",
                scip.tool_name.as_deref().unwrap_or("imported"),
                scip.covered_files,
                scip.scip_edges
            ));
        }
        if let Some(err) = &s.last_error {
            out.push_str(&format!("Error: {err}\n"));
        }
        if !s.branches.is_empty() {
            out.push_str("Branches:\n");
            for b in &s.branches {
                let sha = &b.commit_sha[..b.commit_sha.len().min(8)];
                out.push_str(&format!(
                    "  {} ({sha}) — {} files, {} symbols, {} edges\n",
                    b.branch, b.file_count, b.symbol_count, b.edge_count
                ));
            }
        }
        if !s.warnings.is_empty() {
            out.push_str(&format!("Warnings ({}):\n", s.warnings.len()));
            for w in s.warnings.iter().take(10) {
                out.push_str(&format!(
                    "  [{}] {}: {}\n",
                    w.branch, w.file_path, w.message
                ));
            }
        }
        out
    };

    match cmd {
        CodegraphCmd::Status { project } => {
            let st: CodeGraphStatus = c
                .get(&proj_path(cg_routes::PROJECT_CODEGRAPH, project), &[])
                .await?;
            emit(json, &st, format_status)
        }
        CodegraphCmd::Enable {
            project,
            no_cross_project,
            all_branches,
        } => {
            let patch = UpdateCodeGraphConfigRequest {
                enabled: Some(true),
                cross_project: Some(!no_cross_project),
                index_all_branches: all_branches.then_some(true),
                ..Default::default()
            };
            let body = serde_json::to_value(&patch)?;
            let v = c
                .call_value(
                    Method::PATCH,
                    &proj_path(cg_routes::PROJECT_CODEGRAPH, project),
                    Some(&body),
                )
                .await?;
            let st: CodeGraphStatus = serde_json::from_value(v)?;
            emit(json, &st, format_status)
        }
        CodegraphCmd::Disable { project } => {
            let patch = UpdateCodeGraphConfigRequest {
                enabled: Some(false),
                ..Default::default()
            };
            let body = serde_json::to_value(&patch)?;
            let v = c
                .call_value(
                    Method::PATCH,
                    &proj_path(cg_routes::PROJECT_CODEGRAPH, project),
                    Some(&body),
                )
                .await?;
            let st: CodeGraphStatus = serde_json::from_value(v)?;
            emit(json, &st, format_status)
        }
        CodegraphCmd::Index {
            project,
            branch,
            force,
        } => {
            let req = TriggerCodeGraphIndexRequest { branch, force };
            let st: CodeGraphStatus = c
                .post(
                    &proj_path(cg_routes::PROJECT_CODEGRAPH_INDEX, project),
                    &req,
                )
                .await?;
            emit(json, &st, format_status)
        }
        CodegraphCmd::Clear { project, yes } => {
            confirm(
                &format!("clear Code Graph index for project {project}"),
                yes,
            )?;
            let v = c
                .call_value(
                    Method::DELETE,
                    &proj_path(cg_routes::PROJECT_CODEGRAPH, project),
                    None,
                )
                .await?;
            let st: CodeGraphStatus = serde_json::from_value(v)?;
            emit(json, &st, format_status)
        }
        CodegraphCmd::Explore {
            project,
            query,
            branch,
            budget,
            cross_project,
        } => {
            let req = CodeGraphQueryRequest {
                kind: CodeGraphQueryKind::Explore,
                query,
                target: None,
                branch,
                project: None,
                symbol_kind: None,
                max_depth: None,
                limit: None,
                budget_chars: budget,
                include_uncommitted: true,
                cross_project,
            };
            let resp: CodeGraphQueryResponse = c
                .post(
                    &proj_path(cg_routes::PROJECT_CODEGRAPH_QUERY, project),
                    &req,
                )
                .await?;
            emit(json, &resp, |r| r.rendered.clone())
        }
        CodegraphCmd::Impact {
            project,
            target,
            branch,
            depth,
        } => {
            let req = CodeGraphQueryRequest {
                kind: CodeGraphQueryKind::Impact,
                query: target,
                target: None,
                branch,
                project: None,
                symbol_kind: None,
                max_depth: depth,
                limit: None,
                budget_chars: None,
                include_uncommitted: true,
                cross_project: false,
            };
            let resp: CodeGraphQueryResponse = c
                .post(
                    &proj_path(cg_routes::PROJECT_CODEGRAPH_QUERY, project),
                    &req,
                )
                .await?;
            emit(json, &resp, |r| r.rendered.clone())
        }
        CodegraphCmd::ImportScip {
            project,
            file,
            branch,
            tool,
        } => {
            let bytes = match file.as_str() {
                "-" => {
                    let mut b = Vec::new();
                    std::io::stdin().read_to_end(&mut b)?;
                    b
                }
                p => std::fs::read(p)?,
            };
            let mut q: Vec<(&str, String)> = Vec::new();
            if let Some(b) = branch {
                q.push(("branch", b));
            }
            if let Some(t) = tool {
                q.push(("tool", t));
            }
            let out = c
                .raw(
                    Method::POST,
                    &proj_path(cg_routes::PROJECT_CODEGRAPH_SCIP, project),
                    &q,
                    Some(bytes),
                )
                .await?;
            let resp: ImportScipResponse = serde_json::from_slice(&out)?;
            emit(json, &resp, |r| {
                format!(
                    "Imported SCIP ({}): {} covered files, {} edges\n",
                    r.scip.tool_name.as_deref().unwrap_or("unknown"),
                    r.scip.covered_files,
                    r.scip.scip_edges
                )
            })
        }
        CodegraphCmd::Repos => {
            let repos: Vec<CodeGraphRepoSummary> = c.get(cg_routes::CODEGRAPH_REPOS, &[]).await?;
            emit(json, &repos, |list| {
                if list.is_empty() {
                    return "No projects have Code Graph enabled.\n".into();
                }
                let mut s = String::new();
                for r in list {
                    let scip = if r.has_scip { " [SCIP]" } else { "" };
                    s.push_str(&format!(
                        "{} ({}) — {:?}, {} files, {} symbols, {} edges, {}{}\n",
                        r.project_name,
                        r.project_id,
                        r.state,
                        r.file_count,
                        r.symbol_count,
                        r.edge_count,
                        output::size(r.disk_bytes as i64),
                        scip
                    ));
                }
                s
            })
        }
    }
}

fn emit<T: Serialize>(json: bool, v: &T, human: impl FnOnce(&T) -> String) -> anyhow::Result<()> {
    let s = if json {
        serde_json::to_string_pretty(v)? + "\n"
    } else {
        human(v)
    };
    let mut out = std::io::stdout().lock();
    out.write_all(s.as_bytes())?;
    out.flush()?;
    Ok(())
}

fn confirm(what: &str, yes: bool) -> anyhow::Result<()> {
    if yes {
        return Ok(());
    }
    if !std::io::stdin().is_terminal() {
        bail!("refusing to {what} without --yes (non-interactive)");
    }
    eprint!("{what}? [y/N] ");
    std::io::stderr().flush()?;
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    if matches!(line.trim(), "y" | "Y" | "yes") {
        Ok(())
    } else {
        bail!("aborted")
    }
}

pub fn create_block_request(a: &CreateBlockArgs) -> CreateBlockRequest {
    CreateBlockRequest {
        title: a.title.clone(),
        branch: a.branch.clone(),
        parent_branch: a.parent_branch.clone(),
        harness: a.harness,
        permission_mode: a.permission_mode,
        model: None,
        effort: None,
        use_browser: None,
        use_desktop: None,
        target_node_id: a.node,
        sandbox_backend_id: None,
        prompt: a.prompt.clone(),
        attachments: vec![],
        step: a.step,
        step_input: a.plan.clone().map(|plan| StepInput {
            plan: Some(plan),
            ..Default::default()
        }),
        task: None,
        depends_on: a
            .depends_on
            .iter()
            .map(|(id, approve)| DependsOn {
                block_id: *id,
                require_approval: *approve,
            })
            .collect(),
    }
}

pub fn delete_branches_request(a: &DeleteBranchesArgs) -> DeleteBranchesRequest {
    DeleteBranchesRequest {
        branches: a.branches.clone(),
        what: match a.folders {
            true => DeleteWhat::Folders,
            false => DeleteWhat::Branch,
        },
        origin: a.origin,
        chats: a.chats,
        force: a.force,
    }
}

/// Agent-Managed Merge block for `src`'s branch, gated on `src` completing.
pub fn merge_request(src: &Block, harness: Option<HarnessKind>) -> CreateBlockRequest {
    CreateBlockRequest {
        title: format!("Merge {}", src.branch),
        branch: src.branch.clone(),
        parent_branch: src.parent_branch.clone(),
        harness: harness.unwrap_or(src.harness),
        permission_mode: None,
        model: None,
        effort: None,
        use_browser: None,
        use_desktop: None,
        target_node_id: None,
        sandbox_backend_id: None,
        prompt: Some(format!(
            "Merge `{}` into `{}`: fast-forward if clean, otherwise resolve the conflicts \
             keeping the intent of both sides, then stop for approval.",
            src.branch,
            src.parent_branch.as_deref().unwrap_or("the default branch")
        )),
        attachments: vec![],
        step: Some(StepKind::Reconcile),
        step_input: None,
        task: None,
        depends_on: vec![DependsOn {
            block_id: src.id,
            require_approval: false,
        }],
    }
}

fn block_path(t: &str, id: BlockId) -> String {
    fill(t, &[("block_id", &id.to_string())])
}
fn node_path(t: &str, id: NodeId) -> String {
    fill(t, &[("node_id", &id.to_string())])
}

async fn block_action(c: &HubClient, id: BlockId, action: BlockAction) -> anyhow::Result<Block> {
    c.post(
        &block_path(routes::BLOCK_ACTIONS, id),
        &BlockActionRequest { action },
    )
    .await
}

async fn run(cli: Cli) -> anyhow::Result<()> {
    let c = HubClient::new(&cli.hub_url, cli.api_token.clone())?;
    let json = cli.json;
    let now = output::now_ms();
    match cli.cmd {
        Cmd::Status => {
            let h: HealthResponse = c.get(routes::HEALTH, &[]).await?;
            emit(json, &h, |h| output::health(h, &cli.hub_url))?;
            if !h.ok {
                bail!("hub reports not ok");
            }
        }

        Cmd::Whoami => {
            let u: turnout_protocol::users::User = c.get(routes::AUTH_ME, &[]).await?;
            emit(json, &u, output::user)?;
        }

        Cmd::Projects(cmd) => match cmd {
            ProjectsCmd::List => {
                let ps: Vec<Project> = c.get(routes::PROJECTS, &[]).await?;
                emit(json, &ps, |ps| output::projects(ps, now))?;
            }
            ProjectsCmd::Create {
                name,
                origin,
                default_branch,
            } => {
                let req = CreateProjectRequest {
                    name,
                    origin_url: origin,
                    default_branch,
                    default_use_browser: None,
                    default_use_desktop: None,
                };
                let p: Project = c.post(routes::PROJECTS, &req).await?;
                emit(json, &p, |p| output::project(p, now))?;
            }
            ProjectsCmd::Get { project } => {
                let path = fill(routes::PROJECT, &[("project_id", &project.to_string())]);
                let p: Project = c.get(&path, &[]).await?;
                emit(json, &p, |p| output::project(p, now))?;
            }
            ProjectsCmd::Delete { project, yes } => {
                confirm(&format!("delete project {project}"), yes)?;
                let path = fill(routes::PROJECT, &[("project_id", &project.to_string())]);
                let v = c.call_value(Method::DELETE, &path, None).await?;
                emit(json, &v, |_| format!("Deleted project {project}\n"))?;
            }
            ProjectsCmd::Sync { project } => {
                let path = fill(
                    routes::PROJECT_SYNC,
                    &[("project_id", &project.to_string())],
                );
                let v = c
                    .call_value(Method::POST, &path, Some(&serde_json::json!({})))
                    .await?;
                emit(json, &v, |_| {
                    format!("Sync requested for project {project}\n")
                })?;
            }
        },

        Cmd::Branches(BranchesCmd::Usage { project }) => {
            let path = fill(
                routes::PROJECT_BRANCH_USAGE,
                &[("project_id", &project.to_string())],
            );
            let us: Vec<BranchUsage> = c.get(&path, &[]).await?;
            emit(json, &us, |us| output::branch_usage(us, now))?;
        }
        Cmd::Branches(BranchesCmd::Delete(a)) => {
            let what = match a.folders {
                true => "the folders of ",
                false => "",
            };
            confirm(&format!("delete {what}{}", a.branches.join(", ")), a.yes)?;
            let path = fill(
                routes::PROJECT_BRANCH_DELETE,
                &[("project_id", &a.project.to_string())],
            );
            let r: DeleteBranchesResponse = c.post(&path, &delete_branches_request(&a)).await?;
            emit(json, &r, output::deleted_branches)?;
            if !r.refused.is_empty() {
                bail!("{} of {} not deleted", r.refused.len(), a.branches.len());
            }
        }

        Cmd::Branches(BranchesCmd::Archive { project, branches }) => {
            archive(&c, json, project, branches, true).await?
        }
        Cmd::Branches(BranchesCmd::Unarchive { project, branches }) => {
            archive(&c, json, project, branches, false).await?
        }

        Cmd::Artifacts(cmd) => artifacts(&c, json, cmd, now).await?,

        Cmd::Nodes(cmd) => match cmd {
            NodesCmd::List => {
                let ns: Vec<Node> = c.get(routes::NODES, &[]).await?;
                emit(json, &ns, |ns| output::nodes(ns, now))?;
            }
            NodesCmd::Get { node } => {
                // No single-node route: filter the list.
                let ns: Vec<Node> = c.get(routes::NODES, &[]).await?;
                let Some(n) = ns.into_iter().find(|n| n.id == node) else {
                    bail!("node {node} not found");
                };
                emit(json, &n, |n| output::node(n, now))?;
            }
            NodesCmd::Drain { node } => {
                let v = c
                    .call_value(
                        Method::POST,
                        &node_path(routes::NODE_DRAIN, node),
                        Some(&serde_json::json!({})),
                    )
                    .await?;
                emit(json, &v, |_| format!("Node {node} draining\n"))?;
            }
            NodesCmd::Delete { node, yes } => {
                confirm(&format!("destroy node {node}"), yes)?;
                let n: Node = c
                    .post(
                        &node_path(routes::NODE_DESTROY, node),
                        &serde_json::json!({}),
                    )
                    .await?;
                emit(json, &n, |n| {
                    format!("Node {} ({}) -> {}\n", n.name, n.id, n.status)
                })?;
            }
        },

        Cmd::Forward { chat, port, local } => forward::run(&c, chat, port, local).await?,
        Cmd::Ports { chat } => {
            let d: BlockDetail = c.get(&block_path(routes::BLOCK, chat), &[]).await?;
            emit(json, &d.ports, |p| forward::describe(chat, p.as_ref()))?;
        }

        Cmd::Apps(cmd) => apps(&c, json, cmd).await?,
        Cmd::Codegraph(cmd) => codegraph(&c, json, cmd).await?,

        Cmd::Block(cmd) => match cmd {
            BlockCmd::List {
                project,
                limit,
                cursor,
                all,
            } => {
                let path = fill(
                    routes::PROJECT_BLOCKS,
                    &[("project_id", &project.to_string())],
                );
                let mut cursor = cursor;
                let mut items = Vec::new();
                let next = loop {
                    let mut q = Vec::new();
                    if let Some(l) = limit {
                        q.push(("limit", l.to_string()));
                    }
                    if let Some(cur) = &cursor {
                        q.push(("cursor", cur.clone()));
                    }
                    let page: Page<Block> = c.get(&path, &q).await?;
                    items.extend(page.items);
                    match page.next_cursor {
                        Some(n) if all => cursor = Some(n),
                        other => break other,
                    }
                };
                let page = Page {
                    items,
                    next_cursor: next,
                };
                emit(json, &page, |p| {
                    let mut s = output::blocks(&p.items, now);
                    if let Some(n) = &p.next_cursor {
                        s.push_str(&format!("(more: --cursor {n})\n"));
                    }
                    s
                })?;
            }
            BlockCmd::Create(a) => {
                let path = fill(
                    routes::PROJECT_BLOCKS,
                    &[("project_id", &a.project.to_string())],
                );
                let b: Block = c.post(&path, &create_block_request(&a)).await?;
                emit(json, &b, |b| output::block(b, now))?;
            }
            BlockCmd::Get { block } => {
                let d: BlockDetail = c.get(&block_path(routes::BLOCK, block), &[]).await?;
                emit(json, &d, |d| output::block_detail(d, now))?;
            }
            BlockCmd::Approve {
                block,
                request_id,
                choice,
            } => {
                let b =
                    block_action(&c, block, BlockAction::Approve { request_id, choice }).await?;
                emit(json, &b, |b| {
                    format!("Approved; block {} is {}\n", b.id, b.status)
                })?;
            }
            BlockCmd::Answer {
                block,
                request_id,
                decline,
                values,
            } => {
                let evs: Vec<SessionEvent> =
                    c.get(&block_path(routes::BLOCK_EVENTS, block), &[]).await?;
                let answered: Vec<&str> = evs
                    .iter()
                    .filter_map(|e| match &e.payload {
                        SessionPayload::Answer { request_id, .. } => Some(request_id.as_str()),
                        _ => None,
                    })
                    .collect();
                let (rid, fields) = evs
                    .iter()
                    .rev()
                    .find_map(|e| match &e.payload {
                        SessionPayload::Question {
                            request_id: r,
                            fields,
                            ..
                        } if !answered.contains(&r.as_str())
                            && request_id.as_ref().is_none_or(|w| w == r) =>
                        {
                            Some((r.clone(), fields.clone()))
                        }
                        _ => None,
                    })
                    .ok_or_else(|| anyhow::anyhow!("no open question in this chat"))?;
                let answer = match decline {
                    true => Answer::closed(AnswerAction::Decline),
                    false => Answer {
                        action: AnswerAction::Accept,
                        values: args::answer_values(&fields, &values)
                            .map_err(|e| anyhow::anyhow!(e))?,
                    },
                };
                let action = BlockAction::Answer(AnswerQuestion {
                    request_id: rid,
                    answer,
                });
                let b = block_action(&c, block, action).await?;
                emit(json, &b, |b| {
                    format!("Answered; block {} is {}\n", b.id, b.status)
                })?;
            }
            BlockCmd::Cancel { block } => {
                let b = block_action(&c, block, BlockAction::Cancel).await?;
                emit(json, &b, |b| {
                    format!("Cancelled; block {} is {}\n", b.id, b.status)
                })?;
            }
            BlockCmd::Merge { block, harness } => {
                let d: BlockDetail = c.get(&block_path(routes::BLOCK, block), &[]).await?;
                let path = fill(
                    routes::PROJECT_BLOCKS,
                    &[("project_id", &d.block.project_id.to_string())],
                );
                let b: Block = c.post(&path, &merge_request(&d.block, harness)).await?;
                emit(json, &b, |b| {
                    format!("Created merge block {} on {}\n", b.id, b.branch)
                })?;
            }
            BlockCmd::Logs {
                block,
                mut after_seq,
                follow,
            } => loop {
                let evs: Vec<SessionEvent> = c
                    .get(
                        &block_path(routes::BLOCK_EVENTS, block),
                        &[("after_seq", after_seq.to_string())],
                    )
                    .await?;
                if let Some(last) = evs.last() {
                    after_seq = last.seq;
                }
                if json {
                    for e in &evs {
                        println!("{}", serde_json::to_string(e)?);
                    }
                } else {
                    let s: String = evs.iter().map(output::event).collect();
                    print!("{s}");
                }
                std::io::stdout().flush()?;
                if !follow {
                    break;
                }
                if evs.is_empty() {
                    let d: BlockDetail = c.get(&block_path(routes::BLOCK, block), &[]).await?;
                    if d.block.status.is_terminal() {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                }
            },
        },

        Cmd::JoinToken(JoinTokenCmd::Create { name, parent }) => {
            let req = CreateJoinTokenRequest {
                name,
                parent_node_id: parent,
            };
            let t: JoinTokenResponse = c.post(routes::NODE_JOIN_TOKENS, &req).await?;
            emit(json, &t, |t| output::join_token(t, c.hub_url()))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;
    use turnout_protocol::ids::ProjectId;
    use turnout_protocol::model::{BlockStatus, PermissionMode};

    fn parse(args: &[&str]) -> Cli {
        Cli::try_parse_from(std::iter::once("turnout").chain(args.iter().copied())).unwrap()
    }

    #[test]
    fn answers_from_the_command_line() {
        use turnout_protocol::questions::{AnswerValue, ChoiceOption, FieldInput, QuestionField};
        let choice = |id: &str, multiple| QuestionField {
            id: id.into(),
            title: None,
            description: None,
            required: false,
            input: FieldInput::Choice {
                options: ["Postgres", "SQLite"]
                    .map(|v| ChoiceOption {
                        value: v.into(),
                        label: v.into(),
                        description: None,
                    })
                    .into(),
                multiple,
                default: vec![],
                other: Some(format!("{id}_custom")),
            },
        };
        let one = [choice("q", false)];
        let v = args::answer_values(&one, &["SQLite".into()]).unwrap();
        assert_eq!(v["q"], AnswerValue::Text("SQLite".into()));
        let v = args::answer_values(&one, &["MySQL".into()]).unwrap();
        assert_eq!(v["q_custom"], AnswerValue::Text("MySQL".into()));
        assert!(!v.contains_key("q"));
        let mut two = vec![choice("a", true)];
        two.push(QuestionField {
            id: "n".into(),
            title: None,
            description: None,
            required: true,
            input: FieldInput::Number {
                integer: true,
                minimum: None,
                maximum: None,
                default: None,
            },
        });
        let v = args::answer_values(&two, &["a=Postgres, SQLite".into(), "n=3".into()]).unwrap();
        assert_eq!(
            v["a"],
            AnswerValue::Many(vec!["Postgres".into(), "SQLite".into()])
        );
        assert_eq!(v["n"], AnswerValue::Number(3.0));
        assert!(args::answer_values(&two, &["3".into()]).is_err());
        assert!(args::answer_values(&two, &["n=x".into()]).is_err());
        let c = parse(&["block", "answer", &BlockId::new().to_string(), "--decline"]);
        assert!(matches!(
            c.cmd,
            Cmd::Block(BlockCmd::Answer { decline: true, .. })
        ));
    }

    #[test]
    fn clap_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn global_flags_anywhere() {
        let c = parse(&["nodes", "list", "--json", "--hub-url", "http://x:1"]);
        assert!(c.json);
        assert_eq!(c.hub_url, "http://x:1");
        assert!(matches!(c.cmd, Cmd::Nodes(NodesCmd::List)));
        let c = parse(&["--api-token", "t", "status"]);
        assert_eq!(c.api_token.as_deref(), Some("t"));
        assert_eq!(
            turnout_protocol::layered::misnamed(&<Cli as clap::CommandFactory>::command()),
            Vec::<String>::new()
        );
    }

    #[test]
    fn projects_commands() {
        let c = parse(&[
            "projects",
            "create",
            "demo",
            "--origin",
            "https://github.com/o/r",
        ]);
        match c.cmd {
            Cmd::Projects(ProjectsCmd::Create { name, origin, .. }) => {
                assert_eq!(name, "demo");
                assert_eq!(origin.as_deref(), Some("https://github.com/o/r"));
            }
            other => panic!("{other:?}"),
        }
        let id = ProjectId::new();
        let c = parse(&["project", "rm", &id.to_string(), "-y"]);
        assert!(
            matches!(c.cmd, Cmd::Projects(ProjectsCmd::Delete { project, yes: true }) if project == id)
        );
        assert!(Cli::try_parse_from(["turnout", "projects", "get", "not-a-uuid"]).is_err());
    }

    #[test]
    fn branches_delete() {
        let p = ProjectId::new().to_string();
        let request = |args: &[&str]| {
            let c = parse(&[&["branches", "delete", &p], args].concat());
            let Cmd::Branches(BranchesCmd::Delete(a)) = c.cmd else {
                panic!()
            };
            delete_branches_request(&a)
        };
        let r = request(&["feat/a", "feat/b", "--chats"]);
        assert_eq!(r.branches, ["feat/a", "feat/b"]);
        assert_eq!(r.what, DeleteWhat::Branch);
        assert!(r.chats && !r.origin && !r.force);
        let r = request(&["feat/a", "--folders", "--force"]);
        assert!(r.what == DeleteWhat::Folders && r.force);
        for bad in [&["feat/a", "--folders", "--origin"][..], &[]] {
            let args = [&["turnout", "branches", "delete", &p], bad].concat();
            assert!(Cli::try_parse_from(args).is_err());
        }
    }

    #[test]
    fn block_create_builds_request() {
        let p = ProjectId::new();
        let dep1 = BlockId::new();
        let dep2 = BlockId::new();
        let c = parse(&[
            "block",
            "create",
            &p.to_string(),
            "--title",
            "Add auth",
            "--branch",
            "feat/auth",
            "--harness",
            "codex",
            "--permission-mode",
            "ask",
            "--step",
            "plan",
            "-p",
            "do it",
            "--depends-on",
            &dep1.to_string(),
            "--depends-on",
            &format!("{dep2}:approve"),
        ]);
        let Cmd::Block(BlockCmd::Create(a)) = c.cmd else {
            panic!()
        };
        let r = create_block_request(&a);
        assert_eq!(r.step, Some(StepKind::Plan));
        assert_eq!(r.harness, HarnessKind::Codex);
        assert_eq!(r.permission_mode, Some(PermissionMode::Ask));
        assert_eq!(r.prompt.as_deref(), Some("do it"));
        assert_eq!(r.depends_on.len(), 2);
        assert!(!r.depends_on[0].require_approval);
        assert!(r.depends_on[1].require_approval && r.depends_on[1].block_id == dep2);
        let v = serde_json::to_value(&r).unwrap();
        assert_eq!(v["step"], "plan");
        assert_eq!(v["harness"], "codex");

        // defaults
        let c = parse(&[
            "block",
            "new",
            &p.to_string(),
            "--title",
            "t",
            "--branch",
            "b",
        ]);
        let Cmd::Block(BlockCmd::Create(a)) = c.cmd else {
            panic!()
        };
        let r = create_block_request(&a);
        assert_eq!((r.step, r.harness), (None, HarnessKind::ClaudeCode));
        assert!(r.depends_on.is_empty() && r.permission_mode.is_none());

        assert!(args::parse_dep("x:approve").is_err());
        assert!(args::parse_dep(&format!("{dep1}:maybe")).is_err());
        assert!(
            Cli::try_parse_from([
                "turnout",
                "block",
                "create",
                &p.to_string(),
                "--title",
                "t",
                "--branch",
                "b",
                "--harness",
                "nope"
            ])
            .is_err()
        );
    }

    #[test]
    fn block_actions_serialize() {
        let id = BlockId::new();
        let c = parse(&["block", "approve", &id.to_string(), "--choice", "allow"]);
        let Cmd::Block(BlockCmd::Approve {
            request_id, choice, ..
        }) = c.cmd
        else {
            panic!()
        };
        let req = BlockActionRequest {
            action: BlockAction::Approve { request_id, choice },
        };
        let v = serde_json::to_value(&req).unwrap();
        assert_eq!(
            v,
            serde_json::json!({"action":"approve","request_id":null,"choice":"allow"})
        );
        let v = serde_json::to_value(BlockActionRequest {
            action: BlockAction::Cancel,
        })
        .unwrap();
        assert_eq!(v, serde_json::json!({"action":"cancel"}));
        assert_eq!(
            block_path(routes::BLOCK_ACTIONS, id),
            format!("/blocks/{id}/actions")
        );
    }

    #[test]
    fn logs_and_merge() {
        let id = BlockId::new();
        let c = parse(&["block", "logs", &id.to_string(), "-f", "--after-seq", "5"]);
        assert!(matches!(
            c.cmd,
            Cmd::Block(BlockCmd::Logs {
                after_seq: 5,
                follow: true,
                ..
            })
        ));

        let src = Block {
            id,
            project_id: ProjectId::new(),
            branch: "feat/x".into(),
            parent_branch: Some("main".into()),
            title: "t".into(),
            status: BlockStatus::Completed,
            harness: HarnessKind::Antigravity,
            permission_mode: PermissionMode::Auto,
            model: None,
            effort: None,
            use_browser: true,
            use_desktop: true,
            target_node_id: None,
            files_changed: 0,
            lines_added: 0,
            lines_deleted: 0,
            created_at: 0,
            updated_at: 0,
            work: None,
            reconciling: false,
            task: None,
            reviewer: false,
            started_by: None,
            family_paused: false,
            plan: None,
        };
        let m = merge_request(&src, None);
        assert_eq!(m.step, Some(StepKind::Reconcile));
        assert_eq!(m.branch, "feat/x");
        assert_eq!(m.parent_branch.as_deref(), Some("main"));
        assert_eq!(m.harness, HarnessKind::Antigravity);
        assert_eq!(m.depends_on[0].block_id, id);
        assert_eq!(
            merge_request(&src, Some(HarnessKind::Codex)).harness,
            HarnessKind::Codex
        );
    }

    #[test]
    fn nodes_and_join_token() {
        let n = NodeId::new();
        let c = parse(&["node", "drain", &n.to_string()]);
        assert!(matches!(c.cmd, Cmd::Nodes(NodesCmd::Drain { node }) if node == n));
        assert_eq!(
            node_path(routes::NODE_DRAIN, n),
            format!("/nodes/{n}/drain")
        );
        let c = parse(&["join-token", "create", "vm1", "--parent", &n.to_string()]);
        assert!(matches!(
            c.cmd,
            Cmd::JoinToken(JoinTokenCmd::Create { parent: Some(p), .. }) if p == n
        ));
    }

    #[tokio::test]
    async fn unreachable_hub_is_clean_error() {
        let cli = parse(&["--hub-url", "http://127.0.0.1:1", "status"]);
        let err = run(cli).await.unwrap_err();
        assert!(format!("{err:#}").contains("cannot reach Hub"), "{err:#}");
    }
}
