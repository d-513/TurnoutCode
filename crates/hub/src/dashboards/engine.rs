//! Runs a function of a dashboard's `backend.js`: QuickJS in a helper process that can only ask.
//! Its questions about data are answered by [`super::store`] within the call's transaction, all
//! others by the caller's [`Host`].
//!
//! The helper is this program started again with [`HELPER_ARG`] ([`helper_if_asked`]). Both sides
//! send frames over its stdin and stdout, a length (u32, big endian) and JSON: the Hub a [`Start`],
//! then the helper [`Said`]s, and the Hub a `Result<Value, String>` for each [`Say::Ask`]. The script is
//! hostile and may own the helper, so nothing it says is believed: every limit that matters is
//! kept here, or by the system ([`lockdown`]). Those in [`helper`] only make better messages.

mod helper;
mod lockdown;

use super::store::{Data, Fault, Store};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::VecDeque,
    process::{ExitStatus, Stdio},
    time::{Duration, Instant},
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use turnout_protocol::{
    dashboards::{BACKEND, DashboardLogLine, MAX_ARGS_BYTES, MAX_RESULT_BYTES},
    now_ms,
};

pub use helper::helper_if_asked;

const HELPER_ARG: &str = "dashboard-backend";

/// All of a call, waiting for the [`Host`] included.
pub(super) const WALL: Duration = Duration::from_secs(30);
const CPU: Duration = Duration::from_secs(2);
/// How much of [`WALL`] the Hub may work for a call's questions about its data: a sixth, 5 s.
const DATA_SHARE: u32 = 6;
const MEMORY_BYTES: usize = 64 * 1024 * 1024;
const MAX_SOURCE_BYTES: usize = 1024 * 1024;
/// What one question may carry: a record, a prompt.
const MAX_ASK_BYTES: usize = 1024 * 1024;
/// What the [`Host`] may answer (`find` has its own limit).
const MAX_ANSWER_BYTES: usize = 8 * 1024 * 1024;
/// An ask or a result with a full log, every character of it escaped.
const MAX_SAID_BYTES: usize = 4 * 1024 * 1024;
const MAX_DATA_ASKS: u32 = 10_000;
const MAX_HOST_ASKS: u32 = 100;
/// Less than what serde_json reads (128), so that a value fits wherever it's put.
const MAX_DEPTH: usize = 100;
const LOG_LINES: usize = 200;
const LOG_LINE_CHARS: usize = 2000;
const ERROR_CHARS: usize = 4000;

/// A host function that isn't about data. The helper only asks; whoever implements [`Host`]
/// decides whether the dashboard's mode allows it.
#[derive(Clone, Debug, PartialEq)]
pub enum HostCall {
    ProjectChats,
    ProjectBranches,
    ProjectChecks,
    /// `chats.start(options)`
    StartChat(Value),
    /// `chats.message(id, text)`
    MessageChat {
        chat: String,
        text: String,
    },
    /// `fetch(url, options)`; answered with `{status, headers, text}`.
    Fetch {
        url: String,
        options: Value,
    },
}

#[async_trait::async_trait]
pub trait Host: Send + Sync {
    /// `Err` is thrown in the backend. Dropped halfway when the call runs out of time, and not
    /// undone when the call fails.
    async fn call(&self, call: HostCall) -> Result<Value, String>;
}

#[derive(Clone, Debug, PartialEq)]
pub struct Invocation {
    /// Text of `backend.js`.
    pub source: String,
    pub function: String,
    pub args: Vec<Value>,
    /// Run it only if no call with this id was committed before ([`Outcome::repeated`]).
    pub once: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Outcome {
    /// What it returned (`undefined` = null), or what it threw, or which limit it hit. Nothing it
    /// wrote is kept on `Err`.
    pub result: Result<Value, String>,
    pub log: Vec<DashboardLogLine>,
    /// It changed data.
    pub wrote: bool,
    /// It had run already and did not run again.
    pub repeated: bool,
}

/// How backends are run.
#[derive(Clone, Debug)]
pub enum Engine {
    /// The program to start as the helper: the Hub's own.
    Process(std::path::PathBuf),
    /// On a thread of this process: tests only, whose program is not the Hub.
    InProcess,
}

#[derive(Serialize, Deserialize)]
struct Start {
    source: String,
    function: String,
    args: Vec<Value>,
}

/// A frame of the helper.
#[derive(Serialize, Deserialize)]
struct Said {
    /// Written since the last frame.
    log: Vec<DashboardLogLine>,
    say: Say,
}

#[derive(Serialize, Deserialize)]
enum Say {
    Ask {
        name: String,
        args: Vec<Value>,
    },
    Done(Result<Value, String>),
    /// The helper couldn't lock itself in, and didn't run anything.
    Unsafe(String),
}

impl Engine {
    /// This program, for the Hub.
    pub fn this_program() -> std::io::Result<Self> {
        // Linux: also the right one after an update replaced the file.
        let own = std::path::PathBuf::from("/proc/self/exe");
        Ok(Self::Process(if cfg!(target_os = "linux") {
            own
        } else {
            std::env::current_exe()?
        }))
    }

