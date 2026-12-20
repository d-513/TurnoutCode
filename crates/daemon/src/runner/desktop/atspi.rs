//! The apps' accessibility trees (AT-SPI over D-Bus), read from outside the apps.
//!
//! The screen's session bus is also its accessibility bus (`AT_SPI_BUS_ADDRESS`), with
//! `at-spi2-registryd` on it. The daemon is `org.a11y.Bus` there too, saying a screen reader
//! runs (`org.a11y.Status`): Qt and Chromium build their trees only then.

use futures::future::join_all;
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use zbus::zvariant::{OwnedObjectPath, OwnedValue};

const REGISTRY: &str = "org.a11y.atspi.Registry";
const ROOT: &str = "/org/a11y/atspi/accessible/root";
const ACCESSIBLE: &str = "org.a11y.atspi.Accessible";
/// A tree never grows past this many nodes (a table of thousands of rows).
const MAX_NODES: usize = 4000;
const MAX_DEPTH: usize = 60;

/// AT-SPI states (bit numbers of `GetState`).
pub mod state {
    pub const ACTIVE: u32 = 1;
    pub const CHECKED: u32 = 4;
    pub const COLLAPSED: u32 = 5;
    pub const EDITABLE: u32 = 7;
    pub const ENABLED: u32 = 8;
    pub const EXPANDABLE: u32 = 9;
    pub const EXPANDED: u32 = 10;
    pub const FOCUSABLE: u32 = 11;
    pub const FOCUSED: u32 = 12;
    pub const MODAL: u32 = 16;
    pub const MULTI_LINE: u32 = 17;
    pub const PRESSED: u32 = 20;
    pub const SELECTED: u32 = 23;
    pub const SENSITIVE: u32 = 24;
    pub const SHOWING: u32 = 25;
    pub const VISIBLE: u32 = 30;
    pub const INDETERMINATE: u32 = 32;
    pub const REQUIRED: u32 = 33;
    pub const CHECKABLE: u32 = 41;
    pub const READ_ONLY: u32 = 43;
}

/// An object of an app: its bus name and path.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Obj {
    pub bus: String,
    pub path: String,
}

/// One accessible as read.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Node {
    pub obj: Option<Obj>,
    pub role: String,
    pub name: String,
    pub states: u64,
    /// What it holds: an entry's text, a slider's value.
    pub value: Option<String>,
    pub actions: Vec<String>,
    pub children: Vec<Node>,
}

impl Node {
    pub fn has(&self, s: u32) -> bool {
        self.states & (1 << s) != 0
    }
}

/// An app's window and its tree.
#[derive(Clone, Debug)]
pub struct AppWindow {
    pub pid: Option<u32>,
    pub app: String,
    pub root: Node,
}

/// The accessibility bus of a screen.
#[derive(Clone)]
pub struct A11y {
    conn: zbus::Connection,
}

struct Bus {
    address: String,
}

#[zbus::interface(name = "org.a11y.Bus")]
impl Bus {
    fn get_address(&self) -> String {
        self.address.clone()
    }
}

struct Status;

#[zbus::interface(name = "org.a11y.Status")]
impl Status {
    #[zbus(property)]
    fn is_enabled(&self) -> bool {
        true
    }
    #[zbus(property)]
    fn screen_reader_enabled(&self) -> bool {
        true
    }
}

#[derive(Deserialize, zbus::zvariant::Type)]
struct Child(String, OwnedObjectPath);

impl A11y {
    /// Connect to the screen's bus at `address` and be its `org.a11y.Bus`.
    pub async fn connect(address: &str) -> anyhow::Result<Self> {
        let conn = zbus::connection::Builder::address(address)?
            .name("org.a11y.Bus")?
            .serve_at(
                "/org/a11y/bus",
                Bus {
                    address: address.to_owned(),
                },
            )?
            .serve_at("/org/a11y/bus", Status)?
            .build()
            .await?;
        Ok(Self { conn })
    }

    async fn call<B, R>(&self, o: &Obj, iface: &str, method: &str, body: &B) -> anyhow::Result<R>
    where
        B: serde::Serialize + zbus::zvariant::DynamicType,
        R: for<'d> zbus::zvariant::DynamicDeserialize<'d>,
    {
        let reply = tokio::time::timeout(
            std::time::Duration::from_secs(3),
            self.conn.call_method(
                Some(o.bus.as_str()),
                o.path.as_str(),
                Some(iface),
                method,
                body,
            ),
        )
        .await
        .map_err(|_| anyhow::anyhow!("{} didn't answer {method}", o.bus))??;
        Ok(reply.body().deserialize()?)
    }

    async fn property(&self, o: &Obj, iface: &str, name: &str) -> anyhow::Result<OwnedValue> {
        self.call(o, "org.freedesktop.DBus.Properties", "Get", &(iface, name))
            .await
    }

