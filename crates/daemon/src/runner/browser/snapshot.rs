//! A page as text for the agent, from Chrome's accessibility trees (`Accessibility.getFullAXTree`,
//! one per frame, iframes included).
//!
//! [`build`] makes a [`Model`]: one line per thing that matters (role, name, states, form value,
//! text) in document order, with a ref (`e12`) on what can be acted on or looked at. Refs are
//! Turnout's own small numbers for a (page session, `backendDOMNodeId`) pair ([`Refs`]), so an
//! element keeps its ref for as long as it exists, across snapshots, diffs and frames.
//! [`render`] turns a model into text within a budget (what is in view first, or one part, only
//! controls, or the lines that contain a text); [`diff`] says what changed between two models, which
//! is what actions return instead of a whole new snapshot.

use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// The size a snapshot is cut at unless the agent asks for all of it.
pub const LIMIT: usize = 12 * 1024;
/// With `full`.
pub const FULL_LIMIT: usize = 400 * 1024;
/// A diff bigger than this is not worth it: the action returns a snapshot instead.
pub const DIFF_LIMIT: usize = 6 * 1024;

/// One frame's accessibility tree.
pub struct Frame {
    /// The CDP session the frame's nodes belong to (the page's, or an out-of-process iframe's).
    pub session: String,
    pub nodes: Vec<Value>,
    /// The `<iframe>` element it is shown in: its session and backend id. `None` = the page.
    pub owner: Option<(String, i64)>,
}

/// What `DOMSnapshot.captureSnapshot` told about one session.
#[derive(Default)]
pub struct Layout {
    /// Backend ids laid out inside the viewport; `None` = no idea, everything counts as in view.
    /// Frames inherit whether their `<iframe>` is in view.
    pub visible: Option<HashSet<i64>>,
    /// Elements that are clickable in practice (click listeners, `cursor: pointer` where it starts,
    /// `tabindex`), whatever their role.
    pub clickable: HashSet<i64>,
    /// Elements laid out inline (`display: inline`): their text runs on with the text around.
    pub inline: HashSet<i64>,
    /// Main-document bounding boxes by backend id (`[x, y, width, height]` in document CSS px).
    pub bounds: HashMap<i64, [f64; 4]>,
}

/// Refs handed out so far: the same element always gets the same one.
#[derive(Default)]
pub struct Refs {
    next: u32,
    by_node: HashMap<(String, i64), u32>,
    by_ref: HashMap<u32, (String, i64)>,
}

impl Refs {
    pub fn of(&mut self, session: &str, node: i64) -> u32 {
        if let Some(r) = self.by_node.get(&(session.to_owned(), node)) {
            return *r;
        }
        self.next += 1;
        let r = self.next;
        self.by_node.insert((session.to_owned(), node), r);
        self.by_ref.insert(r, (session.to_owned(), node));
        r
    }

    /// The session and backend id a ref names.
    pub fn get(&self, r: u32) -> Option<(String, i64)> {
        self.by_ref.get(&r).cloned()
    }

