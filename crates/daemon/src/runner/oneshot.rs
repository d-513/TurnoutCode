//! One-shot agent sessions: one question, one answer. No tools, no MCP servers, the quickest model
//! the agent offers (or the one Settings names) and the least effort (or the one Settings names), an empty folder, and nothing remembered afterwards. Apart
//! from chats ([`super::acp`]) on purpose. Today: commit messages ([`suggest_commit`]) and chat titles ([`suggest_title`]).

use super::{
    acp::{self, AcpStart, AgentConfig},
    git,
    memory::Input,
    profile::MaterializedProfile,
    workspace::read_repo_config,
};
use agent_client_protocol::{
    Agent, Client, UntypedMessage,
    schema::ProtocolVersion,
    v1::{
        ConnectionTo,
        schema::{
            InitializeRequest, RequestPermissionOutcome, RequestPermissionRequest,
            RequestPermissionResponse,
        },
    },
};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::oneshot;
use turnout_cas::unfinished::{self, Op};
use turnout_protocol::{
    api::{CommitGroup, CommitSuggestion, FileStatus},
    commit_message,
    config::{CommitConfig, CommitStyle},
    ids::BlockId,
    model::{Effort, HarnessKind, PermissionMode},
};

/// Longest wait for an answer, start of the agent included.
pub const LIMIT: Duration = Duration::from_secs(20);
/// Most of the diff an agent is shown.
const MAX_DIFF: usize = 16 * 1024;

/// An agent to ask.
pub struct Asked {
    pub harness: HarnessKind,
    pub profile: Option<Arc<MaterializedProfile>>,
    /// The model to use (its id or name, as the agent offers it) instead of the quickest one.
    pub model: Option<String>,
    /// How hard it thinks (the nearest step it has) instead of its least.
    pub effort: Option<Effort>,
    /// Instead of the harness's own command (tests).
    pub command: Option<String>,
}

/// What is uncommitted in a folder, for a commit message.
#[derive(Debug, Default, PartialEq)]
pub struct Changes {
    /// Newest first.
    pub subjects: Vec<String>,
    pub files: Vec<(String, FileStatus)>,
    pub stat: String,
    /// At most [`MAX_DIFF`].
    pub diff: String,
    pub cut: bool,
    /// Git is merging: the message it prepared.
    pub merging: Option<String>,
}

/// Everything as `git add --all` would have it, without touching the folder's own index.
pub async fn changes(wt: &Path) -> anyhow::Result<Changes> {
    let subjects = match git::is_unborn(wt).await {
        true => String::new(),
        false => {
            let n = format!("-{}", commit_message::RECENT);
            git::git(wt, &["log", &n, "--format=%s", "HEAD"]).await?
        }
    };
    let subjects = subjects.lines().map(str::to_owned).collect();
    if git::unfinished(wt).await == Some(Op::Merge) {
        let prepared = std::fs::read_to_string(unfinished::git_dir(wt).join("MERGE_MSG"));
        let first = prepared.unwrap_or_default();
        let first = first
            .lines()
            .find(|l| !l.trim().is_empty() && !l.starts_with('#'));
        return Ok(Changes {
            subjects,
            merging: Some(first.unwrap_or("Merge").trim().to_owned()),
            ..Default::default()
        });
    }
    let index = scratch_index(wt).await?;
    let res = staged(wt, &index).await;
    let _ = std::fs::remove_file(&index);
    let (files, stat, diff) = res?;
    let cut = diff.len() > MAX_DIFF;
    Ok(Changes {
        subjects,
        files,
        stat,
        diff: match cut {
            true => diff[..diff.floor_char_boundary(MAX_DIFF)].to_owned(),
            false => diff,
        },
        cut,
        merging: None,
    })
}

/// A copy of the folder's index (so that unchanged files aren't read again).
async fn scratch_index(wt: &Path) -> anyhow::Result<PathBuf> {
    let own = git::git(
        wt,
        &["rev-parse", "--path-format=absolute", "--git-path", "index"],
    )
    .await?;
    let copy = std::env::temp_dir().join(format!("turnout-index-{}", uuid::Uuid::now_v7()));
    if tokio::fs::copy(&own, &copy).await.is_err() && !git::is_unborn(wt).await {
        let env = [("GIT_INDEX_FILE", copy.to_str().unwrap_or_default())];
        git::git_env(wt, &["read-tree", "HEAD"], &env).await?;
    }
    Ok(copy)
}

async fn staged(
    wt: &Path,
    index: &Path,
) -> anyhow::Result<(Vec<(String, FileStatus)>, String, String)> {
    let env = [("GIT_INDEX_FILE", index.to_str().unwrap_or_default())];
    let run = async |args: &[&str]| git::git_env(wt, args, &env).await;
    run(&["add", "--all"]).await?;
    let names = run(&["diff", "--cached", "--name-status", "-z"]).await?;
    let stat = run(&["diff", "--cached", "--stat=100"]).await?;
    let diff = run(&["diff", "--cached", "--no-color", "--no-ext-diff", "-U2"]).await?;
    Ok((name_status(&names), stat, diff))
}

