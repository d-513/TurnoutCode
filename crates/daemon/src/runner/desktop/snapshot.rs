//! The screen as text: each window and its accessibility tree as lines with refs, like the
//! browser's snapshot, and what changed since the agent last saw it (the browser's `diff`).

use super::atspi::{AppWindow, Node, Obj, state};
use super::sway::Window;
use crate::runner::browser::snapshot::{Kind, Line, Model};
use std::collections::{HashMap, HashSet};

/// Refs `e<n>`: Turnout's own, per object, stable while it exists.
#[derive(Default)]
pub struct Refs {
    by_obj: HashMap<Obj, u32>,
    by_ref: HashMap<u32, Obj>,
    next: u32,
}

impl Refs {
    pub fn of(&mut self, o: &Obj) -> u32 {
        if let Some(r) = self.by_obj.get(o) {
            return *r;
        }
        self.next += 1;
        self.by_obj.insert(o.clone(), self.next);
        self.by_ref.insert(self.next, o.clone());
        self.next
    }

    pub fn get(&self, r: u32) -> Option<&Obj> {
        self.by_ref.get(&r)
    }

    /// Forget the objects of apps that are gone.
    pub fn keep_apps(&mut self, buses: &HashSet<String>) {
        self.by_obj.retain(|o, _| buses.contains(&o.bus));
        self.by_ref.retain(|_, o| buses.contains(&o.bus));
    }
}

/// What a ref is, for acting on it.
#[derive(Clone, Debug)]
pub struct Entry {
    pub obj: Obj,
    pub role: String,
    pub name: String,
    pub actions: Vec<String>,
    pub editable: bool,
    /// The window it is in (sway's id) and where that is on the screen.
    pub window: i64,
    pub origin: (i32, i32),
}

/// A snapshot: the lines, and what each ref is.
#[derive(Default)]
pub struct Snap {
    pub model: Model,
    pub entries: HashMap<u32, Entry>,
}

/// Roles that only hold others: shown through, unless they have a name.
const STRUCTURE: &[&str] = &[
    "filler",
    "panel",
    "unknown",
    "invalid",
    "redundant object",
    "section",
    "layered pane",
    "viewport",
    "scroll pane",
    "split pane",
    "glass pane",
    "root pane",
    "internal frame",
    "grouping",
    "generic",
    "box",
    "form",
    "document frame",
    "block quote",
    "paragraph",
    "static",
    "tool bar",
    "scroll bar",
    "separator",
];

/// Roles that only say something.
const TEXT: &[&str] = &["label", "static", "text", "paragraph", "caption", "heading"];

/// Roles to act on.
const CONTROLS: &[&str] = &[
    "push button",
    "button",
    "toggle button",
    "check box",
    "radio button",
    "text",
    "entry",
    "password text",
    "combo box",
    "menu item",
    "check menu item",
    "radio menu item",
    "menu",
    "link",
    "slider",
    "spin button",
    "page tab",
    "list item",
    "tree item",
    "table cell",
    "switch",
    "toggle switch",
    "icon",
    "push button menu",
    "editbar",
];

/// Lines of the windows (`all`: hidden objects too). `trees` belong to `windows` by
/// [`super::atspi::match_window`]; a window without one says so.
pub fn build(windows: &[(Window, Option<AppWindow>)], refs: &mut Refs, all: bool) -> Snap {
    let mut snap = Snap::default();
    for (w, tree) in windows {
        let mut head = format!("window {:?} ({}, id {})", w.title, w.app, w.id);
        if w.focused {
            head.push_str(" focused");
        }
        head.push_str(&format!(
            " at {},{} {}x{}",
            w.rect.0, w.rect.1, w.rect.2, w.rect.3
        ));
        snap.model
            .lines
            .push(Line::plain(0, head, None, Kind::Heading));
        let Some(tree) = tree else {
            let why = if w.x11 {
                "(no accessibility tree: an X11 app; work by coordinates with desktop_screenshot)"
            } else {
                "(no accessibility tree: a canvas, a game, or an app that doesn't publish one, like \
                 Electron/Chromium started without --force-renderer-accessibility; work by \
                 coordinates with desktop_screenshot)"
            };
            snap.model
                .lines
                .push(Line::plain(1, why.into(), None, Kind::Text));
            continue;
        };
        let mut b = Builder {
            snap: &mut snap,
            refs,
            all,
            window: w.id,
            origin: (w.rect.0, w.rect.1),
        };
        // The frame is the window line; its children follow.
        for c in &tree.root.children {
            b.node(c, 1, &tree.root.name);
        }
    }
    snap
}

struct Builder<'a> {
    snap: &'a mut Snap,
    refs: &'a mut Refs,
    all: bool,
    window: i64,
    origin: (i32, i32),
}

