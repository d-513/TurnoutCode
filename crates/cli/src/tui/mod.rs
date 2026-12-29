//! Interactive Turnout TUI runtime (Ratatui + Crossterm + Hub HTTP/WS).

pub mod auth;
pub mod commands;
pub mod markdown;
pub mod render;
pub mod state;
pub mod timeline;
pub mod ws;

use crate::args::TuiArgs;
use crate::client::{HubClient, fill};
use crate::tui::auth::{SavedCliConfig, cli_config_path, save_to};
use crate::tui::state::{ActionResult, App, Effect};
use crate::tui::ws::{WsMsg, WsTarget, spawn_ws};
use crossterm::event::{
    DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture, Event,
    EventStream,
};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use futures::StreamExt;
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use std::io::{self, Stdout};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::sync::{mpsc, watch};
use turnout_protocol::api::{
    BlockActionRequest, BlockDetail, BranchGraph, CodeDiff, CommitOutcome, CommitRequest,
    CommitSuggestion, LoginRequest, LoginResponse, Page, PromptRequest, SuggestCommitRequest,
    routes,
};
use turnout_protocol::commands::{AgentCommands, routes as cmd_routes};
use turnout_protocol::credentials::AnswerCredentialRequest;
use turnout_protocol::model::{Block, Node, Project, SessionEvent};
use turnout_protocol::models::{AgentModels, routes as model_routes};
use turnout_protocol::users::User;

static TERMINAL_ACTIVE: AtomicBool = AtomicBool::new(false);

fn restore_terminal() {
    if TERMINAL_ACTIVE.swap(false, Ordering::SeqCst) {
        let _ = disable_raw_mode();
        let mut out = io::stdout();
        let _ = execute!(
            out,
            crossterm::cursor::Show,
            DisableMouseCapture,
            DisableBracketedPaste,
            LeaveAlternateScreen
        );
    }
}

/// RAII guard ensuring raw mode, alternate screen, mouse capture, and bracketed paste are ALWAYS
/// restored on normal return, error, or panic.
struct TerminalGuard {
    terminal: Terminal<CrosstermBackend<Stdout>>,
}

impl TerminalGuard {
    fn enter() -> anyhow::Result<Self> {
        enable_raw_mode()?;
        let mut stdout = io::stdout();
        if let Err(e) = execute!(
            stdout,
            EnterAlternateScreen,
            EnableBracketedPaste,
            EnableMouseCapture
        ) {
            let _ = disable_raw_mode();
            return Err(e.into());
        }
        TERMINAL_ACTIVE.store(true, Ordering::SeqCst);
        let backend = CrosstermBackend::new(stdout);
        let mut terminal = Terminal::new(backend)?;
        terminal.clear()?;
        Ok(Self { terminal })
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        restore_terminal();
    }
}

/// Run the full-screen Turnout TUI.
pub async fn run(hub_url: String, api_token: Option<String>, args: TuiArgs) -> anyhow::Result<()> {
    // Install panic hook that restores terminal before printing panic info.
    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore_terminal();
        prev_hook(info);
    }));

    let mut guard = TerminalGuard::enter()?;
    let mut app = App::new(hub_url.clone(), api_token.clone(), args);

    let (ws_target_tx, ws_target_rx) = watch::channel(WsTarget {
        hub_url: hub_url.clone(),
        token: api_token.clone(),
        generation: 0,
    });
    let (ws_tx, mut ws_rx) = mpsc::unbounded_channel::<WsMsg>();
    let ws_handle = spawn_ws(ws_target_rx, ws_tx);

    let (res_tx, mut res_rx) = mpsc::unbounded_channel::<ActionResult>();
    let mut client = HubClient::new(&hub_url, api_token.clone())?;

    // Kick off initial bootstrap fetch immediately.
    dispatch_effects(vec![Effect::Bootstrap], &mut client, &ws_target_tx, &res_tx);

    let mut events = EventStream::new();
    let mut tick_interval = tokio::time::interval(Duration::from_millis(120));
    tick_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    let run_result: anyhow::Result<()> = loop {
        if app.dirty {
            if let Err(e) = guard.terminal.draw(|f| render::draw(f, &mut app)) {
                break Err(e.into());
            }
            app.dirty = false;
        }

        let effects = tokio::select! {
            maybe_ev = events.next() => {
                match maybe_ev {
                    Some(Ok(Event::Key(k))) => app.handle_key(k),
                    Some(Ok(Event::Mouse(m))) => {
                        app.handle_mouse(m);
                        vec![]
                    }
                    Some(Ok(Event::Paste(p))) => {
                        app.handle_paste(&p);
                        vec![]
                    }
                    Some(Ok(Event::Resize(_, _))) => {
                        app.dirty = true;
                        vec![]
                    }
                    Some(Ok(_)) => vec![],
                    Some(Err(e)) => break Err(e.into()),
                    None => break Ok(()),
                }
            }
            Some(ws_msg) = ws_rx.recv() => {
                match ws_msg {
                    WsMsg::Status(s) => app.apply_ws_status(s),
                    WsMsg::Event(ev) => app.apply_server_event(*ev),
                }
            }
            Some(res) = res_rx.recv() => {
                app.apply_action_result(res)
            }
            _ = tick_interval.tick() => {
                app.on_tick(crate::output::now_ms());
                vec![]
            }
        };

        if effects.iter().any(|e| matches!(e, Effect::Quit)) {
            break Ok(());
        }
        dispatch_effects(effects, &mut client, &ws_target_tx, &res_tx);
    };

    ws_handle.abort();
    drop(guard);
    run_result
}