    /// A session ended: its refs name nothing any more.
    pub fn forget(&mut self, session: &str) {
        self.by_node.retain(|(s, _), _| s != session);
        self.by_ref.retain(|_, (s, _)| s != session);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Text of the page.
    Text,
    /// Something to act on: a control, a link, anything clickable.
    Control,
    Heading,
    /// Any other element.
    Element,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub depth: usize,
    /// Without the indentation.
    pub text: String,
    pub r: Option<u32>,
    pub kind: Kind,
    /// Laid out in the viewport (itself or something under it).
    pub in_view: bool,
    /// Text lines of one run of inline content share it, so they are one line.
    group: usize,
    /// A text line's text as the page has it; a link's `[text](e12)` while it can still become
    /// part of the text around it.
    raw: String,
    inline: bool,
}

impl Line {
    /// A line made elsewhere (a screen's tree, `runner/desktop/snapshot.rs`), for [`diff`].
    pub fn plain(depth: usize, text: String, r: Option<u32>, kind: Kind) -> Self {
        Self {
            depth,
            raw: text.clone(),
            text,
            r,
            kind,
            in_view: true,
            group: 0,
            inline: false,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Model {
    pub lines: Vec<Line>,
}

/// Roles that are only structure: their children are shown in their place unless they have a name.
const STRUCTURE: &[&str] = &[
    "generic",
    "none",
    "presentation",
    "RootWebArea",
    "WebArea",
    "Section",
    "div",
    "paragraph",
    "LayoutTable",
    "LayoutTableRow",
    "LayoutTableCell",
    "group",
    "Pre",
    "DescriptionList",
    "DescriptionListTerm",
    "DescriptionListDetail",
    "term",
    "definition",
    "Ruby",
    "SectionFooter",
    "SectionHeader",
    "sectionfooter",
    "sectionheader",
];

/// Inline formatting: structure whose text flows into the line around it.
const INLINE: &[&str] = &[
    "StaticText",
    "strong",
    "emphasis",
    "mark",
    "time",
    "superscript",
    "subscript",
    "Abbr",
    "abbr",
    "code",
    "LabelText",
    "insertion",
    "deletion",
    "RubyAnnotation",
];

/// Never shown, nor anything under them.
const HIDDEN: &[&str] = &["InlineTextBox", "LineBreak", "ListMarker"];

/// What an agent acts on.
const CONTROLS: &[&str] = &[
    "button",
    "link",
    "textbox",
    "searchbox",
    "checkbox",
    "radio",
    "combobox",
    "listbox",
    "option",
    "MenuListOption",
    "menuitem",
    "menuitemcheckbox",
    "menuitemradio",
    "tab",
    "switch",
    "slider",
    "spinbutton",
    "treeitem",
    "gridcell",
    "PopUpButton",
    "ToggleButton",
    "DisclosureTriangle",
    "summary",
];

/// Other roles worth a ref: to scope a snapshot to, scroll to or take a picture of.
const LOOKED_AT: &[&str] = &[
    "image",
    "img",
    "figure",
    "dialog",
    "alertdialog",
    "alert",
    "main",
    "navigation",
    "banner",
    "contentinfo",
    "complementary",
    "region",
    "form",
    "search",
    "article",
    "table",
    "grid",
    "treegrid",
    "tree",
    "list",
    "menu",
    "menubar",
    "toolbar",
    "tablist",
    "tabpanel",
    "Iframe",
    "IframePresentational",
    "Canvas",
    "video",
    "Audio",
];

/// Worth a line even when empty and unnamed.
const KEEP_EMPTY: &[&str] = &[
    "image",
    "img",
    "Iframe",
    "IframePresentational",
    "Canvas",
    "video",
    "Audio",
    "separator",
];

/// Their value says what is in them: what is under them is not shown again.
const LEAVES: &[&str] = &[
    "textbox",
    "searchbox",
    "spinbutton",
    "slider",
    "combobox",
    "PopUpButton",
    "progressbar",
    "meter",
    "image",
    "img",
];

/// States worth a word, with the word.
const STATES: &[(&str, &str)] = &[
    ("checked", "checked"),
    ("selected", "selected"),
    ("expanded", "expanded"),
    ("pressed", "pressed"),
    ("disabled", "disabled"),
    ("required", "required"),
    ("focused", "focused"),
    ("invalid", "invalid"),
    ("readonly", "read-only"),
    ("modal", "modal"),
];

/// The page's lines, all frames in place under their `<iframe>`. `frames`: the page's own first
/// (the one without an owner); a frame whose owner isn't in the tree is left out.
pub fn build(frames: &[Frame], layout: &HashMap<String, Layout>, refs: &mut Refs) -> Model {
    let trees: Vec<HashMap<&str, &Value>> = frames
        .iter()
        .map(|f| {
            f.nodes
                .iter()
                .filter_map(|n| Some((n["nodeId"].as_str()?, n)))
                .collect()
        })
        .collect();
    let mut inside: HashMap<(&str, i64), Vec<usize>> = HashMap::new();
    for (i, f) in frames.iter().enumerate() {
        if let Some((s, b)) = &f.owner {
            inside.entry((s.as_str(), *b)).or_default().push(i);
        }
    }
    let mut b = Builder {
        frames,
        trees,
        layout,
        inside,
        refs,
        lines: Vec::new(),
        groups: 0,
        below: HashMap::new(),
        elements: HashMap::new(),
    };
    if let Some(main) = frames.iter().position(|f| f.owner.is_none())
        && let Some(root) = b.root(main)
    {
        let place = Place {
            framed: false,
            around: true,
        };
        b.walk(main, root, 0, None, 0, place);
    }
    Model { lines: b.lines }
}

/// Where a node is, for whether it is in view.
#[derive(Clone, Copy)]
struct Place {
    /// In a frame: in view as its `<iframe>` is (frames have viewports of their own).
    framed: bool,
    /// Whether what it is in is in view.
    around: bool,
}

struct Builder<'a, 'r> {
    frames: &'a [Frame],
    trees: Vec<HashMap<&'a str, &'a Value>>,
    layout: &'a HashMap<String, Layout>,
    /// Frames shown in an `<iframe>` (session, backend id).
    inside: HashMap<(&'a str, i64), Vec<usize>>,
    refs: &'r mut Refs,
    lines: Vec<Line>,
    groups: usize,
    /// Per (frame, node): whether a control or a clickable is under it.
    below: HashMap<(usize, &'a str), bool>,
    /// Per (frame, node): whether an element line is under it.
    elements: HashMap<(usize, &'a str), bool>,
}

fn s<'a>(n: &'a Value, k: &str) -> &'a str {
    n[k]["value"].as_str().unwrap_or_default()
}

fn children(n: &Value) -> impl Iterator<Item = &str> {
    n["childIds"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
}

impl<'a> Builder<'a, '_> {
    fn root(&self, frame: usize) -> Option<&'a str> {
        self.frames[frame]
            .nodes
            .iter()
            .find(|n| n.get("parentId").is_none())
            .and_then(|n| n["nodeId"].as_str())
    }

    fn node(&self, frame: usize, id: &str) -> Option<&'a Value> {
        self.trees[frame].get(id).copied()
    }

    /// The frames shown in this node, with their roots.
    fn framed(&self, frame: usize, backend: Option<i64>) -> Vec<(usize, &'a str)> {
        let Some(b) = backend else { return Vec::new() };
        let session = self.frames[frame].session.as_str();
        self.inside
            .get(&(session, b))
            .into_iter()
            .flatten()
            .filter_map(|f| Some((*f, self.root(*f)?)))
            .collect()
    }

    fn clickable(&self, frame: usize, n: &Value) -> bool {
        let session = &self.frames[frame].session;
        n["backendDOMNodeId"].as_i64().is_some_and(|b| {
            self.layout
                .get(session)
                .is_some_and(|l| l.clickable.contains(&b))
        })
    }

    /// Whether a control or a clickable is under `id` (not counting itself).
    fn acts_below(&mut self, frame: usize, id: &'a str) -> bool {
        if let Some(v) = self.below.get(&(frame, id)) {
            return *v;
        }
        let Some(n) = self.node(frame, id) else {
            return false;
        };
        let mut any = false;
        let kids: Vec<(usize, &'a str)> = children(n)
            .map(|c| (frame, c))
            .chain(self.framed(frame, n["backendDOMNodeId"].as_i64()))
            .collect();
        for (f, c) in kids {
            let Some(k) = self.node(f, c) else { continue };
            if CONTROLS.contains(&s(k, "role")) || self.clickable(f, k) || self.acts_below(f, c) {
                any = true;
                break;
            }
        }
        self.below.insert((frame, id), any);
        any
    }

    /// Every text under a node, joined.
    fn text_of(&self, frame: usize, id: &str, out: &mut String) {
        let Some(n) = self.node(frame, id) else {
            return;
        };
        if HIDDEN.contains(&s(n, "role")) || out.len() > 300 {
            return;
        }
        if s(n, "role") == "StaticText" {
            let t = s(n, "name").trim();
            if !t.is_empty() {
                if !out.is_empty() {
                    out.push(' ');
                }
                out.push_str(t);
            }
            return;
        }
        for c in children(n) {
            self.text_of(frame, c, out);
        }
    }

    fn in_view(&self, frame: usize, n: &Value, place: Place) -> bool {
        if place.framed {
            return place.around;
        }
        let visible = self
            .layout
            .get(&self.frames[frame].session)
            .and_then(|l| l.visible.as_ref());
        match (visible, n["backendDOMNodeId"].as_i64()) {
            (None, _) => true,
            (Some(v), Some(b)) => v.contains(&b),
            // Text made by CSS has no node: it is where its element is.
            (Some(_), None) => place.around,
        }
    }

    fn laid_out_inline(&self, frame: usize, n: &Value) -> bool {
        let session = &self.frames[frame].session;
        n["backendDOMNodeId"].as_i64().is_some_and(|b| {
            self.layout
                .get(session)
                .is_some_and(|l| l.inline.contains(&b))
        })
    }

    /// Text, added to the line of the text (or link) before it when it runs on from there.
    fn text(&mut self, depth: usize, t: &str, in_view: bool, group: usize) {
        if let Some(last) = self.runs_on(depth, group, t.len()) {
            if last.inline {
                // `[Rust](e5) is a language`: the link is part of the text now.
                last.inline = false;
                last.kind = Kind::Text;
                last.r = None;
            }
            join(&mut last.raw, t);
            last.text = quote(&last.raw, TEXT_MAX);
            last.in_view |= in_view;
            return;
        }
        self.lines.push(Line {
            depth,
            text: quote(t, TEXT_MAX),
            r: None,
            kind: Kind::Text,
            in_view,
            group,
            raw: t.to_owned(),
            inline: false,
        });
    }

    /// The line before, if what comes is part of the same run of text.
    fn runs_on(&mut self, depth: usize, group: usize, more: usize) -> Option<&mut Line> {
        self.lines.last_mut().filter(|l| {
            (l.kind == Kind::Text || l.inline)
                && l.depth == depth
                && l.group == group
                && l.raw.len() + more < TEXT_RUN
        })
    }

    /// Returns whether the node or anything under it is in view.
    fn walk(
        &mut self,
        frame: usize,
        id: &'a str,
        depth: usize,
        parent_name: Option<&str>,
        group: usize,
        place: Place,
    ) -> bool {
        let label: String;
        let Some(n) = self.node(frame, id) else {
            return false;
        };
        let role = s(n, "role");
        if HIDDEN.contains(&role) {
            return false;
        }
        let own = self.in_view(frame, n, place);
        let name = s(n, "name").trim();
        let ignored = n["ignored"].as_bool().unwrap_or(false);
        if role == "StaticText" {
            let repeated = parent_name.is_some_and(|p| contains(p, name));
            if !ignored && !name.is_empty() && !repeated {
                let raw = n["name"]["value"].as_str().unwrap_or(name);
                self.text(depth, raw, own, group);
            }
            return own;
        }
        let backend = n["backendDOMNodeId"].as_i64();
        let control = CONTROLS.contains(&role);
        // Clickable in practice, though not by its role: only where nothing under it is, so a
        // page-wide click listener or a card around a link doesn't count.
        // (A label is clicked through its field.)
        let clicks = !control
            && !ignored
            && role != "LabelText"
            && self.clickable(frame, n)
            && !self.acts_below(frame, id);
        let outer = group;
        // A <span> or <i> in a sentence: its text is part of the sentence.
        let inline = INLINE.contains(&role)
            || (matches!(role, "generic" | "none")
                && name.is_empty()
                && self.laid_out_inline(frame, n));
        // An element that only says again what the one it is in says.
        let echo = !control
            && !clicks
            && !name.is_empty()
            && parent_name.is_some_and(|p| p.eq_ignore_ascii_case(name));
        let structure = (echo && !self.has_elements(frame, id))
            || !clicks
                && (ignored
                    || role.is_empty()
                    || role == "RootWebArea"
                    || inline
                    || (STRUCTURE.contains(&role) && name.is_empty()));
        let group = if inline {
            group
        } else {
            self.groups += 1;
            self.groups
        };
        let mut at = None;
        let mut name_shown = String::new();
        let mut depth_below = depth;
        let mut name_below = parent_name;
        let mut leaf = LEAVES.contains(&role);
        // A label's text is the name of its field, which says it.
        if role == "LabelText" {
            let mut t = String::new();
            self.text_of(frame, id, &mut t);
            label = t;
            name_below = Some(label.as_str());
        }
        if !structure {
            // A name made of what is in it is said by what is in it.
            let said_below = !control
                && role != "heading"
                && (echo || from_contents(n))
                && self.has_elements(frame, id);
            let mut name = if said_below {
                String::new()
            } else {
                name.to_owned()
            };
            if clicks && name.is_empty() && !self.has_elements(frame, id) {
                // `clickable "Add to cart"`: its text is its name, and nothing under it is shown.
                self.text_of(frame, id, &mut name);
                leaf = true;
            }
            let r = match (
                backend,
                clicks || control || role == "heading" || LOOKED_AT.contains(&role),
            ) {
                (Some(b), true) => Some(self.refs.of(&self.frames[frame].session, b)),
                _ => None,
            };
            let kind = if control || clicks {
                Kind::Control
            } else if role == "heading" {
                Kind::Heading
            } else {
                Kind::Element
            };
            let options = (role == "combobox" || role == "PopUpButton")
                .then(|| self.options(frame, id))
                .filter(|o| *o > 0);
            let text = describe(n, role, &name, clicks, options, r);
            name_shown = name.clone();
            // A plain link in running text is written into it: `see [the docs](e12) for`.
            let inline = match r {
                Some(r) if role == "link" && !name.is_empty() && !self.has_elements(frame, id) => {
                    let link = format!("[{}](e{r})", flat(&name));
                    (text == format!("link {} [e{r}]", quote(&name, 200))).then_some(link)
                }
                _ => None,
            };
            match inline {
                Some(link) if self.runs_on(depth, outer, link.len()).is_some() => {
                    let last = self.runs_on(depth, outer, link.len()).expect("just seen");
                    if last.inline {
                        last.inline = false;
                        last.kind = Kind::Text;
                        last.r = None;
                    }
                    if last
                        .raw
                        .ends_with(|c: char| c == ')' || c.is_alphanumeric())
                    {
                        last.raw.push(' ');
                    }
                    last.raw.push_str(&link);
                    last.text = quote(&last.raw, TEXT_MAX);
                    last.in_view |= own;
                    leaf = true;
                }
                _ => {
                    at = Some(self.lines.len());
                    self.lines.push(Line {
                        depth,
                        text,
                        r,
                        kind,
                        in_view: own,
                        group: outer,
                        inline: inline.is_some(),
                        raw: inline.unwrap_or_default(),
                    });
                }
            }
            depth_below = depth + 1;
            name_below = match (said_below, echo) {
                (false, _) => Some(s(n, "name").trim()),
                (true, true) => parent_name,
                (true, false) => None,
            };
        }
        let mut any = own;
        if !leaf {
            for c in children(n) {
                let place = Place {
                    around: own,
                    ..place
                };
                any |= self.walk(frame, c, depth_below, name_below, group, place);
            }
            for (f, root) in self.framed(frame, backend) {
                let place = Place {
                    framed: true,
                    around: own,
                };
                any |= self.walk(f, root, depth_below, None, group, place);
            }
        }
        if let Some(at) = at {
            self.lines[at].in_view = any;
            // A wrapper with nothing to say of its own (an empty list, a list item or cell
            // around one line) is left out.
            let plain = self.lines[at].kind == Kind::Element
                && self.lines[at].r.is_none()
                && name_shown.is_empty();
            match self.lines.len() - at - 1 {
                0 if plain
                    || (self.lines[at].kind == Kind::Element
                        && name_shown.is_empty()
                        && !KEEP_EMPTY.contains(&role)) =>
                {
                    self.lines.pop();
                }
                1 if plain => {
                    self.lines.remove(at);
                    self.lines[at].depth -= 1;
                }
                _ => {}
            }
        }
        any
    }

    /// Whether anything under a node would be a line of its own other than text.
    fn has_elements(&mut self, frame: usize, id: &'a str) -> bool {
        if let Some(v) = self.elements.get(&(frame, id)) {
            return *v;
        }
        let Some(n) = self.node(frame, id) else {
            return false;
        };
        let mut any = !self
            .framed(frame, n["backendDOMNodeId"].as_i64())
            .is_empty();
        for c in children(n) {
            if any {
                break;
            }
            let Some(k) = self.node(frame, c) else {
                continue;
            };
            let role = s(k, "role");
            let named = !s(k, "name").trim().is_empty();
            let line = role != "StaticText"
                && !HIDDEN.contains(&role)
                && !INLINE.contains(&role)
                && (named || !STRUCTURE.contains(&role))
                && !k["ignored"].as_bool().unwrap_or(false);
            any = line || self.has_elements(frame, c);
        }
        self.elements.insert((frame, id), any);
        any
    }

    /// The options of a `<select>`.
    fn options(&self, frame: usize, id: &str) -> usize {
        let Some(n) = self.node(frame, id) else {
            return 0;
        };
        children(n)
            .map(|c| match self.node(frame, c) {
                Some(k) if matches!(s(k, "role"), "MenuListOption" | "option") => 1,
                Some(_) => self.options(frame, c),
                None => 0,
            })
            .sum()
    }
}

/// `button "Save" disabled [e12]`
fn describe(
    n: &Value,
    role: &str,
    name: &str,
    clicks: bool,
    options: Option<usize>,
    r: Option<u32>,
) -> String {
    let mut l = match role {
        "generic" | "none" | "presentation" if clicks => "clickable".to_owned(),
        "MenuListOption" => "option".to_owned(),
        "PopUpButton" => "combobox".to_owned(),
        r if r.starts_with(|c: char| c.is_ascii_uppercase()) => {
            let mut c = r.chars();
            c.next()
                .map(|f| f.to_ascii_lowercase().to_string() + c.as_str())
                .unwrap_or_default()
        }
        r => r.to_owned(),
    };
    if !name.is_empty() {
        l.push(' ');
        l.push_str(&quote(name, 200));
    }
    let value = match &n["value"]["value"] {
        Value::String(v) => Some(v.clone()),
        Value::Number(v) => Some(v.to_string()),
        _ => None,
    };
    if let Some(v) = value.filter(|v| !v.trim().is_empty() && v.trim() != name) {
        l.push_str(&format!(" value={}", quote(&v, 200)));
    }
    for p in n["properties"].as_array().into_iter().flatten() {
        let (k, v) = (p["name"].as_str().unwrap_or_default(), &p["value"]["value"]);
        if k == "level" {
            if let (Some(level), "heading") = (v.as_i64(), role) {
                l.push_str(&format!(" level={level}"));
            }
            continue;
        }
        let Some((_, word)) = STATES.iter().find(|(s, _)| *s == k) else {
            continue;
        };
        // Where typing goes is worth saying; a clicked button keeping the focus is not.
        if k == "focused" && !LEAVES.contains(&role) {
            continue;
        }
        match v {
            Value::Bool(true) => l.push_str(&format!(" {word}")),
            Value::String(m) if m == "mixed" => l.push_str(&format!(" {word}=mixed")),
            Value::String(m) if m == "true" => l.push_str(&format!(" {word}")),
            _ => {}
        }
    }
    if clicks && !l.starts_with("clickable") {
        l.push_str(" clickable");
    }
    if let Some(o) = options {
        l.push_str(&format!(" options={o}"));
    }
    if let Some(r) = r {
        l.push_str(&format!(" [e{r}]"));
    }
    l
}

/// Whether a node's name is made of its contents (not a label or attribute of its own).
fn from_contents(n: &Value) -> bool {
    n["name"]["sources"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|s| s.get("value").is_some() && s["superseded"] != true)
        .is_some_and(|s| s["type"] == "contents")
}

fn contains(hay: &str, needle: &str) -> bool {
    hay.to_lowercase().contains(&needle.to_lowercase())
}

/// The most of one run of text on one line (more goes on the next).
const TEXT_RUN: usize = 1500;
/// The most of one text shown.
const TEXT_MAX: usize = 2000;

/// Text after text; two words that meet at an element's edge stay two words.
fn join(raw: &mut String, t: &str) {
    let edge = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
    if edge(raw.chars().last()) && edge(t.chars().next()) {
        raw.push(' ');
    }
    raw.push_str(t);
}

fn flat(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn quote(s: &str, max: usize) -> String {
    let flat = flat(s);
    let cut: String = flat.chars().take(max).collect();
    let more = if cut.len() < flat.len() { "…" } else { "" };
    format!("\"{}{more}\"", cut.replace('"', "\\\""))
}

/// The number a ref names: `e12` -> 12.
pub fn parse_ref(r: &str) -> Option<u32> {
    r.trim().strip_prefix('e')?.parse().ok()
}

/// What of a model to show.
#[derive(Clone, Copy, Debug, Default)]
pub struct View<'a> {
    /// Only this element and what is in it.
    pub scope: Option<u32>,
    /// Only controls and headings.
    pub interactive: bool,
    /// Only lines containing this (any case), with the elements they are in.
    pub find: Option<&'a str>,
    pub limit: usize,
}

/// A model as text within `view.limit`, with a note on what was left out and how to see it.
pub fn render(model: &Model, view: View) -> Result<String, String> {
    let lines = &model.lines;
    let (from, to, base) = match view.scope {
        None => (0, lines.len(), 0),
        Some(r) => {
            let at = lines
                .iter()
                .position(|l| l.r == Some(r))
                .ok_or_else(|| format!("e{r} is not on the page now. Take a new snapshot."))?;
            let d = lines[at].depth;
            let end = lines[at + 1..]
                .iter()
                .position(|l| l.depth <= d)
                .map_or(lines.len(), |p| at + 1 + p);
            (at, end, d)
        }
    };
    let part = &lines[from..to];
    // (depth, line) in the order shown.
    let mut picked: Vec<(usize, &Line)> = Vec::new();
    // Where what is out of view starts.
    let mut outside_at = None;
    if let Some(find) = view.find {
        let want = find.to_lowercase();
        let mut chain: Vec<usize> = Vec::new();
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
        let mut stack: Vec<usize> = Vec::new();
        let mut keep = |l: &'_ Line| -> Option<usize> {
            if !view.interactive {
                return Some(l.depth - base);
            }
            while stack.last().is_some_and(|d| *d >= l.depth) {
                stack.pop();
            }
            if !matches!(l.kind, Kind::Control | Kind::Heading) {
                return None;
            }
            let d = stack.len();
            stack.push(l.depth);
            Some(d)
        };
        let all: Vec<(usize, &Line)> = part
            .iter()
            .filter_map(|l| keep(l).map(|d| (d, l)))
            .collect();
        let inside = all.iter().filter(|(_, l)| l.in_view).count();
        if view.scope.is_none() && inside > 0 && inside < all.len() {
            picked.extend(all.iter().filter(|(_, l)| l.in_view));
            outside_at = Some(picked.len());
            picked.extend(all.iter().filter(|(_, l)| !l.in_view));
        } else {
            picked = all;
        }
    }
    let mut text = String::new();
    let mut left = 0;
    let mut left_bytes = 0;
    for (i, (d, l)) in picked.iter().enumerate() {
        let mut line = format!("{}{}", "  ".repeat(*d), l.text);
        if outside_at == Some(i) {
            line = format!("\nOutside the view (scroll to reach it):\n{line}");
        }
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
            Some(f) => format!("Nothing on the page contains {f:?}."),
            None => "(nothing on the page)".into(),
        };
    }
    if left > 0 {
        text.push_str(&format!(
            "\n(Cut at {} KB: {left} more lines, {} KB. To see them: browser_snapshot with \
             `find` (lines containing a text), `ref` (one part), `interactive` (controls only) \
             or `full`; or scroll there and take another.)",
            view.limit / 1024,
            left_bytes.div_ceil(1024),
        ));
    }
    Ok(text)
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Op {
    Same(usize, usize),
    Gone(usize),
    New(usize),
}

/// What changed from `old` to `new`, as text: `+` new lines, `-` lines gone (a gone element
/// counts what was in it), `~` an element that is still there but changed, each run under the
/// element it is in. `None` when the page changed so much that a snapshot says it better.
/// `Some("")` = nothing changed.
pub fn diff(old: &Model, new: &Model) -> Option<String> {
    let (a, b) = (&old.lines, &new.lines);
    let ops = myers(a, b, |x, y| x.depth == y.depth && x.text == y.text, 2000)?;
    let mut out = String::new();
    let mut i = 0;
    let mut new_lines = 0;
    while i < ops.len() {
        if matches!(ops[i], Op::Same(..)) {
            i += 1;
            continue;
        }
        let start = i;
        while i < ops.len() && !matches!(ops[i], Op::Same(..)) {
            i += 1;
        }
        let run = &ops[start..i];
        // Where it is: the element before the run, in the new page (or the old one).
        let min = run
            .iter()
            .map(|o| match o {
                Op::Gone(x) => a[*x].depth,
                Op::New(y) | Op::Same(_, y) => b[*y].depth,
            })
            .min()
            .unwrap_or(0);
        let before_new = ops[..start].iter().rev().find_map(|o| match o {
            Op::Same(_, y) | Op::New(y) => Some(*y),
            Op::Gone(_) => None,
        });
        let parent = before_new.and_then(|y| {
            b[..=y]
                .iter()
                .rev()
                .find(|l| l.depth < min && l.kind != Kind::Text)
        });
        let base = parent.map_or(0, |p| p.depth + 1);
        if !out.is_empty() {
            out.push('\n');
        }
        match parent {
            Some(p) => out.push_str(&format!("in {}:\n", p.text)),
            None => out.push_str("at the top:\n"),
        }
        let changed: HashSet<u32> = run
            .iter()
            .filter_map(|o| match o {
                Op::New(y) => b[*y].r,
                _ => None,
            })
            .filter(|r| {
                run.iter()
                    .any(|o| matches!(o, Op::Gone(x) if a[*x].r == Some(*r)))
            })
            .collect();
        // A gone element is one line, with what was in it counted.
        let mut gone_until: Option<usize> = None;
        let mut gone_inside = 0;
        let mut pending: Option<String> = None;
        let flush = |out: &mut String, pending: &mut Option<String>, inside: &mut usize| {
            if let Some(p) = pending.take() {
                out.push_str(&p);
                if *inside > 0 {
                    out.push_str(&format!(" (and {inside} lines in it)"));
                }
                out.push('\n');
            }
            *inside = 0;
        };
        for o in run {
            match o {
                Op::Gone(x) => {
                    let l = &a[*x];
                    if l.r.is_some_and(|r| changed.contains(&r)) {
                        continue;
                    }
                    if gone_until.is_some_and(|d| l.depth > d) {
                        gone_inside += 1;
                        continue;
                    }
                    flush(&mut out, &mut pending, &mut gone_inside);
                    gone_until = Some(l.depth);
                    let d = l.depth.saturating_sub(base);
                    pending = Some(format!("- {}{}", "  ".repeat(d), l.text));
                }
                Op::New(y) => {
                    flush(&mut out, &mut pending, &mut gone_inside);
                    gone_until = None;
                    let l = &b[*y];
                    let mark = if l.r.is_some_and(|r| changed.contains(&r)) {
                        '~'
                    } else {
                        new_lines += 1;
                        '+'
                    };
                    let d = l.depth.saturating_sub(base);
                    out.push_str(&format!("{mark} {}{}\n", "  ".repeat(d), l.text));
                }
                Op::Same(..) => {}
            }
        }
        flush(&mut out, &mut pending, &mut gone_inside);
        if out.len() > DIFF_LIMIT {
            return None;
        }
    }
    // Mostly a new page: a snapshot reads better.
    if new_lines > 20 && new_lines * 2 > b.len() {
        return None;
    }
    while out.ends_with('\n') {
        out.pop();
    }
    Some(out)
}

/// Myers' diff, with common ends first. `None` past `max` edits.
fn myers<T>(a: &[T], b: &[T], eq: impl Fn(&T, &T) -> bool, max: usize) -> Option<Vec<Op>> {
    let mut head = 0;
    while head < a.len() && head < b.len() && eq(&a[head], &b[head]) {
        head += 1;
    }
    let mut tail = 0;
    while tail < a.len() - head
        && tail < b.len() - head
        && eq(&a[a.len() - 1 - tail], &b[b.len() - 1 - tail])
    {
        tail += 1;
    }
    let (ma, mb) = (&a[head..a.len() - tail], &b[head..b.len() - tail]);
    let (n, m) = (ma.len() as isize, mb.len() as isize);
    let mut ops: Vec<Op> = (0..head).map(|i| Op::Same(i, i)).collect();
    let mut middle = Vec::new();
    if n > 0 || m > 0 {
        // v[k] for k in -d..=d, kept per d to walk back.
        let mut trace: Vec<Vec<isize>> = Vec::new();
        let mut v: Vec<isize> = vec![0; 3];
        let at = |v: &Vec<isize>, d: isize, k: isize| v[(k + d) as usize];
        let mut found = None;
        for d in 0..=(max as isize).min(n + m) {
            let mut next = vec![0; (2 * d + 1) as usize];
            for k in (-d..=d).step_by(2) {
                let prev = d - 1;
                let x = if d == 0 {
                    0
                } else if k == -d || (k != d && at(&v, prev, k - 1) < at(&v, prev, k + 1)) {
                    at(&v, prev, k + 1)
                } else {
                    at(&v, prev, k - 1) + 1
                };
                let mut x = x;
                let mut y = x - k;
                while x < n && y < m && eq(&ma[x as usize], &mb[y as usize]) {
                    x += 1;
                    y += 1;
                }
                next[(k + d) as usize] = x;
                if x >= n && y >= m {
                    found = Some(d);
                    break;
                }
            }
            trace.push(next.clone());
            v = next;
            if found.is_some() {
                break;
            }
        }
        let d_end = found?;
        let (mut x, mut y) = (n, m);
        for d in (1..=d_end).rev() {
            let v = &trace[(d - 1) as usize];
            let prev = d - 1;
            let k = x - y;
            let pk = if k == -d || (k != d && at(v, prev, k - 1) < at(v, prev, k + 1)) {
                k + 1
            } else {
                k - 1
            };
            let px = at(v, prev, pk);
            let py = px - pk;
            while x > px && y > py {
                x -= 1;
                y -= 1;
                middle.push(Op::Same(x as usize, y as usize));
            }
            if x == px {
                y -= 1;
                middle.push(Op::New(y as usize));
            } else {
                x -= 1;
                middle.push(Op::Gone(x as usize));
            }
        }
        while x > 0 && y > 0 {
            x -= 1;
            y -= 1;
            middle.push(Op::Same(x as usize, y as usize));
        }
        middle.reverse();
    }
    ops.extend(middle.into_iter().map(|o| match o {
        Op::Same(x, y) => Op::Same(x + head, y + head),
        Op::Gone(x) => Op::Gone(x + head),
        Op::New(y) => Op::New(y + head),
    }));
    let (ta, tb) = (a.len() - tail, b.len() - tail);
    ops.extend((0..tail).map(|i| Op::Same(ta + i, tb + i)));
    Some(ops)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn node(
        id: &str,
        parent: Option<&str>,
        role: &str,
        name: &str,
        kids: &[&str],
        b: i64,
    ) -> Value {
        let mut n = json!({
            "nodeId": id,
            "ignored": false,
            "role": {"type": "role", "value": role},
            "name": {"type": "computedString", "value": name},
            "childIds": kids,
            "backendDOMNodeId": b,
        });
        if let Some(p) = parent {
            n["parentId"] = p.into();
        }
        n
    }

    fn page() -> Vec<Value> {
        let mut input = node("5", Some("2"), "textbox", "Email", &["51"], 50);
        input["value"] = json!({"type": "string", "value": "a@b.c"});
        input["properties"] =
            json!([{"name": "required", "value": {"type": "boolean", "value": true}}]);
        let mut box_ = node("7", Some("2"), "checkbox", "Remember me", &[], 70);
        box_["properties"] =
            json!([{"name": "checked", "value": {"type": "tristate", "value": "true"}}]);
        let mut heading = node("3", Some("2"), "heading", "Sign in", &["31"], 30);
        heading["properties"] =
            json!([{"name": "level", "value": {"type": "integer", "value": 1}}]);
        let mut ignored = node("6", Some("2"), "generic", "", &["61"], 60);
        ignored["ignored"] = true.into();
        vec![
            node("1", None, "RootWebArea", "Sign in", &["2"], 1),
            node(
                "2",
                Some("1"),
                "generic",
                "",
                &["3", "4", "41", "42", "5", "6", "7", "8"],
                2,
            ),
            heading,
            node("31", Some("3"), "StaticText", "Sign in", &["32"], 31),
            node("32", Some("31"), "InlineTextBox", "Sign in", &[], 32),
            node(
                "4",
                Some("2"),
                "StaticText",
                "Welcome back, \"friend\" ",
                &[],
                40,
            ),
            node("41", Some("2"), "strong", "", &["411"], 41),
            node("411", Some("41"), "StaticText", "today", &[], 411),
            node("42", Some("2"), "ListMarker", "•", &[], 42),
            input,
            // The field's own text: its value says it already.
            node("51", Some("5"), "generic", "", &["52"], 51),
            node("52", Some("51"), "StaticText", "a@b.c", &[], 52),
            ignored,
            node("61", Some("6"), "button", "Go", &[], 61),
            box_,
            node("8", Some("2"), "link", "Forgot password?", &[], 80),
        ]
    }

    fn one(nodes: Vec<Value>) -> Vec<Frame> {
        vec![Frame {
            session: "S".into(),
            nodes,
            owner: None,
        }]
    }

    fn model(frames: &[Frame], layout: &HashMap<String, Layout>) -> (Model, Refs) {
        let mut refs = Refs::default();
        (build(frames, layout, &mut refs), refs)
    }

    fn all(m: &Model) -> String {
        render(
            m,
            View {
                limit: LIMIT,
                ..Default::default()
            },
        )
        .unwrap()
    }

    #[test]
    fn roles_names_values_states_and_small_stable_refs() {
        let (m, mut refs) = model(&one(page()), &HashMap::new());
        assert_eq!(
            all(&m),
            "heading \"Sign in\" level=1 [e1]\n\
             \"Welcome back, \\\"friend\\\" today\"\n\
             textbox \"Email\" value=\"a@b.c\" required [e2]\n\
             button \"Go\" [e3]\n\
             checkbox \"Remember me\" checked [e4]\n\
             link \"Forgot password?\" [e5]"
        );
        assert_eq!(refs.get(3), Some(("S".into(), 61)));
        // Built again, the same elements keep their refs.
        let again = build(&one(page()), &HashMap::new(), &mut refs);
        assert_eq!(again, m);
        refs.forget("S");
        assert_eq!(refs.get(3), None);
    }

    #[test]
    fn what_is_in_view_comes_first_without_stray_text() {
        let layout = HashMap::from([(
            "S".to_owned(),
            Layout {
                visible: Some([80, 70].into()),
                ..Default::default()
            },
        )]);
        let (m, _) = model(&one(page()), &layout);
        let t = all(&m);
        let (first, rest) = t.split_once("Outside the view").unwrap();
        assert!(
            first.starts_with("checkbox") && first.contains("link \"Forgot"),
            "{t}"
        );
        assert!(!first.contains("textbox"), "{first}");
        assert!(
            rest.contains("textbox") && rest.contains("heading"),
            "{rest}"
        );
        // The field's value is said once, on the field.
        assert_eq!(t.matches("a@b.c").count(), 1, "{t}");
    }

    #[test]
    fn clickables_without_a_role_get_a_ref_but_not_their_containers() {
        let nodes = vec![
            node("1", None, "RootWebArea", "", &["2"], 1),
            // A page-wide listener (React's root) around everything.
            node("2", Some("1"), "generic", "", &["3", "5", "7"], 2),
            node("3", Some("2"), "generic", "", &["4"], 3),
            node("4", Some("3"), "StaticText", "Add to cart", &[], 4),
            // A card that is clickable but has a link in it.
            node("5", Some("2"), "generic", "", &["6"], 5),
            node("6", Some("5"), "link", "Details", &[], 6),
            node("7", Some("2"), "listitem", "", &["8"], 7),
            node("8", Some("7"), "StaticText", "Row", &[], 8),
        ];
        let layout = HashMap::from([(
            "S".to_owned(),
            Layout {
                clickable: [2, 3, 5, 7].into(),
                ..Default::default()
            },
        )]);
        let (m, _) = model(&one(nodes), &layout);
        assert_eq!(
            all(&m),
            "clickable \"Add to cart\" [e1]\nlink \"Details\" [e2]\nlistitem \"Row\" clickable [e3]"
        );
    }

    #[test]
    fn frames_are_shown_in_their_iframe_with_refs_of_their_own() {
        let main = vec![
            node("1", None, "RootWebArea", "", &["2", "3"], 1),
            node("2", Some("1"), "Iframe", "Pay", &[], 20),
            node("3", Some("1"), "button", "Done", &[], 30),
        ];
        // Backend ids of another process may be the same numbers.
        let child = vec![
            node("1", None, "RootWebArea", "Card", &["2"], 1),
            node("2", Some("1"), "button", "Pay now", &[], 30),
        ];
        let frames = vec![
            Frame {
                session: "S".into(),
                nodes: main,
                owner: None,
            },
            Frame {
                session: "F".into(),
                nodes: child,
                owner: Some(("S".into(), 20)),
            },
        ];
        let layout = HashMap::from([(
            "S".to_owned(),
            Layout {
                visible: Some([20].into()),
                ..Default::default()
            },
        )]);
        let (m, refs) = model(&frames, &layout);
        assert_eq!(
            all(&m),
            "iframe \"Pay\" [e1]\n  button \"Pay now\" [e2]\n\nOutside the view (scroll to reach it):\nbutton \"Done\" [e3]"
        );
        assert_eq!(refs.get(2), Some(("F".into(), 30)));
        assert_eq!(refs.get(3), Some(("S".into(), 30)));
    }

    #[test]
    fn prose_is_one_line_with_its_links_and_wrappers_say_nothing() {
        let mut cell = node("20", Some("2"), "cell", "Rust MIT", &["21", "22"], 20);
        cell["name"]["sources"] = json!([{"type": "contents", "value": {"value": "Rust MIT"}}]);
        let nodes = vec![
            node("1", None, "RootWebArea", "", &["2", "3", "6", "9", "10"], 1),
            node("2", Some("1"), "row", "", &["20"], 2),
            cell,
            node("21", Some("20"), "StaticText", "Rust ", &[], 21),
            node("22", Some("20"), "link", "MIT", &["23"], 22),
            node("23", Some("22"), "StaticText", "MIT", &[], 23),
            // A paragraph: text, a link, a <span> laid out inline, text.
            node(
                "3",
                Some("1"),
                "paragraph",
                "",
                &["31", "32", "34", "36"],
                3,
            ),
            node("31", Some("3"), "StaticText", "Rust is a", &[], 31),
            node("32", Some("3"), "link", "language", &["33"], 32),
            node("33", Some("32"), "StaticText", "language", &[], 33),
            node("34", Some("3"), "generic", "", &["35"], 34),
            node("35", Some("34"), "StaticText", " that is", &[], 35),
            node("36", Some("3"), "StaticText", " fast.", &[], 36),
            // A labelled field: the label's text is the field's name.
            node("6", Some("1"), "LabelText", "", &["61", "62"], 6),
            node("61", Some("6"), "StaticText", "Email", &[], 61),
            node("62", Some("6"), "textbox", "Email", &[], 62),
            // An empty list, and a link with its picture.
            node("9", Some("1"), "list", "", &[], 9),
            node("10", Some("1"), "link", "Logo", &["11"], 10),
            node("11", Some("10"), "image", "Logo", &[], 11),
        ];
        let layout = HashMap::from([(
            "S".to_owned(),
            Layout {
                inline: [34].into(),
                ..Default::default()
            },
        )]);
        let (m, _) = model(&one(nodes), &layout);
        assert_eq!(
            all(&m),
            "\"Rust [MIT](e1)\"\n\
             \"Rust is a [language](e2) that is fast.\"\n\
             textbox \"Email\" [e3]\n\
             link \"Logo\" [e5]"
        );
    }

    #[test]
    fn selects_say_their_value_and_how_many_options() {
        let mut select = node("2", Some("1"), "combobox", "Country", &["3"], 2);
        select["value"] = json!({"type": "string", "value": "Poland"});
        let nodes = vec![
            node("1", None, "RootWebArea", "", &["2"], 1),
            select,
            node("3", Some("2"), "MenuListPopup", "", &["4", "5"], 3),
            node("4", Some("3"), "MenuListOption", "Poland", &[], 4),
            node("5", Some("3"), "MenuListOption", "Peru", &[], 5),
        ];
        let (m, _) = model(&one(nodes), &HashMap::new());
        assert_eq!(
            all(&m),
            "combobox \"Country\" value=\"Poland\" options=2 [e1]"
        );
    }

    #[test]
    fn views_scope_find_interactive_and_cut() {
        let (m, _) = model(&one(page()), &HashMap::new());
        let v = |scope, interactive, find| {
            render(
                &m,
                View {
                    scope,
                    interactive,
                    find,
                    limit: LIMIT,
                },
            )
        };
        assert_eq!(
            v(Some(4), false, None).unwrap(),
            "checkbox \"Remember me\" checked [e4]"
        );
        assert!(
            v(Some(99), false, None)
                .unwrap_err()
                .contains("not on the page")
        );
        let i = v(None, true, None).unwrap();
        assert!(!i.contains("Welcome") && i.contains("button \"Go\""), "{i}");
        assert_eq!(
            v(None, false, Some("FORGOT")).unwrap(),
            "link \"Forgot password?\" [e5]"
        );
        assert!(
            v(None, false, Some("zzz"))
                .unwrap()
                .contains("Nothing on the page")
        );

        let kids: Vec<String> = (0..2000).map(|i| format!("n{i}")).collect();
        let ids: Vec<&str> = kids.iter().map(String::as_str).collect();
        let mut nodes = vec![node("1", None, "RootWebArea", "", &ids, 1)];
        for (i, k) in kids.iter().enumerate() {
            let name = format!("Button number {i}");
            nodes.push(node(k, Some("1"), "button", &name, &[], i as i64 + 10));
        }
        let (big, _) = model(&one(nodes), &HashMap::new());
        let t = all(&big);
        assert!(t.len() < LIMIT + 400, "{}", t.len());
        assert!(t.contains("more lines") && t.contains("`find`"), "{t}");
    }

    fn lines(spec: &[(usize, &str, Option<u32>)]) -> Model {
        Model {
            lines: spec
                .iter()
                .map(|(d, t, r)| Line {
                    depth: *d,
                    text: t.to_string(),
                    r: *r,
                    kind: if t.starts_with('"') {
                        Kind::Text
                    } else {
                        Kind::Control
                    },
                    in_view: true,
                    group: 0,
                    raw: String::new(),
                    inline: false,
                })
                .collect(),
        }
    }

    #[test]
    fn diffs_say_what_came_went_and_changed_where() {
        let old = lines(&[
            (0, "main [e1]", Some(1)),
            (1, "button \"Add\" [e2]", Some(2)),
            (1, "list [e3]", Some(3)),
            (2, "\"one\"", None),
            (2, "\"two\"", None),
            (0, "link \"Home\" [e4]", Some(4)),
        ]);
        let new = lines(&[
            (0, "main [e1]", Some(1)),
            (1, "button \"Added\" disabled [e2]", Some(2)),
            (1, "dialog \"Cart\" [e5]", Some(5)),
            (2, "button \"Checkout\" [e6]", Some(6)),
            (0, "link \"Home\" [e4]", Some(4)),
        ]);
        assert_eq!(
            diff(&old, &new).unwrap(),
            "in main [e1]:\n\
             - list [e3] (and 2 lines in it)\n\
             ~ button \"Added\" disabled [e2]\n\
             + dialog \"Cart\" [e5]\n\
             +   button \"Checkout\" [e6]"
        );
        assert_eq!(diff(&new, &new).unwrap(), "");
        // A new page: better as a snapshot.
        let other: Vec<(usize, String, Option<u32>)> = (0..40)
            .map(|i| (0, format!("link \"{i}\""), None))
            .collect();
        let other: Vec<(usize, &str, Option<u32>)> =
            other.iter().map(|(d, t, r)| (*d, t.as_str(), *r)).collect();
        assert!(diff(&old, &lines(&other)).is_none());
    }

    #[test]
    fn myers_finds_the_shortest_edit() {
        let a: Vec<char> = "ABCABBA".chars().collect();
        let b: Vec<char> = "CBABAC".chars().collect();
        let ops = myers(&a, &b, |x, y| x == y, 100).unwrap();
        let edits = ops.iter().filter(|o| !matches!(o, Op::Same(..))).count();
        assert_eq!(edits, 5);
        let same: String = ops
            .iter()
            .filter_map(|o| match o {
                Op::Same(x, _) => Some(a[*x]),
                _ => None,
            })
            .collect();
        assert_eq!(same.len(), 4);
        assert!(myers(&a, &b, |x, y| x == y, 2).is_none());
        assert_eq!(myers(&a, &a, |x, y| x == y, 0).unwrap().len(), 7);
    }

    #[test]
    fn refs_parse() {
        assert_eq!(parse_ref("e12"), Some(12));
        assert_eq!(parse_ref("12"), None);
    }
}