impl Builder<'_> {
    fn node(&mut self, n: &Node, depth: usize, parent_name: &str) {
        if !(self.all || n.has(state::SHOWING) || n.has(state::VISIBLE)) {
            return;
        }
        let role = n.role.as_str();
        let name = n.name.trim();
        let editable = n.has(state::EDITABLE) && !n.has(state::READ_ONLY);
        let control = CONTROLS.contains(&role) || editable;
        if STRUCTURE.contains(&role) && name.is_empty() && !control && n.actions.is_empty() {
            for c in &n.children {
                self.node(c, depth, parent_name);
            }
            return;
        }
        if TEXT.contains(&role) && !control && n.children.is_empty() {
            if !name.is_empty() && name != parent_name {
                let kind = if role == "heading" {
                    Kind::Heading
                } else {
                    Kind::Text
                };
                self.snap
                    .model
                    .lines
                    .push(Line::plain(depth, format!("{name:?}"), None, kind));
            }
            return;
        }
        let r = n.obj.as_ref().map(|o| self.refs.of(o));
        let mut line = role.to_owned();
        if !name.is_empty() {
            line.push_str(&format!(" {:?}", cut(name, 200)));
        }
        if let Some(r) = r {
            line.push_str(&format!(" [e{r}]"));
        }
        for w in states(n) {
            line.push(' ');
            line.push_str(w);
        }
        if let Some(v) = &n.value
            && !v.is_empty()
        {
            line.push_str(&format!(" value={:?}", cut(v, 300)));
        }
        let kind = if role == "heading" {
            Kind::Heading
        } else if control || !n.actions.is_empty() {
            Kind::Control
        } else {
            Kind::Element
        };
        self.snap
            .model
            .lines
            .push(Line::plain(depth, line, r, kind));
        if let (Some(r), Some(o)) = (r, &n.obj) {
            self.snap.entries.insert(
                r,
                Entry {
                    obj: o.clone(),
                    role: role.to_owned(),
                    name: name.to_owned(),
                    actions: n.actions.clone(),
                    editable,
                    window: self.window,
                    origin: self.origin,
                },
            );
        }
        for c in &n.children {
            self.node(c, depth + 1, name);
        }
    }
}

fn cut(s: &str, n: usize) -> String {
    match s.char_indices().nth(n) {
        Some((i, _)) => format!("{}…", &s[..i]),
        None => s.to_owned(),
    }
}

/// The states worth saying.
fn states(n: &Node) -> Vec<&'static str> {
    let mut out = vec![];
    let checkable = n.has(state::CHECKABLE)
        || matches!(
            n.role.as_str(),
            "check box"
                | "radio button"
                | "toggle button"
                | "check menu item"
                | "radio menu item"
                | "switch"
        );
    if n.has(state::FOCUSED) {
        out.push("focused");
    }
    if n.has(state::INDETERMINATE) && checkable {
        out.push("mixed");
    } else if n.has(state::CHECKED) || (n.has(state::PRESSED) && n.role == "toggle button") {
        out.push("checked");
    } else if checkable {
        out.push("unchecked");
    }
    if n.has(state::SELECTED) {
        out.push("selected");
    }
    if n.has(state::EXPANDABLE) {
        out.push(if n.has(state::EXPANDED) {
            "expanded"
        } else {
            "collapsed"
        });
    }
    if !n.has(state::SENSITIVE) && !n.has(state::ENABLED) {
        out.push("disabled");
    }
    if n.has(state::MODAL) {
        out.push("modal");
    }
    if n.has(state::REQUIRED) {
        out.push("required");
    }
    if n.has(state::READ_ONLY) && n.has(state::EDITABLE) {
        out.push("read-only");
    }
    out
}

/// What of a snapshot to show.
#[derive(Clone, Copy, Debug, Default)]
pub struct View<'a> {
    /// Only this ref and what is in it.
    pub scope: Option<u32>,
    pub interactive: bool,
    pub find: Option<&'a str>,
    pub limit: usize,
}

