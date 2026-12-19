//! Turns what an ACP agent sends during a turn into two things: live pieces, shown while they
//! come, and session events, stored once something is finished. Pure, so it can be tested with
//! recorded updates.
//!
//! Claude's adapter only reports a tool's input field by field. To show a command while it is
//! being written, its raw model stream is read as well ([`Stream::raw_message`], asked for with
//! `_meta.claudeCode.emitRawSDKMessages`).

use super::media::{self, Places};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use turnout_protocol::{
    cas::BlobHash,
    events::{LivePart, utf16_len},
    ids::SessionEventId,
    model::{HarnessKind, SessionPayload, SubagentState},
    plans::{PlanEntry, PlanStatus},
};

/// A live text longer than this is not followed any further (UTF-16 units).
const LIVE_MAX: u32 = 200_000;

/// How much of a background command's output its finished call keeps (bytes, the end).
const BACKGROUND_KEEP: usize = 64 * 1024;

/// What a call with this status is: it went on in the background after its result.
pub const BACKGROUND: &str = "background";

#[derive(Debug, PartialEq)]
pub enum Out {
    Live {
        id: String,
        part: LivePart,
        at: u32,
        text: String,
        /// The session of the subagent it is from; `None`: the chat's agent.
        sub: Option<String>,
    },
    Event(SessionEventId, SessionPayload),
    /// Bytes an agent showed, for the vault, before the `Media` event that refers to them
    /// ([`super::media`]).
    Blob {
        hash: BlobHash,
        bytes: Vec<u8>,
    },
}

/// A text that is being sent piece by piece.
#[derive(Default)]
struct Sent {
    text: String,
    len: u32,
}

impl Sent {
    fn push(&mut self, id: &str, part: LivePart, piece: &str, out: &mut Vec<Out>) {
        if piece.is_empty() {
            return;
        }
        self.text.push_str(piece);
        if self.len < LIVE_MAX {
            out.push(Out::Live {
                id: id.to_owned(),
                part,
                at: self.len,
                text: piece.to_owned(),
                sub: None,
            });
            self.len += utf16_len(piece);
        }
    }

    /// `whole` is the text so far, as the agent repeats it.
    fn grow_to(&mut self, id: &str, part: LivePart, whole: &str, out: &mut Vec<Out>) {
        if let Some(rest) = whole.strip_prefix(self.text.as_str()) {
            self.push(id, part, rest, out);
        }
    }
}

#[derive(Default)]
struct Tool {
    title: String,
    /// First title of a call whose input was still being written. Says little ("Terminal"), so it
    /// is only used if nothing better comes.
    stopgap: String,
    status: String,
    /// Every field the agent has sent about the call, latest values.
    raw: Map<String, Value>,
    input: Sent,
    output: Sent,
    /// Files its results showed ([`media::take_from_tool`]).
    shown: HashSet<BlobHash>,
}

/// Input of a tool call that the model is writing.
struct Writing {
    tool_id: String,
    name: String,
    json: StringFields,
    /// Field shown as the title, once one has begun.
    headline: Option<String>,
    /// Part of a path that may still turn out to be the workspace's, which isn't shown.
    held: Option<String>,
}

/// What one session of the agent has said so far: the chat's agent, or one of its subagents.
#[derive(Default)]
struct Track {
    text: Option<(SessionEventId, Sent)>,
    thought: Option<(SessionEventId, Sent)>,
    tools: HashMap<String, Tool>,
    /// The task lists as the chat was last told, by the agent's id for them.
    plans: HashMap<String, Vec<PlanEntry>>,
    /// Commands that went on in the background after their call returned, by `tool_call_id`.
    background: HashMap<String, Background>,
}

/// A command that runs in the background. Claude writes what it prints to a file; its call ends
/// when the adapter sends the terminal's exit.
struct Background {
    tool: Tool,
    /// Claude's output file, if the result named one.
    file: Option<std::path::PathBuf>,
    /// Bytes of the file read so far.
    read: u64,
    /// The start of a character the last read cut in two.
    partial: Vec<u8>,
    /// Live text sent (UTF-16 units).
    sent: u32,
    /// The end of the output.
    tail: String,
}

/// Whose words and calls a [`Track`] holds, and what it needs to turn them into events.
struct Whose<'a> {
    harness: HarnessKind,
    /// `None`: the chat's agent. Else the session id of one of its subagents, whose messages and
    /// calls are events of their own kind (not the chat's, which the Hub reads as answers).
    sub: Option<&'a str>,
    places: &'a Places,
    /// What the model is writing right now: the chat's agent only.
    writing: Option<&'a HashMap<u64, Writing>>,
}

/// One of the agent's own subagents (an ACP child session).
struct Child {
    track: Track,
    /// The session that announced it: the chat's, or that of the subagent that started this one.
    parent_session: String,
    /// Its parent if that is a subagent too.
    parent: Option<String>,
    title: String,
    description: Option<String>,
    state: SubagentState,
    stop_reason: Option<String>,
    error: Option<String>,
    prompt: Option<String>,
    result: Option<String>,
    can_cancel: bool,
    /// What the chat was last told.
    told: Option<SessionPayload>,
}

/// A message between sessions, as far as it has been reported.
#[derive(Default)]
struct Letter {
    sender: Option<String>,
    recipient: Option<String>,
    text: String,
}

/// The longest prompt or result of a subagent that is kept.
const LETTER_MAX: usize = 32 * 1024;

pub struct Stream {
    harness: HarnessKind,
    /// With a trailing slash.
    cwd: String,
    root: Track,
    /// By the id of its session.
    children: HashMap<String, Child>,
    /// By session and message id.
    letters: HashMap<(String, String), Letter>,
    /// By index in the message being streamed.
    writing: HashMap<u64, Writing>,
    places: Places,
}

/// Input fields that say what a call is about, and those with the content it writes.
const HEADLINES: &[&str] = &[
    "command",
    "file_path",
    "notebook_path",
    "pattern",
    "query",
    "url",
    "description",
    "skill",
    "path",
    "branch",
    "node",
];
const BODIES: &[&str] = &["content", "new_string", "new_source"];

impl Stream {
    pub fn new(harness: HarnessKind, cwd: &std::path::Path) -> Self {
        Self {
            harness,
            // As the agent sees it, which is without symlinks.
            cwd: format!(
                "{}/",
                cwd.canonicalize().unwrap_or_else(|_| cwd.into()).display()
            ),
            root: Track::default(),
            children: HashMap::new(),
            letters: HashMap::new(),
            writing: HashMap::new(),
            places: Places::new(cwd, None),
        }
    }

    /// Links into the project's artifacts lead there.
    pub fn with_artifacts(mut self, dir: Option<&std::path::Path>) -> Self {
        self.places.artifacts = Places::new(std::path::Path::new("/"), dir).artifacts;
        self
    }

    pub fn title_of(&self, tool_call_id: &str) -> Option<String> {
        let tools = std::iter::once(&self.root).chain(self.children.values().map(|c| &c.track));
        let t = tools.into_iter().find_map(|t| t.tools.get(tool_call_id))?;
        (!t.title.is_empty()).then(|| t.title.clone())
    }

    /// The output files of the commands in the background, with how much of each was read.
    pub fn background_files(&self) -> Vec<(String, std::path::PathBuf, u64)> {
        let all = self.root.background.iter();
        all.filter_map(|(id, b)| Some((id.clone(), b.file.clone()?, b.read)))
            .collect()
    }

    /// Whether this call is a command that runs in the background.
    pub fn in_background(&self, tool_call_id: &str) -> bool {
        self.root.background.contains_key(tool_call_id)
    }

    /// The next bytes of a background command's output file.
    pub fn background_output(&mut self, tool_call_id: &str, bytes: &[u8]) -> Vec<Out> {
        self.root.background_output(tool_call_id, bytes)
    }

    /// The agent's session is over, and with it the commands it left in the background.
    pub fn end_background(&mut self, why: &str) -> Vec<Out> {
        let ids: Vec<String> = self.root.background.keys().cloned().collect();
        ids.iter()
            .flat_map(|id| self.root.end_background(id, false, Some(why)))
            .collect()
    }

