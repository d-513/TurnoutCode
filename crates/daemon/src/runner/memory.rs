//! What an agent remembers of a chat. Its session outlives its process, and the chat can go on
//! without it: with another agent, on another node, or from an earlier message.
//!
//! The Hub knows the conversation, the node knows which of the user's messages each session has
//! been given ([`LocalCache::agent_prompts`]). Before an agent goes on they compare notes
//! ([`AgentMemory::catch_up`]): usually the session is resumed and told what it missed. If the user
//! went back, the agent has to forget: its session is forked right before the first message that
//! is gone. That needs an agent that names such points (ACP session cursors, `session/fork`).
//! Any other starts a new session with the conversation in words.

use crate::{
    hub_client::HubLink,
    local_cache::{AgentSession, Cursor, LocalCache},
};
use std::sync::{Arc, Mutex};
use turnout_protocol::{
    dashboards::DashboardNote,
    ids::{BlockId, SessionEventId},
    model::HarnessKind,
    rpc::{DaemonRequest, HubResponse, Turn, UserMessage},
};

/// One turn's worth of input.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Input {
    /// Empty: go on with what was interrupted.
    pub messages: Vec<UserMessage>,
    /// The agent may have been given them before.
    pub again: bool,
    pub turn: Turn,
    /// What its session has to be told first.
    pub missed: Option<String>,
    /// The dashboards this chat is told about as of this message (`None`: nothing new is said about
    /// them). They go before the prompt when they differ from what the session was last told.
    pub dashboards: Option<Vec<DashboardNote>>,
}

impl Input {
    pub fn new(messages: Vec<UserMessage>) -> Self {
        Self {
            turn: messages.last().map(|m| m.event_id),
            messages,
            ..Default::default()
        }
    }

    /// The messages that are not part of what it missed.
    pub fn next(&self) -> Vec<SessionEventId> {
        match self.again {
            true => Vec::new(),
            false => self.messages.iter().map(|m| m.event_id).collect(),
        }
    }

    /// The first message, if it is a slash command (`/compact keep the plan`): an agent knows one
    /// by its being the whole text it is given, so nothing may come before or after it.
    pub fn command(&self) -> Option<&str> {
        let first = self.messages.first()?.text.as_str();
        turnout_protocol::commands::split_command(first).map(|_| first)
    }

    pub fn text(&self) -> String {
        let said: Vec<&str> = self.messages.iter().map(|m| m.text.as_str()).collect();
        let said = match said.is_empty() {
            true => "You were interrupted in the middle of your turn. Check what is already done, \
                     then finish what the user asked for last."
                .to_owned(),
            false => said.join("\n\n"),
        };
        match &self.missed {
            None => said,
            Some(m) if self.messages.is_empty() => format!("{m}\n\n{said}"),
            Some(m) => format!("{m}\n\nThe user's message to you now:\n\n{said}"),
        }
    }
}

/// How an agent's process gets its session.
#[derive(Clone, Debug, PartialEq)]
pub enum Start {
    New,
    Resume(String),
    /// Go on from `at`, without `forget` and what came after it.
    Fork {
        at: Cursor,
        forget: SessionEventId,
    },
}

/// Where the conversation is for the agent.
enum Now {
    /// At its end, which is here if the agent has said so.
    End(Option<Cursor>),
    /// It has been given this message. What it names before it starts to answer is the point
    /// before it.
    Asked(SessionEventId),
}

#[derive(Clone)]
pub struct AgentMemory {
    block_id: BlockId,
    harness: HarnessKind,
    link: HubLink,
    cache: LocalCache,
    now: Arc<Mutex<Now>>,
}

impl AgentMemory {
    pub fn new(block_id: BlockId, harness: HarnessKind, link: HubLink, cache: LocalCache) -> Self {
        Self {
            block_id,
            harness,
            link,
            cache,
            now: Arc::new(Mutex::new(Now::End(None))),
        }
    }

    async fn ask(
        &self,
        known: Vec<SessionEventId>,
        next: Vec<SessionEventId>,
    ) -> anyhow::Result<(usize, Option<String>, bool)> {
        let req = DaemonRequest::CatchUp {
            block_id: self.block_id,
            harness: self.harness,
            known,
            next,
        };
        match self.link.request(req).await? {
            HubResponse::CatchUp {
                kept,
                missed,
                reset,
            } => Ok((kept as usize, missed, reset)),
            _ => anyhow::bail!("unexpected answer from the Hub"),
        }
    }

