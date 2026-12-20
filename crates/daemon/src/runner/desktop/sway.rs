//! sway's IPC (the i3 protocol) on the screen's socket: its windows and commands for them.

use serde_json::Value;
use std::path::{Path, PathBuf};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const MAGIC: &[u8] = b"i3-ipc";
const RUN_COMMAND: u32 = 0;
const GET_TREE: u32 = 4;

/// A window on the screen.
#[derive(Clone, Debug, PartialEq)]
pub struct Window {
    pub id: i64,
    /// `app_id`, or the X11 class.
    pub app: String,
    pub title: String,
    pub pid: Option<u32>,
    /// Where it is on the screen, in screen pixels: x, y, width, height.
    pub rect: (i32, i32, i32, i32),
    pub focused: bool,
    /// An X11 window (through Xwayland).
    pub x11: bool,
}

#[derive(Clone, Debug)]
pub struct Ipc(PathBuf);

impl Ipc {
    pub fn new(socket: &Path) -> Self {
        Self(socket.to_owned())
    }

    async fn ask(&self, kind: u32, payload: &str) -> anyhow::Result<Value> {
        let mut s = tokio::net::UnixStream::connect(&self.0).await?;
        let mut msg = MAGIC.to_vec();
        msg.extend((payload.len() as u32).to_ne_bytes());
        msg.extend(kind.to_ne_bytes());
        msg.extend(payload.as_bytes());
        s.write_all(&msg).await?;
        let mut head = [0u8; 14];
        s.read_exact(&mut head).await?;
        anyhow::ensure!(&head[..6] == MAGIC, "sway answered something else");
        let len = u32::from_ne_bytes(head[6..10].try_into()?) as usize;
        anyhow::ensure!(len < 64 << 20, "sway's answer is too long");
        let mut body = vec![0; len];
        s.read_exact(&mut body).await?;
        Ok(serde_json::from_slice(&body)?)
    }

    /// The windows, in the order sway keeps them (floating ones last, topmost last).
    pub async fn windows(&self) -> anyhow::Result<Vec<Window>> {
        Ok(windows(&self.ask(GET_TREE, "").await?))
    }

    /// Run a sway command; its error if it failed.
    pub async fn run(&self, command: &str) -> anyhow::Result<()> {
        let v = self.ask(RUN_COMMAND, command).await?;
        for r in v.as_array().into_iter().flatten() {
            if r["success"] != true {
                anyhow::bail!(
                    "{}",
                    r["error"].as_str().unwrap_or("the window manager refused")
                );
            }
        }
        Ok(())
    }
}

/// The windows of a `get_tree` answer.
pub fn windows(tree: &Value) -> Vec<Window> {
    let mut out = vec![];
    walk(tree, &mut out);
    out
}

fn walk(n: &Value, out: &mut Vec<Window>) {
    let is_window = n["type"] == "con" || n["type"] == "floating_con";
    if is_window && (n["app_id"].is_string() || n["window"].is_number() || n["pid"].is_number()) {
        let r = &n["rect"];
        let int = |v: &Value| v.as_i64().unwrap_or(0) as i32;
        let x11 = n["shell"] == "xwayland";
        let app = n["app_id"]
            .as_str()
            .or_else(|| n["window_properties"]["class"].as_str())
            .unwrap_or_default();
        out.push(Window {
            id: n["id"].as_i64().unwrap_or(0),
            app: app.to_owned(),
            title: n["name"].as_str().unwrap_or_default().to_owned(),
            pid: n["pid"].as_u64().map(|p| p as u32),
            rect: (
                int(&r["x"]),
                int(&r["y"]),
                int(&r["width"]),
                int(&r["height"]),
            ),
            focused: n["focused"] == true,
            x11,
        });
    }
    // The scratchpad is not on the screen.
    if n["name"] == "__i3" {
        return;
    }
    for k in ["nodes", "floating_nodes"] {
        for c in n[k].as_array().into_iter().flatten() {
            walk(c, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn finds_windows_in_the_tree() {
        let tree = json!({
            "type": "root", "name": "root", "nodes": [
                {"type": "output", "name": "__i3", "nodes": [{"type": "workspace", "name": "__i3_scratch",
                    "floating_nodes": [{"type": "floating_con", "id": 99, "app_id": "hidden", "pid": 1, "rect": {}}]}]},
                {"type": "output", "name": "HEADLESS-1", "nodes": [{"type": "workspace", "name": "1", "nodes": [],
                    "floating_nodes": [
                        {"type": "floating_con", "id": 5, "name": "Widget Factory", "app_id": "gtk3-widget-factory",
                         "pid": 42, "focused": false, "shell": "xdg_shell",
                         "rect": {"x": 10, "y": 20, "width": 300, "height": 200}},
                        {"type": "floating_con", "id": 6, "name": "xterm", "app_id": null, "window": 4194,
                         "window_properties": {"class": "XTerm"}, "pid": 43, "focused": true, "shell": "xwayland",
                         "rect": {"x": 0, "y": 0, "width": 80, "height": 60}}
                    ]}]}
            ]
        });
        let w = windows(&tree);
        assert_eq!(w.len(), 2);
        assert_eq!(w[0].app, "gtk3-widget-factory");
        assert_eq!(w[0].rect, (10, 20, 300, 200));
        assert!(!w[0].x11);
        assert_eq!(w[1].app, "XTerm");
        assert!(w[1].x11 && w[1].focused);
    }
}