    /// Updates for this session come from one of the chat's subagents, not from its agent.
    pub fn is_subagent(&self, session: &str) -> bool {
        self.children.contains_key(session)
    }

    /// The message so far is complete: store it. So is what a subagent that is not at work has
    /// said.
    pub fn flush(&mut self) -> Vec<Out> {
        let mut out = self.root.flush(self.harness, None);
        for (id, c) in &mut self.children {
            if c.state != SubagentState::Running {
                out.extend(c.track.flush(self.harness, Some(id)));
            }
        }
        out
    }

    /// An ACP `SessionUpdate` of the chat's agent as JSON (tag `sessionUpdate`).
    pub fn update(&mut self, v: &Value) -> Vec<Out> {
        self.update_from("", v)
    }

    /// An ACP `SessionUpdate` as JSON, sent for `session`: the chat's own, or a subagent's.
    pub fn update_from(&mut self, session: &str, v: &Value) -> Vec<Out> {
        match v["sessionUpdate"].as_str() {
            Some("subagent_update") => return self.subagent_update(session, v),
            Some("session_message") => return self.letter(session, v, false),
            Some("session_message_chunk") => return self.letter(session, v, true),
            _ => {}
        }
        let mut who = Whose {
            harness: self.harness,
            sub: None,
            places: &self.places,
            writing: None,
        };
        match self.children.get_mut(session) {
            Some(c) => {
                who.sub = Some(session);
                let mut out = c.track.update(&who, v);
                for o in &mut out {
                    if let Out::Live { sub, .. } = o {
                        *sub = Some(session.to_owned());
                    }
                }
                out
            }
            None => {
                who.writing = Some(&self.writing);
                self.root.update(&who, v)
            }
        }
    }

    /// A subagent is announced, or something about it changes. The announcement comes before
    /// anything of its own, and after what its parent said so far.
    fn subagent_update(&mut self, parent_session: &str, v: &Value) -> Vec<Out> {
        let Some(id) = v["sessionId"].as_str().filter(|s| !s.is_empty()) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        if !self.children.contains_key(id) {
            out.extend(match self.children.get_mut(parent_session) {
                Some(p) => p.track.flush(self.harness, Some(parent_session)),
                None => self.root.flush(self.harness, None),
            });
            self.children.insert(
                id.to_owned(),
                Child {
                    track: Track::default(),
                    parent_session: parent_session.to_owned(),
                    parent: self
                        .children
                        .contains_key(parent_session)
                        .then(|| parent_session.to_owned()),
                    title: String::new(),
                    description: None,
                    state: SubagentState::Unknown,
                    stop_reason: None,
                    error: None,
                    prompt: None,
                    result: None,
                    can_cancel: false,
                    told: None,
                },
            );
        }
        let Some(c) = self.children.get_mut(id) else {
            return out;
        };
        // Omitted: unchanged. `null`: cleared.
        if let Some(t) = v.get("title") {
            c.title = t.as_str().unwrap_or_default().trim().to_owned();
        }
        if let Some(d) = v.get("description") {
            c.description = d
                .as_str()
                .map(str::trim)
                .filter(|d| !d.is_empty())
                .map(str::to_owned);
        }
        if let Some(caps) = v.get("capabilities") {
            c.can_cancel = caps["cancel"].is_object();
        }
        if let Some(state) = v.get("state") {
            (c.state, c.stop_reason, c.error) = parse_state(state);
        }
        if c.state != SubagentState::Running {
            out.extend(c.track.flush(self.harness, Some(id)));
        }
        out.extend(self.tell(id));
        out
    }

    /// A message between sessions. What a subagent sends its parent is its result; what its
    /// parent sends it, the task.
    fn letter(&mut self, session: &str, v: &Value, chunk: bool) -> Vec<Out> {
        let Some(message) = v["messageId"].as_str() else {
            return Vec::new();
        };
        let l = self
            .letters
            .entry((session.to_owned(), message.to_owned()))
            .or_default();
        if chunk {
            l.text.push_str(text_of(&v["content"]).unwrap_or_default());
        } else {
            let id = |k: &str| {
                v.get(k)
                    .map(|s| s.as_str().filter(|s| !s.is_empty()).map(str::to_owned))
            };
            l.sender = id("senderSessionId").unwrap_or(l.sender.take());
            l.recipient = id("recipientSessionId").unwrap_or(l.recipient.take());
            if let Some(blocks) = v["content"].as_array() {
                let texts = blocks.iter().filter_map(text_of);
                l.text = texts.collect::<Vec<_>>().join("\n");
            }
        }
        let (sender, recipient) = (l.sender.clone(), l.recipient.clone());
        let text: String = l.text.chars().take(LETTER_MAX).collect();
        if text.trim().is_empty() {
            return Vec::new();
        }
        let mut told = Vec::new();
        if let Some(s) = &sender
            && let Some(c) = self.children.get_mut(s)
            && recipient.as_ref().is_none_or(|r| *r == c.parent_session)
        {
            c.result = Some(text.clone());
            told.push(s.clone());
        }
        if let Some(r) = &recipient
            && let Some(c) = self.children.get_mut(r)
            && sender.as_ref().is_none_or(|s| *s == c.parent_session)
        {
            c.prompt = Some(text);
            told.push(r.clone());
        }
        told.iter().filter_map(|id| self.tell(id)).collect()
    }

    /// What the chat should hear about this subagent, unless it has already.
    fn tell(&mut self, id: &str) -> Option<Out> {
        let c = self.children.get_mut(id)?;
        let now = SessionPayload::Subagent {
            session_id: id.to_owned(),
            parent: c.parent.clone(),
            title: c.title.clone(),
            description: c.description.clone(),
            state: c.state,
            stop_reason: c.stop_reason.clone(),
            error: c.error.clone(),
            prompt: c.prompt.clone(),
            result: c.result.clone(),
            can_cancel: c.can_cancel,
            harness: self.harness,
        };
        if c.told.as_ref() == Some(&now) {
            return None;
        }
        c.told = Some(now.clone());
        Some(Out::Event(SessionEventId::new(), now))
    }

    /// A message of Claude's SDK. Only tool input is taken from it, the rest comes as updates.
    pub fn raw_message(&mut self, m: &Value) -> Vec<Out> {
        let mut out = Vec::new();
        // Subagents' calls are not shown on their own.
        if m["type"] != "stream_event" || m["parent_tool_use_id"].is_string() {
            return out;
        }
        let e = &m["event"];
        let index = e["index"].as_u64().unwrap_or_default();
        match e["type"].as_str() {
            Some("message_start") => self.writing.clear(),
            Some("content_block_start") if e["content_block"]["type"] == "tool_use" => {
                let b = &e["content_block"];
                let field = |k: &str| b[k].as_str().unwrap_or_default().to_owned();
                self.writing.insert(
                    index,
                    Writing {
                        tool_id: field("id"),
                        name: field("name"),
                        json: StringFields::default(),
                        headline: None,
                        held: None,
                    },
                );
            }
            Some("content_block_delta") => {
                if let Some(w) = self.writing.get_mut(&index)
                    && let Some(json) = e["delta"]["partial_json"].as_str()
                    && let Some(t) = self.root.tools.get_mut(&w.tool_id)
                {
                    for (key, piece) in w.json.push(json) {
                        w.take(&self.cwd, &key, piece, t, &mut out);
                    }
                }
            }
            Some("content_block_stop") => {
                // All written, and the agent has not named it.
                if let Some(w) = self.writing.remove(&index)
                    && let Some(t) = self.root.tools.get_mut(&w.tool_id)
                    && t.name_it()
                {
                    out.push(t.event(&w.tool_id, t.raw.clone(), None));
                }
            }
            _ => {}
        }
        out
    }
}

impl Track {
    /// The message so far is complete: store it.
    fn flush(&mut self, harness: HarnessKind, sub: Option<&str>) -> Vec<Out> {
        self.thought = None;
        match self.text.take() {
            Some((id, t)) if !t.text.trim().is_empty() => {
                let text = t.text;
                let payload = match sub {
                    None => SessionPayload::AgentMsg { text, harness },
                    Some(s) => SessionPayload::SubagentMsg {
                        session_id: s.to_owned(),
                        text,
                        harness,
                    },
                };
                vec![Out::Event(id, payload)]
            }
            _ => Vec::new(),
        }
    }