/// `git diff --name-status -z`: status, then one path (two for renames and copies).
fn name_status(out: &str) -> Vec<(String, FileStatus)> {
    let mut parts = out.split('\0').filter(|p| !p.is_empty());
    let mut files = vec![];
    while let Some(status) = parts.next() {
        let (status, paths) = match status.chars().next() {
            Some('A') => (FileStatus::Added, 1),
            Some('D') => (FileStatus::Deleted, 1),
            Some('R') => (FileStatus::Renamed, 2),
            Some('C') => (FileStatus::Added, 2),
            _ => (FileStatus::Modified, 1),
        };
        let path = (0..paths).filter_map(|_| parts.next()).last();
        files.extend(path.map(|p| (p.to_owned(), status)));
    }
    files
}

/// What an agent is asked for a commit message. `cfg` is the repo's `[commit]`.
pub fn commit_prompt(c: &Changes, cfg: &CommitConfig) -> String {
    let wanted = cfg.style == Some(CommitStyle::Conventional);
    let style = match c.subjects.as_slice() {
        [] => "This repository has no commits yet.".to_owned(),
        s => {
            let conventional = match !wanted && commit_message::conventional(s) {
                true => {
                    " They follow Conventional Commits (`type(scope): subject`); so must yours."
                }
                false => "",
            };
            let list: String = s.iter().map(|s| format!("- {s}\n")).collect();
            format!("Its latest commits, newest first:{conventional}\n{list}")
        }
    };
    let mut rules = String::new();
    if wanted {
        rules.push_str(
            "\nThis repository uses Conventional Commits, whatever its latest commits look like: \
             the subject, and that of every group, is `type(scope): subject`. The type is feat, \
             fix, docs, style, refactor, perf, test, build, ci, chore or revert; the scope is \
             optional; a breaking change has `!` before the colon.\n",
        );
    }
    if let Some(p) = cfg
        .prompt
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty())
    {
        rules.push_str(&format!(
            "\nThe project's own instructions for commit messages. Where they differ from the \
             style and length asked for here, they win:\n{p}\n"
        ));
    }
    let cut = match c.cut {
        true => " (cut off; the list of files above is complete)",
        false => "",
    };
    format!(
        "Write the commit message for the uncommitted changes below, in the style of this \
         repository.\n\n{style}\n\
         One subject line, at most 72 characters, saying what the change does, in the same \
         language, mood and capitalisation as those commits. Only if the change needs explaining: \
         a blank line and a short body. Answer with the message alone: no quotes, no code block, \
         no remarks. Don't use any tools.\n\n\
         Only if the changes are clearly several unrelated things that belong in separate commits: \
         after the message, a line `Groups:` and then one line per commit, in the order to make \
         them: `- <subject> :: <file>, <file>`, every changed file in one of them.\n{rules}\n\
         Changed files:\n{}\n\nDiff{cut}:\n{}\n",
        c.stat, c.diff
    )
}

/// The message in an agent's answer: without fences, quotes and labels. `None` if there is none.
pub fn parse_message(answer: &str) -> Option<String> {
    let lines: Vec<&str> = answer
        .lines()
        .map(str::trim_end)
        .filter(|l| !l.trim_start().starts_with("```"))
        .collect();
    let mut lines = lines.into_iter().skip_while(|l| l.trim().is_empty());
    let first = lines.next()?.trim();
    let first = ["commit message:", "message:", "subject:"]
        .iter()
        .find_map(|p| {
            first
                .get(..p.len())
                .filter(|h| h.eq_ignore_ascii_case(p))
                .map(|_| first[p.len()..].trim())
        })
        .unwrap_or(first);
    let quotes: &[char] = &['"', '\'', '`', '“', '”'];
    let subject = first.trim_matches(quotes).trim();
    if subject.is_empty() {
        return None;
    }
    let body: Vec<&str> = lines.collect();
    let body = body.join("\n");
    let body = body.trim().trim_end_matches(quotes).trim_end();
    Some(match body.is_empty() {
        true => subject.to_owned(),
        false => format!("{subject}\n\n{body}"),
    })
}

/// The message and, if the agent named several, the commits it should be. Groups name only files
/// that changed, and there are at least two, or there are none.
pub fn parse_suggestion(
    answer: &str,
    files: &[(String, FileStatus)],
) -> Option<(String, Vec<CommitGroup>)> {
    let mut lines = answer.lines();
    let message: Vec<&str> = lines
        .by_ref()
        .take_while(|l| !l.trim().trim_matches('*').eq_ignore_ascii_case("groups:"))
        .collect();
    let message = parse_message(&message.join("\n"))?;
    let known = |f: &str| files.iter().any(|(p, _)| p == f);
    let groups: Vec<CommitGroup> = lines
        .filter_map(|l| {
            let l = l.trim().strip_prefix(['-', '*'])?.trim();
            let (subject, paths) = l.split_once("::")?;
            let files: Vec<String> = paths
                .split(',')
                .map(|p| p.trim().trim_matches('`').to_owned())
                .filter(|p| known(p))
                .collect();
            let message = subject.trim().trim_matches('`').to_owned();
            (!files.is_empty() && !message.is_empty()).then_some(CommitGroup { message, files })
        })
        .collect();
    Some((message, if groups.len() >= 2 { groups } else { vec![] }))
}

