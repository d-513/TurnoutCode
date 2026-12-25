//! The agent's `desktop_*` tools: definitions and what they do.
//!
//! As with the browser, context is what agents pay for: actions return one line and what changed
//! in the windows' trees since the agent last saw them ([`super::snapshot`]), never a screenshot
//! unless asked. Coordinates are the screen's pixels, which are a whole-screen screenshot's
//! (scaled back when a screenshot had to be made smaller).

use super::atspi::{self, A11y};
use super::snapshot::{self, Entry, Snap, View};
use super::sway::Window;
use super::{Desktop, HEADER, keys, wl};
use crate::runner::browser::snapshot::{Model, diff, parse_ref};
use crate::runner::tools::Content;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use turnout_protocol::ids::BlockId;

pub fn is_tool(name: &str) -> bool {
    name.starts_with("desktop_")
}

/// Screenshots for a model: the longest side and the most pixels.
const SHOT_SIDE: f64 = 1568.0;
const SHOT_PIXELS: f64 = 1_150_000.0;
const SNAPSHOT_LIMIT: usize = 12 * 1024;
const WAIT_MAX: Duration = Duration::from_secs(30);
/// How long an action's effects get before the result is read.
const SETTLE: Duration = Duration::from_millis(300);
const BATCH_MAX: usize = 20;

/// What the agent was last shown.
#[derive(Default)]
pub struct Seen {
    model: Option<Model>,
    /// What the refs of the last snapshot are.
    entries: HashMap<u32, Entry>,
}

/// What a call gives back. `shot`: a screenshot (JPEG) to show the user too.
pub struct Reply {
    pub content: Vec<Content>,
    pub shot: Option<Vec<u8>>,
}

impl Reply {
    fn text(t: impl Into<String>) -> Self {
        Self {
            content: vec![Content::Text(t.into())],
            shot: None,
        }
    }
}