    fn update(&mut self, who: &Whose, v: &Value) -> Vec<Out> {
        let mut out = Vec::new();
        match v["sessionUpdate"].as_str() {
            Some("agent_message_chunk") => {
                if let Some(t) = text_of(&v["content"]) {
                    self.thought = None;
                    let (id, sent) = self.text.get_or_insert_with(Default::default);
                    sent.push(&id.to_string(), LivePart::Text, t, &mut out);
                } else if who.sub.is_none() {
                    // An image or a file between pieces of text.
                    let shown = media::of_block(&v["content"], who.places, None);
                    if !shown.is_empty() {
                        out.extend(self.flush(who.harness, who.sub));
                        out.extend(shown);
                    }
                }
            }
            // The agent's task list: `plan` is the whole list of the session (older agents and
            // clients), `plan_update` one by id; markdown plans are not task lists.
            Some("plan") => self.plan(who, "plan", Some(&v["entries"]), &mut out),
            Some("plan_update") if v["plan"]["type"] == "items" => {
                let id = v["plan"]["planId"].as_str().unwrap_or("plan");
                self.plan(who, id, Some(&v["plan"]["entries"]), &mut out);
            }
            Some("plan_removed") => {
                let id = v["planId"].as_str().unwrap_or("plan");
                self.plan(who, id, None, &mut out);
            }
            // A subagent's thoughts are not followed: the chat's own "Thinking" is the agent's.
            Some("agent_thought_chunk") if who.sub.is_none() => {
                if let Some(t) = text_of(&v["content"]) {
                    let (id, sent) = self.thought.get_or_insert_with(Default::default);
                    sent.push(&id.to_string(), LivePart::Thought, t, &mut out);
                }
            }
            Some(kind @ ("tool_call" | "tool_call_update")) => {
                let id = v["toolCallId"].as_str().unwrap_or_default().to_owned();
                if self.background.contains_key(&id) {
                    if !v["_meta"]["terminal_exit"].is_null() || v["status"] == "failed" {
                        let failed = v["status"] == "failed";
                        out.extend(self.end_background(&id, failed, None));
                    }
                    return out;
                }
                let over = matches!(v["status"].as_str(), Some("completed" | "failed"));
                let first = !self.tools.contains_key(&id);
                // News about a call that is over.
                if first && kind == "tool_call_update" && !over {
                    return out;
                }
                if first {
                    out.extend(self.flush(who.harness, who.sub));
                }
                self.tool(who, id, v, first, over, &mut out);
            }
            _ => {}
        }
        out
    }

    /// A task list was sent whole (`None`: removed). It is told to the chat only if it changed.
    fn plan(&mut self, who: &Whose, id: &str, entries: Option<&Value>, out: &mut Vec<Out>) {
        let entries: Vec<PlanEntry> = entries
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|e| {
                let content = e["content"].as_str()?.trim();
                let status = match e["status"].as_str() {
                    Some("completed") => PlanStatus::Completed,
                    Some("in_progress") => PlanStatus::InProgress,
                    _ => PlanStatus::Pending,
                };
                (!content.is_empty()).then(|| PlanEntry {
                    content: content.to_owned(),
                    status,
                })
            })
            .collect();
        if self.plans.get(id).map(Vec::as_slice).unwrap_or_default() == entries.as_slice() {
            return;
        }
        // What was said before the list comes before it.
        out.extend(self.flush(who.harness, who.sub));
        if entries.is_empty() {
            self.plans.remove(id);
        } else {
            self.plans.insert(id.to_owned(), entries.clone());
        }
        out.push(Out::Event(
            SessionEventId::new(),
            SessionPayload::Plan {
                plan_id: id.to_owned(),
                session_id: who.sub.map(str::to_owned),
                entries,
            },
        ));
    }

    /// Files in the call's results are shown after it, and only their hashes stay in it.
    fn tool(
        &mut self,
        who: &Whose,
        id: String,
        v: &Value,
        first: bool,
        over: bool,
        out: &mut Vec<Out>,
    ) {
        let mut v = v.clone();
        let mut shown = Vec::new();
        if let Some(o) = v.as_object_mut() {
            for (k, field) in o.iter_mut().filter(|(k, _)| *k != "_meta") {
                if k == "content" {
                    let t = self.tools.entry(id.clone()).or_default();
                    shown = media::take_from_tool(field, who.places, &id, &mut t.shown);
                }
                media::strip(field);
            }
        }
        self.tool_call(who, id, &v, first, over, out);
        // A subagent's files stay with its call: they can't be shown on the chat's own track, but
        // the call refers to their hashes, so the bytes are kept.
        out.extend(
            shown
                .into_iter()
                .filter(|o| who.sub.is_none() || matches!(o, Out::Blob { .. })),
        );
    }

    fn tool_call(
        &mut self,
        who: &Whose,
        id: String,
        v: &Value,
        first: bool,
        over: bool,
        out: &mut Vec<Out>,
    ) {
        let t = self.tools.entry(id.clone()).or_default();
        for (k, v) in v.as_object().into_iter().flatten() {
            if !matches!(
                k.as_str(),
                "sessionUpdate" | "toolCallId" | "title" | "status" | "_meta"
            ) {
                t.raw.insert(k.clone(), v.clone());
            }
        }
        // A command's exit code only comes in the meta of its last update.
        if let Some(code) = v["_meta"]["terminal_exit"]["exit_code"].as_i64() {
            t.raw.insert("exitCode".into(), code.into());
        }
        // While the input is being written there is nothing to name the call after yet, and the
        // agent sends a placeholder ("Terminal", "Preparing file…").
        let writing = first
            && who
                .writing
                .is_some_and(|w| w.values().any(|w| w.tool_id == id));
        let title = v["title"].as_str().filter(|s| !s.is_empty() && !writing);
        let renamed = title.is_some_and(|s| s != t.title);
        if let Some(s) = title {
            t.title = spoken(s);
        } else if first && !writing {
            t.title = "Tool".into();
        } else if first {
            t.stopgap = spoken(v["title"].as_str().unwrap_or("Tool"));
        } else if over {
            t.name_it();
        }
        if let Some(s) = v["status"].as_str() {
            t.status = s.to_owned();
        } else if first {
            t.status = "pending".into();
        }

        // The command's terminal: pieces while it runs, the whole at the end.
        let part = LivePart::ToolOutput;
        if let Some(d) = v["_meta"]["terminal_output_delta"]["data"].as_str() {
            t.output.push(&id, part, d, out);
        }
        if let Some(d) = v["_meta"]["terminal_output"]["data"].as_str() {
            t.output.grow_to(&id, part, d, out);
            t.output.text = d.to_owned();
        }
        // Agents without that repeat the output so far.
        if v["status"] == "in_progress" {
            let texts = v["content"].as_array().into_iter().flatten();
            let so_far: String = texts.filter_map(|c| text_of(&c["content"])).collect();
            t.output.grow_to(&id, part, &so_far, out);
        }

        if !(first || renamed || over) {
            return;
        }
        let mut raw = t.raw.clone();
        if over {
            if !raw.contains_key("rawOutput") && is_terminal(&raw) {
                raw.insert("rawOutput".into(), t.output.text.clone().into());
            }
            // The edit itself says the same.
            if has(&raw, "diff") {
                raw.remove("rawInput");
            }
        }
        // A command sent to the background returns at once and runs on: its call is not over
        // until the terminal exits.
        if over && who.sub.is_none() && backgrounded(who.harness, &raw, v, &t.output.text) {
            let mut tool = self.tools.remove(&id).unwrap_or_default();
            tool.status = BACKGROUND.into();
            let file = output_file(&tool.output.text).or_else(|| {
                raw.get("rawOutput")
                    .and_then(Value::as_str)
                    .and_then(output_file)
            });
            out.push(tool.event(&id, raw, None));
            // An empty piece: the Hub knows it runs before it prints anything.
            out.push(Out::Live {
                id: id.clone(),
                part: LivePart::Background,
                at: 0,
                text: String::new(),
                sub: None,
            });
            self.background.insert(
                id,
                Background {
                    tool,
                    file,
                    read: 0,
                    partial: Vec::new(),
                    sent: 0,
                    tail: String::new(),
                },
            );
            return;
        }
        out.push(t.event(&id, raw, who.sub));
        if over {
            self.tools.remove(&id);
        }
    }

    /// A command in the background printed `bytes` (the next ones of its file).
    fn background_output(&mut self, id: &str, bytes: &[u8]) -> Vec<Out> {
        let mut out = Vec::new();
        let Some(b) = self.background.get_mut(id) else {
            return out;
        };
        b.read += bytes.len() as u64;
        b.partial.extend_from_slice(bytes);
        let n = match std::str::from_utf8(&b.partial) {
            // Cut inside a character: the rest comes with the next read.
            Err(e) if e.error_len().is_none() => e.valid_up_to(),
            _ => b.partial.len(),
        };
        let text = String::from_utf8_lossy(&b.partial[..n]).into_owned();
        b.partial.drain(..n);
        if text.is_empty() {
            return out;
        }
        if b.sent < LIVE_MAX {
            out.push(Out::Live {
                id: id.to_owned(),
                part: LivePart::Background,
                at: b.sent,
                text: text.clone(),
                sub: None,
            });
            b.sent += utf16_len(&text);
        }
        b.tail.push_str(&text);
        if b.tail.len() > 2 * BACKGROUND_KEEP {
            let mut cut = b.tail.len() - BACKGROUND_KEEP;
            while !b.tail.is_char_boundary(cut) {
                cut += 1;
            }
            b.tail.drain(..cut);
        }
        out
    }

    /// The command in the background ended: its call is over. `why`: Turnout's reason, when it
    /// was not the command that ended (the agent's session closed).
    fn end_background(&mut self, id: &str, failed: bool, why: Option<&str>) -> Vec<Out> {
        let Some(mut b) = self.background.remove(id) else {
            return Vec::new();
        };
        let mut raw = b.tool.raw.clone();
        let mut output = b.tool.output.text.clone();
        if !b.tail.is_empty() {
            let mut cut = b.tail.len().saturating_sub(BACKGROUND_KEEP);
            while !b.tail.is_char_boundary(cut) {
                cut += 1;
            }
            if !output.is_empty() && !output.ends_with('\n') {
                output.push('\n');
            }
            output.push_str(&b.tail[cut..]);
        }
        raw.insert("rawOutput".into(), output.into());
        raw.insert("background".into(), true.into());
        if let Some(why) = why {
            raw.insert("backgroundEnded".into(), why.into());
        }
        b.tool.status = if failed { "failed" } else { "completed" }.into();
        vec![b.tool.event(id, raw, None)]
    }
}

