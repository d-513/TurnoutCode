//! Non-Linux desktop CUA manager (macOS & others):
//! - **Isolated virtual screens** are Linux-only (macOS WindowServer enforces one cursor/focus per
//!   login session; use a Linux sandbox or Tart macOS VM for isolated screens).
//! - **Host / user session CUA** ([`super::host`]) IS supported natively on macOS via CoreGraphics
//!   `CGEvent`, `/usr/sbin/screencapture`, Accessibility (`AXUIElement`), and embedded RFB viewing.

use super::{DesktopStatusInfo, host, tool_defs};
use crate::hub_client::HubLink;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio_util::sync::CancellationToken;
use turnout_protocol::{
    desktop::{DesktopMode, DesktopState},
    ids::BlockId,
};

pub fn programs() -> Result<(), String> {
    Err("unsupported platform".into())
}

pub fn desktop_status() -> DesktopStatusInfo {
    let host_info = host::host_status();
    if super::turned_off() {
        return DesktopStatusInfo {
            available: false,
            backend: "none".into(),
            summary: "Turned off".into(),
            detail: "Virtual screens are disabled on this computer (TURNOUT_DESKTOP=off).".into(),
            host: host_info,
        };
    }
    if cfg!(target_os = "macos") {
        DesktopStatusInfo {
            available: false,
            backend: "none".into(),
            summary: "Linux / sandboxes only".into(),
            detail: "Isolated virtual screens run inside Linux sandboxes (Podman/Docker/Incus) or Tart macOS VMs. For direct macOS desktop automation, select Host session mode on a chat.".into(),
            host: host_info,
        }
    } else {
        DesktopStatusInfo {
            available: false,
            backend: "none".into(),
            summary: "Linux only".into(),
            detail: "Isolated virtual screens (headless Sway + WayVNC) are supported on Linux computers and Linux sandboxes.".into(),
            host: host_info,
        }
    }
}

pub struct Desktops {
    pub host: host::HostManager,
}

impl Desktops {
    pub fn new(
        _runtime_dir: &Path,
        _state_root: PathBuf,
        link: HubLink,
        _ports: Weak<crate::runner::ports::Ports>,
        shutdown: CancellationToken,
    ) -> Arc<Self> {
        let this = Arc::new(Self {
            host: host::HostManager::new(link),
        });
        let weak = Arc::downgrade(&this);
        tokio::spawn(async move {
            shutdown.cancelled().await;
            if let Some(this) = weak.upgrade() {
                this.host.shutdown_all().await;
            }
        });
        this
    }

    pub fn available(&self) -> bool {
        false
    }

    pub fn available_for(&self, mode: DesktopMode) -> bool {
        match mode {
            DesktopMode::Off | DesktopMode::Isolated => false,
            DesktopMode::Host => self.host.available(),
        }
    }

    pub fn unavailable_reason(&self) -> Option<String> {
        let info = desktop_status();
        Some(info.detail)
    }

    pub fn describe(&self, chat: BlockId, mode: DesktopMode) -> String {
        match mode {
            DesktopMode::Off => "Screen: disabled for this chat.".into(),
            DesktopMode::Isolated => {
                "Screen: isolated virtual screens are only available on Linux / sandboxes.".into()
            }
            DesktopMode::Host => self.host.describe(chat),
        }
    }

    pub fn env(&self, _chat: BlockId, mode: DesktopMode) -> Vec<(String, String)> {
        match mode {
            DesktopMode::Host => host::host_session_env(),
            DesktopMode::Off | DesktopMode::Isolated => vec![],
        }
    }

    pub fn gui_app_env(&self, _owner: BlockId) -> Vec<(String, String)> {
        vec![]
    }

    pub async fn get_or_start_app(
        &self,
        _owner: BlockId,
        _env: Vec<(String, String)>,
        _size: (u32, u32),
    ) -> anyhow::Result<Arc<Desktop>> {
        anyhow::bail!("{}", desktop_status().detail)
    }

    pub fn get(&self, _chat: BlockId) -> Option<Arc<Desktop>> {
        None
    }

    pub async fn take(
        &self,
        chat: BlockId,
        taken: bool,
        focus: Option<i64>,
    ) -> anyhow::Result<DesktopState> {
        let Some(h) = self.host.get(chat) else {
            anyhow::bail!("the chat has no screen");
        };
        if let Some(id) = focus {
            h.focus_window(id).await?;
        }
        h.set_taken(taken).await;
        h.touch();
        Ok(h.state())
    }

    pub fn close(&self, chat: BlockId) {
        self.host.close(chat);
    }

    pub async fn close_now(&self, chat: BlockId) {
        self.host.close(chat);
    }

    pub async fn report_all(&self) {
        self.host.report_all().await;
    }

    pub async fn view<W, R>(&self, chat: BlockId, mut send: W, recv: R) -> anyhow::Result<()>
    where
        W: AsyncWrite + Unpin + Send,
        R: AsyncRead + Unpin + Send,
    {
        if self.host.get(chat).is_some() {
            return self.host.view(chat, send, recv).await;
        }
        let _ = send.shutdown().await;
        anyhow::bail!("the chat has no screen")
    }
}

pub struct Desktop;

impl Desktop {
    pub fn state(&self) -> DesktopState {
        DesktopState {
            mode: DesktopMode::Off,
            width: 0,
            height: 0,
            scale: 1,
            windows: vec![],
            taken_over: false,
        }
    }
}

pub mod tools {
    use super::tool_defs;
    use crate::runner::tools::Content;
    use serde_json::Value;
    use turnout_protocol::{desktop::DesktopMode, ids::BlockId};

    pub fn is_tool(name: &str) -> bool {
        tool_defs::is_tool(name)
    }

    pub fn definitions() -> Vec<Value> {
        tool_defs::definitions()
    }

    impl crate::runner::Runner {
        pub async fn desktop_tool(
            &self,
            chat: BlockId,
            name: &str,
            args: &Value,
        ) -> anyhow::Result<Vec<Content>> {
            let mode = self.chat_desktop_mode(chat);
            if name == "desktop_close" {
                let had = self.desktops.host.get(chat).is_some();
                self.desktops.close(chat);
                return Ok(vec![Content::Text(
                    if had {
                        "Host desktop session released."
                    } else {
                        "There was no active screen session."
                    }
                    .into(),
                )]);
            }
            match mode {
                DesktopMode::Off => anyhow::bail!("Computer use is disabled for this chat."),
                DesktopMode::Isolated => anyhow::bail!(
                    "Isolated virtual screens are only available on Linux / sandboxes. Switch this chat to Host session mode to control this computer directly."
                ),
                DesktopMode::Host => {
                    self.working(chat)?;
                    let session = self.desktops.host.get_or_start(chat).await?;
                    let (content, shot) = session.call(name, args).await?;
                    if let Some(jpeg) = shot {
                        self.show_screenshot(chat, jpeg, "Host screen".into()).await;
                    }
                    Ok(content)
                }
            }
        }
    }
}