/// A message for what is uncommitted in `wt`: the agent's, else one made from the files, with who
/// wrote it.
pub async fn suggest_commit(wt: &Path, agent: Option<Asked>) -> anyhow::Result<CommitSuggestion> {
    let c = changes(wt).await?;
    let cfg = read_repo_config(wt).await.unwrap_or_default().commit;
    let plain = |message: String| CommitSuggestion {
        message,
        agent: None,
        groups: vec![],
    };
    if let Some(m) = c.merging {
        return Ok(plain(m));
    }
    if let Some(a) = agent.filter(|_| !c.files.is_empty()) {
        match tokio::time::timeout(LIMIT, ask(&a, commit_prompt(&c, &cfg))).await {
            Ok(Ok(answer)) => match parse_suggestion(&answer, &c.files) {
                Some((message, groups)) => {
                    return Ok(CommitSuggestion {
                        message,
                        agent: Some(a.harness),
                        groups,
                    });
                }
                None => {
                    tracing::warn!(harness = %a.harness.as_str(), "no commit message in the answer")
                }
            },
            Ok(Err(e)) => {
                tracing::warn!(harness = %a.harness.as_str(), error = %format!("{e:#}"), "asking for a commit message failed");
            }
            Err(_) => tracing::warn!(harness = %a.harness.as_str(), "no commit message in time"),
        }
    }
    Ok(plain(commit_message::fallback(
        &c.files,
        &c.subjects,
        cfg.style,
    )))
}

/// Most of a chat's first message an agent is shown for its title.
const MAX_TITLE_SOURCE: usize = 2000;
/// Longest title kept.
const TITLE_MAX: usize = 80;

/// What an agent is asked for the title of a chat.
pub fn title_prompt(message: &str) -> String {
    let message: String = message.trim().chars().take(MAX_TITLE_SOURCE).collect();
    format!(
        "Name a chat with a coding agent after the first message the user wrote, below. Answer \
         with the title alone: two to six words, sentence case, saying what the task is (for \
         example \"Fix login redirect loop\"), in the same language as the message. No quotes, no \
         trailing period, no label, no remarks. Don't use any tools.\n\nMessage:\n{message}\n"
    )
}

/// The title in an agent's answer: the first line, without fences, labels, quotes, markdown marks
/// and a trailing period, cut to [`TITLE_MAX`] characters at a word. `None` if there is none.
pub fn parse_title(answer: &str) -> Option<String> {
    let line = answer
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with("```"))?;
    let line = ["title:", "chat title:", "name:"]
        .iter()
        .find_map(|p| {
            line.get(..p.len())
                .filter(|h| h.eq_ignore_ascii_case(p))
                .map(|_| line[p.len()..].trim())
        })
        .unwrap_or(line);
    let marks: &[char] = &['"', '\'', '`', '\u{201c}', '\u{201d}', '*', '#', '_'];
    let line = line.trim_matches(marks).trim();
    let line = line.trim_end_matches(['.', '\u{3002}']).trim();
    if line.is_empty() {
        return None;
    }
    if line.chars().count() <= TITLE_MAX {
        return Some(line.to_owned());
    }
    let cut: String = line.chars().take(TITLE_MAX).collect();
    let at = cut
        .rfind(' ')
        .filter(|i| *i > TITLE_MAX / 2)
        .unwrap_or(cut.len());
    Some(cut[..at].trim_end().to_owned())
}

/// A title for a chat from its first message, written by the agent. `None` when it gave none, failed
/// or was too slow: the chat keeps the title it has.
pub async fn suggest_title(agent: &Asked, message: &str) -> Option<String> {
    let harness = agent.harness.as_str();
    match tokio::time::timeout(LIMIT, ask(agent, title_prompt(message))).await {
        Ok(Ok(answer)) => parse_title(&answer),
        Ok(Err(e)) => {
            tracing::warn!(%harness, error = %format!("{e:#}"), "asking for a chat title failed");
            None
        }
        Err(_) => {
            tracing::warn!(%harness, "no chat title in time");
            None
        }
    }
}

/// Ask once and return the answer's text. Not limited in time: the caller is.
pub async fn ask(a: &Asked, prompt: String) -> anyhow::Result<String> {
    // Always the same, so that agents which file sessions by folder don't make a new heap each time.
    let cwd = std::env::temp_dir().join("turnout-oneshot");
    tokio::fs::create_dir_all(&cwd).await?;
    let start = AcpStart {
        block_id: BlockId::new(),
        harness: a.harness,
        config: AgentConfig {
            permission_mode: PermissionMode::Ask,
            step: None,
            model: None,
            effort: a.effort.unwrap_or(Effort::Low),
        },
        cwd: cwd.clone(),
        env: vec![],
        profile: a.profile.clone(),
        input: Input::default(),
        command: a.command.clone(),
        tools: None,
        artifacts: None,
        skill: None,
        codegraph_skill: None,
    };
    let agent = acp::build_agent(&start)?;
    let harness = a.harness;
    let model = a.model.clone();
    let effort = a.effort;
    let text = Arc::new(Mutex::new(String::new()));
    let said = text.clone();
    let (tx, rx) = oneshot::channel::<Result<String, agent_client_protocol::Error>>();
    let session = tokio::spawn(async move {
        let res = Client
            .v1()
            .name("turnoutd")
            .on_receive_notification(
                async move |n: UntypedMessage, _cx| {
                    let u = &n.params()["update"];
                    if n.method() == "session/update"
                        && u["sessionUpdate"] == "agent_message_chunk"
                        && let Some(t) = u["content"]["text"].as_str()
                    {
                        said.lock().unwrap().push_str(t);
                    }
                    Ok(())
                },
                agent_client_protocol::on_receive_notification!(),
            )
            // Nothing is allowed.
            .on_receive_request(
                async move |_: RequestPermissionRequest, responder, _cx| {
                    responder.respond(RequestPermissionResponse::new(
                        RequestPermissionOutcome::Cancelled,
                    ))
                },
                agent_client_protocol::on_receive_request!(),
            )
            .connect_with(agent, async move |cx: ConnectionTo<Agent>| {
                let answer = converse(&cx, harness, &cwd, prompt, model.as_deref(), effort).await;
                let answer = answer.map(|()| std::mem::take(&mut *text.lock().unwrap()));
                let _ = tx.send(answer);
                Ok(())
            })
            .await;
        if let Err(e) = res {
            tracing::debug!(error = %e, "one-shot agent ended");
        }
    });
    // Dropping the session kills the agent; once it has answered, it may end in its own time.
    let abort = session.abort_handle();
    let answer = rx.await;
    if answer.is_err() {
        abort.abort();
    }
    match answer {
        Ok(a) => a.map_err(|e| anyhow::anyhow!("{} answered: {e}", harness.as_str())),
        Err(_) => anyhow::bail!("{} ended without an answer", harness.as_str()),
    }
}