    async fn children(&self, o: &Obj) -> anyhow::Result<Vec<Obj>> {
        let c: Vec<Child> = self.call(o, ACCESSIBLE, "GetChildren", &()).await?;
        Ok(c.into_iter()
            .map(|Child(bus, path)| Obj {
                bus,
                path: path.to_string(),
            })
            .filter(|o| o.path != "/org/a11y/atspi/null")
            .collect())
    }

    /// The pid of the process behind a bus name.
    async fn pid(&self, bus: &str) -> Option<u32> {
        let reply = self
            .conn
            .call_method(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                Some("org.freedesktop.DBus"),
                "GetConnectionUnixProcessID",
                &(bus,),
            )
            .await
            .ok()?;
        reply.body().deserialize().ok()
    }

    /// Every app's top-level windows (frames, dialogs) with their trees.
    pub async fn windows(&self) -> anyhow::Result<Vec<AppWindow>> {
        let root = Obj {
            bus: REGISTRY.into(),
            path: ROOT.into(),
        };
        let apps = self.children(&root).await?;
        let per_app = join_all(apps.into_iter().map(|app| async move {
            let pid = self.pid(&app.bus).await;
            let name: String = self
                .property(&app, ACCESSIBLE, "Name")
                .await
                .ok()
                .and_then(|v| String::try_from(v).ok())
                .unwrap_or_default();
            let tops = self.children(&app).await.unwrap_or_default();
            let mut out = vec![];
            let budget = AtomicUsize::new(MAX_NODES);
            for t in tops {
                let root = Box::pin(self.node(t, 0, &budget)).await;
                out.push(AppWindow {
                    pid,
                    app: name.clone(),
                    root,
                });
            }
            out
        }))
        .await;
        Ok(per_app.into_iter().flatten().collect())
    }

    /// One object and what is in it, while `budget` lasts.
    async fn node(&self, o: Obj, depth: usize, budget: &AtomicUsize) -> Node {
        let left = budget.fetch_sub(1, Ordering::Relaxed);
        let (role, name, states, kids, ifaces) = tokio::join!(
            self.call::<_, String>(&o, ACCESSIBLE, "GetRoleName", &()),
            self.property(&o, ACCESSIBLE, "Name"),
            self.call::<_, Vec<u32>>(&o, ACCESSIBLE, "GetState", &()),
            self.children(&o),
            self.call::<_, Vec<String>>(&o, ACCESSIBLE, "GetInterfaces", &()),
        );
        let ifaces = ifaces.unwrap_or_default();
        let has = |i: &str| ifaces.iter().any(|x| x == i);
        let states = states
            .map(|s| {
                s.first().copied().map_or(0, u64::from)
                    | s.get(1).copied().map_or(0, |h| u64::from(h) << 32)
            })
            .unwrap_or(0);
        let mut n = Node {
            role: role.unwrap_or_default(),
            name: name
                .ok()
                .and_then(|v| String::try_from(v).ok())
                .unwrap_or_default(),
            states,
            ..Default::default()
        };
        let shown = n.has(state::SHOWING) || depth == 0;
        if shown {
            let text = has("org.a11y.atspi.Text");
            let value = has("org.a11y.atspi.Value");
            let (v, actions) = tokio::join!(self.value(&o, &n, text, value), async {
                match has("org.a11y.atspi.Action") {
                    true => self.action_names(&o).await,
                    false => vec![],
                }
            });
            n.value = v;
            n.actions = actions;
        }
        let kids = kids.unwrap_or_default();
        if shown && depth < MAX_DEPTH && left > 1 {
            // Siblings are read together.
            n.children = join_all(
                kids.into_iter()
                    .map(|k| Box::pin(self.node(k, depth + 1, budget))),
            )
            .await;
        }
        n.obj = Some(o);
        n
    }

    /// An entry's text, or a slider's or spin button's value.
    async fn value(&self, o: &Obj, n: &Node, text: bool, value: bool) -> Option<String> {
        if text
            && (n.has(state::EDITABLE)
                || matches!(n.role.as_str(), "text" | "entry" | "password text"))
        {
            if n.role == "password text" {
                return None;
            }
            let t: Option<String> = self
                .call(o, "org.a11y.atspi.Text", "GetText", &(0i32, 2000i32))
                .await
                .ok();
            return t;
        }
        if value {
            let v = self
                .property(o, "org.a11y.atspi.Value", "CurrentValue")
                .await
                .ok()?;
            return f64::try_from(v).ok().map(|f| {
                if f.fract() == 0.0 {
                    format!("{f:.0}")
                } else {
                    format!("{f}")
                }
            });
        }
        None
    }

    async fn action_names(&self, o: &Obj) -> Vec<String> {
        let n: i32 = match self.property(o, "org.a11y.atspi.Action", "NActions").await {
            Ok(v) => i32::try_from(v).unwrap_or(0),
            Err(_) => return vec![],
        };
        join_all((0..n.min(8)).map(|i| async move {
            self.call::<_, String>(o, "org.a11y.atspi.Action", "GetName", &(i,))
                .await
                .unwrap_or_default()
        }))
        .await
    }

