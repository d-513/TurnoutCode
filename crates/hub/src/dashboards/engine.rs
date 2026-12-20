//! Runs a function of a dashboard's `backend.js`: QuickJS in a helper process that can only ask.
//! Its questions about data are answered by [`super::store`] within the call's transaction, all
//! others by the caller's [`Host`].

use super::store::Store;
use serde_json::Value;
use turnout_protocol::dashboards::DashboardLogLine;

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
    /// `Err` is thrown in the backend.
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

impl Engine {
    /// Run one call in one transaction. The caller makes sure a dashboard has one at a time. `Err`
    /// is Turnout's own failure, not the backend's.
    pub async fn run(
        &self,
        _store: &Store,
        _call: Invocation,
        _host: &dyn Host,
    ) -> anyhow::Result<Outcome> {
        anyhow::bail!("dashboards can't run yet")
    }
}