async fn request(
    cx: &ConnectionTo<Agent>,
    method: &str,
    params: Value,
) -> Result<Value, agent_client_protocol::Error> {
    cx.send_request(UntypedMessage::new(method, params)?)
        .block_task()
        .await
}

async fn converse(
    cx: &ConnectionTo<Agent>,
    harness: HarnessKind,
    cwd: &Path,
    prompt: String,
    model: Option<&str>,
    effort: Option<Effort>,
) -> Result<(), agent_client_protocol::Error> {
    let init = serde_json::to_value(InitializeRequest::new(ProtocolVersion::V1))
        .map_err(agent_client_protocol::Error::into_internal_error)?;
    request(cx, "initialize", init).await?;
    let mut params = json!({"cwd": cwd, "mcpServers": []});
    if harness == HarnessKind::ClaudeCode {
        params["_meta"]["claudeCode"]["options"] =
            json!({"tools": [], "maxTurns": 1, "persistSession": false});
    }
    let session = request(cx, "session/new", params).await?;
    let sid = session["sessionId"].clone();
    // Each is only a wish: an agent that refuses still answers.
    let mut options = session["configOptions"].clone();
    if let Some(wanted) = model {
        match chosen_model(&session, wanted) {
            Some(Model::Option { id, value }) => {
                let set = json!({"sessionId": sid, "configId": id, "value": value});
                match request(cx, "session/set_config_option", set).await {
                    Ok(r) if r["configOptions"].is_array() => options = r["configOptions"].clone(),
                    Ok(_) => {}
                    Err(e) => tracing::warn!(%wanted, error = %e, "the agent refused the model"),
                }
            }
            Some(Model::Legacy(model)) => {
                let set = json!({"sessionId": sid, "modelId": model});
                if let Err(e) = request(cx, "session/set_model", set).await {
                    tracing::warn!(%wanted, error = %e, "the agent refused the model");
                }
            }
            None => {}
        }
    } else if let Some((id, value)) = quick_choice(&options, "model", QUICK_MODELS) {
        let set = json!({"sessionId": sid, "configId": id, "value": value});
        if let Ok(r) = request(cx, "session/set_config_option", set).await
            && r["configOptions"].is_array()
        {
            options = r["configOptions"].clone();
        }
    } else if let Some(model) = quick_model(&session["models"]) {
        let set = json!({"sessionId": sid, "modelId": model});
        let _ = request(cx, "session/set_model", set).await;
    }
    if let Some((id, value)) = effort_choice(&options, effort) {
        let set = json!({"sessionId": sid, "configId": id, "value": value});
        let _ = request(cx, "session/set_config_option", set).await;
    }
    if let Some(mode) = asking_mode(harness, &session["modes"]) {
        let _ = request(
            cx,
            "session/set_mode",
            json!({"sessionId": sid, "modeId": mode}),
        )
        .await;
    }
    let prompt = json!({"sessionId": sid, "prompt": [{"type": "text", "text": prompt}]});
    request(cx, "session/prompt", prompt).await?;
    Ok(())
}

/// Words that name an agent's quick models, best first.
const QUICK_MODELS: &[&str] = &["haiku", "lite", "flash", "mini", "nano", "small", "fast"];
const LEAST_EFFORT: &[&str] = &["low", "minimal", "none"];

fn words(s: &str) -> impl Iterator<Item = String> + '_ {
    s.split(|c: char| !c.is_ascii_alphanumeric())
        .map(str::to_ascii_lowercase)
}

/// `(option id, value)` of a config option in `category` whose value or name has one of `wanted`
/// in it, the first of them that any has. `None` if none has, or it is chosen already.
fn quick_choice(options: &Value, category: &str, wanted: &[&str]) -> Option<(String, String)> {
    let o = options
        .as_array()?
        .iter()
        .find(|o| o["category"] == category && o["options"].is_array())?;
    let values: Vec<&Value> = o["options"]
        .as_array()?
        .iter()
        .flat_map(|v| match v["options"].as_array() {
            Some(group) => group.iter().collect(),
            None => vec![v],
        })
        .collect();
    let value = wanted.iter().find_map(|w| {
        values.iter().find_map(|v| {
            let value = v["value"].as_str()?;
            let name = v["name"].as_str().unwrap_or_default();
            words(value)
                .chain(words(name))
                .any(|x| x == *w)
                .then_some(value)
        })
    })?;
    let id = o["id"].as_str()?;
    (o["currentValue"].as_str() != Some(value)).then(|| (id.to_owned(), value.to_owned()))
}