    /// Run one call in one transaction. The caller makes sure a dashboard has one at a time. `Err`
    /// is Turnout's own failure, not the backend's.
    pub async fn run(
        &self,
        store: &Store,
        call: Invocation,
        host: &dyn Host,
    ) -> anyhow::Result<Outcome> {
        self.run_within(WALL, store, call, host).await
    }

    async fn run_within(
        &self,
        wall: Duration,
        store: &Store,
        call: Invocation,
        host: &dyn Host,
    ) -> anyhow::Result<Outcome> {
        let mut outcome = Outcome {
            result: Ok(Value::Null),
            log: Vec::new(),
            wrote: false,
            repeated: false,
        };
        let Invocation {
            source,
            function,
            args,
            once,
        } = call;
        if source.len() > MAX_SOURCE_BYTES {
            outcome.result = Err(format!(
                "{BACKEND} is {}",
                too_big(&source, MAX_SOURCE_BYTES)
            ));
            return Ok(outcome);
        }
        if let Err(e) = fits(&args, MAX_ARGS_BYTES) {
            outcome.result = Err(format!("the arguments are {e}"));
            return Ok(outcome);
        }

        let mut call = Call {
            started_at: now_ms(),
            deadline: Instant::now() + wall,
            log: VecDeque::new(),
            host,
        };
        let mut data = match store.begin(call.deadline, wall / DATA_SHARE).await {
            Ok(data) => data,
            Err(f) => return call.end(outcome, Err(f)),
        };
        if let Some(id) = &once {
            match data.ran(id).await {
                Ok(false) => {}
                Ok(true) => {
                    data.close().await;
                    outcome.repeated = true;
                    return Ok(outcome);
                }
                Err(f) => {
                    data.close().await;
                    return call.end(outcome, Err(f));
                }
            }
        }
        let mut helper = match Helper::start(self) {
            Ok(helper) => helper,
            Err(e) => {
                data.close().await;
                return Err(e);
            }
        };
        let start = Start {
            source,
            function,
            args,
        };
        let deadline = tokio::time::Instant::from_std(call.deadline);
        let talk = call.talk(&mut helper, &mut data, start);
        let result = tokio::time::timeout_at(deadline, talk)
            .await
            .unwrap_or_else(|_| Err(Fault::too_long()));
        helper.stop().await;
        let result = match result {
            Ok(value) => data.commit(once.as_deref()).await.map(|wrote| {
                outcome.wrote = wrote;
                value
            }),
            Err(f) => {
                data.close().await;
                Err(f)
            }
        };
        call.end(outcome, result)
    }
}

/// What a call keeps on the Hub's side.
struct Call<'a> {
    started_at: i64,
    deadline: Instant,
    log: VecDeque<DashboardLogLine>,
    host: &'a dyn Host,
}