pub fn definitions() -> Vec<Value> {
    let text = |d: &str| json!({"type": "string", "description": d});
    let flag = |d: &str| json!({"type": "boolean", "description": d});
    let int = |d: &str| json!({"type": "integer", "description": d});
    let num = |d: &str| json!({"type": "number", "description": d});
    let r = text("A ref like e12, from desktop_snapshot");
    let point = json!({"type": "array", "items": {"type": "number"}, "minItems": 2, "maxItems": 2, "description": "[x, y] in screen pixels"});
    let region = json!({"type": "array", "items": {"type": "integer"}, "minItems": 4, "maxItems": 4, "description": "[x, y, width, height] in screen pixels"});
    let mods = json!({"type": "array", "items": {"type": "string", "enum": ["ctrl", "shift", "alt", "super"]}, "description": "Modifiers held meanwhile"});
    let button = json!({"type": "string", "enum": ["left", "right", "middle"]});
    let tool = |name: &str, description: &str, props: Value, required: &[&str]| {
        json!({
            "name": name,
            "description": description,
            "inputSchema": {"type": "object", "properties": props, "required": required, "additionalProperties": false},
        })
    };
    let changes = "Returns what changed in the windows (+ new, - gone, ~ changed lines).";
    vec![
        tool(
            "desktop_windows",
            "This chat's own invisible screen (1280x800), where GUI apps you start from your terminal open (WAYLAND_DISPLAY is set; X11 apps need DISPLAY, said here). Starts the screen if it isn't running. Lists its windows: id, app, title, pid, size, focused, and whether its accessibility tree is readable.",
            json!({}),
            &[],
        ),
        tool(
            "desktop_snapshot",
            "The windows as text: every control with role, name, state, value and a ref (e12) for the other tools; cut at 12 KB. Read this before screenshots and act on refs. Apps that publish no tree (canvas, games, Electron without --force-renderer-accessibility) say so: use coordinates then.",
            json!({
                "window": int("Only this window (id from desktop_windows)"),
                "ref": r,
                "find": text("Only lines containing this text, with what they are in"),
                "filter": json!({"type": "string", "enum": ["interactive", "all"], "description": "interactive: only controls and headings; all: hidden objects too"}),
                "full": flag("Not cut at 12 KB"),
            }),
            &[],
        ),
        tool(
            "desktop_screenshot",
            "A JPEG of the screen, a window or a region; the user sees it in the chat too. x,y of the other tools are pixels of the whole-screen screenshot. desktop_snapshot is cheaper for reading.",
            json!({"window": int("Only this window"), "region": region}),
            &[],
        ),
        tool(
            "desktop_zoom",
            "A region at full resolution, scaled up, for small text and icons.",
            json!({"region": region}),
            &["region"],
        ),
        tool(
            "desktop_click",
            &format!(
                "Click a ref or a point. A ref with an action (a button, a check box) is pressed through accessibility, no pointer; with `pointer`, a right or a double click, the pointer clicks its centre. {changes}"
            ),
            json!({"ref": r, "x": num("Screen x"), "y": num("Screen y"), "button": button, "count": int("2 for a double click"), "modifiers": mods, "pointer": flag("Click with the pointer even if the ref has an action")}),
            &[],
        ),
        tool(
            "desktop_type",
            &format!(
                "Type text, any Unicode, into the focused element or the given ref (focused first). {changes}"
            ),
            json!({"text": text("What to type; \\n is Enter"), "ref": r, "clear": flag("Replace what is in the field"), "submit": flag("Press Enter afterwards")}),
            &["text"],
        ),
        tool(
            "desktop_key",
            &format!(
                "Press keys: ctrl+s, ctrl+shift+p, Return, Escape, Tab, alt+F4, Down, a single character. {changes}"
            ),
            json!({"keys": text("The key, modifiers joined by +"), "repeat": int("How many times (default 1)")}),
            &["keys"],
        ),
        tool(
            "desktop_set",
            &format!(
                "Set a control through accessibility and read it back: a text field's text, a slider's or spin button's number, a check box's or switch's true/false. {changes}"
            ),
            json!({"ref": r, "value": text("The text, number or true/false")}),
            &["ref", "value"],
        ),
        tool(
            "desktop_scroll",
            &format!(
                "Turn the wheel over a ref or a point (default: the screen's middle). {changes}"
            ),
            json!({"ref": r, "x": num("Screen x"), "y": num("Screen y"), "direction": json!({"type": "string", "enum": ["up", "down", "left", "right"]}), "amount": int("Wheel clicks (default 3)")}),
            &["direction"],
        ),
        tool(
            "desktop_drag",
            &format!("Press, move and release: drags, selections, canvas work. {changes}"),
            json!({"from": point.clone(), "to": point, "button": button.clone(), "modifiers": mods, "steps": int("Moves in between (default 12)")}),
            &["from", "to"],
        ),
        tool(
            "desktop_mouse",
            "One pointer event: move, down or up at a point (for what click and drag can't do).",
            json!({"action": json!({"type": "string", "enum": ["move", "down", "up"]}), "x": num("Screen x"), "y": num("Screen y"), "button": button}),
            &["action", "x", "y"],
        ),
        tool(
            "desktop_window",
            "Focus, move, resize, maximize (fill the screen) or close a window.",
            json!({"id": int("Window id from desktop_windows"), "action": json!({"type": "string", "enum": ["focus", "move", "resize", "maximize", "close"]}), "x": int("move: left edge"), "y": int("move: top edge"), "width": int("resize"), "height": int("resize")}),
            &["id", "action"],
        ),
        tool(
            "desktop_clipboard",
            "Read or write the screen's own clipboard (never the user's).",
            json!({"write": text("Text to put on it; leave out to read it")}),
            &[],
        ),
        tool(
            "desktop_wait",
            &format!(
                "Wait until the screen is idle (nothing changes for 250 ms), a text or window appears, a text is gone, or anything changes; 30 seconds at most. {changes}"
            ),
            json!({"for": json!({"type": "string", "enum": ["idle", "text", "window", "gone", "change"]}), "value": text("The text or window title (for text, window, gone)"), "timeout_ms": int("At most this long")}),
            &["for"],
        ),
        tool(
            "desktop_batch",
            "Up to 20 actions in a row (click, type, key, set, scroll, drag, mouse, window), stopping at the first that fails, then one observation: the changes (default), a screenshot or nothing.",
            json!({
                "steps": {"type": "array", "maxItems": BATCH_MAX, "items": {"type": "object", "description": "{\"tool\": \"click\", ...its arguments}"}},
                "observe": json!({"type": "string", "enum": ["diff", "screenshot", "none"]}),
            }),
            &["steps"],
        ),
        tool(
            "desktop_resize",
            "Change the screen's size: a phone-sized screen, or HiDPI with scale 2. Windows keep their size.",
            json!({"width": int("Pixels"), "height": int("Pixels"), "scale": int("1 or 2")}),
            &["width", "height"],
        ),
        tool(
            "desktop_close",
            "End this chat's screen and every app on it.",
            json!({}),
            &[],
        ),
    ]
}

impl crate::runner::Runner {
    /// A `desktop_*` tool. Screenshots are shown in the chat too.
    pub async fn desktop_tool(
        &self,
        chat: BlockId,
        name: &str,
        args: &Value,
    ) -> anyhow::Result<Vec<Content>> {
        if name == "desktop_close" {
            let had = self.desktops.get(chat).is_some();
            self.desktops.close(chat);
            return Ok(vec![Content::Text(
                if had {
                    "The screen is closed, with every app on it."
                } else {
                    "There was no screen."
                }
                .into(),
            )]);
        }
        self.working(chat)?;
        let d = self
            .desktops
            .get_or_start(chat, self.ports.env(chat))
            .await?;
        d.touch();
        let reply = call(&d, name, args).await?;
        d.touch();
        if let Some(jpeg) = reply.shot {
            self.show_screenshot(chat, jpeg, "Screen".into()).await;
        }
        Ok(reply.content)
    }
}