    /// Do the object's action (a button's click): `true` if it had one.
    pub async fn act(&self, o: &Obj, actions: &[String]) -> anyhow::Result<bool> {
        let Some(i) = pick_action(actions) else {
            return Ok(false);
        };
        let ok: bool = self
            .call(o, "org.a11y.atspi.Action", "DoAction", &(i as i32,))
            .await?;
        Ok(ok)
    }

    pub async fn focus(&self, o: &Obj) -> anyhow::Result<bool> {
        self.call(o, "org.a11y.atspi.Component", "GrabFocus", &())
            .await
    }

    /// Where it is inside its window: x, y, width, height.
    pub async fn extents(&self, o: &Obj) -> anyhow::Result<(i32, i32, i32, i32)> {
        // 1 = relative to the window: apps on Wayland don't know where they are on the screen.
        self.call(o, "org.a11y.atspi.Component", "GetExtents", &(1u32,))
            .await
    }

    /// Replace an editable text's contents.
    pub async fn set_text(&self, o: &Obj, text: &str) -> anyhow::Result<bool> {
        self.call(
            o,
            "org.a11y.atspi.EditableText",
            "SetTextContents",
            &(text,),
        )
        .await
    }

    /// Set a slider's or spin button's value.
    pub async fn set_value(&self, o: &Obj, v: f64) -> anyhow::Result<()> {
        let _: () = self
            .call(
                o,
                "org.freedesktop.DBus.Properties",
                "Set",
                &(
                    "org.a11y.atspi.Value",
                    "CurrentValue",
                    zbus::zvariant::Value::from(v),
                ),
            )
            .await?;
        Ok(())
    }

    /// Read an object again (after an action), without what is in it.
    pub async fn read(&self, o: &Obj) -> anyhow::Result<Node> {
        let budget = AtomicUsize::new(1);
        let mut n = Box::pin(self.node(o.clone(), MAX_DEPTH, &budget)).await;
        anyhow::ensure!(!n.role.is_empty(), "it is gone");
        n.children.clear();
        Ok(n)
    }
}

/// Which action a click means: click, press, activate, toggle, jump, else the first.
pub fn pick_action(actions: &[String]) -> Option<usize> {
    if actions.is_empty() {
        return None;
    }
    for want in ["click", "press", "activate", "toggle", "jump", "open"] {
        if let Some(i) = actions.iter().position(|a| a.eq_ignore_ascii_case(want)) {
            return Some(i);
        }
    }
    Some(0)
}

/// A window of sway and the tree that is it: same process, then the same title.
pub fn match_window<'a>(
    trees: &'a [AppWindow],
    pid: Option<u32>,
    title: &str,
) -> Option<&'a AppWindow> {
    let same_pid: Vec<&AppWindow> = trees
        .iter()
        .filter(|t| pid.is_some() && t.pid == pid)
        .collect();
    let by_title = |list: &[&'a AppWindow]| list.iter().copied().find(|t| t.root.name == title);
    by_title(&same_pid)
        .or_else(|| (same_pid.len() == 1).then(|| same_pid[0]))
        .or_else(|| {
            let all: Vec<&AppWindow> = trees.iter().collect();
            by_title(&all)
        })
        .or_else(|| {
            // A frame that is shown, of the same process, when titles differ (an app that
            // names its frame itself).
            same_pid
                .iter()
                .copied()
                .find(|t| t.root.has(state::SHOWING) || t.root.has(state::ACTIVE))
        })
}

/// Group trees by process, for `desktop_windows`.
pub fn by_pid(trees: &[AppWindow]) -> HashMap<u32, usize> {
    let mut m = HashMap::new();
    for t in trees {
        if let Some(p) = t.pid {
            *m.entry(p).or_default() += 1;
        }
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(pid: u32, name: &str, showing: bool) -> AppWindow {
        AppWindow {
            pid: Some(pid),
            app: "a".into(),
            root: Node {
                name: name.into(),
                role: "frame".into(),
                states: if showing { 1 << state::SHOWING } else { 0 },
                ..Default::default()
            },
        }
    }

    #[test]
    fn windows_match_by_process_then_title() {
        let trees = vec![w(1, "One", true), w(2, "Two", false), w(2, "Other", true)];
        assert_eq!(match_window(&trees, Some(1), "x").unwrap().root.name, "One");
        assert_eq!(
            match_window(&trees, Some(2), "Two").unwrap().root.name,
            "Two"
        );
        assert_eq!(
            match_window(&trees, Some(2), "nope").unwrap().root.name,
            "Other"
        );
        assert_eq!(match_window(&trees, None, "Two").unwrap().root.name, "Two");
        assert!(match_window(&trees, Some(9), "nope").is_none());
    }

    #[test]
    fn actions() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(pick_action(&a(&["activate", "click"])), Some(1));
        assert_eq!(pick_action(&a(&["Toggle"])), Some(0));
        assert_eq!(pick_action(&a(&["expand or contract"])), Some(0));
        assert_eq!(pick_action(&[]), None);
    }
}