    /// For a session whose process is alive. `false`: the user went back, so it can't go on like
    /// this.
    pub async fn catch_up_live(&self, input: &mut Input) -> anyhow::Result<bool> {
        let known = self.known().await?;
        let n = known.len();
        let (kept, missed, reset) = self.ask(known, input.next()).await?;
        input.missed = missed;
        Ok(kept == n && !reset)
    }

    async fn known(&self) -> anyhow::Result<Vec<SessionEventId>> {
        let all = self
            .cache
            .agent_prompts(self.block_id, self.harness)
            .await?;
        Ok(all.into_iter().map(|p| p.event_id).collect())
    }

    /// How to get a session that knows the conversation up to `input`, which is completed with
    /// what it has to be told.
    pub async fn catch_up(&self, input: &mut Input) -> anyhow::Result<Start> {
        let Some(s) = self
            .cache
            .agent_session(self.block_id, self.harness)
            .await?
        else {
            return self.start_over(input).await;
        };
        let prompts = self
            .cache
            .agent_prompts(self.block_id, self.harness)
            .await?;
        let known = prompts.iter().map(|p| p.event_id).collect();
        let (kept, missed, reset) = self.ask(known, input.next()).await?;
        if reset {
            // Cleared: nothing of what the session knows is part of the chat any more.
            return self.start_over(input).await;
        }
        let start = match prompts.into_iter().nth(kept) {
            None => {
                *self.now.lock().unwrap() = Now::End(s.end);
                Start::Resume(s.id)
            }
            Some(p) => match p.before {
                Some(at) => Start::Fork {
                    at,
                    forget: p.event_id,
                },
                None => return self.start_over(input).await,
            },
        };
        input.missed = missed;
        Ok(start)
    }

    /// A new session, which has to be told everything.
    pub async fn start_over(&self, input: &mut Input) -> anyhow::Result<Start> {
        (_, input.missed, _) = self.ask(Vec::new(), input.next()).await?;
        Ok(Start::New)
    }

    /// The agent has its session, by way of `start`. `lasting`: it can be resumed later.
    pub async fn started(&self, start: &Start, id: &str, lasting: bool) -> anyhow::Result<()> {
        let (b, h) = (self.block_id, self.harness);
        match start {
            Start::New => {
                *self.now.lock().unwrap() = Now::End(None);
                self.cache.forget_agent(b, h).await?;
            }
            Start::Resume(_) => {}
            Start::Fork { at, forget } => {
                *self.now.lock().unwrap() = Now::End(Some(at.clone()));
                self.cache.forget_prompts_from(b, h, *forget).await?;
            }
        }
        if lasting {
            let end = match &*self.now.lock().unwrap() {
                Now::End(c) => c.clone(),
                Now::Asked(_) => None,
            };
            let id = id.to_owned();
            let s = AgentSession { id, end };
            self.cache.remember_agent(b, h, &s).await?;
        }
        Ok(())
    }

    /// Right before the agent is given `input`.
    pub async fn asking(&self, input: &Input) -> anyhow::Result<()> {
        let (b, h) = (self.block_id, self.harness);
        let next = match input.messages.first() {
            Some(m) => Now::Asked(m.event_id),
            None => Now::End(None),
        };
        let mut before = match std::mem::replace(&mut *self.now.lock().unwrap(), next) {
            Now::End(c) => c,
            Now::Asked(_) => None,
        };
        self.cache.set_agent_end(b, h, None).await?;
        for m in &input.messages {
            let before = before.take();
            self.cache
                .add_agent_prompt(b, h, m.event_id, before.as_ref())
                .await?;
        }
        Ok(())
    }

    /// Send now: the agent took these into the turn it is working on. There is no cursor before
    /// them, so a session can't be forked there.
    pub async fn steered(&self, input: &Input) -> anyhow::Result<()> {
        for m in &input.messages {
            self.cache
                .add_agent_prompt(self.block_id, self.harness, m.event_id, None)
                .await?;
        }
        Ok(())
    }

    /// The dashboards this session was last told about.
    pub async fn told_dashboards(&self) -> anyhow::Result<Vec<DashboardNote>> {
        self.cache
            .told_dashboards(self.block_id, self.harness)
            .await
    }