/// One tool on a screen that runs.
pub async fn call(d: &Arc<Desktop>, name: &str, args: &Value) -> anyhow::Result<Reply> {
    match name {
        "desktop_windows" => windows(d).await.map(Reply::text),
        "desktop_snapshot" => snapshot_tool(d, args).await.map(Reply::text),
        "desktop_screenshot" => screenshot(d, args).await,
        "desktop_zoom" => zoom(d, args).await,
        "desktop_resize" => {
            let (w, h) = (uint(args, "width")?, uint(args, "height")?);
            let scale = args["scale"].as_u64().unwrap_or(1) as u32;
            anyhow::ensure!(
                (320..=3840).contains(&w) && (240..=2400).contains(&h),
                "a size between 320x240 and 3840x2400"
            );
            anyhow::ensure!(matches!(scale, 1 | 2), "scale is 1 or 2");
            d.resize(w, h, scale).await?;
            Ok(Reply::text(format!(
                "The screen is {w}x{h} at scale {scale} now."
            )))
        }
        "desktop_clipboard" => clipboard(d, args).await.map(Reply::text),
        "desktop_wait" => wait(d, args).await.map(Reply::text),
        "desktop_batch" => batch(d, args).await,
        n => {
            let line = act(d, n.trim_start_matches("desktop_"), args).await?;
            Ok(Reply::text(observe(d, line).await))
        }
    }
}

fn uint(args: &Value, k: &str) -> anyhow::Result<u32> {
    args[k]
        .as_u64()
        .map(|v| v as u32)
        .ok_or_else(|| anyhow::anyhow!("{k} is missing"))
}

fn num(args: &Value, k: &str) -> Option<f64> {
    args[k].as_f64()
}

/// An action that changes something; one line on what it did.
async fn act(d: &Arc<Desktop>, name: &str, args: &Value) -> anyhow::Result<String> {
    d.wait_for_user().await?;
    match name {
        "click" => click(d, args).await,
        "type" => type_text(d, args).await,
        "key" => {
            let keys = args["keys"]
                .as_str()
                .ok_or_else(|| anyhow::anyhow!("keys is missing"))?
                .to_owned();
            let repeat = args["repeat"].as_u64().unwrap_or(1).clamp(1, 100);
            let chord = keys::chord(&keys)?;
            d.wl.run(move |c| {
                for _ in 0..repeat {
                    c.chord(&chord)?;
                }
                c.sync()
            })
            .await?;
            Ok(match repeat {
                1 => format!("Pressed {keys}."),
                n => format!("Pressed {keys} {n} times."),
            })
        }
        "set" => set(d, args).await,
        "scroll" => scroll(d, args).await,
        "drag" => drag(d, args).await,
        "mouse" => {
            let (x, y) = point(d, args)?;
            let button = button_of(args)?;
            let what = args["action"].as_str().unwrap_or_default().to_owned();
            let w = what.clone();
            d.wl.run(move |c| {
                c.move_to(x, y)?;
                match w.as_str() {
                    "down" => c.button(button, true)?,
                    "up" => c.button(button, false)?,
                    "move" => {}
                    o => anyhow::bail!("action {o:?}: move, down or up"),
                }
                c.sync()
            })
            .await?;
            Ok(format!("Mouse {what} at {x:.0},{y:.0}."))
        }
        "window" => window(d, args).await,
        n => anyhow::bail!("there is no tool desktop_{n}"),
    }
}

// ---- reading ----

/// The trees of the windows, when the screen has an accessibility registry.
async fn trees(d: &Desktop) -> Option<Vec<atspi::AppWindow>> {
    if !d.a11y {
        return None;
    }
    let bus = d.a11y().await.ok()?;
    match bus.windows().await {
        Ok(t) => Some(t),
        Err(e) => {
            tracing::debug!(error = %e, "reading accessibility trees failed");
            None
        }
    }
}

/// The windows (all, or `only`) with their trees, and a snapshot of them.
async fn snap(d: &Desktop, only: Option<i64>, all: bool) -> anyhow::Result<(Vec<Window>, Snap)> {
    let wins = d.refresh().await?;
    let wins: Vec<Window> = wins
        .into_iter()
        .filter(|w| only.is_none_or(|id| w.id == id))
        .collect();
    if let Some(id) = only {
        anyhow::ensure!(
            !wins.is_empty(),
            "there is no window {id} (see desktop_windows)"
        );
    }
    let trees = trees(d).await.unwrap_or_default();
    let pairs: Vec<(Window, Option<atspi::AppWindow>)> = wins
        .iter()
        .map(|w| {
            let t = atspi::match_window(&trees, w.pid, &w.title)
                .filter(|t| !t.root.children.is_empty())
                .cloned();
            (w.clone(), t)
        })
        .collect();
    let mut refs = d.refs.lock().unwrap();
    let s = snapshot::build(&pairs, &mut refs, all);
    Ok((wins, s))
}

async fn windows(d: &Desktop) -> anyhow::Result<String> {
    let wins = d.refresh().await?;
    let trees = trees(d).await;
    let bus = d.paths().bus_address();
    let mut out = String::new();
    let mut extra = vec![format!(
        "DBUS_SESSION_BUS_ADDRESS={bus} for Qt/Chromium trees or an isolated bus"
    )];
    if let Some(x) = &d.display {
        extra.insert(0, format!("X11 apps need DISPLAY={x}"));
    }
    out.push_str(&format!(
        "Screen {}x{}. Wayland apps open here by themselves; {}.\n",
        d.state().width,
        d.state().height,
        extra.join("; ")
    ));
    if wins.is_empty() {
        out.push_str(
            "No windows. Start your app from your terminal: it opens on this screen, not the user's.",
        );
        return Ok(out);
    }
    out.push_str(HEADER);
    for w in &wins {
        let tree = match (&trees, w.x11) {
            (_, true) => "no tree (X11)".to_owned(),
            (None, _) => "no tree (no accessibility registry on this node)".to_owned(),
            (Some(t), _) => match atspi::match_window(t, w.pid, &w.title) {
                Some(t) if !t.root.children.is_empty() => "tree readable".into(),
                _ => format!(
                    "no tree (start with DBUS_SESSION_BUS_ADDRESS={bus}; Electron/Chromium also need --force-renderer-accessibility)"
                ),
            },
        };
        out.push_str(&format!(
            "\nid {}: {} {:?}{}, {}x{} at {},{}{}, {}, {tree}",
            w.id,
            w.app,
            w.title,
            w.pid.map(|p| format!(", pid {p}")).unwrap_or_default(),
            w.rect.2,
            w.rect.3,
            w.rect.0,
            w.rect.1,
            if w.focused { ", focused" } else { "" },
            if w.x11 { "X11" } else { "Wayland" },
        ));
    }
    Ok(out)
}