/// Whether a finished call is a command that went on in the background (Claude's Bash with
/// `run_in_background`, or one it sent there itself). The adapter keeps such a command's
/// terminal open: its result has no `terminal_exit`.
fn backgrounded(harness: HarnessKind, raw: &Map<String, Value>, v: &Value, output: &str) -> bool {
    if harness != HarnessKind::ClaudeCode
        || v["status"] != "completed"
        || !is_terminal(raw)
        || !v["_meta"]["terminal_exit"].is_null()
    {
        return false;
    }
    let said = |t: &str| t.contains("running in background") || output_file(t).is_some();
    raw.get("rawInput")
        .is_some_and(|i| i["run_in_background"] == true)
        || said(output)
        || raw
            .get("rawOutput")
            .and_then(Value::as_str)
            .is_some_and(said)
        || !v["_meta"]["claudeCode"]["toolResponse"]["backgroundTaskId"].is_null()
}

/// The file Claude writes a background command's output to: "Output is being written to:
/// /tmp/claude-…/tasks/<id>.output".
fn output_file(text: &str) -> Option<std::path::PathBuf> {
    let (_, rest) = text.split_once("Output is being written to: ")?;
    let line = rest.lines().next()?.trim();
    let path = line.strip_suffix('.').unwrap_or(line);
    (path.starts_with('/') && path.ends_with(".output")).then(|| path.into())
}

impl Tool {
    /// Give a call without a title one. `true` if it had none.
    fn name_it(&mut self) -> bool {
        let unnamed = self.title.is_empty();
        if unnamed {
            self.title = match self.input.text.trim() {
                "" => self.stopgap.clone(),
                typed => typed.to_owned(),
            };
        }
        unnamed
    }

    fn event(&self, id: &str, raw: Map<String, Value>, sub: Option<&str>) -> Out {
        let (tool_call_id, title, status, raw) = (
            id.to_owned(),
            self.title.clone(),
            self.status.clone(),
            Value::Object(raw),
        );
        let payload = match sub {
            None => SessionPayload::ToolCall {
                tool_call_id,
                title,
                status,
                raw,
            },
            Some(s) => SessionPayload::SubagentTool {
                session_id: s.to_owned(),
                tool_call_id,
                title,
                status,
                raw,
            },
        };
        Out::Event(SessionEventId::new(), payload)
    }
}

/// A subagent's `state` as ACP sends it: what it is, why it stopped, and what failed.
fn parse_state(v: &Value) -> (SubagentState, Option<String>, Option<String>) {
    let state = match v["state"].as_str() {
        Some("running") => SubagentState::Running,
        Some("requires_action") => SubagentState::RequiresAction,
        Some("idle") => SubagentState::Idle,
        _ => SubagentState::Unknown,
    };
    if state != SubagentState::Idle {
        return (state, None, None);
    }
    let text = |v: &Value| v.as_str().filter(|s| !s.is_empty()).map(str::to_owned);
    (state, text(&v["stopReason"]), text(&v["error"]["message"]))
}

/// `mcp__turnout__switch_branch` -> `turnout: switch branch`
fn spoken(name: &str) -> String {
    match name.strip_prefix("mcp__").and_then(|n| n.split_once("__")) {
        Some((server, tool)) => format!("{server}: {}", tool.replace('_', " ")),
        None => name.to_owned(),
    }
}

impl Writing {
    fn take(&mut self, cwd: &str, key: &str, piece: String, t: &mut Tool, out: &mut Vec<Out>) {
        if BODIES.contains(&key) {
            return t
                .output
                .push(&self.tool_id, LivePart::ToolOutput, &piece, out);
        }
        if self.headline.is_none() && HEADLINES.contains(&key) {
            self.headline = Some(key.to_owned());
            if key != "command" {
                let verb = format!("{} ", spoken(&self.name));
                t.input.push(&self.tool_id, LivePart::ToolInput, &verb, out);
            }
            if key.ends_with("path") {
                self.held = Some(String::new());
            }
        }
        if self.headline.as_deref() != Some(key) {
            return;
        }
        let mut piece = piece;
        if let Some(mut held) = self.held.take() {
            held.push_str(&piece);
            if cwd.starts_with(&held) && held != cwd {
                self.held = Some(held);
                return;
            }
            piece = held.strip_prefix(cwd).unwrap_or(&held).to_owned();
        }
        t.input
            .push(&self.tool_id, LivePart::ToolInput, &piece, out);
    }
}

fn text_of(content: &Value) -> Option<&str> {
    (content["type"] == "text")
        .then(|| content["text"].as_str())
        .flatten()
}

fn has(raw: &Map<String, Value>, content_type: &str) -> bool {
    raw.get("content")
        .and_then(Value::as_array)
        .is_some_and(|c| c.iter().any(|c| c["type"] == content_type))
}

fn is_terminal(raw: &Map<String, Value>) -> bool {
    has(raw, "terminal")
}

/// Reads a JSON object that arrives in pieces and hands out the string values of its top-level
/// fields as they come.
#[derive(Default)]
struct StringFields {
    depth: u32,
    /// Inside a string: key, or value of `key`, or neither (nested).
    string: Option<Kind>,
    /// After `\`, with the digits of a `\u` so far.
    escape: Option<String>,
    /// First half of a surrogate pair.
    high: Option<u16>,
    key: String,
    /// A value follows, not a key.
    value_next: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Key,
    Value,
    Nested,
}