fn dispatch_effects(
    effects: Vec<Effect>,
    client: &mut HubClient,
    ws_target_tx: &watch::Sender<WsTarget>,
    res_tx: &mpsc::UnboundedSender<ActionResult>,
) {
    for eff in effects {
        match eff {
            Effect::Quit => {}
            Effect::ReconnectWs {
                hub_url,
                token,
                force,
            } => {
                if let Ok(new_c) = HubClient::new(&hub_url, token.clone()) {
                    *client = new_c;
                }
                let next_gen = ws_target_tx
                    .borrow()
                    .generation
                    .wrapping_add(u64::from(force));
                let _ = ws_target_tx.send(WsTarget {
                    hub_url,
                    token,
                    generation: next_gen,
                });
            }
            Effect::Bootstrap => {
                let c = client.clone();
                let tx = res_tx.clone();
                tokio::spawn(async move {
                    let user_res = c.get::<User>(routes::AUTH_ME, &[]).await;
                    let projs_res = c.get::<Vec<Project>>(routes::PROJECTS, &[]).await;
                    let nodes_res = c.get::<Vec<Node>>(routes::NODES, &[]).await;

                    if let Err(e) = &projs_res {
                        let msg = format!("{e:#}");
                        if msg.contains("HTTP 401") || msg.contains("unauthorized") {
                            let _ = tx.send(ActionResult::Unauthorized {
                                message: "Sign in to connect to this Hub".into(),
                            });
                            return;
                        }
                        let _ = tx.send(ActionResult::Notice {
                            text: msg,
                            is_error: true,
                        });
                        return;
                    }
                    let _ = tx.send(ActionResult::Bootstrapped {
                        user: user_res.ok(),
                        projects: projs_res.unwrap_or_default(),
                        nodes: nodes_res.unwrap_or_default(),
                    });
                });
            }
            Effect::LoadProject { project_id } => {
                let c = client.clone();
                let tx = res_tx.clone();
                tokio::spawn(async move {
                    let pid = project_id.to_string();
                    let g_path = fill(routes::PROJECT_GRAPH, &[("project_id", &pid)]);
                    let b_path = fill(routes::PROJECT_BLOCKS, &[("project_id", &pid)]);
                    let q = [("limit", "100".to_owned())];
                    let (graph, page) = tokio::join!(
                        c.get::<BranchGraph>(&g_path, &[]),
                        c.get::<Page<Block>>(&b_path, &q),
                    );
                    match (graph, page) {
                        (Ok(g), Ok(p)) => {
                            let _ = tx.send(ActionResult::ProjectLoaded {
                                project_id,
                                graph: Box::new(g),
                                blocks: p.items,
                            });
                        }
                        (Err(e), _) | (_, Err(e)) => {
                            let _ = tx.send(ActionResult::Notice {
                                text: format!("{e:#}"),
                                is_error: true,
                            });
                        }
                    }
                });
            }
            Effect::LoadBlock { block_id } => {
                let c = client.clone();
                let tx = res_tx.clone();
                tokio::spawn(async move {
                    let bid = block_id.to_string();
                    let d_path = fill(routes::BLOCK, &[("block_id", &bid)]);
                    let e_path = fill(routes::BLOCK_EVENTS, &[("block_id", &bid)]);
                    let (detail, events) = tokio::join!(
                        c.get::<BlockDetail>(&d_path, &[]),
                        c.get::<Vec<SessionEvent>>(&e_path, &[]),
                    );
                    match (detail, events) {
                        (Ok(d), Ok(evs)) => {
                            let _ = tx.send(ActionResult::BlockLoaded {
                                detail: Box::new(d),
                                events: evs,
                            });
                        }
                        (Err(e), _) | (_, Err(e)) => {
                            let _ = tx.send(ActionResult::Notice {
                                text: format!("{e:#}"),
                                is_error: true,
                            });
                        }
                    }
                });
            }
            Effect::LoadAgentMeta {
                harness,
                node_id,
                block_id,
            } => {
                let c = client.clone();
                let tx = res_tx.clone();
                tokio::spawn(async move {
                    let mut q_cmd = vec![("harness", harness.as_str().to_owned())];
                    let mut q_mod = vec![("harness", harness.as_str().to_owned())];
                    if let Some(nid) = node_id {
                        q_cmd.push(("node_id", nid.to_string()));
                        q_mod.push(("node_id", nid.to_string()));
                    }
                    if let Some(bid) = block_id {
                        q_cmd.push(("block_id", bid.to_string()));
                    }
                    let (cmds, mods) = tokio::join!(
                        c.get::<AgentCommands>(cmd_routes::AGENT_COMMANDS, &q_cmd),
                        c.get::<AgentModels>(model_routes::AGENT_MODELS, &q_mod),
                    );
                    if let Ok(ac) = cmds {
                        let _ = tx.send(ActionResult::AgentCommandsLoaded {
                            harness,
                            commands: ac.commands,
                        });
                    }
                    if let Ok(am) = mods {
                        let _ = tx.send(ActionResult::AgentModelsLoaded {
                            harness,
                            models: am.models,
                        });
                    }
                });
            }
            Effect::SendPrompt {
                block_id,
                text,
                step,
            } => {
                let c = client.clone();
                let tx = res_tx.clone();
                tokio::spawn(async move {
                    let path = fill(routes::BLOCK_PROMPT, &[("block_id", &block_id.to_string())]);
                    let req = PromptRequest {
                        text,
                        attachments: vec![],
                        step,
                        step_input: None,
                    };
                    if let Err(e) = c.post::<_, SessionEvent>(&path, &req).await {
                        let _ = tx.send(ActionResult::Notice {
                            text: format!("{e:#}"),
                            is_error: true,
                        });
                    }
                });
            }
            Effect::CreateBlock { project_id, req } => {
                let c = client.clone();
                let tx = res_tx.clone();
                tokio::spawn(async move {
                    let path = fill(
                        routes::PROJECT_BLOCKS,
                        &[("project_id", &project_id.to_string())],
                    );
                    match c.post::<_, Block>(&path, &*req).await {
                        Ok(b) => {
                            let _ = tx.send(ActionResult::BlockCreated { block: Box::new(b) });
                        }
                        Err(e) => {
                            let _ = tx.send(ActionResult::Notice {
                                text: format!("{e:#}"),
                                is_error: true,
                            });
                        }
                    }
                });
            }
            Effect::UpdateBlock { block_id, patch } => {
                let c = client.clone();
                let tx = res_tx.clone();
                tokio::spawn(async move {
                    let path = fill(routes::BLOCK, &[("block_id", &block_id.to_string())]);
                    match c.patch::<_, Block>(&path, &*patch).await {
                        Ok(b) => {
                            let _ = tx.send(ActionResult::BlockUpdated { block: Box::new(b) });
                        }
                        Err(e) => {
                            let _ = tx.send(ActionResult::Notice {
                                text: format!("{e:#}"),
                                is_error: true,
                            });
                        }
                    }
                });
            }
            Effect::BlockAction { block_id, action } => {
                let c = client.clone();
                let tx = res_tx.clone();
                tokio::spawn(async move {
                    let path = fill(
                        routes::BLOCK_ACTIONS,
                        &[("block_id", &block_id.to_string())],
                    );
                    match c
                        .post::<_, Block>(&path, &BlockActionRequest { action })
                        .await
                    {
                        Ok(b) => {
                            let _ = tx.send(ActionResult::BlockUpdated { block: Box::new(b) });
                        }
                        Err(e) => {
                            let _ = tx.send(ActionResult::Notice {
                                text: format!("{e:#}"),
                                is_error: true,
                            });
                        }
                    }
                });
            }
            Effect::ClearBlock { block_id } => {
                let c = client.clone();
                let tx = res_tx.clone();
                tokio::spawn(async move {
                    let path = fill(
                        cmd_routes::BLOCK_CLEAR,
                        &[("block_id", &block_id.to_string())],
                    );
                    match c
                        .post::<_, SessionEvent>(&path, &serde_json::json!({}))
                        .await
                    {
                        Ok(_) => {
                            let _ = tx.send(ActionResult::Notice {
                                text: "Session cleared — next message starts fresh".into(),
                                is_error: false,
                            });
                        }
                        Err(e) => {
                            let _ = tx.send(ActionResult::Notice {
                                text: format!("{e:#}"),
                                is_error: true,
                            });
                        }
                    }
                });
            }
            Effect::AnswerCredential {
                block_id,
                request_id,
                allow,
            } => {
                let c = client.clone();
                let tx = res_tx.clone();
                tokio::spawn(async move {
                    let path = fill(
                        routes::BLOCK_CREDENTIAL_REQUEST,
                        &[
                            ("block_id", &block_id.to_string()),
                            ("request_id", &request_id.to_string()),
                        ],
                    );
                    match c
                        .post::<_, Block>(&path, &AnswerCredentialRequest { allow })
                        .await
                    {
                        Ok(b) => {
                            let _ = tx.send(ActionResult::BlockUpdated { block: Box::new(b) });
                        }
                        Err(e) => {
                            let _ = tx.send(ActionResult::Notice {
                                text: format!("{e:#}"),
                                is_error: true,
                            });
                        }
                    }
                });
            }
            Effect::FamilyContinue { block_id } => {
                let c = client.clone();
                let tx = res_tx.clone();
                tokio::spawn(async move {
                    let path = fill(
                        routes::BLOCK_FAMILY_CONTINUE,
                        &[("block_id", &block_id.to_string())],
                    );
                    match c.post::<_, Block>(&path, &serde_json::json!({})).await {
                        Ok(b) => {
                            let _ = tx.send(ActionResult::BlockUpdated { block: Box::new(b) });
                        }
                        Err(e) => {
                            let _ = tx.send(ActionResult::Notice {
                                text: format!("{e:#}"),
                                is_error: true,
                            });
                        }
                    }
                });
            }
            Effect::LoadDiff { project_id, branch } => {
                let c = client.clone();
                let tx = res_tx.clone();
                tokio::spawn(async move {
                    let path = fill(
                        routes::PROJECT_CODE_DIFF,
                        &[("project_id", &project_id.to_string())],
                    );
                    match c
                        .get::<CodeDiff>(&path, &[("branch", branch.clone())])
                        .await
                    {
                        Ok(diff) => {
                            let _ = tx.send(ActionResult::DiffLoaded {
                                branch,
                                diff: Box::new(diff),
                            });
                        }
                        Err(e) => {
                            let _ = tx.send(ActionResult::Notice {
                                text: format!("{e:#}"),
                                is_error: true,
                            });
                        }
                    }
                });
            }
            Effect::SuggestCommit { project_id, branch } => {
                let c = client.clone();
                let tx = res_tx.clone();
                tokio::spawn(async move {
                    let path = fill(
                        routes::PROJECT_CODE_COMMIT_SUGGEST,
                        &[("project_id", &project_id.to_string())],
                    );
                    match c
                        .post::<_, CommitSuggestion>(&path, &SuggestCommitRequest { branch })
                        .await
                    {
                        Ok(suggestion) => {
                            let _ = tx.send(ActionResult::CommitSuggested { suggestion });
                        }
                        Err(e) => {
                            let _ = tx.send(ActionResult::Notice {
                                text: format!("{e:#}"),
                                is_error: true,
                            });
                        }
                    }
                });
            }
            Effect::CommitBranch {
                project_id,
                branch,
                message,
                push,
            } => {
                let c = client.clone();
                let tx = res_tx.clone();
                tokio::spawn(async move {
                    let path = fill(
                        routes::PROJECT_CODE_COMMIT,
                        &[("project_id", &project_id.to_string())],
                    );
                    match c
                        .post::<_, CommitOutcome>(
                            &path,
                            &CommitRequest {
                                branch,
                                message,
                                push,
                            },
                        )
                        .await
                    {
                        Ok(outcome) => {
                            let _ = tx.send(ActionResult::Committed { outcome });
                        }
                        Err(e) => {
                            let _ = tx.send(ActionResult::Notice {
                                text: format!("{e:#}"),
                                is_error: true,
                            });
                        }
                    }
                });
            }
            Effect::Login {
                hub_url,
                username,
                password,
            } => {
                let tx = res_tx.clone();
                tokio::spawn(async move {
                    let c = match HubClient::new(&hub_url, None) {
                        Ok(c) => c,
                        Err(e) => {
                            let _ = tx.send(ActionResult::Notice {
                                text: format!("{e:#}"),
                                is_error: true,
                            });
                            return;
                        }
                    };
                    match c
                        .post::<_, LoginResponse>(
                            routes::LOGIN,
                            &LoginRequest {
                                username: username.clone(),
                                password,
                            },
                        )
                        .await
                    {
                        Ok(resp) => {
                            let _ = save_to(
                                &cli_config_path(),
                                &SavedCliConfig {
                                    hub_url: Some(hub_url.clone()),
                                    api_token: Some(resp.token.clone()),
                                    username: Some(resp.user.username.clone()),
                                },
                            );
                            let _ = tx.send(ActionResult::LoggedIn {
                                hub_url,
                                response: resp,
                            });
                        }
                        Err(e) => {
                            let _ = tx.send(ActionResult::Notice {
                                text: format!("{e:#}"),
                                is_error: true,
                            });
                        }
                    }
                });
            }
        }
    }
}