async fn snapshot_tool(d: &Desktop, args: &Value) -> anyhow::Result<String> {
    let only = args["window"].as_i64();
    let filter = args["filter"].as_str().unwrap_or_default();
    let (wins, s) = snap(d, only, filter == "all").await?;
    let scope = match args["ref"].as_str() {
        Some(r) => Some(parse_ref(r).ok_or_else(|| anyhow::anyhow!("{r:?} is not a ref"))?),
        None => None,
    };
    let view = View {
        scope,
        interactive: filter == "interactive",
        find: args["find"].as_str().filter(|f| !f.is_empty()),
        limit: if args["full"] == true {
            usize::MAX
        } else {
            SNAPSHOT_LIMIT
        },
    };
    let text = snapshot::render(&s.model, view).map_err(|e| anyhow::anyhow!(e))?;
    if only.is_none() {
        remember(d, s);
    } else {
        d.seen.lock().unwrap().entries.extend(s.entries);
    }
    if wins.is_empty() {
        return Ok(
            "No windows on the screen. Start your app from your terminal: it opens here.".into(),
        );
    }
    Ok(format!("{HEADER}\n{text}"))
}

fn remember(d: &Desktop, s: Snap) {
    let mut seen = d.seen.lock().unwrap();
    seen.model = Some(s.model);
    seen.entries = s.entries;
}

/// `line`, then what changed since the agent last saw the windows.
async fn observe(d: &Desktop, line: String) -> String {
    tokio::time::sleep(SETTLE).await;
    let old = d.seen.lock().unwrap().model.clone();
    let Ok((wins, s)) = snap(d, None, false).await else {
        return line;
    };
    if wins.is_empty() {
        remember(d, s);
        return format!("{line}\nNo windows on the screen now.");
    }
    if !d.a11y {
        let list: Vec<String> = wins
            .iter()
            .map(|w| format!("{} {:?}", w.app, w.title))
            .collect();
        remember(d, s);
        return format!(
            "{line}\n{HEADER}\nWindows: {}. (No accessibility trees on this node: take a screenshot to see the result.)",
            list.join(", ")
        );
    }
    let text = match old.as_ref().and_then(|o| diff(o, &s.model)) {
        Some(t) if t.is_empty() => "Nothing changed in the windows.".to_owned(),
        Some(t) => t,
        None => snapshot::render(
            &s.model,
            View {
                limit: SNAPSHOT_LIMIT,
                ..Default::default()
            },
        )
        .unwrap_or_default(),
    };
    remember(d, s);
    format!("{line}\n{HEADER}\n{text}")
}

// ---- pictures ----

async fn shot(d: &Desktop) -> anyhow::Result<wl::Shot> {
    d.wl.run(|c| c.screenshot()).await
}

fn region_of(args: &Value, k: &str) -> anyhow::Result<Option<(u32, u32, u32, u32)>> {
    let Some(a) = args[k].as_array() else {
        return Ok(None);
    };
    let v: Vec<i64> = a.iter().filter_map(Value::as_i64).collect();
    anyhow::ensure!(
        v.len() == 4 && v[2] > 0 && v[3] > 0,
        "{k} is [x, y, width, height]"
    );
    Ok(Some((
        v[0].max(0) as u32,
        v[1].max(0) as u32,
        v[2] as u32,
        v[3] as u32,
    )))
}

/// Cut `r` out of a screenshot (clipped to it).
fn crop(s: &wl::Shot, r: (u32, u32, u32, u32)) -> anyhow::Result<image::RgbImage> {
    let img = image::RgbImage::from_raw(s.width, s.height, s.rgb.clone())
        .ok_or_else(|| anyhow::anyhow!("a broken screenshot"))?;
    let (x, y) = (r.0.min(s.width), r.1.min(s.height));
    let (w, h) = (r.2.min(s.width - x), r.3.min(s.height - y));
    anyhow::ensure!(w > 0 && h > 0, "that region is outside the screen");
    Ok(image::imageops::crop_imm(&img, x, y, w, h).to_image())
}

/// Shrunk to what models take; the factor it was shrunk by.
fn for_model(img: image::RgbImage) -> (image::RgbImage, f64) {
    let (w, h) = (f64::from(img.width()), f64::from(img.height()));
    let f = (SHOT_SIDE / w.max(h))
        .min((SHOT_PIXELS / (w * h)).sqrt())
        .min(1.0);
    if f >= 1.0 {
        return (img, 1.0);
    }
    let (nw, nh) = ((w * f).round() as u32, (h * f).round() as u32);
    let small = image::imageops::resize(&img, nw, nh, image::imageops::FilterType::Triangle);
    (small, f)
}

