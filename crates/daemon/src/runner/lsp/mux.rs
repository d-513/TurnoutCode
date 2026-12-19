//! Several viewers, one language server. Pure: JSON values in, JSON values out ([`Out`]).
//!
//! A server speaks to exactly one client, so this is the client it sees. It
//! * answers `initialize` once and gives later viewers the same result (and swallows their `initialized`, `shutdown`, `exit`);
//! * gives every request of a viewer an id of its own and sends the response back to that viewer;
//! * sends the server's notifications (diagnostics) to every viewer, and its requests to the first one,
//!   except the few that need no human (`client/registerCapability`, `workspace/configuration`, …);
//! * lets one viewer own each open document: the first `didOpen` wins, later viewers' `didOpen`/`didChange`
//!   are not passed on, and when the owner closes it while others still have it open the server drops it and the
//!   next viewer is asked to open it again with its own text ([`LspNote::Reopen`]).
//!
//! Everything else passes through unchanged.

use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use turnout_protocol::lsp::LspNote;

pub type ClientId = u64;

#[derive(Debug, PartialEq)]
pub enum Out {
    ToServer(Value),
    ToClient(ClientId, Value),
}

#[derive(Debug)]
enum Init {
    /// Nobody asked yet.
    Fresh,
    /// Asked by someone; these viewers wait for the same answer (with their own ids).
    Asked {
        waiting: Vec<(ClientId, Value)>,
    },
    Done(Value),
}

struct Doc {
    owner: ClientId,
    holders: BTreeSet<ClientId>,
    /// The server has it open (false: waiting for the owner to open it again).
    open: bool,
}

pub struct Mux {
    next_client: ClientId,
    clients: BTreeSet<ClientId>,
    /// Our ids of requests to the server -> who asked, and the id they used.
    asked: HashMap<u64, (ClientId, Value)>,
    next_request: u64,
    init_id: Option<u64>,
    init: Init,
    initialized: bool,
    /// The ids we gave requests of the server -> its own.
    on_server: BTreeMap<String, Value>,
    next_from_server: u64,
    docs: HashMap<String, Doc>,
    /// Set from [`Mux::new`]: what `initialize` is made to say about the folder.
    root_uri: String,
    root_path: String,
}

fn error(id: &Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}
fn result(id: &Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}
fn uri_of(msg: &Value) -> Option<&str> {
    msg.pointer("/params/textDocument/uri")?.as_str()
}