impl StringFields {
    fn push(&mut self, json: &str) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = Vec::new();
        for c in json.chars() {
            let Some(kind) = self.string else {
                match c {
                    '"' => {
                        let kind = match (self.depth, self.value_next) {
                            (1, false) => Kind::Key,
                            (1, true) => Kind::Value,
                            _ => Kind::Nested,
                        };
                        if kind == Kind::Key {
                            self.key.clear();
                        }
                        self.string = Some(kind);
                    }
                    '{' | '[' => self.depth += 1,
                    '}' | ']' => self.depth = self.depth.saturating_sub(1),
                    ':' if self.depth == 1 => self.value_next = true,
                    ',' if self.depth == 1 => self.value_next = false,
                    _ => {}
                }
                continue;
            };
            let decoded = if let Some(mut digits) = self.escape.take() {
                if digits.is_empty() && c != 'u' {
                    Some(match c {
                        'n' => '\n',
                        't' => '\t',
                        'r' => '\r',
                        'b' => '\u{8}',
                        'f' => '\u{c}',
                        c => c,
                    })
                } else {
                    digits.push(c); // `u`, then four digits
                    if digits.len() < 5 {
                        self.escape = Some(digits);
                        None
                    } else {
                        self.unicode(u16::from_str_radix(&digits[1..], 16).unwrap_or(0xfffd))
                    }
                }
            } else if c == '\\' {
                self.escape = Some(String::new());
                None
            } else if c == '"' {
                self.string = None;
                None
            } else {
                Some(c)
            };
            match (kind, decoded) {
                (Kind::Key, Some(c)) => self.key.push(c),
                (Kind::Value, Some(c)) => match out.last_mut() {
                    Some((k, v)) if *k == self.key => v.push(c),
                    _ => out.push((self.key.clone(), c.to_string())),
                },
                _ => {}
            }
        }
        out
    }

    fn unicode(&mut self, unit: u16) -> Option<char> {
        match (self.high.take(), unit) {
            (_, 0xd800..0xdc00) => {
                self.high = Some(unit);
                None
            }
            (Some(high), _) => char::decode_utf16([high, unit]).next()?.ok(),
            (None, _) => char::from_u32(unit.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn stream() -> Stream {
        Stream::new(HarnessKind::ClaudeCode, std::path::Path::new("/w/repo"))
    }

    /// Live texts as a client would have them, and the events.
    fn collect(outs: Vec<Out>) -> (Vec<(LivePart, String)>, Vec<SessionPayload>) {
        let (mut live, mut events) = (Vec::<(String, LivePart, String)>::new(), Vec::new());
        for o in outs {
            match o {
                Out::Event(_, p) => events.push(p),
                Out::Blob { .. } => {}
                Out::Live {
                    id, part, at, text, ..
                } => match live.iter_mut().find(|l| l.0 == id && l.1 == part) {
                    Some(l) => {
                        assert_eq!(utf16_len(&l.2), at);
                        l.2.push_str(&text);
                    }
                    None => {
                        assert_eq!(at, 0);
                        live.push((id, part, text));
                    }
                },
            }
        }
        (live.into_iter().map(|l| (l.1, l.2)).collect(), events)
    }

    fn raw(event: Value) -> Value {
        json!({"type": "stream_event", "parent_tool_use_id": null, "event": event})
    }

    fn write_input(s: &mut Stream, id: &str, name: &str, input: &Value, size: usize) -> Vec<Out> {
        let mut out = s.raw_message(&raw(json!({"type": "content_block_start", "index": 1,
            "content_block": {"type": "tool_use", "id": id, "name": name, "input": {}}})));
        out.extend(
            s.update(&json!({"sessionUpdate": "tool_call", "toolCallId": id,
            "title": "Terminal", "kind": "execute", "status": "pending",
            "content": [{"type": "terminal", "terminalId": id}]})),
        );
        let text: Vec<char> = input.to_string().chars().collect();
        for piece in text.chunks(size) {
            out.extend(s.raw_message(&raw(json!({"type": "content_block_delta", "index": 1,
                "delta": {"type": "input_json_delta", "partial_json": piece.iter().collect::<String>()}}))));
        }
        out
    }

    #[test]
    fn a_command_is_shown_while_it_is_written() {
        let input = json!({"opts": {"command": "no"}, "command": "echo \"é\u{1F600}\\n\"\nls", "description": "x"});
        // However it is cut up.
        for size in 1..12 {
            let (live, events) = collect(write_input(&mut stream(), "t", "Bash", &input, size));
            let want = (
                LivePart::ToolInput,
                input["command"].as_str().unwrap().to_owned(),
            );
            assert_eq!(live, [want], "pieces of {size}");
            assert!(
                matches!(&events[..], [SessionPayload::ToolCall { title, .. }] if title.is_empty()),
                "no placeholder"
            );
        }
    }

    const PNG: &str = "iVBORw0KGgo=";

    #[test]
    fn an_image_in_a_message_is_stored_between_its_texts() {
        let mut s = stream();
        let chunk = |c: Value| json!({"sessionUpdate": "agent_message_chunk", "content": c});
        let mut out = s.update(&chunk(json!({"type": "text", "text": "Here it is:"})));
        out.extend(s.update(&chunk(
            json!({"type": "image", "mimeType": "image/png", "data": PNG}),
        )));
        out.extend(s.update(&chunk(json!({"type": "text", "text": "Done."}))));
        out.extend(s.flush());
        let blobs: Vec<_> = out
            .iter()
            .filter_map(|o| match o {
                Out::Blob { hash, bytes } => Some((hash.clone(), bytes.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(blobs.len(), 1);
        assert_eq!(blobs[0].1, b"\x89PNG\r\n\x1a\n");
        let (_, events) = collect(out);
        let [
            SessionPayload::AgentMsg { text: a, .. },
            SessionPayload::Media {
                hash: Some(h),
                mime,
                name,
                bytes: Some(8),
                source: turnout_protocol::media::MediaSource::Sent,
                tool_call_id: None,
                ..
            },
            SessionPayload::AgentMsg { text: b, .. },
        ] = &events[..]
        else {
            panic!("{events:?}")
        };
        assert_eq!((a.as_str(), b.as_str()), ("Here it is:", "Done."));
        assert_eq!(
            (h, mime.as_str(), name.as_str()),
            (&blobs[0].0, "image/png", "image.png")
        );
    }

    #[test]
    fn images_of_a_tool_result_are_shown_once_and_left_out_of_the_call() {
        let mut s = stream();
        let content = json!([{"type": "content", "content": {"type": "image", "mimeType": "image/png", "data": PNG}}]);
        s.update(&json!({"sessionUpdate": "tool_call", "toolCallId": "r", "title": "Read shot.png", "status": "in_progress"}));
        let mut out = s.update(&json!({"sessionUpdate": "tool_call_update", "toolCallId": "r", "status": "in_progress", "content": content}));
        out.extend(s.update(&json!({"sessionUpdate": "tool_call_update", "toolCallId": "r", "status": "completed", "content": content,
            "rawOutput": [{"type": "image", "source": {"type": "base64", "data": "QUJD".repeat(2000)}}]})));
        let (_, events) = collect(out);
        let media: Vec<_> = events
            .iter()
            .filter(
                |e| matches!(e, SessionPayload::Media { tool_call_id: Some(t), .. } if t == "r"),
            )
            .collect();
        assert_eq!(media.len(), 1, "{events:?}");
        let Some(SessionPayload::ToolCall { raw, .. }) = events
            .iter()
            .rev()
            .find(|e| matches!(e, SessionPayload::ToolCall { .. }))
        else {
            panic!("{events:?}")
        };
        let image = &raw["content"][0]["content"];
        assert!(
            image.get("data").is_none() && image["hash"].is_string(),
            "{image}"
        );
        assert!(raw.to_string().len() < 1000, "no base64 left: {raw}");
    }

    #[test]
    fn links_to_artifacts_and_files_are_shown() {
        let mut s = stream().with_artifacts(Some(std::path::Path::new("/w/.artifacts")));
        let link = |uri: &str| json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "resource_link", "name": "x", "uri": uri}});
        let mut out = s.update(&link("file:///w/.artifacts/pages/report.html"));
        out.extend(s.update(&link("file:///w/repo/src/main.rs")));
        let (_, events) = collect(out);
        use turnout_protocol::media::MediaSource;
        let sources: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                SessionPayload::Media {
                    source, hash: None, ..
                } => Some(source.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(
            sources,
            [
                MediaSource::Artifact {
                    path: "pages/report.html".into()
                },
                MediaSource::File {
                    path: "src/main.rs".into()
                }
            ]
        );
    }

    #[test]
    fn escapes_are_decoded() {
        let mut f = StringFields::default();
        let mut got = String::new();
        for c in r#"{"a": "é😀\t\\\"\/", "b": ["x"], "c": 1}"#.chars() {
            for (k, v) in f.push(&c.to_string()) {
                assert_eq!(k, "a");
                got.push_str(&v);
            }
        }
        assert_eq!(got, "é😀\t\\\"/");
    }

    #[test]
    fn a_file_is_shown_while_it_is_written() {
        let input = |p: &str| json!({"file_path": p, "content": "one\ntwo"});
        for size in [1, 4, 100] {
            let (live, _) = collect(write_input(
                &mut stream(),
                "t",
                "Write",
                &input("/w/repo/src/a.rs"),
                size,
            ));
            assert_eq!(
                live,
                [
                    (LivePart::ToolInput, "Write src/a.rs".into()),
                    (LivePart::ToolOutput, "one\ntwo".into())
                ]
            );
            let (live, _) = collect(write_input(
                &mut stream(),
                "t",
                "Read",
                &input("/w/x"),
                size,
            ));
            assert_eq!(live[0].1, "Read /w/x", "outside the workspace");
        }
    }

    #[test]
    fn calls_that_are_never_named_get_a_name() {
        let call = |input: Value| {
            let mut s = stream();
            let mut out = s.raw_message(&raw(json!({"type": "content_block_start", "index": 1,
                "content_block": {"type": "tool_use", "id": "t", "name": "mcp__turnout__switch_branch"}})));
            out.extend(
                s.update(&json!({"sessionUpdate": "tool_call", "toolCallId": "t",
                "title": "mcp__turnout__switch_branch"})),
            );
            out.extend(
                s.raw_message(&raw(json!({"type": "content_block_delta", "index": 1,
                "delta": {"type": "input_json_delta", "partial_json": input.to_string()}}))),
            );
            out.extend(s.raw_message(&raw(json!({"type": "content_block_stop", "index": 1}))));
            let titles = collect(out).1.into_iter().map(|e| match e {
                SessionPayload::ToolCall { title, .. } => title,
                e => panic!("{e:?}"),
            });
            titles.collect::<Vec<_>>()
        };
        assert_eq!(
            call(json!({"branch": "main"})),
            ["", "turnout: switch branch main"]
        );
        assert_eq!(call(json!({"x": 1})), ["", "turnout: switch branch"]);
    }

    #[test]
    fn text_and_thoughts() {
        let chunk = |kind: &str, t: &str| json!({"sessionUpdate": kind, "content": {"type": "text", "text": t}});
        let mut s = stream();
        let mut out = s.update(&chunk("agent_thought_chunk", "hm"));
        out.extend(s.update(&chunk("agent_message_chunk", "Hi ")));
        out.extend(s.update(&chunk("agent_message_chunk", "there")));
        let Out::Live { id: live_id, .. } = &out[1] else {
            panic!()
        };
        let live_id = live_id.clone();
        // A tool call ends the message, which gets the id it was streamed under.
        let end =
            s.update(&json!({"sessionUpdate": "tool_call", "toolCallId": "t", "title": "ls"}));
        assert!(
            matches!(&end[0], Out::Event(id, SessionPayload::AgentMsg { text, .. })
            if id.to_string() == live_id && text == "Hi there")
        );
        assert!(
            matches!(&end[1], Out::Event(_, SessionPayload::ToolCall { status, .. }) if status == "pending")
        );
        assert!(s.flush().is_empty());
        let (live, _) = collect(out);
        assert_eq!(
            live,
            [
                (LivePart::Thought, "hm".into()),
                (LivePart::Text, "Hi there".into())
            ]
        );
    }

    #[test]
    fn a_command_in_the_background_runs_on_until_its_terminal_exits() {
        let mut s = stream();
        let up = |v: Value| {
            let mut u = json!({"sessionUpdate": "tool_call_update", "toolCallId": "b"});
            u.as_object_mut()
                .unwrap()
                .extend(v.as_object().unwrap().clone());
            u
        };
        s.update(
            &json!({"sessionUpdate": "tool_call", "toolCallId": "b", "title": "npm run dev",
            "kind": "execute", "content": [{"type": "terminal", "terminalId": "b"}],
            "rawInput": {"command": "npm run dev", "run_in_background": true}}),
        );
        let said = "Command running in background with ID: x1. Output is being written to: \
                    /tmp/claude-1000/tasks/x1.output";
        // The adapter keeps the terminal open: no `terminal_exit`.
        let (live, events) = collect(s.update(&up(json!({"status": "completed",
            "_meta": {"terminal_output_delta": {"data": said}}}))));
        assert!(
            live.contains(&(LivePart::Background, String::new())),
            "{live:?}"
        );
        assert!(
            matches!(&events[..], [SessionPayload::ToolCall { status, .. }] if status == BACKGROUND),
            "{events:?}"
        );
        assert!(s.in_background("b"));
        assert_eq!(
            s.background_files(),
            [("b".to_owned(), "/tmp/claude-1000/tasks/x1.output".into(), 0)]
        );
        // "ready ✓" cut inside the check mark.
        let bytes = "ready ✓\n".as_bytes();
        let mut out = s.background_output("b", &bytes[..8]);
        out.extend(s.background_output("b", &bytes[8..]));
        let (live, events) = collect(out);
        assert_eq!(live, [(LivePart::Background, "ready ✓\n".into())]);
        assert!(events.is_empty());
        assert_eq!(s.background_files()[0].2, bytes.len() as u64);
        // A turn ends meanwhile: the command is not part of what is flushed.
        assert!(collect(s.flush()).1.is_empty());
        let (_, events) = collect(s.update(&up(
            json!({"_meta": {"terminal_exit": {"exit_code": null, "signal": null}}}),
        )));
        let [SessionPayload::ToolCall { status, raw, .. }] = &events[..] else {
            panic!("{events:?}")
        };
        assert_eq!(status, "completed");
        assert_eq!(raw["rawOutput"], json!(format!("{said}\nready ✓\n")));
        assert!(!s.in_background("b"));
    }

    #[test]
    fn commands_left_in_the_background_end_with_the_session() {
        let mut s = stream();
        s.update(
            &json!({"sessionUpdate": "tool_call", "toolCallId": "b", "title": "sleep 100",
            "kind": "execute", "content": [{"type": "terminal", "terminalId": "b"}],
            "rawInput": {"command": "sleep 100", "run_in_background": true}}),
        );
        s.update(
            &json!({"sessionUpdate": "tool_call_update", "toolCallId": "b", "status": "completed"}),
        );
        // A plain command that finished is not one.
        s.update(
            &json!({"sessionUpdate": "tool_call", "toolCallId": "f", "title": "ls",
            "kind": "execute", "content": [{"type": "terminal", "terminalId": "f"}]}),
        );
        s.update(
            &json!({"sessionUpdate": "tool_call_update", "toolCallId": "f", "status": "completed",
            "_meta": {"terminal_exit": {"exit_code": 0}}}),
        );
        assert!(s.in_background("b") && !s.in_background("f"));
        let (_, events) = collect(s.end_background("gone"));
        let [SessionPayload::ToolCall { status, raw, .. }] = &events[..] else {
            panic!("{events:?}")
        };
        assert_eq!(
            (status.as_str(), &raw["backgroundEnded"]),
            ("completed", &json!("gone"))
        );
    }

    #[test]
    fn a_command_prints_while_it_runs() {
        let mut s = stream();
        let up = |v: Value| {
            let mut u = json!({"sessionUpdate": "tool_call_update", "toolCallId": "t"});
            u.as_object_mut()
                .unwrap()
                .extend(v.as_object().unwrap().clone());
            u
        };
        s.update(
            &json!({"sessionUpdate": "tool_call", "toolCallId": "t", "title": "Terminal",
            "kind": "execute", "content": [{"type": "terminal", "terminalId": "t"}]}),
        );
        let (_, e) = collect(s.update(&up(json!({"title": "make"}))));
        assert!(matches!(&e[..], [SessionPayload::ToolCall { title, .. }] if title == "make"));
        let mut out = s.update(&up(
            json!({"_meta": {"terminal_output_delta": {"data": "a\n"}}}),
        ));
        out.extend(s.update(&up(json!({"_meta": {"terminal_output": {"data": "a\nb"}}}))));
        out.extend(s.update(&up(
            json!({"status": "completed", "_meta": {"terminal_exit": {"exit_code": 2}}}),
        )));
        // Late news about it.
        out.extend(s.update(&up(json!({"title": "again"}))));
        let (live, events) = collect(out);
        assert_eq!(live, [(LivePart::ToolOutput, "a\nb".into())]);
        let [
            SessionPayload::ToolCall {
                title, status, raw, ..
            },
        ] = &events[..]
        else {
            panic!("{events:?}")
        };
        assert_eq!((title.as_str(), status.as_str()), ("make", "completed"));
        assert_eq!(
            (&raw["rawOutput"], &raw["kind"], &raw["exitCode"]),
            (&json!("a\nb"), &json!("execute"), &json!(2))
        );
    }

    #[test]
    fn agents_that_repeat_the_output() {
        let mut s = stream();
        s.update(&json!({"sessionUpdate": "tool_call", "toolCallId": "t", "title": "make"}));
        let up = |t: &str| {
            json!({"sessionUpdate": "tool_call_update", "toolCallId": "t", "status": "in_progress",
            "content": [{"type": "content", "content": {"type": "text", "text": t}}]})
        };
        let mut out = s.update(&up("a"));
        out.extend(s.update(&up("a\nb")));
        let (live, events) = collect(out);
        assert_eq!(live, [(LivePart::ToolOutput, "a\nb".into())]);
        assert!(events.is_empty());
    }

    // What claude-agent-acp sends for an Agent call (native-subagents.ts: `announceNativeSubagent`,
    // `linkedSessionMessages`), and what codex-acp's contract says: updates for the child carry
    // its own session id.
    fn from(s: &mut Stream, session: &str, update: Value) -> Vec<Out> {
        s.update_from(session, &update)
    }

    fn announce(s: &mut Stream, parent: &str, child: &str) -> Vec<Out> {
        from(
            s,
            parent,
            json!({"sessionUpdate": "subagent_update", "sessionId": child,
                "title": "Find the parser", "description": "explore",
                "capabilities": {"cancel": {}}, "state": {"state": "running"}}),
        )
    }

    fn said(text: &str) -> Value {
        json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}})
    }

    #[test]
    fn a_subagent_has_its_own_track() {
        let mut s = stream();
        let mut out = from(&mut s, "root", said("I'll look."));
        out.extend(announce(&mut s, "root", "child"));
        assert!(s.is_subagent("child") && !s.is_subagent("root"));
        out.extend(from(&mut s, "child", said("Looking at ")));
        out.extend(from(&mut s, "child", said("src/lib.rs")));
        out.extend(from(
            &mut s,
            "child",
            json!({"sessionUpdate": "tool_call", "toolCallId": "c1", "title": "Read src/lib.rs",
                "kind": "read", "status": "in_progress"}),
        ));
        out.extend(from(
            &mut s,
            "child",
            json!({"sessionUpdate": "tool_call_update", "toolCallId": "c1", "status": "completed"}),
        ));
        out.extend(from(&mut s, "child", said("It is in lib.rs.")));
        out.extend(from(
            &mut s,
            "child",
            json!({"sessionUpdate": "subagent_update", "sessionId": "child",
                "state": {"state": "idle", "stopReason": "end_turn"}}),
        ));
        out.extend(from(&mut s, "root", said("Found it.")));
        out.extend(s.flush());

        // The children's texts are live under their own ids, as the chat's are.
        let (live, events) = collect(out);
        assert_eq!(live.len(), 4);
        assert!(live.contains(&(LivePart::Text, "Looking at src/lib.rs".into())));
        let kinds: Vec<_> = events
            .iter()
            .map(|e| match e {
                SessionPayload::AgentMsg { text, .. } => format!("agent {text}"),
                SessionPayload::Subagent { state, .. } => format!("subagent {state}"),
                SessionPayload::SubagentMsg {
                    session_id, text, ..
                } => {
                    format!("{session_id} said {text}")
                }
                SessionPayload::SubagentTool {
                    session_id,
                    title,
                    status,
                    ..
                } => {
                    format!("{session_id} tool {title} {status}")
                }
                other => format!("{other:?}"),
            })
            .collect();
        // What the chat's agent had said comes before the subagent, its words never as the chat's.
        assert_eq!(
            kinds,
            [
                "agent I'll look.",
                "subagent running",
                "child said Looking at src/lib.rs",
                "child tool Read src/lib.rs in_progress",
                "child tool Read src/lib.rs completed",
                "child said It is in lib.rs.",
                "subagent idle",
                "agent Found it.",
            ]
        );
        let SessionPayload::Subagent {
            session_id,
            parent,
            title,
            description,
            can_cancel,
            ..
        } = &events[1]
        else {
            panic!()
        };
        assert_eq!(
            (
                session_id.as_str(),
                parent,
                title.as_str(),
                description.as_deref(),
                can_cancel
            ),
            ("child", &None, "Find the parser", Some("explore"), &true)
        );
        let SessionPayload::Subagent { stop_reason, .. } = &events[6] else {
            panic!()
        };
        assert_eq!(stop_reason.as_deref(), Some("end_turn"));
    }

    #[test]
    fn the_task_and_the_result_are_the_messages_between_sessions() {
        let mut s = stream();
        announce(&mut s, "root", "child");
        // Both views of one message, as the adapter reports them; the second adds nothing.
        let launch = |extra: (&str, &str)| {
            json!({"sessionUpdate": "session_message", "messageId": "toolu_1",
                "senderSessionId": "root", "recipientSessionId": "child",
                "content": [{"type": "text", "text": "Where is the parser?"}], extra.0: extra.1})
        };
        let (out_a, out_b) = (
            from(&mut s, "root", launch(("recipientMessageId", "toolu_1"))),
            from(&mut s, "child", launch(("senderMessageId", "toolu_1"))),
        );
        assert_eq!(collect(out_a).1.len(), 1);
        assert!(out_b.is_empty());
        let answer = json!({"sessionUpdate": "session_message", "messageId": "toolu_1:result",
            "senderSessionId": "child", "recipientSessionId": "root",
            "content": [{"type": "text", "text": "In lib.rs."}]});
        let (_, events) = collect(from(&mut s, "root", answer));
        let [
            SessionPayload::Subagent {
                prompt,
                result,
                state,
                ..
            },
        ] = &events[..]
        else {
            panic!("{events:?}")
        };
        assert_eq!(
            (prompt.as_deref(), result.as_deref(), state.as_str()),
            (Some("Where is the parser?"), Some("In lib.rs."), "running")
        );
    }

    #[test]
    fn a_subagent_update_changes_only_what_it_names() {
        let mut s = stream();
        announce(&mut s, "root", "child");
        let patch = |u: Value| {
            let mut v = json!({"sessionUpdate": "subagent_update", "sessionId": "child"});
            v.as_object_mut()
                .unwrap()
                .extend(u.as_object().unwrap().clone());
            v
        };
        let (_, events) = collect(from(
            &mut s,
            "root",
            patch(json!({"state": {"state": "requires_action"}})),
        ));
        let [
            SessionPayload::Subagent {
                title,
                state,
                can_cancel,
                ..
            },
        ] = &events[..]
        else {
            panic!("{events:?}")
        };
        assert_eq!(
            (title.as_str(), state.as_str(), can_cancel),
            ("Find the parser", "requires_action", &true)
        );
        // The same again is nothing new.
        assert!(
            from(
                &mut s,
                "root",
                patch(json!({"state": {"state": "requires_action"}}))
            )
            .is_empty()
        );
        // `null` clears: a title, the right to stop it, what it was doing.
        let (_, events) = collect(from(
            &mut s,
            "root",
            patch(json!({"title": null, "capabilities": null, "state": null})),
        ));
        let [
            SessionPayload::Subagent {
                title,
                state,
                can_cancel,
                ..
            },
        ] = &events[..]
        else {
            panic!("{events:?}")
        };
        assert_eq!(
            (title.as_str(), state.as_str(), can_cancel),
            ("", "unknown", &false)
        );
        // A failure says what failed.
        let (_, events) = collect(from(
            &mut s,
            "root",
            patch(json!({"state": {"state": "idle", "stopReason": "error",
                "error": {"code": -32603, "message": "rate limited"}}})),
        ));
        let [
            SessionPayload::Subagent {
                stop_reason, error, ..
            },
        ] = &events[..]
        else {
            panic!("{events:?}")
        };
        assert_eq!(
            (stop_reason.as_deref(), error.as_deref()),
            (Some("error"), Some("rate limited"))
        );
    }

    #[test]
    fn a_subagent_of_a_subagent_knows_its_parent() {
        let mut s = stream();
        announce(&mut s, "root", "child");
        let (_, events) = collect(announce(&mut s, "child", "grandchild"));
        let [SessionPayload::Subagent { parent, .. }] = &events[..] else {
            panic!("{events:?}")
        };
        assert_eq!(parent.as_deref(), Some("child"));
        // What it says to its parent is its result; what the child told it, the task.
        let to_parent = json!({"sessionUpdate": "session_message", "messageId": "m",
            "senderSessionId": "grandchild", "recipientSessionId": "child",
            "content": [{"type": "text", "text": "done"}]});
        let (_, events) = collect(from(&mut s, "child", to_parent));
        let [
            SessionPayload::Subagent {
                session_id, result, ..
            },
        ] = &events[..]
        else {
            panic!("{events:?}")
        };
        assert_eq!(
            (session_id.as_str(), result.as_deref()),
            ("grandchild", Some("done"))
        );
    }

    #[test]
    fn a_subagent_shows_no_files_on_the_chats_own_track() {
        let mut s = stream();
        announce(&mut s, "root", "child");
        let out = from(
            &mut s,
            "child",
            json!({"sessionUpdate": "agent_message_chunk",
                "content": {"type": "image", "mimeType": "image/png", "data": PNG}}),
        );
        assert!(out.is_empty());
    }

    #[test]
    fn live_text_says_whose_it_is() {
        let mut s = stream();
        announce(&mut s, "root", "child");
        let whose = |out: Vec<Out>| -> Vec<Option<String>> {
            out.into_iter()
                .filter_map(|o| match o {
                    Out::Live { sub, .. } => Some(sub),
                    _ => None,
                })
                .collect()
        };
        assert_eq!(
            whose(from(&mut s, "child", said("a"))),
            [Some("child".to_owned())]
        );
        assert_eq!(whose(from(&mut s, "root", said("b"))), [None]);
        // Its thoughts are not the chat's.
        let thought = json!({"sessionUpdate": "agent_thought_chunk",
            "content": {"type": "text", "text": "hmm"}});
        assert!(from(&mut s, "child", thought).is_empty());
    }
}