fn jpeg(img: &image::RgbImage) -> anyhow::Result<Vec<u8>> {
    let mut out = vec![];
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 80).encode(
        img.as_raw(),
        img.width(),
        img.height(),
        image::ExtendedColorType::Rgb8,
    )?;
    Ok(out)
}

async fn screenshot(d: &Desktop, args: &Value) -> anyhow::Result<Reply> {
    let s = shot(d).await?;
    let mut region = region_of(args, "region")?;
    let mut what = "The screen".to_owned();
    if let Some(id) = args["window"].as_i64() {
        let w = d
            .refresh()
            .await?
            .into_iter()
            .find(|w| w.id == id)
            .ok_or_else(|| anyhow::anyhow!("there is no window {id}"))?;
        let (x, y, ww, hh) = w.rect;
        region = Some((
            x.max(0) as u32,
            y.max(0) as u32,
            ww.max(1) as u32,
            hh.max(1) as u32,
        ));
        what = format!("Window {id} ({:?})", w.title);
    }
    let whole = region.is_none();
    let r = region.unwrap_or((0, 0, s.width, s.height));
    let img = crop(&s, r)?;
    let (img, f) = for_model(img);
    if whole {
        *d.shot_scale.lock().unwrap() = 1.0 / f;
    }
    let bytes = jpeg(&img)?;
    let mut line = format!(
        "{what}, {}x{} at {},{}",
        r.2.min(s.width),
        r.3.min(s.height),
        r.0,
        r.1
    );
    if f < 1.0 {
        line.push_str(&format!(
            ", shown at {:.0}%{}",
            f * 100.0,
            if whole {
                " (x,y you give the other tools are pixels of this picture)"
            } else {
                ""
            }
        ));
    }
    if !whole {
        line.push_str(". x,y of the other tools are screen pixels: add this region's corner");
    }
    Ok(Reply {
        content: vec![
            Content::Text(format!("{line}.\n{HEADER}")),
            Content::Jpeg(bytes.clone()),
        ],
        shot: Some(bytes),
    })
}

async fn zoom(d: &Desktop, args: &Value) -> anyhow::Result<Reply> {
    let r = region_of(args, "region")?.ok_or_else(|| anyhow::anyhow!("region is missing"))?;
    let s = shot(d).await?;
    let img = crop(&s, r)?;
    // Up to the size of a screenshot, at most 4 times.
    let f = (1280.0 / f64::from(img.width()))
        .min(800.0 / f64::from(img.height()))
        .clamp(1.0, 4.0);
    let img = image::imageops::resize(
        &img,
        (f64::from(img.width()) * f) as u32,
        (f64::from(img.height()) * f) as u32,
        image::imageops::FilterType::CatmullRom,
    );
    let bytes = jpeg(&img)?;
    Ok(Reply {
        content: vec![
            Content::Text(format!(
                "Region {}x{} at {},{}, {f:.1} times bigger.\n{HEADER}",
                r.2, r.3, r.0, r.1
            )),
            Content::Jpeg(bytes),
        ],
        shot: None,
    })
}

// ---- acting ----

/// A point from `x`,`y` (pixels of the last whole-screen screenshot).
fn point(d: &Desktop, args: &Value) -> anyhow::Result<(f64, f64)> {
    let (Some(x), Some(y)) = (num(args, "x"), num(args, "y")) else {
        anyhow::bail!("give a ref, or x and y");
    };
    let f = *d.shot_scale.lock().unwrap();
    Ok((x * f, y * f))
}

fn point_of(d: &Desktop, v: &Value, k: &str) -> anyhow::Result<(f64, f64)> {
    let a: Vec<f64> = v[k]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_f64).collect())
        .unwrap_or_default();
    anyhow::ensure!(a.len() == 2, "{k} is [x, y]");
    let f = *d.shot_scale.lock().unwrap();
    Ok((a[0] * f, a[1] * f))
}

fn button_of(args: &Value) -> anyhow::Result<u32> {
    Ok(match args["button"].as_str().unwrap_or("left") {
        "left" => wl::BTN_LEFT,
        "right" => wl::BTN_RIGHT,
        "middle" => wl::BTN_MIDDLE,
        b => anyhow::bail!("button {b:?}: left, right or middle"),
    })
}

fn mods_of(args: &Value) -> anyhow::Result<u32> {
    let mut m = 0;
    for v in args["modifiers"].as_array().into_iter().flatten() {
        m |= match v.as_str().unwrap_or_default() {
            "ctrl" => keys::CONTROL,
            "shift" => keys::SHIFT,
            "alt" => keys::ALT,
            "super" => keys::SUPER,
            o => anyhow::bail!("modifier {o:?}: ctrl, shift, alt or super"),
        };
    }
    Ok(m)
}

/// What a ref is now. A ref that is gone is refused before anything is sent.
async fn entry(d: &Desktop, args: &Value) -> anyhow::Result<Option<(u32, Entry)>> {
    let Some(r) = args["ref"].as_str() else {
        return Ok(None);
    };
    let n = parse_ref(r).ok_or_else(|| anyhow::anyhow!("{r:?} is not a ref"))?;
    let e = d
        .seen
        .lock()
        .unwrap()
        .entries
        .get(&n)
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("{r} is not in the last snapshot. Take a new one."))?;
    let bus = d.a11y().await?;
    if bus.read(&e.obj).await.is_err() {
        anyhow::bail!("{r} is gone from the screen. Take a new snapshot.");
    }
    Ok(Some((n, e)))
}