/// `(option id, value)` of the effort to set: the agent's nearest step to `want`, else its least.
/// `None`: it has no effort setting, or it is that already.
fn effort_choice(options: &Value, want: Option<Effort>) -> Option<(String, String)> {
    let Some(want) = want else {
        return quick_choice(options, "thought_level", LEAST_EFFORT);
    };
    let o = acp::effort_option(options)?;
    let value = acp::nearest_effort(&o.values, want)?;
    (*value != o.current).then(|| (o.id.clone(), value.clone()))
}

/// The same from the older `models` of a session.
fn quick_model(models: &Value) -> Option<String> {
    let all = models["availableModels"].as_array()?;
    let id = QUICK_MODELS.iter().find_map(|w| {
        all.iter().find_map(|m| {
            let id = m["modelId"].as_str()?;
            let name = m["name"].as_str().unwrap_or_default();
            words(id).chain(words(name)).any(|x| x == *w).then_some(id)
        })
    })?;
    (models["currentModelId"].as_str() != Some(id)).then(|| id.to_owned())
}

/// How to switch a session to a model.
#[derive(Debug, PartialEq)]
enum Model {
    /// `session/set_config_option` of the option of category `model`.
    Option { id: String, value: String },
    /// `session/set_model`, for agents that only have the older `models`.
    Legacy(String),
}

/// What to send to use `wanted` (an id or a name, any case): the agent's own spelling when it
/// lists it. A model it doesn't list is sent as it is: agents accept ids they don't advertise, and
/// one that doesn't just keeps its own. `None`: it is the model already, or the agent has no way to
/// choose one.
fn chosen_model(session: &Value, wanted: &str) -> Option<Model> {
    let wanted = wanted.trim();
    let same = |a: &str| a.eq_ignore_ascii_case(wanted);
    let option = session["configOptions"].as_array().and_then(|o| {
        o.iter()
            .find(|o| o["category"] == "model" && o["options"].is_array())
    });
    if let Some(o) = option {
        let values: Vec<&Value> = o["options"]
            .as_array()?
            .iter()
            .flat_map(|v| match v["options"].as_array() {
                Some(group) => group.iter().collect(),
                None => vec![v],
            })
            .collect();
        let value = values
            .iter()
            .find_map(|v| v["value"].as_str().filter(|x| *x == wanted))
            .or_else(|| {
                values
                    .iter()
                    .find_map(|v| v["value"].as_str().filter(|x| same(x)))
            })
            .or_else(|| {
                values.iter().find_map(|v| {
                    v["name"]
                        .as_str()
                        .filter(|x| same(x))
                        .and(v["value"].as_str())
                })
            })
            .unwrap_or(wanted);
        return (o["currentValue"].as_str() != Some(value)).then(|| Model::Option {
            id: o["id"].as_str().unwrap_or("model").to_owned(),
            value: value.to_owned(),
        });
    }
    let models = &session["models"];
    let all = models["availableModels"].as_array()?;
    let id = all
        .iter()
        .find_map(|m| m["modelId"].as_str().filter(|x| *x == wanted))
        .or_else(|| {
            all.iter()
                .find_map(|m| m["modelId"].as_str().filter(|x| same(x)))
        })
        .or_else(|| {
            all.iter().find_map(|m| {
                m["name"]
                    .as_str()
                    .filter(|x| same(x))
                    .and(m["modelId"].as_str())
            })
        })
        .unwrap_or(wanted);
    (models["currentModelId"].as_str() != Some(id)).then(|| Model::Legacy(id.to_owned()))
}