/// A model as text within `view.limit`, with a note on what was left out.
pub fn render(model: &Model, view: View) -> Result<String, String> {
    let lines = &model.lines;
    let (from, to, base) = match view.scope {
        None => (0, lines.len(), 0),
        Some(r) => {
            let at = lines
                .iter()
                .position(|l| l.r == Some(r))
                .ok_or_else(|| format!("e{r} is not on the screen now. Take a new snapshot."))?;
            let d = lines[at].depth;
            let end = lines[at + 1..]
                .iter()
                .position(|l| l.depth <= d)
                .map_or(lines.len(), |p| at + 1 + p);
            (at, end, d)
        }
    };
    let part = &lines[from..to];
    let mut picked: Vec<(usize, &Line)> = vec![];
    if let Some(find) = view.find {
        let want = find.to_lowercase();
        let mut chain: Vec<usize> = vec![];
        let mut shown = vec![false; part.len()];
        for (i, l) in part.iter().enumerate() {
            while chain.last().is_some_and(|c| part[*c].depth >= l.depth) {
                chain.pop();
            }
            if l.text.to_lowercase().contains(&want) {
                for c in chain.iter().copied().chain([i]) {
                    if !shown[c] {
                        shown[c] = true;
                        picked.push((part[c].depth - base, &part[c]));
                    }
                }
            }
            if l.kind != Kind::Text {
                chain.push(i);
            }
        }
    } else {
        let mut stack: Vec<usize> = vec![];
        for l in part {
            if !view.interactive {
                picked.push((l.depth - base, l));
                continue;
            }
            while stack.last().is_some_and(|d| *d >= l.depth) {
                stack.pop();
            }
            if matches!(l.kind, Kind::Control | Kind::Heading) {
                picked.push((stack.len(), l));
                stack.push(l.depth);
            }
        }
    }
    let mut text = String::new();
    let (mut left, mut left_bytes) = (0, 0);
    for (d, l) in &picked {
        let line = format!("{}{}", "  ".repeat(*d), l.text);
        if left > 0 || text.len() + line.len() + 1 > view.limit {
            left += 1;
            left_bytes += line.len() + 1;
            continue;
        }
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&line);
    }
    if text.is_empty() {
        text = match view.find {
            Some(f) => format!("Nothing on the screen contains {f:?}."),
            None => "(no windows on the screen)".into(),
        };
    }
    if left > 0 {
        text.push_str(&format!(
            "\n(Cut at {} KB: {left} more lines, {} KB. To see them: desktop_snapshot with \
             `find`, `ref`, `window`, `filter: interactive` or `full`.)",
            view.limit / 1024,
            left_bytes.div_ceil(1024),
        ));
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obj(p: &str) -> Option<Obj> {
        Some(Obj {
            bus: ":1.5".into(),
            path: p.into(),
        })
    }

    fn shown(role: &str, name: &str, extra: u64, children: Vec<Node>, p: &str) -> Node {
        Node {
            obj: obj(p),
            role: role.into(),
            name: name.into(),
            states: (1 << state::SHOWING) | (1 << state::SENSITIVE) | extra,
            children,
            ..Default::default()
        }
    }

    fn window() -> Window {
        Window {
            id: 7,
            app: "demo".into(),
            title: "Demo".into(),
            pid: Some(1),
            rect: (10, 20, 300, 200),
            focused: true,
            x11: false,
        }
    }

    fn tree(check: bool) -> AppWindow {
        let label = shown("label", "Save", 0, vec![], "/l");
        let root = shown(
            "frame",
            "Demo",
            0,
            vec![shown(
                "filler",
                "",
                0,
                vec![
                    shown("push button", "Save", 0, vec![label], "/b"),
                    shown(
                        "check box",
                        "Dark",
                        if check { 1 << state::CHECKED } else { 0 },
                        vec![],
                        "/c",
                    ),
                    shown("label", "Hello there", 0, vec![], "/t"),
                    Node {
                        role: "push button".into(),
                        name: "Hidden".into(),
                        obj: obj("/h"),
                        ..Default::default()
                    },
                ],
                "/f",
            )],
            "/w",
        );
        AppWindow {
            pid: Some(1),
            app: "demo".into(),
            root,
        }
    }

    #[test]
    fn windows_become_lines_with_refs() {
        let mut refs = Refs::default();
        let snap = build(&[(window(), Some(tree(false)))], &mut refs, false);
        let text = render(
            &snap.model,
            View {
                limit: 12 * 1024,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            text,
            "window \"Demo\" (demo, id 7) focused at 10,20 300x200\n  push button \"Save\" [e1]\n  check box \"Dark\" [e2] unchecked\n  \"Hello there\""
        );
        assert_eq!(snap.entries[&1].origin, (10, 20));
        assert_eq!(refs.get(2).unwrap().path, "/c");
        // Hidden ones with `all`.
        let all = build(&[(window(), Some(tree(false)))], &mut refs, true);
        assert!(all.model.lines.iter().any(|l| l.text.contains("Hidden")));
    }

    #[test]
    fn diffs_say_what_changed() {
        let mut refs = Refs::default();
        let a = build(&[(window(), Some(tree(false)))], &mut refs, false);
        let b = build(&[(window(), Some(tree(true)))], &mut refs, false);
        let d = crate::runner::browser::snapshot::diff(&a.model, &b.model).unwrap();
        assert!(d.contains("check box \"Dark\" [e2] checked"), "{d}");
        assert!(!d.contains("Save"), "{d}");
    }

    #[test]
    fn windows_without_trees_say_how() {
        let mut refs = Refs::default();
        let snap = build(&[(window(), None)], &mut refs, false);
        assert!(
            snap.model.lines[1]
                .text
                .contains("--force-renderer-accessibility")
        );
    }

    #[test]
    fn find_and_scope() {
        let mut refs = Refs::default();
        let snap = build(&[(window(), Some(tree(false)))], &mut refs, false);
        let v = |find, scope| View {
            find,
            scope,
            limit: 4096,
            interactive: false,
        };
        let found = render(&snap.model, v(Some("dark"), None)).unwrap();
        assert!(found.contains("Dark") && !found.contains("Save"), "{found}");
        let one = render(&snap.model, v(None, Some(1))).unwrap();
        assert_eq!(one, "push button \"Save\" [e1]");
        assert!(render(&snap.model, v(None, Some(99))).is_err());
    }
}