#[cfg(test)]
mod plan_tests {
    use super::*;
    use serde_json::json;

    fn stream() -> Stream {
        Stream::new(HarnessKind::ClaudeCode, std::path::Path::new("/w/repo"))
    }

    /// (id, session, entries)
    type Listed = (String, Option<String>, Vec<(String, PlanStatus)>);

    fn plans(out: Vec<Out>) -> Vec<Listed> {
        out.into_iter()
            .filter_map(|o| match o {
                Out::Event(
                    _,
                    SessionPayload::Plan {
                        plan_id,
                        session_id,
                        entries,
                    },
                ) => Some((
                    plan_id,
                    session_id,
                    entries.into_iter().map(|e| (e.content, e.status)).collect(),
                )),
                _ => None,
            })
            .collect()
    }

    fn items(id: &str, entries: Value) -> Value {
        json!({"sessionUpdate": "plan_update", "plan": {"type": "items", "planId": id, "entries": entries}})
    }

    fn entry(content: &str, status: &str) -> Value {
        json!({"content": content, "priority": "medium", "status": status})
    }

    #[test]
    fn a_plan_update_is_recorded_whole() {
        let mut s = stream();
        let list = json!([
            entry("Read", "completed"),
            entry("Write", "in_progress"),
            entry("Test", "pending")
        ]);
        let got = plans(s.update(&items("plan", list)));
        assert_eq!(
            got,
            [(
                "plan".to_owned(),
                None,
                vec![
                    ("Read".to_owned(), PlanStatus::Completed),
                    ("Write".to_owned(), PlanStatus::InProgress),
                    ("Test".to_owned(), PlanStatus::Pending),
                ]
            )]
        );
    }