/// A mode in which the agent asks before it does anything, if it is in another one.
fn asking_mode(harness: HarnessKind, modes: &Value) -> Option<String> {
    let available = modes["availableModes"].as_array()?;
    let id = acp::preferred_modes(harness, PermissionMode::Ask, false)
        .iter()
        .find_map(|w| {
            available.iter().find_map(|m| {
                let id = m["id"].as_str()?;
                (id == *w || id.rsplit_once('#').is_some_and(|(_, e)| e == *w)).then_some(id)
            })
        })?;
    (modes["currentModeId"] != id).then(|| id.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn a_title_is_one_plain_short_line() {
        assert_eq!(
            parse_title("Fix login redirect loop").as_deref(),
            Some("Fix login redirect loop")
        );
        assert_eq!(
            parse_title("\"Fix the login form.\"\n\nIt was about...").as_deref(),
            Some("Fix the login form")
        );
        assert_eq!(
            parse_title("Title: **Add dark mode**").as_deref(),
            Some("Add dark mode")
        );
        assert_eq!(
            parse_title("```\nRename chats\n```").as_deref(),
            Some("Rename chats")
        );
        assert_eq!(
            parse_title("\u{201c}Ein Titel.\u{201d}").as_deref(),
            Some("Ein Titel")
        );
        assert_eq!(parse_title("  \n\"\"\n"), None);
        let long = format!("{} end", "word ".repeat(30));
        let t = parse_title(&long).unwrap();
        assert!(
            t.chars().count() <= TITLE_MAX && !t.ends_with(' ') && t.ends_with("word"),
            "{t}"
        );
    }

    #[test]
    fn the_title_prompt_carries_the_message_cut_down() {
        let p = title_prompt(&format!("  {}  ", "Q".repeat(MAX_TITLE_SOURCE + 500)));
        assert!(p.contains("Don't use any tools"));
        assert!(p.matches('Q').count() == MAX_TITLE_SOURCE);
    }

    fn sh(dir: &Path, cmd: &str) {
        let ok = Command::new("sh")
            .arg("-c")
            .arg(cmd)
            .current_dir(dir)
            .status()
            .unwrap()
            .success();
        assert!(ok, "{cmd}");
    }

    fn repo(subjects: &[&str]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        sh(
            dir.path(),
            "git init -q -b main && git config user.email t@t && git config user.name t",
        );
        for (i, s) in subjects.iter().enumerate() {
            let file = format!("f{i}.txt");
            std::fs::write(dir.path().join(&file), format!("{i}\n")).unwrap();
            sh(
                dir.path(),
                &format!("git add -A && git -c commit.gpgsign=false commit -q -m '{s}'"),
            );
        }
        dir
    }

    #[tokio::test]
    async fn gathers_changes_without_touching_the_index() {
        let r = repo(&["feat: one", "fix(x): two"]);
        let d = r.path();
        std::fs::write(d.join("f0.txt"), "changed\n").unwrap();
        std::fs::write(d.join("new.txt"), "hello\n").unwrap();
        std::fs::remove_file(d.join("f1.txt")).unwrap();
        let c = changes(d).await.unwrap();
        assert_eq!(c.subjects, ["fix(x): two", "feat: one"]);
        let mut files = c.files.clone();
        files.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(
            files,
            [
                ("f0.txt".to_owned(), FileStatus::Modified),
                ("f1.txt".to_owned(), FileStatus::Deleted),
                ("new.txt".to_owned(), FileStatus::Added),
            ]
        );
        assert!(c.stat.contains("new.txt"));
        assert!(c.diff.contains("+hello"));
        assert!(!c.cut);
        // `new.txt` is still untracked.
        let status = git::git(d, &["status", "--porcelain"]).await.unwrap();
        assert!(status.contains("?? new.txt"), "{status}");
    }

    #[tokio::test]
    async fn changes_on_an_unborn_branch() {
        let r = repo(&[]);
        std::fs::write(r.path().join("a.txt"), "a\n").unwrap();
        let c = changes(r.path()).await.unwrap();
        assert!(c.subjects.is_empty());
        assert_eq!(c.files, [("a.txt".to_owned(), FileStatus::Added)]);
    }

    #[test]
    fn prompt_shows_style_files_and_diff() {
        let c = Changes {
            subjects: vec!["feat: a".into(), "fix: b".into()],
            files: vec![("x.rs".into(), FileStatus::Modified)],
            stat: " x.rs | 2 +-".into(),
            diff: "-old\n+new".into(),
            cut: true,
            merging: None,
        };
        let p = commit_prompt(&c, &CommitConfig::default());
        assert!(p.contains("- feat: a\n- fix: b\n"));
        assert!(p.contains("Conventional Commits"));
        assert!(p.contains(" x.rs | 2 +-"));
        assert!(p.contains("Diff (cut off"));
        assert!(p.contains("+new"));
        let plain = Changes {
            subjects: vec!["Add a thing".into()],
            ..Default::default()
        };
        let none = CommitConfig::default();
        assert!(!commit_prompt(&plain, &none).contains("Conventional"));
        assert!(commit_prompt(&Changes::default(), &none).contains("no commits yet"));
        let own = CommitConfig {
            style: Some(CommitStyle::Conventional),
            prompt: Some(" Write in German. \n".into()),
        };
        let p = commit_prompt(&plain, &own);
        assert!(p.contains("uses Conventional Commits"), "{p}");
        assert!(
            p.contains("they win:\nWrite in German.\n\nChanged files:"),
            "{p}"
        );
    }

    #[test]
    fn parses_answers() {
        assert_eq!(
            parse_message("Add a button\n").as_deref(),
            Some("Add a button")
        );
        assert_eq!(
            parse_message("```\nfeat(ui): add a button\n\nIt commits.\n```").as_deref(),
            Some("feat(ui): add a button\n\nIt commits.")
        );
        assert_eq!(
            parse_message("Commit message: \"Fix the crash\"").as_deref(),
            Some("Fix the crash")
        );
        assert_eq!(
            parse_message("\n\n  `Tidy up`  ").as_deref(),
            Some("Tidy up")
        );
        assert_eq!(parse_message("```\n```"), None);
        assert_eq!(parse_message(""), None);
    }

    #[test]
    fn picks_quick_models_and_little_effort() {
        let options = json!([
            {"id": "model", "category": "model", "currentValue": "default", "options": [
                {"value": "default", "name": "Default (Opus)"},
                {"value": "sonnet", "name": "Sonnet"},
                {"value": "haiku", "name": "Haiku 4.5"},
            ]},
            {"id": "effort", "category": "thought_level", "currentValue": "high", "options": [
                {"value": "high"}, {"value": "low"}, {"value": "medium"},
            ]},
        ]);
        assert_eq!(
            quick_choice(&options, "model", QUICK_MODELS),
            Some(("model".into(), "haiku".into()))
        );
        assert_eq!(
            quick_choice(&options, "thought_level", LEAST_EFFORT),
            Some(("effort".into(), "low".into()))
        );
        // The effort Settings names: the agent's nearest step, nothing to do when it is that already.
        assert_eq!(
            effort_choice(&options, None),
            Some(("effort".into(), "low".into()))
        );
        assert_eq!(
            effort_choice(&options, Some(Effort::Medium)),
            Some(("effort".into(), "medium".into()))
        );
        assert_eq!(effort_choice(&options, Some(Effort::Max)), None);
        assert_eq!(effort_choice(&json!([]), Some(Effort::High)), None);
        // "gemini" is not "mini".
        let gemini = json!([{"id": "m", "category": "model", "currentValue": "gemini-2.5-pro", "options": [
            {"value": "gemini-2.5-pro"}, {"value": "gemini-2.5-flash"}, {"value": "gemini-2.5-flash-lite"},
        ]}]);
        assert_eq!(
            quick_choice(&gemini, "model", QUICK_MODELS),
            Some(("m".into(), "gemini-2.5-flash-lite".into()))
        );
        let chosen = json!([{"id": "m", "category": "model", "currentValue": "haiku", "options": [{"value": "haiku"}]}]);
        assert_eq!(quick_choice(&chosen, "model", QUICK_MODELS), None);
        let models = json!({"currentModelId": "gpt-5", "availableModels": [
            {"modelId": "gpt-5", "name": "GPT-5"}, {"modelId": "gpt-5-mini", "name": "GPT-5 mini"},
        ]});
        assert_eq!(quick_model(&models).as_deref(), Some("gpt-5-mini"));
        let modes = json!({"currentModeId": "bypassPermissions", "availableModes": [
            {"id": "default"}, {"id": "bypassPermissions"},
        ]});
        assert_eq!(
            asking_mode(HarnessKind::ClaudeCode, &modes).as_deref(),
            Some("default")
        );
    }

    /// Answers every prompt with the text in `$1/answer`, and logs what it is sent.
    const AGENT: &str = r#"
        dir=$1
        say() { printf '{"jsonrpc":"2.0",%s}\n' "$1"; }
        while IFS= read -r line; do
          printf '%s\n' "$line" >> "$dir/log"
          id=$(printf '%s' "$line" | sed -En 's/.*"id":("[^"]*"|[0-9]*),"method".*/\1/p')
          case "$line" in
          *'"method":"initialize"'*)
            say "\"id\":$id,\"result\":{\"protocolVersion\":1,\"agentCapabilities\":{}}" ;;
          *'"method":"session/new"'*)
            say "\"id\":$id,\"result\":{\"sessionId\":\"s\",\"configOptions\":[{\"id\":\"model\",\"name\":\"Model\",\"type\":\"select\",\"category\":\"model\",\"currentValue\":\"big\",\"options\":[{\"value\":\"big\",\"name\":\"Big\"},{\"value\":\"small\",\"name\":\"Small\"}]}]}" ;;
          *'"method":"session/prompt"'*)
            text=$(cat "$dir/answer")
            say "\"method\":\"session/update\",\"params\":{\"sessionId\":\"s\",\"update\":{\"sessionUpdate\":\"agent_message_chunk\",\"content\":{\"type\":\"text\",\"text\":\"$text\"}}}"
            say "\"id\":$id,\"result\":{\"stopReason\":\"end_turn\"}" ;;
          *'"id":'*) say "\"id\":$id,\"result\":{}" ;;
          esac
        done
    "#;

    fn scripted(answer: &str) -> (tempfile::TempDir, Asked) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("agent.sh"), AGENT).unwrap();
        std::fs::write(dir.path().join("answer"), answer).unwrap();
        let command = format!(
            "sh {}/agent.sh {}",
            dir.path().display(),
            dir.path().display()
        );
        let asked = Asked {
            harness: HarnessKind::ClaudeCode,
            profile: None,
            model: None,
            effort: None,
            command: Some(command),
        };
        (dir, asked)
    }

    #[tokio::test]
    async fn asks_a_scripted_agent() {
        let r = repo(&["Add one"]);
        std::fs::write(r.path().join("f0.txt"), "changed\n").unwrap();
        let (agent, asked) = scripted("Change the first file");
        let s = suggest_commit(r.path(), Some(asked)).await.unwrap();
        assert_eq!(s.message, "Change the first file");
        assert_eq!(s.agent, Some(HarnessKind::ClaudeCode));
        let log = std::fs::read_to_string(agent.path().join("log")).unwrap();
        assert!(log.contains(r#""tools":[]"#), "{log}");
        assert!(log.contains(r#""mcpServers":[]"#), "{log}");
        assert!(log.contains(r#""value":"small""#), "{log}");
        assert!(log.contains("- Add one"), "{log}");
    }

    #[tokio::test]
    async fn uses_the_model_that_was_chosen() {
        let r = repo(&["Add one"]);
        std::fs::write(r.path().join("f0.txt"), "changed\n").unwrap();
        let sent = async |model: &str| {
            let (agent, mut asked) = scripted("Change the first file");
            asked.model = Some(model.into());
            let s = suggest_commit(r.path(), Some(asked)).await.unwrap();
            assert_eq!(s.agent, Some(HarnessKind::ClaudeCode));
            std::fs::read_to_string(agent.path().join("log")).unwrap()
        };
        // By name, in any case, instead of the quickest (which here is the same one: tell apart
        // through an id the agent doesn't list).
        let log = sent("SMALL").await;
        assert!(log.contains(r#""value":"small""#), "{log}");
        // Not listed: sent as it is, and the quick model is not tried.
        let log = sent("claude-9").await;
        assert!(log.contains(r#""value":"claude-9""#), "{log}");
        assert!(!log.contains(r#""value":"small""#), "{log}");
        // Already the model: nothing to switch.
        let log = sent("big").await;
        assert!(
            !log.contains("set_config_option") || !log.contains(r#""configId":"model""#),
            "{log}"
        );
    }

    #[test]
    fn a_chosen_model_is_matched_the_way_the_agent_spells_it() {
        let session = json!({"configOptions": [
            {"id": "m", "category": "model", "currentValue": "gpt-5", "options": [
                {"value": "gpt-5", "name": "GPT-5"},
                {"group": "g", "name": "Small", "options": [{"value": "gpt-5-mini", "name": "GPT-5 mini"}]},
            ]},
        ]});
        let set = |v: &str| {
            Some(Model::Option {
                id: "m".into(),
                value: v.into(),
            })
        };
        assert_eq!(chosen_model(&session, "gpt-5-mini"), set("gpt-5-mini"));
        assert_eq!(chosen_model(&session, " GPT-5 Mini "), set("gpt-5-mini"));
        assert_eq!(chosen_model(&session, "gpt-6"), set("gpt-6"));
        assert_eq!(chosen_model(&session, "GPT-5"), None);
        let legacy = json!({"models": {"currentModelId": "a", "availableModels": [
            {"modelId": "a", "name": "A"}, {"modelId": "b-1", "name": "Bee"}]}});
        assert_eq!(
            chosen_model(&legacy, "bee"),
            Some(Model::Legacy("b-1".into()))
        );
        assert_eq!(chosen_model(&legacy, "a"), None);
        assert_eq!(chosen_model(&json!({}), "a"), None);
    }

    #[tokio::test]
    async fn falls_back_when_the_agent_fails_or_says_nothing() {
        let r = repo(&["Add one"]);
        std::fs::write(r.path().join("f0.txt"), "changed\n").unwrap();
        let (_agent, asked) = scripted("");
        let got = suggest_commit(r.path(), Some(asked)).await.unwrap();
        assert_eq!((got.message.as_str(), got.agent), ("Update f0.txt", None));
        let broken = Asked {
            harness: HarnessKind::Codex,
            profile: None,
            model: None,
            effort: None,
            command: Some("sh -c 'exit 1'".into()),
        };
        let got = suggest_commit(r.path(), Some(broken)).await.unwrap();
        assert_eq!((got.message.as_str(), got.agent), ("Update f0.txt", None));
        let got = suggest_commit(r.path(), None).await.unwrap();
        assert_eq!((got.message.as_str(), got.agent), ("Update f0.txt", None));
    }

    #[tokio::test]
    async fn the_repo_says_how_messages_are_written() {
        let r = repo(&["Add one"]);
        let toml = "[commit]\nstyle = \"conventional\"\nprompt = \"Write in German.\"\n";
        std::fs::write(r.path().join(".turnout.toml"), toml).unwrap();
        let (agent, asked) = scripted("feat: neu");
        let got = suggest_commit(r.path(), Some(asked)).await.unwrap();
        assert_eq!(got.message, "feat: neu");
        let log = std::fs::read_to_string(agent.path().join("log")).unwrap();
        assert!(log.contains("they win:\\nWrite in German."), "{log}");
        let got = suggest_commit(r.path(), None).await.unwrap();
        assert_eq!(got.message, "chore: add .turnout.toml");
    }

    #[test]
    fn several_things_become_groups() {
        let files: Vec<(String, FileStatus)> = ["a.rs", "b.rs", "README.md"]
            .iter()
            .map(|p| (p.to_string(), FileStatus::Modified))
            .collect();
        let answer = "Fix the parser and document it\n\nGroups:\n\
                      - Fix the parser :: a.rs, `b.rs`\n\
                      - Document the parser :: README.md, gone.txt\n";
        let (m, g) = parse_suggestion(answer, &files).unwrap();
        assert_eq!(m, "Fix the parser and document it");
        assert_eq!(g.len(), 2);
        assert_eq!(g[0].files, ["a.rs", "b.rs"]);
        assert_eq!(g[1].message, "Document the parser");
        assert_eq!(g[1].files, ["README.md"]);
        // One group is no split.
        let (_, g) = parse_suggestion("Fix it\nGroups:\n- Fix :: a.rs", &files).unwrap();
        assert!(g.is_empty());
        let (m, g) = parse_suggestion("Fix it", &files).unwrap();
        assert_eq!((m.as_str(), g.len()), ("Fix it", 0));
    }

    #[tokio::test]
    async fn a_merge_keeps_its_message() {
        let r = repo(&["Add one"]);
        let d = r.path();
        sh(
            d,
            "git switch -q -c side && echo s > f0.txt && git -c commit.gpgsign=false commit -qam side \
             && git switch -q main && echo m > f0.txt && git -c commit.gpgsign=false commit -qam main \
             && (git merge side >/dev/null 2>&1 || true)",
        );
        let (_agent, asked) = scripted("never asked");
        let s = suggest_commit(d, Some(asked)).await.unwrap();
        assert_eq!(s.message, "Merge branch 'side'");
        assert_eq!(s.agent, None);
    }
}