/// The screen point at the middle of a ref.
async fn centre(d: &Desktop, e: &Entry) -> anyhow::Result<(f64, f64)> {
    let bus = d.a11y().await?;
    let (x, y, w, h) = bus.extents(&e.obj).await?;
    anyhow::ensure!(w > 0 && h > 0, "it has no size on the screen (hidden?)");
    Ok((
        f64::from(e.origin.0 + x) + f64::from(w) / 2.0,
        f64::from(e.origin.1 + y) + f64::from(h) / 2.0,
    ))
}

async fn click_at(
    d: &Desktop,
    (x, y): (f64, f64),
    button: u32,
    count: u32,
    mods: u32,
) -> anyhow::Result<()> {
    d.wl.run(move |c| {
        c.move_to(x, y)?;
        if mods != 0 {
            c.hold(mods)?;
        }
        for _ in 0..count {
            c.button(button, true)?;
            c.button(button, false)?;
        }
        if mods != 0 {
            c.hold(0)?;
        }
        c.sync()
    })
    .await
}

async fn click(d: &Desktop, args: &Value) -> anyhow::Result<String> {
    let button = button_of(args)?;
    let count = args["count"].as_u64().unwrap_or(1).clamp(1, 3) as u32;
    let mods = mods_of(args)?;
    if let Some((n, e)) = entry(d, args).await? {
        let plain = button == wl::BTN_LEFT && count == 1 && mods == 0 && args["pointer"] != true;
        if plain && !e.actions.is_empty() {
            let bus = d.a11y().await?;
            if bus.act(&e.obj, &e.actions).await? {
                let a = atspi::pick_action(&e.actions).unwrap_or(0);
                return Ok(format!(
                    "Pressed e{n} ({} {:?}: {}).",
                    e.role, e.name, e.actions[a]
                ));
            }
        }
        let p = centre(d, &e).await?;
        click_at(d, p, button, count, mods).await?;
        return Ok(format!(
            "Clicked e{n} ({} {:?}) at {:.0},{:.0}.",
            e.role, e.name, p.0, p.1
        ));
    }
    let p = point(d, args)?;
    click_at(d, p, button, count, mods).await?;
    Ok(format!("Clicked at {:.0},{:.0}.", p.0, p.1))
}

async fn type_text(d: &Desktop, args: &Value) -> anyhow::Result<String> {
    let text = args["text"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("text is missing"))?
        .to_owned();
    let clear = args["clear"] == true;
    let mut into = String::new();
    if let Some((n, e)) = entry(d, args).await? {
        let bus = d.a11y().await?;
        if clear && e.editable {
            bus.set_text(&e.obj, "").await?;
        }
        if !bus.focus(&e.obj).await.unwrap_or(false) {
            let p = centre(d, &e).await?;
            click_at(d, p, wl::BTN_LEFT, 1, 0).await?;
        }
        if clear && !e.editable {
            select_all_and_delete(d).await?;
        }
        into = format!(" into e{n}");
    } else if clear {
        select_all_and_delete(d).await?;
    }
    let submit = args["submit"] == true;
    let t = text.clone();
    d.wl.run(move |c| {
        c.type_text(&t)?;
        if submit {
            c.chord(&keys::chord("Return")?)?;
        }
        c.sync()
    })
    .await?;
    Ok(format!(
        "Typed {} characters{into}{}.",
        text.chars().count(),
        if submit { " and pressed Enter" } else { "" }
    ))
}

async fn select_all_and_delete(d: &Desktop) -> anyhow::Result<()> {
    d.wl.run(|c| {
        c.chord(&keys::chord("ctrl+a")?)?;
        c.chord(&keys::chord("BackSpace")?)?;
        c.sync()
    })
    .await
}

