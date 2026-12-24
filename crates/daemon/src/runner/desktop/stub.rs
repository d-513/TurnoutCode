//! Non-Linux stub for a chat's screen (`runner/desktop/`): headless sway, Wayland, wayvnc and
//! AT-SPI2 only exist on Linux, so this keeps non-Linux builds free of Wayland/D-Bus dependencies.

use crate::hub_client::HubLink;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio_util::sync::CancellationToken;
use turnout_protocol::{desktop::DesktopState, ids::BlockId};

pub fn turned_off() -> bool {
    true
}

pub fn programs() -> Result<(), String> {
    Err("Linux only".into())
}

pub struct Desktops;

impl Desktops {
    pub fn new(
        _runtime_dir: &Path,
        _state_root: PathBuf,
        _link: HubLink,
        _ports: Weak<super::ports::Ports>,
        _shutdown: CancellationToken,
    ) -> Arc<Self> {
        Arc::new(Self)
    }

    pub fn available(&self) -> bool {
        false
    }

    pub fn describe(&self, _chat: BlockId) -> String {
        "Screen: only available on Linux, so there are no desktop_* tools.".into()
    }

    pub fn env(&self, _chat: BlockId) -> Vec<(String, String)> {
        vec![]
    }

    pub fn get(&self, _chat: BlockId) -> Option<Arc<Desktop>> {
        None
    }

    pub fn close(&self, _chat: BlockId) {}

    pub async fn report_all(&self) {}

    pub async fn view<W, R>(&self, _chat: BlockId, mut send: W, _recv: R) -> anyhow::Result<()>
    where
        W: AsyncWrite + Unpin + Send,
        R: AsyncRead + Unpin + Send,
    {
        let _ = send.shutdown().await;
        anyhow::bail!("the chat has no screen (only available on Linux)")
    }
}

pub struct Sway;

impl Sway {
    pub async fn run(&self, _cmd: &str) -> anyhow::Result<()> {
        anyhow::bail!("the chat has no screen (only available on Linux)")
    }
}

pub struct Desktop {
    pub sway: Sway,
}

impl Desktop {
    pub fn state(&self) -> DesktopState {
        DesktopState {
            width: 0,
            height: 0,
            scale: 1,
            windows: vec![],
            taken_over: false,
        }
    }

    pub async fn set_taken(&self, _taken: bool) {}

    pub fn touch(&self) {}
}

pub mod tools {
    use crate::runner::tools::Content;
    use serde_json::Value;
    use turnout_protocol::ids::BlockId;

    pub fn is_tool(name: &str) -> bool {
        name.starts_with("desktop_")
    }

    pub fn definitions() -> Vec<Value> {
        vec![]
    }

    impl crate::runner::Runner {
        pub async fn desktop_tool(
            &self,
            _chat: BlockId,
            _name: &str,
            _args: &Value,
        ) -> anyhow::Result<Vec<Content>> {
            anyhow::bail!("screens are only available on Linux")
        }
    }
}