    #[test]
    fn the_legacy_plan_has_the_id_plan() {
        let mut s = stream();
        let out = s.update(&json!({"sessionUpdate": "plan", "entries": [entry("a", "pending")]}));
        assert_eq!(plans(out)[0].0, "plan");
    }

    #[test]
    fn the_same_list_is_not_recorded_twice() {
        let mut s = stream();
        let list = json!([entry("a", "pending")]);
        assert_eq!(plans(s.update(&items("p", list.clone()))).len(), 1);
        assert!(plans(s.update(&items("p", list))).is_empty());
        // Nor is the legacy form of the same list another one, but another id is.
        let out = s.update(&items("q", json!([entry("a", "pending")])));
        assert_eq!(plans(out).len(), 1);
        // A change of status is.
        let out = s.update(&items("p", json!([entry("a", "completed")])));
        assert_eq!(plans(out).len(), 1);
    }

    #[test]
    fn a_removal_is_recorded_once_and_only_for_a_list_that_was_there() {
        let mut s = stream();
        let removed = json!({"sessionUpdate": "plan_removed", "planId": "p"});
        assert!(plans(s.update(&removed)).is_empty());
        s.update(&items("p", json!([entry("a", "pending")])));
        let got = plans(s.update(&removed));
        assert_eq!(got, [("p".to_owned(), None, vec![])]);
        assert!(plans(s.update(&removed)).is_empty());
        // An empty list is a removal too, and a list can come back.
        s.update(&items("p", json!([entry("a", "pending")])));
        assert_eq!(plans(s.update(&items("p", json!([])))).len(), 1);
        assert_eq!(
            plans(s.update(&items("p", json!([entry("a", "pending")])))).len(),
            1
        );
    }