async fn set(d: &Desktop, args: &Value) -> anyhow::Result<String> {
    let value = args["value"]
        .as_str()
        .map(str::to_owned)
        .or_else(|| args["value"].as_f64().map(|f| f.to_string()))
        .or_else(|| args["value"].as_bool().map(|b| b.to_string()))
        .ok_or_else(|| anyhow::anyhow!("value is missing"))?;
    let (n, e) = entry(d, args)
        .await?
        .ok_or_else(|| anyhow::anyhow!("ref is missing"))?;
    let bus = d.a11y().await?;
    let role = e.role.as_str();
    if e.editable {
        anyhow::ensure!(bus.set_text(&e.obj, &value).await?, "e{n} refused the text");
    } else if matches!(role, "slider" | "spin button" | "scroll bar") {
        let v: f64 = value
            .trim()
            .parse()
            .map_err(|_| anyhow::anyhow!("e{n} takes a number"))?;
        bus.set_value(&e.obj, v).await?;
    } else if matches!(
        role,
        "check box"
            | "toggle button"
            | "switch"
            | "toggle switch"
            | "check menu item"
            | "radio button"
    ) {
        let want = matches!(value.trim(), "true" | "on" | "yes" | "1" | "checked");
        let now = bus.read(&e.obj).await?;
        let is = now.has(atspi::state::CHECKED) || now.has(atspi::state::PRESSED);
        if is != want {
            anyhow::ensure!(
                bus.act(&e.obj, &e.actions).await?,
                "e{n} has no action to change it"
            );
        }
    } else {
        anyhow::bail!(
            "e{n} is a {role}: desktop_set sets text fields, sliders, spin buttons and check boxes. Click or type instead."
        );
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    let now = bus.read(&e.obj).await?;
    let is = if e.editable {
        format!("{:?}", now.value.unwrap_or_default())
    } else if now.has(atspi::state::CHECKABLE)
        || role.contains("check")
        || role.contains("toggle")
        || role.contains("switch")
        || role == "radio button"
    {
        (now.has(atspi::state::CHECKED) || now.has(atspi::state::PRESSED)).to_string()
    } else {
        now.value.unwrap_or_default()
    };
    Ok(format!("Set e{n} ({role} {:?}); it says {is} now.", e.name))
}

async fn scroll(d: &Desktop, args: &Value) -> anyhow::Result<String> {
    let amount = args["amount"].as_i64().unwrap_or(3).clamp(1, 50) as i32;
    let (dx, dy) = match args["direction"].as_str().unwrap_or("down") {
        "down" => (0, amount),
        "up" => (0, -amount),
        "right" => (amount, 0),
        "left" => (-amount, 0),
        o => anyhow::bail!("direction {o:?}: up, down, left or right"),
    };
    let p = match entry(d, args).await? {
        Some((_, e)) => centre(d, &e).await?,
        None if args["x"].is_number() => point(d, args)?,
        None => {
            let s = d.state();
            (
                f64::from(s.width / s.scale / 2),
                f64::from(s.height / s.scale / 2),
            )
        }
    };
    d.wl.run(move |c| {
        c.move_to(p.0, p.1)?;
        c.wheel(dx, dy)?;
        c.sync()
    })
    .await?;
    Ok(format!(
        "Scrolled {} by {amount} at {:.0},{:.0}.",
        args["direction"].as_str().unwrap_or("down"),
        p.0,
        p.1
    ))
}

async fn drag(d: &Desktop, args: &Value) -> anyhow::Result<String> {
    let from = point_of(d, args, "from")?;
    let to = point_of(d, args, "to")?;
    let button = button_of(args)?;
    let mods = mods_of(args)?;
    let steps = args["steps"].as_u64().unwrap_or(12).clamp(1, 100) as u32;
    d.wl.run(move |c| {
        c.move_to(from.0, from.1)?;
        if mods != 0 {
            c.hold(mods)?;
        }
        c.button(button, true)?;
        for i in 1..=steps {
            let t = f64::from(i) / f64::from(steps);
            c.move_to(from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t)?;
            std::thread::sleep(Duration::from_millis(8));
        }
        c.button(button, false)?;
        if mods != 0 {
            c.hold(0)?;
        }
        c.sync()
    })
    .await?;
    Ok(format!(
        "Dragged from {:.0},{:.0} to {:.0},{:.0}.",
        from.0, from.1, to.0, to.1
    ))
}

async fn window(d: &Desktop, args: &Value) -> anyhow::Result<String> {
    let id = args["id"]
        .as_i64()
        .ok_or_else(|| anyhow::anyhow!("id is missing"))?;
    let action = args["action"].as_str().unwrap_or_default();
    let w = d
        .refresh()
        .await?
        .into_iter()
        .find(|w| w.id == id)
        .ok_or_else(|| anyhow::anyhow!("there is no window {id} (see desktop_windows)"))?;
    let cmd = match action {
        "focus" => "focus".to_owned(),
        "close" => "kill".to_owned(),
        "maximize" => "floating disable, fullscreen enable".to_owned(),
        "move" => format!(
            "floating enable, fullscreen disable, move position {} {}",
            args["x"].as_i64().unwrap_or(0),
            args["y"].as_i64().unwrap_or(0)
        ),
        "resize" => format!(
            "floating enable, fullscreen disable, resize set {} {}",
            uint(args, "width")?,
            uint(args, "height")?
        ),
        o => anyhow::bail!("action {o:?}: focus, move, resize, maximize or close"),
    };
    d.sway.run(&format!("[con_id={id}] {cmd}")).await?;
    Ok(format!("Window {id} ({:?}): {action}.", w.title))
}

async fn clipboard(d: &Desktop, args: &Value) -> anyhow::Result<String> {
    if let Some(t) = args["write"].as_str() {
        let t = t.to_owned();
        let n = t.chars().count();
        d.wl.run(move |c| c.set_clipboard(t)).await?;
        return Ok(format!("The screen's clipboard holds {n} characters now."));
    }
    let read = d.wl.run(|c| c.clipboard()).await?;
    let text = match read {
        Err(own) if own.is_empty() => return Ok("The clipboard holds no text.".into()),
        Err(own) => own,
        Ok(None) => return Ok("The clipboard is empty.".into()),
        Ok(Some(fd)) => {
            let mut f = tokio::fs::File::from_std(std::fs::File::from(fd));
            let mut buf = vec![];
            let read = tokio::time::timeout(
                Duration::from_secs(5),
                tokio::io::AsyncReadExt::read_to_end(
                    &mut tokio::io::AsyncReadExt::take(&mut f, 1 << 20),
                    &mut buf,
                ),
            )
            .await;
            anyhow::ensure!(
                read.is_ok(),
                "the app that owns the clipboard didn't answer"
            );
            String::from_utf8_lossy(&buf).into_owned()
        }
    };
    Ok(format!("{HEADER}\n{text}"))
}

/// A cheap picture's fingerprint, to see whether anything changed.
async fn fingerprint(d: &Desktop) -> anyhow::Result<blake3::Hash> {
    let s = shot(d).await?;
    Ok(blake3::hash(&s.rgb))
}

async fn wait(d: &Desktop, args: &Value) -> anyhow::Result<String> {
    let kind = args["for"].as_str().unwrap_or("idle").to_owned();
    let value = args["value"].as_str().unwrap_or_default().to_lowercase();
    let limit = args["timeout_ms"]
        .as_u64()
        .map_or(WAIT_MAX, Duration::from_millis)
        .min(WAIT_MAX);
    anyhow::ensure!(
        !matches!(kind.as_str(), "text" | "window" | "gone") || !value.is_empty(),
        "{kind} needs a value"
    );
    let start = Instant::now();
    let first = fingerprint(d).await?;
    let mut last = first;
    let mut still_since = Instant::now();
    let met = loop {
        tokio::time::sleep(Duration::from_millis(125)).await;
        let met = match kind.as_str() {
            "idle" | "change" => {
                let now = fingerprint(d).await?;
                if now != last {
                    last = now;
                    still_since = Instant::now();
                }
                match kind.as_str() {
                    "idle" => still_since.elapsed() >= Duration::from_millis(250),
                    _ => now != first,
                }
            }
            "window" => d.refresh().await?.iter().any(|w| {
                w.title.to_lowercase().contains(&value) || w.app.to_lowercase().contains(&value)
            }),
            "text" | "gone" => {
                let (wins, s) = snap(d, None, false).await?;
                let found = wins.iter().any(|w| w.title.to_lowercase().contains(&value))
                    || s.model
                        .lines
                        .iter()
                        .any(|l| l.text.to_lowercase().contains(&value));
                if kind == "text" { found } else { !found }
            }
            o => anyhow::bail!("for {o:?}: idle, text, window, gone or change"),
        };
        if met {
            break true;
        }
        if start.elapsed() >= limit {
            break false;
        }
    };
    let ms = start.elapsed().as_millis();
    let line = match met {
        true => format!(
            "Waited {ms} ms: {kind} {}.",
            if value.is_empty() { "" } else { &value }
        ),
        false => format!("Waited {ms} ms; {kind} didn't happen."),
    };
    Ok(observe(d, line.replace(" .", ".")).await)
}

async fn batch(d: &Arc<Desktop>, args: &Value) -> anyhow::Result<Reply> {
    let steps = args["steps"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("steps is missing"))?;
    anyhow::ensure!(steps.len() <= BATCH_MAX, "at most {BATCH_MAX} steps");
    let mut done = vec![];
    for (i, s) in steps.iter().enumerate() {
        let tool = s["tool"]
            .as_str()
            .unwrap_or_default()
            .trim_start_matches("desktop_");
        anyhow::ensure!(
            matches!(
                tool,
                "click" | "type" | "key" | "set" | "scroll" | "drag" | "mouse" | "window"
            ),
            "step {}: {tool:?} is not an action (click, type, key, set, scroll, drag, mouse, window)",
            i + 1
        );
        match act(d, tool, s).await {
            Ok(line) => done.push(line),
            Err(e) => {
                done.push(format!(
                    "Step {} failed: {e:#}. The rest didn't run.",
                    i + 1
                ));
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let lines = done.join("\n");
    match args["observe"].as_str().unwrap_or("diff") {
        "none" => Ok(Reply::text(lines)),
        "screenshot" => {
            tokio::time::sleep(SETTLE).await;
            let mut r = screenshot(d, &json!({})).await?;
            r.content.insert(0, Content::Text(lines));
            Ok(r)
        }
        _ => Ok(Reply::text(observe(d, lines).await)),
    }
}

impl Desktop {
    /// The screen's accessibility bus, connected on first use.
    pub async fn a11y(&self) -> anyhow::Result<A11y> {
        anyhow::ensure!(
            self.a11y,
            "this node has no accessibility registry (at-spi2-core), so there are no refs: use coordinates"
        );
        let mut bus = self.bus.lock().await;
        if let Some(b) = bus.as_ref() {
            return Ok(b.clone());
        }
        let b = A11y::connect(&self.paths.bus_address()).await?;
        *bus = Some(b.clone());
        Ok(b)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tools_are_well_formed() {
        let defs = definitions();
        assert_eq!(defs.len(), 17);
        for t in &defs {
            assert!(is_tool(t["name"].as_str().unwrap()));
            assert_eq!(t["inputSchema"]["type"], "object");
        }
    }

    #[test]
    fn screenshots_shrink_only_when_too_big() {
        let small = image::RgbImage::new(1280, 800);
        let (img, f) = for_model(small);
        assert_eq!((img.width(), f), (1280, 1.0));
        let big = image::RgbImage::new(2560, 1600);
        let (img, f) = for_model(big);
        assert!(f < 0.6 && img.width() < 1568);
    }
}
