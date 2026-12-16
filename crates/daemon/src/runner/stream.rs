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
    model::{HarnessKind, SessionPayload},
};

/// A live text longer than this is not followed any further (UTF-16 units).
const LIVE_MAX: u32 = 200_000;

#[derive(Debug, PartialEq)]
pub enum Out {
    Live {
        id: String,
        part: LivePart,
        at: u32,
        text: String,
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

pub struct Stream {
    harness: HarnessKind,
    /// With a trailing slash.
    cwd: String,
    text: Option<(SessionEventId, Sent)>,
    thought: Option<(SessionEventId, Sent)>,
    tools: HashMap<String, Tool>,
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
            text: None,
            thought: None,
            tools: HashMap::new(),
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
        let t = self.tools.get(tool_call_id)?;
        (!t.title.is_empty()).then(|| t.title.clone())
    }

    /// The message so far is complete: store it.
    pub fn flush(&mut self) -> Vec<Out> {
        self.thought = None;
        match self.text.take() {
            Some((id, t)) if !t.text.trim().is_empty() => vec![Out::Event(
                id,
                SessionPayload::AgentMsg {
                    text: t.text,
                    harness: self.harness,
                },
            )],
            _ => Vec::new(),
        }
    }

    /// An ACP `SessionUpdate` as JSON (tag `sessionUpdate`).
    pub fn update(&mut self, v: &Value) -> Vec<Out> {
        let mut out = Vec::new();
        match v["sessionUpdate"].as_str() {
            Some("agent_message_chunk") => {
                if let Some(t) = text_of(&v["content"]) {
                    self.thought = None;
                    let (id, sent) = self.text.get_or_insert_with(Default::default);
                    sent.push(&id.to_string(), LivePart::Text, t, &mut out);
                } else {
                    // An image or a file between pieces of text.
                    let shown = media::of_block(&v["content"], &self.places, None);
                    if !shown.is_empty() {
                        out.extend(self.flush());
                        out.extend(shown);
                    }
                }
            }
            Some("agent_thought_chunk") => {
                if let Some(t) = text_of(&v["content"]) {
                    let (id, sent) = self.thought.get_or_insert_with(Default::default);
                    sent.push(&id.to_string(), LivePart::Thought, t, &mut out);
                }
            }
            Some(kind @ ("tool_call" | "tool_call_update")) => {
                let id = v["toolCallId"].as_str().unwrap_or_default().to_owned();
                let over = matches!(v["status"].as_str(), Some("completed" | "failed"));
                let first = !self.tools.contains_key(&id);
                // News about a call that is over.
                if first && kind == "tool_call_update" && !over {
                    return out;
                }
                if first {
                    out.extend(self.flush());
                }
                self.tool(id, v, first, over, &mut out);
            }
            _ => {}
        }
        out
    }

    /// Files in the call's results are shown after it, and only their hashes stay in it.
    fn tool(&mut self, id: String, v: &Value, first: bool, over: bool, out: &mut Vec<Out>) {
        let mut v = v.clone();
        let mut shown = Vec::new();
        if let Some(o) = v.as_object_mut() {
            for (k, field) in o.iter_mut().filter(|(k, _)| *k != "_meta") {
                if k == "content" {
                    let t = self.tools.entry(id.clone()).or_default();
                    shown = media::take_from_tool(field, &self.places, &id, &mut t.shown);
                }
                media::strip(field);
            }
        }
        self.tool_call(id, &v, first, over, out);
        out.extend(shown);
    }

    fn tool_call(&mut self, id: String, v: &Value, first: bool, over: bool, out: &mut Vec<Out>) {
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
        let writing = first && self.writing.values().any(|w| w.tool_id == id);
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
        out.push(t.event(&id, raw));
        if over {
            self.tools.remove(&id);
        }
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
                    && let Some(t) = self.tools.get_mut(&w.tool_id)
                {
                    for (key, piece) in w.json.push(json) {
                        w.take(&self.cwd, &key, piece, t, &mut out);
                    }
                }
            }
            Some("content_block_stop") => {
                // All written, and the agent has not named it.
                if let Some(w) = self.writing.remove(&index)
                    && let Some(t) = self.tools.get_mut(&w.tool_id)
                    && t.name_it()
                {
                    out.push(t.event(&w.tool_id, t.raw.clone()));
                }
            }
            _ => {}
        }
        out
    }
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

    fn event(&self, id: &str, raw: Map<String, Value>) -> Out {
        let payload = SessionPayload::ToolCall {
            tool_call_id: id.to_owned(),
            title: self.title.clone(),
            status: self.status.clone(),
            raw: Value::Object(raw),
        };
        Out::Event(SessionEventId::new(), payload)
    }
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
                Out::Live { id, part, at, text } => {
                    match live.iter_mut().find(|l| l.0 == id && l.1 == part) {
                        Some(l) => {
                            assert_eq!(utf16_len(&l.2), at);
                            l.2.push_str(&text);
                        }
                        None => {
                            assert_eq!(at, 0);
                            live.push((id, part, text));
                        }
                    }
                }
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
}