    #[test]
    fn markdown_plans_and_entries_without_words_are_not_task_lists() {
        let mut s = stream();
        let md = json!({"sessionUpdate": "plan_update",
            "plan": {"type": "markdown", "planId": "plan-mode", "content": "# Plan"}});
        assert!(plans(s.update(&md)).is_empty());
        let got = plans(s.update(&items(
            "p",
            json!([entry("  ", "pending"), entry(" b ", "weird")]),
        )));
        assert_eq!(got[0].2, [("b".to_owned(), PlanStatus::Pending)]);
    }

    #[test]
    fn what_was_said_before_a_list_comes_first() {
        let mut s = stream();
        let mut out = s.update(&json!({"sessionUpdate": "agent_message_chunk",
            "content": {"type": "text", "text": "Plan: "}}));
        out.extend(s.update(&items("p", json!([entry("a", "pending")]))));
        let kinds: Vec<_> = out
            .iter()
            .filter_map(|o| match o {
                Out::Event(_, SessionPayload::AgentMsg { .. }) => Some("text"),
                Out::Event(_, SessionPayload::Plan { .. }) => Some("plan"),
                _ => None,
            })
            .collect();
        assert_eq!(kinds, ["text", "plan"]);
    }

    #[test]
    fn a_subagents_list_is_its_own() {
        let mut s = stream();
        s.update_from(
            "root",
            &json!({"sessionUpdate": "subagent_update", "sessionId": "child",
                "state": {"state": "running"}}),
        );
        let list = json!([entry("a", "pending")]);
        let main = plans(s.update_from("root", &items("plan", list.clone())));
        let child = plans(s.update_from("child", &items("plan", list)));
        assert_eq!(
            (main[0].1.clone(), child[0].1.clone()),
            (None, Some("child".to_owned()))
        );
    }
}