impl Call<'_> {
    fn end(self, mut outcome: Outcome, result: Result<Value, Fault>) -> anyhow::Result<Outcome> {
        outcome.log = self.log.into();
        outcome.result = match result {
            Ok(v) => Ok(v),
            Err(Fault::Throw(why) | Fault::Stop(why)) => Err(why),
            Err(Fault::Ours(e)) => return Err(e),
        };
        Ok(outcome)
    }

    /// Answer the helper until it is done.
    async fn talk(
        &mut self,
        helper: &mut Helper,
        data: &mut Data,
        start: Start,
    ) -> Result<Value, Fault> {
        helper.tell(&start).await?;
        let (mut data_asks, mut host_asks) = (MAX_DATA_ASKS, MAX_HOST_ASKS);
        loop {
            let said = helper.hear().await?;
            for mut line in said.log {
                cut(&mut line.text, LOG_LINE_CHARS);
                // The clock may have been set back meanwhile.
                line.at = line
                    .at
                    .clamp(self.started_at, now_ms().max(self.started_at));
                if self.log.len() == LOG_LINES {
                    self.log.pop_front();
                }
                self.log.push_back(line);
            }
            let (name, args) = match said.say {
                Say::Ask { name, args } => (name, args),
                Say::Done(Ok(value)) => {
                    return match fits(&value, MAX_RESULT_BYTES) {
                        Ok(()) => Ok(value),
                        Err(e) => Err(Fault::Stop(format!("what it returned is {e}"))),
                    };
                }
                Say::Done(Err(mut why)) => {
                    cut(&mut why, ERROR_CHARS);
                    return Err(Fault::Throw(why));
                }
                Say::Unsafe(why) => {
                    return Err(Fault::Ours(anyhow::anyhow!(
                        "a dashboard's backend can't be locked in, so it doesn't run: {why}"
                    )));
                }
            };
            let op = name.strip_prefix("db.");
            let (left, max, what) = match op {
                Some(_) => (&mut data_asks, MAX_DATA_ASKS, "db"),
                None => (&mut host_asks, MAX_HOST_ASKS, "project, chats and fetch"),
            };
            *left = left.checked_sub(1).ok_or_else(|| {
                Fault::Stop(format!("used {what} more than {max} times in one call"))
            })?;
            let answer = match op {
                Some(op) => data.ask(op, args).await,
                None => self.ask_host(&name, args).await,
            };
            helper
                .tell(&match answer {
                    Ok(v) => Ok(v),
                    Err(Fault::Throw(why)) => Err(why),
                    Err(end) => return Err(end),
                })
                .await?;
        }
    }

    async fn ask_host(&self, name: &str, args: Vec<Value>) -> Result<Value, Fault> {
        let mut args = args.into_iter();
        let mut arg = || args.next().unwrap_or_default();
        let mut text = |what: &str| match arg() {
            Value::String(s) => Ok(s),
            _ => Err(Fault::Throw(format!("{what} must be a string"))),
        };
        let call = match name {
            "project.chats" => HostCall::ProjectChats,
            "project.branches" => HostCall::ProjectBranches,
            "project.checks" => HostCall::ProjectChecks,
            "chats.start" => HostCall::StartChat(arg()),
            "chats.message" => HostCall::MessageChat {
                chat: text("chats.message: the chat's id")?,
                text: text("chats.message: the text")?,
            },
            "fetch" => HostCall::Fetch {
                url: text("fetch: the address")?,
                options: arg(),
            },
            _ => return Err(Fault::Throw(format!("there is no {name}"))),
        };
        let answer = self.host.call(call).await.map_err(Fault::Throw)?;
        match fits(&answer, MAX_ANSWER_BYTES) {
            Ok(()) => Ok(answer),
            Err(e) => Err(Fault::Throw(format!("the answer of {name} is {e}"))),
        }
    }
}

/// A started helper. Dropped, it is killed, and reaped by tokio.
struct Helper {
    child: Option<tokio::process::Child>,
    input: Box<dyn AsyncWrite + Send + Unpin>,
    output: Box<dyn AsyncRead + Send + Unpin>,
}

impl Helper {
    fn start(engine: &Engine) -> anyhow::Result<Self> {
        match engine {
            Engine::Process(program) => {
                // Everything else the Hub has open is close-on-exec; the helper closes what isn't.
                let mut child = tokio::process::Command::new(program)
                    .arg(HELPER_ARG)
                    .env_clear()
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .kill_on_drop(true)
                    .spawn()
                    .map_err(|e| anyhow::anyhow!("starting {}: {e}", program.display()))?;
                Ok(Self {
                    input: Box::new(child.stdin.take().expect("piped")),
                    output: Box::new(child.stdout.take().expect("piped")),
                    child: Some(child),
                })
            }
            Engine::InProcess => {
                let (ours, theirs) = std::os::unix::net::UnixStream::pair()?;
                ours.set_nonblocking(true)?;
                let (output, input) = tokio::net::UnixStream::from_std(ours)?.into_split();
                let input_of_thread = theirs.try_clone()?;
                std::thread::Builder::new()
                    .stack_size(8 << 20)
                    .spawn(move || helper::serve(input_of_thread, theirs))?;
                Ok(Self {
                    child: None,
                    input: Box::new(input),
                    output: Box::new(output),
                })
            }
        }
    }