    /// The session is given the note about `dashboards` with the message it is asked now.
    pub async fn tell_dashboards(&self, dashboards: &[DashboardNote]) -> anyhow::Result<()> {
        self.cache
            .set_told_dashboards(self.block_id, self.harness, dashboards)
            .await
    }

    /// The agent says something or does something.
    pub async fn answering(&self) -> anyhow::Result<()> {
        let before = std::mem::replace(&mut *self.now.lock().unwrap(), Now::End(None));
        match before {
            // That was not the end after all.
            Now::End(Some(_)) => {
                self.cache
                    .set_agent_end(self.block_id, self.harness, None)
                    .await
            }
            _ => Ok(()),
        }
    }

    /// The agent has named the point where its conversation is now.
    pub async fn at(&self, c: Cursor) -> anyhow::Result<()> {
        let (b, h) = (self.block_id, self.harness);
        let asked = {
            let mut now = self.now.lock().unwrap();
            match *now {
                Now::Asked(id) => {
                    *now = Now::End(None);
                    Some(id)
                }
                Now::End(_) => {
                    *now = Now::End(Some(c.clone()));
                    None
                }
            }
        };
        match asked {
            Some(id) => self.cache.set_before_prompt(b, h, id, &c).await,
            None => self.cache.set_agent_end(b, h, Some(&c)).await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        hub_client::{HubHandler, rpc_err, run_session},
        runner::acp::{AcpManager, AcpStart, AgentConfig, TurnEnded},
    };
    use std::{collections::HashSet, path::PathBuf, time::Duration};
    use tokio::sync::mpsc;
    use tokio_util::sync::CancellationToken;
    use turnout_protocol::dashboards::DashboardNote;
    use turnout_protocol::{
        PROTOCOL_VERSION,
        framing::{read_frame, write_frame},
        model::{BlockStatus, IsolationTier, PermissionMode, SessionPayload},
        rpc::{
            DaemonEvent, DaemonResponse, DaemonToHub, Hello, HubRequest, HubToDaemon, RpcResult,
            StreamHeader, Welcome, rpc_error_codes,
        },
    };

    /// Logs what it is asked, one line of JSON each, and answers by the book. A prompt with
    /// "WAIT" is never answered to the end.
    const AGENT: &str = r#"
        dir=$1; sid=none; n=0
        say() { printf '{"jsonrpc":"2.0",%s}\n' "$1"; }
        update() { say "\"method\":\"session/update\",\"params\":{\"sessionId\":\"$sid\",\"update\":$1}"; }
        while IFS= read -r line; do
          printf '%s\n' "$line" >> "$dir/log"
          id=$(printf '%s' "$line" | sed -En 's/.*"id":("[^"]*"|[0-9]*),"method".*/\1/p')
          case "$line" in
          *'"method":"initialize"'*)
            say "\"id\":$id,\"result\":{\"protocolVersion\":1,\"agentCapabilities\":{\"sessionCapabilities\":$(cat "$dir/caps")}}" ;;
          *'"method":"session/new"'*) sid=new$$; models=""; if [ -e "$dir/models" ]; then models=",\"models\":{\"currentModelId\":\"m1\",\"availableModels\":[{\"modelId\":\"m1\",\"name\":\"One\"},{\"modelId\":\"m2\",\"name\":\"Two\"}]}"; fi; say "\"id\":$id,\"result\":{\"sessionId\":\"$sid\"$models}"
            if [ -e "$dir/commands" ]; then
              update '{"sessionUpdate":"available_commands_update","availableCommands":[{"name":"compact","description":"Free up context","input":{"hint":"<what to keep>"}},{"name":"init","description":"Set up"}]}'
            fi ;;
          *'"method":"session/fork"'*) sid=fork$$; say "\"id\":$id,\"result\":{\"sessionId\":\"$sid\"}" ;;
          *'"method":"session/resume"'*)
            if [ -e "$dir/gone" ]; then say "\"id\":$id,\"error\":{\"code\":-32002,\"message\":\"gone\"}"
            else
              sid=$(printf '%s' "$line" | sed -n 's/.*"sessionId":"\([^"]*\)".*/\1/p')
              say "\"id\":$id,\"result\":{}"
            fi ;;
          *'"method":"session/prompt"'*)
            n=$((n+1))
            update '{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"answer"}}'
            case "$line" in
            *WAIT*) ;;
            *)
              if [ -e "$dir/cursors" ]; then
                update "{\"sessionUpdate\":\"cursor_update\",\"cursorId\":\"$sid-$n\",\"capabilities\":{\"fork\":{}},\"anchor\":{\"type\":\"agent_message\",\"messageId\":\"m\",\"position\":\"after\"}}"
              fi
              say "\"id\":$id,\"result\":{\"stopReason\":\"end_turn\"}" ;;
            esac ;;
          esac
        done
    "#;

    struct NoRequests;
    #[async_trait::async_trait]
    impl HubHandler for NoRequests {
        async fn handle_request(&self, _: HubRequest) -> RpcResult<DaemonResponse> {
            Err(rpc_err(rpc_error_codes::UNSUPPORTED, "nope"))
        }
        async fn handle_stream(
            &self,
            _: StreamHeader,
            _: iroh::endpoint::SendStream,
            _: iroh::endpoint::RecvStream,
        ) {
        }
        async fn active_blocks(&self) -> Vec<BlockId> {
            Vec::new()
        }
    }

    /// A node with a scripted agent, and a Hub that knows which messages are still there.
    struct Desk {
        dir: tempfile::TempDir,
        acp: Arc<AcpManager>,
        cache: LocalCache,
        id: BlockId,
        gone: Arc<Mutex<HashSet<SessionEventId>>>,
        /// The user cleared the chat: whatever the sessions know is not part of it.
        cleared: Arc<std::sync::atomic::AtomicBool>,
        events: mpsc::UnboundedReceiver<DaemonEvent>,
        _turns: Arc<tokio::task::JoinHandle<()>>,
    }

    async fn desk(cursors: bool) -> Desk {
        let dir = tempfile::tempdir().unwrap();
        let put = |name: &str, text: &str| std::fs::write(dir.path().join(name), text).unwrap();
        put("agent.sh", AGENT);
        put("caps", r#"{"resume":{},"fork":{}}"#);
        if cursors {
            put("cursors", "");
        }
        let cache = LocalCache::in_memory().await.unwrap();
        let link = HubLink::new(cache.clone());
        let (daemon_io, hub_io) = tokio::io::duplex(1 << 16);
        let (d_r, d_w) = tokio::io::split(daemon_io);
        let (mut h_r, mut h_w) = tokio::io::split(hub_io);
        let hello = Hello {
            protocol_version: PROTOCOL_VERSION,
            daemon_version: "test".into(),
            node_id: None,
            join_token: None,
            name: "n".into(),
            isolation_tier: IsolationTier::Host,
            capabilities: Default::default(),
            git_name: None,
            git_email: None,
        };
        let l = link.clone();
        tokio::spawn(async move {
            let (beat, stop) = (Duration::from_secs(3600), CancellationToken::new());
            run_session(&l, Arc::new(NoRequests), hello, d_r, d_w, None, beat, stop).await
        });
        let gone: Arc<Mutex<HashSet<SessionEventId>>> = Default::default();
        let (tx, events) = mpsc::unbounded_channel();
        let g = gone.clone();
        let cleared: Arc<std::sync::atomic::AtomicBool> = Default::default();
        let c = cleared.clone();
        let _: StreamHeader = read_frame(&mut h_r).await.unwrap();
        let _: DaemonToHub = read_frame(&mut h_r).await.unwrap();
        let welcome = HubToDaemon::Welcome(Welcome {
            node_id: Default::default(),
            parent_node_id: None,
            hub_version: "t".into(),
            forward_targets: Vec::new(),
            sync_mode: Default::default(),
        });
        write_frame(&mut h_w, &welcome).await.unwrap();
        tokio::spawn(async move {
            while let Ok(f) = read_frame::<_, DaemonToHub>(&mut h_r).await {
                match f {
                    DaemonToHub::Notify(e) => drop(tx.send(e)),
                    // Has the Hub read the queued events so far?
                    DaemonToHub::Request {
                        req_id,
                        body: DaemonRequest::MissingBlobs { .. },
                    } => {
                        let result = Ok(HubResponse::MissingBlobs(vec![]));
                        let r = HubToDaemon::Response { req_id, result };
                        write_frame(&mut h_w, &r).await.unwrap();
                    }
                    DaemonToHub::Request {
                        req_id,
                        body: DaemonRequest::CatchUp { known, next, .. },
                    } => {
                        let reset =
                            c.load(std::sync::atomic::Ordering::SeqCst) && !known.is_empty();
                        let kept = {
                            let gone = g.lock().unwrap();
                            known.iter().take_while(|k| !gone.contains(k)).count()
                        };
                        let missed = (known.is_empty() && !next.is_empty()).then(|| "ALL".into());
                        let kept = if reset { 0 } else { kept as u32 };
                        let result = Ok(HubResponse::CatchUp {
                            kept,
                            missed,
                            reset,
                        });
                        let r = HubToDaemon::Response { req_id, result };
                        write_frame(&mut h_w, &r).await.unwrap();
                    }
                    f => panic!("{f:?}"),
                }
            }
        });
        while !link.is_online() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let (turn_tx, mut turns) = mpsc::unbounded_channel::<TurnEnded>();
        // Dropping it lets the session go on.
        let turns = tokio::spawn(async move { while turns.recv().await.is_some() {} });
        Desk {
            acp: Arc::new(AcpManager::new(link, cache.clone(), turn_tx)),
            cache,
            id: BlockId::new(),
            dir,
            gone,
            cleared,
            events,
            _turns: Arc::new(turns),
        }
    }

    impl Desk {
        fn file(&self, name: &str) -> PathBuf {
            self.dir.path().join(name)
        }

        async fn start(&self, input: Input) {
            let agent = self.file("agent.sh");
            let start = AcpStart {
                block_id: self.id,
                harness: HarnessKind::ClaudeCode,
                config: AgentConfig {
                    permission_mode: PermissionMode::Auto,
                    step: None,
                    model: None,
                    effort: turnout_protocol::model::Effort::DEFAULT,
                },
                cwd: self.dir.path().into(),
                env: vec![],
                profile: None,
                artifacts: None,
                input,
                command: Some(format!(
                    "sh {} {}",
                    agent.display(),
                    self.dir.path().display()
                )),
                tools: None,
                skill: None,
                codegraph_skill: None,
            };
            self.acp.start(start).await.unwrap();
        }

        /// Everything up to the next report of `want`.
        async fn until(&mut self, want: BlockStatus) -> Vec<DaemonEvent> {
            let mut all = vec![];
            loop {
                let e = tokio::time::timeout(Duration::from_secs(20), self.events.recv()).await;
                let e = e.unwrap_or_else(|_| panic!("no {want}: {all:?}")).unwrap();
                let there =
                    matches!(&e, DaemonEvent::BlockStatus { status, .. } if *status == want);
                all.push(e);
                if there {
                    return all;
                }
            }
        }

        async fn turn(&mut self, input: Input) -> Vec<DaemonEvent> {
            self.start(input).await;
            self.until(BlockStatus::Completed).await
        }

        /// What the agent was asked since the last time: `method [session[@cursor]] [text]`.
        fn asked(&self) -> Vec<String> {
            let log = std::fs::read_to_string(self.file("log")).unwrap();
            std::fs::write(self.file("log"), "").unwrap();
            let short = |l: &str| {
                let v: serde_json::Value = serde_json::from_str(l).unwrap();
                let p = &v["params"];
                let method = v["method"].as_str()?.strip_prefix("session/")?;
                let mut s = method.to_owned();
                for (sep, f) in [
                    (" ", &p["sessionId"]),
                    ("@", &p["cursorId"]),
                    (" ", &p["prompt"][0]["text"]),
                ] {
                    if let Some(t) = f.as_str() {
                        s.push_str(sep);
                        s.push_str(t);
                    }
                }
                // Process ids.
                Some(s.chars().filter(|c| !c.is_ascii_digit()).collect())
            };
            log.lines().filter_map(short).collect()
        }
    }

    fn message(text: &str) -> Input {
        Input::new(vec![UserMessage {
            event_id: SessionEventId::new(),
            text: text.into(),
            said: None,
            attachments: vec![],
        }])
    }

    #[tokio::test]
    async fn a_session_is_resumed_and_forked_where_the_user_went_back() {
        let mut d = desk(true).await;
        let (one, two, three) = (message("one"), message("two"), message("three"));
        let seen = d.turn(one.clone()).await;
        assert!(seen.iter().all(|e| match e {
            DaemonEvent::SessionEvent(e) => e.0.turn == one.turn,
            DaemonEvent::Live { turn, .. } | DaemonEvent::BlockStatus { turn, .. } =>
                *turn == one.turn,
            _ => true,
        }));
        d.acp.prompt(d.id, two.clone()).unwrap();
        d.until(BlockStatus::Completed).await;
        assert_eq!(
            d.asked(),
            [
                "new",
                "prompt new ALL\n\nThe user's message to you now:\n\none",
                "prompt new two"
            ]
        );

        // Its process is gone, its memory isn't.
        d.acp.stop_and_wait(d.id).await;
        d.turn(three.clone()).await;
        assert_eq!(d.asked(), ["resume new", "prompt new three"]);
        let before: Vec<_> = d
            .cache
            .agent_prompts(d.id, HarnessKind::ClaudeCode)
            .await
            .unwrap()
            .into_iter()
            .map(|p| (Some(p.event_id), p.before.is_some()))
            .collect();
        assert_eq!(
            before,
            [(one.turn, false), (two.turn, true), (three.turn, true)]
        );

        // Back to before "two", while it works on something.
        d.acp.prompt(d.id, message("WAIT")).unwrap();
        d.until(BlockStatus::Running).await;
        d.gone
            .lock()
            .unwrap()
            .extend([two.turn, three.turn].map(Option::unwrap));
        d.acp.stop_and_wait(d.id).await;
        d.turn(message("II")).await;
        assert_eq!(
            d.asked(),
            ["prompt new WAIT", "fork new@new-", "prompt fork II"]
        );
        // And once more to the same point, which is one of the first session.
        let known = d.cache.agent_prompts(d.id, HarnessKind::ClaudeCode).await;
        d.gone.lock().unwrap().insert(known.unwrap()[1].event_id);
        d.acp.stop_and_wait(d.id).await;
        d.turn(message("ii")).await;
        assert_eq!(d.asked(), ["fork new@new-", "prompt fork ii"]);
    }

    #[tokio::test]
    async fn a_command_is_all_the_agent_is_given_and_the_rest_comes_next() {
        let mut d = desk(false).await;
        // The session has to be told the chat first, but not in the command.
        d.turn(message("/compact keep the plan")).await;
        assert_eq!(d.asked(), ["new", "prompt new /compact keep the plan"]);
        // It is told with the next message.
        d.acp.prompt(d.id, message("go on")).unwrap();
        d.until(BlockStatus::Completed).await;
        assert_eq!(
            d.asked(),
            ["prompt new ALL\n\nThe user's message to you now:\n\ngo on"]
        );
        // Messages that waited behind a command are turns of their own.
        let mut two = message("/init");
        two.messages
            .push(message("and then this").messages.remove(0));
        d.acp.prompt(d.id, two).unwrap();
        d.until(BlockStatus::Completed).await;
        assert_eq!(d.asked(), ["prompt new /init", "prompt new and then this"]);
        // A path is no command.
        d.acp
            .prompt(d.id, message("/usr/bin/env is broken"))
            .unwrap();
        d.until(BlockStatus::Completed).await;
        assert_eq!(d.asked(), ["prompt new /usr/bin/env is broken"]);
    }

    fn told(mut input: Input, list: &[(&str, &str)]) -> Input {
        input.dashboards = Some(
            list.iter()
                .map(|(n, d)| DashboardNote {
                    name: (*n).into(),
                    description: (*d).into(),
                })
                .collect(),
        );
        input
    }

    #[tokio::test]
    async fn dashboards_are_told_only_when_they_changed_and_never_with_a_command() {
        let mut d = desk(false).await;
        let said = |a: &[String], at: usize| a[at].clone();
        let one = [("fan-out", "One post per test")];
        // New session: the instructions and the note, then the message.
        d.turn(told(message("one"), &one)).await;
        let a = d.asked();
        assert!(said(&a, 1).contains("these dashboards of the project take data from this chat"));
        assert!(said(&a, 1).contains("`fan-out`: \"One post per test\""));
        assert!(said(&a, 1).ends_with("one"));
        // The same again: nothing.
        d.acp.prompt(d.id, told(message("two"), &one)).unwrap();
        d.until(BlockStatus::Completed).await;
        assert_eq!(d.asked(), ["prompt new two"]);
        // Another description; and a message with no word of them changes nothing.
        let changed = [("fan-out", "One post per run")];
        d.acp
            .prompt(d.id, told(message("three"), &changed))
            .unwrap();
        d.until(BlockStatus::Completed).await;
        let a = d.asked();
        assert!(
            a[0].contains("One post per run") && a[0].ends_with("three"),
            "{a:?}"
        );
        d.acp.prompt(d.id, message("four")).unwrap();
        d.until(BlockStatus::Completed).await;
        assert_eq!(d.asked(), ["prompt new four"]);
        // A command is the whole text; the note waits for the next message.
        let two = [("fan-out", "One post per run"), ("speed", "ms per test")];
        d.acp.prompt(d.id, told(message("/compact"), &two)).unwrap();
        d.until(BlockStatus::Completed).await;
        assert_eq!(d.asked(), ["prompt new /compact"]);
        d.acp.prompt(d.id, told(message("five"), &two)).unwrap();
        d.until(BlockStatus::Completed).await;
        let a = d.asked();
        assert!(a[0].contains("`speed`") && a[0].ends_with("five"), "{a:?}");
        // The agent's process goes, its session stays, and so does what it was told.
        d.acp.stop_and_wait(d.id).await;
        d.turn(told(message("six"), &two)).await;
        assert_eq!(d.asked(), ["resume new", "prompt new six"]);
        // Gone: said once.
        d.acp.prompt(d.id, told(message("seven"), &[])).unwrap();
        d.until(BlockStatus::Completed).await;
        let a = d.asked();
        assert!(
            a[0].contains("no dashboards are on") && a[0].ends_with("seven"),
            "{a:?}"
        );
        d.acp.prompt(d.id, told(message("eight"), &[])).unwrap();
        d.until(BlockStatus::Completed).await;
        assert_eq!(d.asked(), ["prompt new eight"]);
    }

    #[tokio::test]
    async fn the_models_an_agent_offers_are_reported() {
        let mut d = desk(false).await;
        std::fs::write(d.file("models"), "").unwrap();
        let seen = d.turn(message("hi")).await;
        let offered: Vec<_> = seen
            .iter()
            .filter_map(|e| match e {
                DaemonEvent::Models { harness, models } => Some((*harness, models)),
                _ => None,
            })
            .collect();
        assert_eq!(offered.len(), 1);
        assert_eq!(offered[0].0, HarnessKind::ClaudeCode);
        let ids: Vec<_> = offered[0]
            .1
            .iter()
            .map(|m| (m.id.as_str(), m.name.as_str()))
            .collect();
        assert_eq!(ids, [("m1", "One"), ("m2", "Two")]);
    }

    #[tokio::test]
    async fn what_the_agent_offers_is_reported_whole() {
        let mut d = desk(false).await;
        std::fs::write(d.file("commands"), "").unwrap();
        let seen = d.turn(message("hi")).await;
        let offered: Vec<_> = seen
            .iter()
            .filter_map(|e| match e {
                DaemonEvent::Commands { harness, commands } => Some((*harness, commands)),
                _ => None,
            })
            .collect();
        assert_eq!(offered.len(), 1);
        assert_eq!(offered[0].0, HarnessKind::ClaudeCode);
        let names: Vec<_> = offered[0].1.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["compact", "init"]);
        assert_eq!(offered[0].1[0].hint.as_deref(), Some("<what to keep>"));
    }

    #[tokio::test]
    async fn a_cleared_chat_gets_a_new_session_that_knows_nothing_before() {
        let mut d = desk(true).await;
        d.turn(message("one")).await;
        d.asked();
        d.cleared.store(true, std::sync::atomic::Ordering::SeqCst);
        d.acp.stop_and_wait(d.id).await;
        d.turn(message("two")).await;
        // No `resume`, no `fork`: new, and the agent is told what the Hub says.
        assert_eq!(
            d.asked(),
            [
                "new",
                "prompt new ALL\n\nThe user's message to you now:\n\ntwo"
            ]
        );
    }

    #[tokio::test]
    async fn agents_that_cannot_go_back_start_over() {
        let mut d = desk(false).await;
        let (one, two) = (message("one"), message("two"));
        d.turn(one.clone()).await;
        d.acp.prompt(d.id, two.clone()).unwrap();
        d.until(BlockStatus::Completed).await;
        d.asked();
        d.gone.lock().unwrap().insert(two.turn.unwrap());
        d.acp.stop_and_wait(d.id).await;
        d.turn(message("II")).await;
        let told = "prompt new ALL\n\nThe user's message to you now:\n\n";
        assert_eq!(d.asked(), ["new".to_owned(), format!("{told}II")]);

        // The agent has thrown its session away.
        std::fs::write(d.file("gone"), "").unwrap();
        d.acp.stop_and_wait(d.id).await;
        d.turn(message("III")).await;
        assert_eq!(
            d.asked(),
            ["resume new".to_owned(), "new".into(), format!("{told}III")]
        );
        let known = d.cache.agent_prompts(d.id, HarnessKind::ClaudeCode).await;
        assert_eq!(known.unwrap().len(), 1, "only what the new one was given");
    }

    #[tokio::test]
    async fn a_stopped_agent_ends_quietly() {
        let mut d = desk(true).await;
        d.start(message("WAIT")).await;
        while !matches!(d.events.recv().await, Some(DaemonEvent::Live { .. })) {}
        d.acp.stop_and_wait(d.id).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        let mut left = vec![];
        while let Ok(e) = d.events.try_recv() {
            // "Running" may arrive after the first live text when the machine is busy; it is no outcome.
            if !matches!(
                &e,
                DaemonEvent::BlockStatus {
                    status: BlockStatus::Running,
                    ..
                }
            ) {
                left.push(e);
            }
        }
        // What it had said, and no outcome.
        assert!(
            matches!(&left[..], [DaemonEvent::SessionEvent(event)]
                if matches!(event.0.payload, SessionPayload::AgentMsg { .. })),
            "{left:?}"
        );
    }

    #[test]
    fn what_the_agent_reads() {
        let m = |t: &str| UserMessage {
            event_id: SessionEventId::new(),
            text: t.into(),
            said: None,
            attachments: vec![],
        };
        let mut i = Input::new(vec![m("a"), m("b")]);
        assert_eq!(i.text(), "a\n\nb");
        assert_eq!(i.turn, Some(i.messages[1].event_id));
        i.missed = Some("MISSED".into());
        assert_eq!(
            i.text(),
            "MISSED\n\nThe user's message to you now:\n\na\n\nb"
        );
        assert_eq!(i.next().len(), 2);
        i.again = true;
        assert!(i.next().is_empty());
        i.messages.clear();
        assert!(i.text().starts_with("MISSED\n\nYou were interrupted"));
    }

    /// Also when its session is resumed, and when somebody else has started it.
    #[tokio::test]
    async fn an_agent_is_told_of_an_unfinished_merge() {
        let mut d = desk(false).await;
        let dir = d.dir.path().to_owned();
        let git = async |args: &[&str]| {
            let mut all = vec!["-c", "user.name=t", "-c", "user.email=t@t"];
            all.extend(["-c", "commit.gpgsign=false"]);
            all.extend(args);
            crate::runner::git::git(&dir, &all).await
        };
        let commit = async |text: &str| {
            std::fs::write(dir.join("f"), text).unwrap();
            git(&["add", "f"]).await.unwrap();
            git(&["commit", "-qm", text]).await.unwrap();
        };
        git(&["init", "-q", "-b", "main"]).await.unwrap();
        commit("base").await;
        git(&["checkout", "-qb", "feat"]).await.unwrap();
        commit("ours").await;
        git(&["checkout", "-q", "main"]).await.unwrap();
        commit("theirs").await;
        git(&["checkout", "-q", "feat"]).await.unwrap();

        d.turn(message("one")).await;
        let asked = d.asked().pop().unwrap();
        assert!(asked.ends_with("one"), "{asked}");
        git(&["merge", "main"]).await.unwrap_err();
        d.acp.prompt(d.id, message("two")).unwrap();
        d.until(BlockStatus::Completed).await;
        let asked = d.asked().pop().unwrap();
        let line = "two\n\n---\nFrom Turnout, not from the user: Git is in the middle of a merge";
        assert!(asked.contains(line), "{asked}");
        // That is how it has left the folder.
        d.acp.prompt(d.id, message("three")).unwrap();
        d.until(BlockStatus::Completed).await;
        assert_eq!(d.asked(), ["prompt new three"]);

        d.acp.stop_and_wait(d.id).await;
        d.turn(message("four")).await;
        let asked = d.asked();
        assert_eq!(asked[0], "resume new");
        assert!(
            asked[1].contains("four") && asked[1].contains("to be resolved: f."),
            "{asked:?}"
        );
    }
}