/// A path as the `file:` URI a browser makes of it (`encodeURIComponent` for each part).
pub fn file_uri(path: &str) -> String {
    let mut out = String::from("file://");
    for b in path.bytes() {
        match b {
            b'/' | b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' => out.push(b as char),
            b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

impl Mux {
    pub fn new(root: &str) -> Self {
        Self {
            next_client: 1,
            clients: BTreeSet::new(),
            asked: HashMap::new(),
            next_request: 1,
            init_id: None,
            init: Init::Fresh,
            initialized: false,
            on_server: BTreeMap::new(),
            next_from_server: 1,
            docs: HashMap::new(),
            root_uri: file_uri(root),
            root_path: root.to_owned(),
        }
    }

    pub fn clients(&self) -> usize {
        self.clients.len()
    }

    pub fn connect(&mut self) -> ClientId {
        let id = self.next_client;
        self.next_client += 1;
        self.clients.insert(id);
        id
    }

    /// A viewer left: what it had open is closed (unless others have it), its questions are forgotten.
    pub fn disconnect(&mut self, c: ClientId) -> Vec<Out> {
        self.clients.remove(&c);
        self.asked.retain(|_, (who, _)| *who != c);
        if let Init::Asked { waiting } = &mut self.init {
            waiting.retain(|(who, _)| *who != c);
        }
        let uris: Vec<String> = self
            .docs
            .iter()
            .filter(|(_, d)| d.holders.contains(&c))
            .map(|(u, _)| u.clone())
            .collect();
        uris.into_iter().flat_map(|u| self.release(c, &u)).collect()
    }

    fn release(&mut self, c: ClientId, uri: &str) -> Vec<Out> {
        let Some(doc) = self.docs.get_mut(uri) else {
            return Vec::new();
        };
        doc.holders.remove(&c);
        let close = json!({"jsonrpc": "2.0", "method": "textDocument/didClose", "params": {"textDocument": {"uri": uri}}});
        let Some(next) = doc.holders.first().copied() else {
            let was_open = doc.open;
            self.docs.remove(uri);
            return if was_open {
                vec![Out::ToServer(close)]
            } else {
                Vec::new()
            };
        };
        if doc.owner != c {
            return Vec::new();
        }
        let was_open = std::mem::replace(&mut doc.open, false);
        doc.owner = next;
        let mut out = Vec::new();
        if was_open {
            out.push(Out::ToServer(close));
        }
        out.push(Out::ToClient(
            next,
            note(&LspNote::Reopen {
                uri: uri.to_owned(),
            }),
        ));
        out
    }

    pub fn on_client(&mut self, c: ClientId, mut msg: Value) -> Vec<Out> {
        let method = msg.get("method").and_then(Value::as_str).map(str::to_owned);
        let id = msg.get("id").cloned();
        match (method, id) {
            (Some(m), Some(id)) => self.request(c, &m, id, msg),
            (Some(m), None) => self.notification(c, &m, msg),
            // A response to a request the server made.
            (None, Some(id)) => {
                let key = id.as_str().unwrap_or_default();
                match self.on_server.remove(key) {
                    Some(own) => {
                        msg["id"] = own;
                        vec![Out::ToServer(msg)]
                    }
                    None => Vec::new(),
                }
            }
            (None, None) => Vec::new(),
        }
    }

    fn request(&mut self, c: ClientId, method: &str, id: Value, mut msg: Value) -> Vec<Out> {
        match method {
            "initialize" => match &mut self.init {
                Init::Done(r) => vec![Out::ToClient(c, result(&id, r.clone()))],
                Init::Asked { waiting } => {
                    waiting.push((c, id));
                    Vec::new()
                }
                Init::Fresh => {
                    self.init = Init::Asked {
                        waiting: vec![(c, id.clone())],
                    };
                    let own = self.next_request;
                    self.next_request += 1;
                    self.init_id = Some(own);
                    msg["id"] = json!(own);
                    // The folder is the node's to name, and the server may end with this process.
                    let p = &mut msg["params"];
                    if p.is_object() {
                        p["processId"] = json!(std::process::id());
                        p["rootUri"] = json!(self.root_uri);
                        p["rootPath"] = json!(self.root_path);
                        p["workspaceFolders"] = json!([{"uri": self.root_uri, "name": self.root_path.rsplit('/').next().unwrap_or("")}]);
                    }
                    vec![Out::ToServer(msg)]
                }
            },
            // The server outlives its viewers.
            "shutdown" => vec![Out::ToClient(c, result(&id, Value::Null))],
            _ => {
                let own = self.next_request;
                self.next_request += 1;
                self.asked.insert(own, (c, id));
                msg["id"] = json!(own);
                vec![Out::ToServer(msg)]
            }
        }
    }

    fn notification(&mut self, c: ClientId, method: &str, mut msg: Value) -> Vec<Out> {
        match method {
            "initialized" => {
                if std::mem::replace(&mut self.initialized, true) {
                    Vec::new()
                } else {
                    vec![Out::ToServer(msg)]
                }
            }
            "exit" => Vec::new(),
            "textDocument/didOpen" => {
                let Some(uri) = uri_of(&msg).map(str::to_owned) else {
                    return Vec::new();
                };
                match self.docs.get_mut(&uri) {
                    None => {
                        self.docs.insert(
                            uri,
                            Doc {
                                owner: c,
                                holders: BTreeSet::from([c]),
                                open: true,
                            },
                        );
                        vec![Out::ToServer(msg)]
                    }
                    Some(d) => {
                        d.holders.insert(c);
                        // Its owner is to open it again: this is that.
                        if !d.open && d.owner == c {
                            d.open = true;
                            vec![Out::ToServer(msg)]
                        } else {
                            Vec::new()
                        }
                    }
                }
            }
            "textDocument/didChange" | "textDocument/didSave" | "textDocument/willSave" => {
                let owns = uri_of(&msg)
                    .and_then(|u| self.docs.get(u))
                    .is_some_and(|d| d.owner == c && d.open);
                if owns {
                    vec![Out::ToServer(msg)]
                } else {
                    Vec::new()
                }
            }
            "textDocument/didClose" => match uri_of(&msg).map(str::to_owned) {
                Some(uri) => self.release(c, &uri),
                None => Vec::new(),
            },
            "$/cancelRequest" => {
                let theirs = msg.pointer("/params/id").cloned();
                let own = self
                    .asked
                    .iter()
                    .find(|(_, (who, id))| *who == c && Some(id) == theirs.as_ref())
                    .map(|(k, _)| *k);
                match own {
                    Some(k) => {
                        msg["params"]["id"] = json!(k);
                        vec![Out::ToServer(msg)]
                    }
                    None => Vec::new(),
                }
            }
            _ => vec![Out::ToServer(msg)],
        }
    }

    pub fn on_server(&mut self, msg: Value) -> Vec<Out> {
        let method = msg.get("method").and_then(Value::as_str).map(str::to_owned);
        let id = msg.get("id").cloned();
        match (method, id) {
            (None, Some(id)) => self.response(id, msg),
            (Some(m), Some(id)) => self.server_request(&m, id, msg),
            (Some(_), None) => self
                .clients
                .iter()
                .map(|c| Out::ToClient(*c, msg.clone()))
                .collect(),
            (None, None) => Vec::new(),
        }
    }

    fn response(&mut self, id: Value, mut msg: Value) -> Vec<Out> {
        let Some(own) = id.as_u64() else {
            return Vec::new();
        };
        if self.init_id == Some(own) {
            self.init_id = None;
            let waiting = match std::mem::replace(&mut self.init, Init::Fresh) {
                Init::Asked { waiting } => waiting,
                other => {
                    self.init = other;
                    return Vec::new();
                }
            };
            return match msg.get("result").cloned() {
                Some(r) => {
                    self.init = Init::Done(r.clone());
                    waiting
                        .into_iter()
                        .map(|(c, id)| Out::ToClient(c, result(&id, r.clone())))
                        .collect()
                }
                // A failed start is asked again by the next.
                None => waiting
                    .into_iter()
                    .map(|(c, id)| {
                        let mut m = msg.clone();
                        m["id"] = id;
                        Out::ToClient(c, m)
                    })
                    .collect(),
            };
        }
        match self.asked.remove(&own) {
            Some((c, theirs)) if self.clients.contains(&c) => {
                msg["id"] = theirs;
                vec![Out::ToClient(c, msg)]
            }
            _ => Vec::new(),
        }
    }

    fn server_request(&mut self, method: &str, id: Value, mut msg: Value) -> Vec<Out> {
        let to_server = |r: Value| vec![Out::ToServer(result(&id, r))];
        match method {
            "client/registerCapability"
            | "client/unregisterCapability"
            | "window/workDoneProgress/create" => to_server(Value::Null),
            "workspace/configuration" => {
                let n = msg
                    .pointer("/params/items")
                    .and_then(Value::as_array)
                    .map_or(0, Vec::len);
                to_server(Value::Array(vec![Value::Null; n]))
            }
            "workspace/workspaceFolders" => to_server(
                json!([{"uri": self.root_uri, "name": self.root_path.rsplit('/').next().unwrap_or("")}]),
            ),
            // Nobody here can answer, and a viewer would rather not be asked to change files.
            "workspace/applyEdit" => to_server(
                json!({"applied": false, "failureReason": "Turnout does not apply edits the server starts"}),
            ),
            _ => match self.clients.first().copied() {
                Some(c) => {
                    let own = format!("s{}", self.next_from_server);
                    self.next_from_server += 1;
                    self.on_server.insert(own.clone(), id);
                    msg["id"] = json!(own);
                    vec![Out::ToClient(c, msg)]
                }
                None => vec![Out::ToServer(error(&id, -32601, "No client to ask"))],
            },
        }
    }
}

pub fn note(n: &LspNote) -> Value {
    serde_json::to_value(n).expect("a note is JSON")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(id: i64, method: &str, params: Value) -> Value {
        json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
    }
    fn notif(method: &str, params: Value) -> Value {
        json!({"jsonrpc": "2.0", "method": method, "params": params})
    }
    fn open(uri: &str, text: &str) -> Value {
        notif(
            "textDocument/didOpen",
            json!({"textDocument": {"uri": uri, "text": text, "version": 1, "languageId": "rust"}}),
        )
    }
    fn server(out: Vec<Out>) -> Vec<Value> {
        out.into_iter()
            .filter_map(|o| {
                if let Out::ToServer(v) = o {
                    Some(v)
                } else {
                    None
                }
            })
            .collect()
    }
    fn client(out: &[Out], c: ClientId) -> Vec<&Value> {
        out.iter()
            .filter_map(|o| {
                if let Out::ToClient(who, v) = o {
                    (*who == c).then_some(v)
                } else {
                    None
                }
            })
            .collect()
    }

    fn started() -> (Mux, ClientId) {
        let mut m = Mux::new("/work/app");
        let a = m.connect();
        let sent = server(m.on_client(
            a,
            req(
                0,
                "initialize",
                json!({"processId": null, "rootUri": "file:///elsewhere", "capabilities": {}}),
            ),
        ));
        assert_eq!(sent.len(), 1);
        let reply = m.on_server(json!({"jsonrpc": "2.0", "id": sent[0]["id"], "result": {"capabilities": {"hoverProvider": true}}}));
        assert_eq!(client(&reply, a)[0]["id"], 0);
        assert!(server(m.on_client(a, notif("initialized", json!({})))).len() == 1);
        (m, a)
    }

    #[test]
    fn initialize_names_the_nodes_folder_and_is_answered_once() {
        let mut m = Mux::new("/work/my app");
        let a = m.connect();
        let sent = server(m.on_client(
            a,
            req(
                7,
                "initialize",
                json!({"rootUri": "file:///etc", "capabilities": {}}),
            ),
        ));
        assert_eq!(sent[0]["params"]["rootUri"], "file:///work/my%20app");
        assert_eq!(sent[0]["params"]["rootPath"], "/work/my app");
        assert_eq!(sent[0]["params"]["workspaceFolders"][0]["name"], "my app");
        // A second viewer asks while the server thinks: it gets the answer too, with its own id.
        let b = m.connect();
        assert!(m.on_client(b, req(3, "initialize", json!({}))).is_empty());
        let out = m.on_server(
            json!({"jsonrpc": "2.0", "id": sent[0]["id"], "result": {"capabilities": {}}}),
        );
        assert_eq!(client(&out, a)[0]["id"], 7);
        assert_eq!(client(&out, b)[0]["id"], 3);
        // A third one later: from memory, the server hears nothing.
        let c = m.connect();
        let out = m.on_client(c, req(1, "initialize", json!({})));
        assert_eq!(client(&out, c)[0]["result"], json!({"capabilities": {}}));
        assert!(server(out).is_empty());
        assert!(!server(m.on_client(a, notif("initialized", json!({})))).is_empty());
        assert!(server(m.on_client(b, notif("initialized", json!({})))).is_empty());
        assert!(m.on_client(c, notif("exit", json!({}))).is_empty());
    }

    #[test]
    fn responses_go_back_to_who_asked_with_their_id() {
        let (mut m, a) = started();
        let b = m.connect();
        let one = server(m.on_client(a, req(1, "textDocument/hover", json!({}))));
        let two = server(m.on_client(b, req(1, "textDocument/hover", json!({}))));
        assert_ne!(one[0]["id"], two[0]["id"]);
        let out = m.on_server(json!({"jsonrpc": "2.0", "id": two[0]["id"], "result": "for b"}));
        assert_eq!(
            client(&out, b)[0],
            &json!({"jsonrpc": "2.0", "id": 1, "result": "for b"})
        );
        assert!(client(&out, a).is_empty());
        // A viewer that left gets nothing, and the server is told nothing.
        m.disconnect(a);
        assert!(
            m.on_server(json!({"jsonrpc": "2.0", "id": one[0]["id"], "result": null}))
                .is_empty()
        );
        // Cancelling names the server's id.
        let three = server(m.on_client(b, req(2, "textDocument/definition", json!({}))));
        let cancel = server(m.on_client(b, notif("$/cancelRequest", json!({"id": 2}))));
        assert_eq!(cancel[0]["params"]["id"], three[0]["id"]);
        assert!(
            m.on_client(b, notif("$/cancelRequest", json!({"id": 99})))
                .is_empty()
        );
    }

    #[test]
    fn notifications_reach_everyone_and_requests_the_first() {
        let (mut m, a) = started();
        let b = m.connect();
        let out = m.on_server(notif(
            "textDocument/publishDiagnostics",
            json!({"uri": "file:///x", "diagnostics": []}),
        ));
        assert_eq!((client(&out, a).len(), client(&out, b).len()), (1, 1));
        // Housekeeping is answered here.
        let out = m.on_server(req(
            5,
            "workspace/configuration",
            json!({"items": [{}, {}]}),
        ));
        assert_eq!(server(out)[0]["result"], json!([null, null]));
        let out = m.on_server(req(6, "client/registerCapability", json!({})));
        assert_eq!(server(out)[0]["result"], Value::Null);
        // Something to ask a person goes to the first viewer, and the answer finds its way back.
        let out = m.on_server(req(9, "window/showMessageRequest", json!({})));
        let asked = client(&out, a)[0].clone();
        assert!(client(&out, b).is_empty());
        let back = server(m.on_client(
            a,
            json!({"jsonrpc": "2.0", "id": asked["id"], "result": null}),
        ));
        assert_eq!(back[0]["id"], 9);
        // No viewer: refused, not left hanging.
        m.disconnect(a);
        m.disconnect(b);
        let out = m.on_server(req(10, "window/showMessageRequest", json!({})));
        assert_eq!(server(out)[0]["error"]["code"], -32601);
    }

    #[test]
    fn the_first_to_open_a_file_owns_it() {
        let (mut m, a) = started();
        let b = m.connect();
        assert_eq!(server(m.on_client(a, open("file:///f", "a"))).len(), 1);
        assert!(m.on_client(b, open("file:///f", "b")).is_empty());
        let change = |text: &str| {
            notif(
                "textDocument/didChange",
                json!({"textDocument": {"uri": "file:///f", "version": 2}, "contentChanges": [{"text": text}]}),
            )
        };
        assert_eq!(server(m.on_client(a, change("a2"))).len(), 1);
        assert!(m.on_client(b, change("b2")).is_empty());
        // A closes it while B has it: the server drops it and B is asked for its text.
        let out = m.on_client(
            a,
            notif(
                "textDocument/didClose",
                json!({"textDocument": {"uri": "file:///f"}}),
            ),
        );
        assert_eq!(client(&out, b)[0]["turnout"], "reopen");
        assert_eq!(server(out)[0]["method"], "textDocument/didClose");
        assert_eq!(
            server(m.on_client(a, open("file:///g", "")))[0]["params"]["textDocument"]["uri"],
            "file:///g"
        );
        // Until B has opened it, nothing of B's changes is passed on; then it is.
        assert!(m.on_client(b, change("b3")).is_empty());
        assert_eq!(server(m.on_client(b, open("file:///f", "b3"))).len(), 1);
        assert_eq!(server(m.on_client(b, change("b4"))).len(), 1);
        // The last to close it closes it for the server; a viewer that goes away closes what it had.
        assert_eq!(
            server(m.on_client(
                b,
                notif(
                    "textDocument/didClose",
                    json!({"textDocument": {"uri": "file:///f"}})
                )
            ))
            .len(),
            1
        );
        let gone = server(m.disconnect(a));
        assert_eq!(gone.len(), 1);
        assert_eq!(gone[0]["params"]["textDocument"]["uri"], "file:///g");
    }

    #[test]
    fn a_failed_initialize_is_asked_again_by_the_next() {
        let mut m = Mux::new("/w");
        let a = m.connect();
        let sent = server(m.on_client(a, req(1, "initialize", json!({}))));
        let out = m.on_server(
            json!({"jsonrpc": "2.0", "id": sent[0]["id"], "error": {"code": -1, "message": "no"}}),
        );
        assert_eq!(client(&out, a)[0]["error"]["message"], "no");
        let b = m.connect();
        assert_eq!(
            server(m.on_client(b, req(1, "initialize", json!({})))).len(),
            1
        );
    }

    #[test]
    fn paths_become_uris_like_a_browser_makes_them() {
        assert_eq!(
            file_uri("/home/a b/c#d/é"),
            "file:///home/a%20b/c%23d/%C3%A9"
        );
        assert_eq!(file_uri("/x/(y)'s!"), "file:///x/(y)'s!");
    }
}