    async fn tell(&mut self, frame: &impl Serialize) -> Result<(), Fault> {
        let bytes = pack(frame).map_err(Fault::Ours)?;
        // An error means that it died: the next read finds that too, and why.
        let _ = self.input.write_all(&bytes).await;
        Ok(())
    }

    async fn hear(&mut self) -> Result<Said, Fault> {
        let nonsense = || Fault::Stop("its process said something that makes no sense".into());
        let mut len = [0; 4];
        if self.output.read_exact(&mut len).await.is_err() {
            return Err(self.died().await);
        }
        let len = u32::from_be_bytes(len) as usize;
        if len > MAX_SAID_BYTES {
            return Err(nonsense());
        }
        let mut frame = vec![0; len];
        if self.output.read_exact(&mut frame).await.is_err() {
            return Err(self.died().await);
        }
        serde_json::from_slice(&frame).map_err(|_| nonsense())
    }

    /// It closed its side before it was done.
    async fn died(&mut self) -> Fault {
        let status = match &mut self.child {
            Some(child) => child.wait().await.ok(),
            None => None,
        };
        Fault::Stop(why_died(status))
    }

    async fn stop(mut self) {
        if let Some(child) = &mut self.child {
            let _ = child.start_kill();
            let _ = child.wait().await;
        }
    }
}

fn why_died(status: Option<ExitStatus>) -> String {
    use std::os::unix::process::ExitStatusExt;
    match status.and_then(|s| s.signal()) {
        // A loop inside one of QuickJS's own functions, where only the system's limit counts.
        Some(libc::SIGXCPU) => out_of_cpu(),
        Some(libc::SIGABRT | libc::SIGKILL) => out_of_memory(),
        Some(s) => format!("its process crashed (signal {s})"),
        None => "its process ended early".into(),
    }
}

fn out_of_cpu() -> String {
    format!("used more than {} s of CPU", CPU.as_secs())
}

fn out_of_memory() -> String {
    format!("used more than {} MiB of memory", MEMORY_BYTES >> 20)
}

fn pack(frame: &impl Serialize) -> anyhow::Result<Vec<u8>> {
    let mut bytes = vec![0; 4];
    serde_json::to_writer(&mut bytes, frame)?;
    let len = u32::try_from(bytes.len() - 4)?;
    bytes[..4].copy_from_slice(&len.to_be_bytes());
    Ok(bytes)
}

fn too_big(json: &str, max: usize) -> String {
    format!(
        "{} KiB, at most {} KiB fit",
        json.len().div_ceil(1024),
        max >> 10
    )
}

/// Whether a value is small and flat enough to send on; if not, what is wrong with it.
fn fits<T: Serialize + Nested>(value: &T, max: usize) -> Result<(), String> {
    if !value.within(MAX_DEPTH) {
        return Err(format!("nested more than {MAX_DEPTH} levels deep"));
    }
    let json = serde_json::to_string(value).map_err(|e| e.to_string())?;
    if json.len() > max {
        return Err(too_big(&json, max));
    }
    Ok(())
}

trait Nested {
    fn within(&self, levels: usize) -> bool;
}

impl Nested for Value {
    fn within(&self, levels: usize) -> bool {
        match self {
            Value::Array(of) => of.within(levels),
            Value::Object(m) => levels > 0 && m.values().all(|v| v.within(levels - 1)),
            _ => true,
        }
    }
}

impl Nested for Vec<Value> {
    fn within(&self, levels: usize) -> bool {
        levels > 0 && self.iter().all(|v| v.within(levels - 1))
    }
}

fn cut(text: &mut String, chars: usize) {
    if let Some((at, _)) = text.char_indices().nth(chars) {
        text.truncate(at);
        text.push('…');
    }
}

#[cfg(test)]
mod tests;
