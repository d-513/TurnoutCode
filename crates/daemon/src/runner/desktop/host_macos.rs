//! macOS Host / User Session CUA backend (`DesktopMode::Host`).
//!
//! Uses native macOS system APIs with zero extra crate dependencies:
//! - **TCC Permission Detection**: `AXIsProcessTrusted()` (`ApplicationServices`) and
//!   `CGPreflightScreenCaptureAccess()` (`CoreGraphics`) so Settings & Capabilities report exact
//!   Accessibility and Screen Recording permission status.
//! - **Display Geometry & Retina Scale**: `CGMainDisplayID`, `CGDisplayBounds`, and
//!   `CGDisplayCopyDisplayMode` (`CGDisplayModeGetPixelWidth/Height`) for exact 2x/3x Retina
//!   coordinate mapping.
//! - **Mouse & Keyboard Input**: `CoreGraphics` `CGEvent` FFI (`CGEventCreateMouseEvent`,
//!   `CGEventCreateScrollWheelEvent`, `CGEventCreateKeyboardEvent`,
//!   `CGEventKeyboardSetUnicodeString`, `CGEventPost(kCGHIDEventTap)`), including proper
//!   `LeftMouseDragged` / `RightMouseDragged` / `OtherMouseDragged` events for macOS drags.
//! - **Screen Capture**: `/usr/sbin/screencapture -x -C -t png` (backed by ScreenCaptureKit on
//!   macOS 14/15/26, zero deprecated `CGWindowListCreateImage` link symbols, cursor included).
//! - **Windows & AXUIElement Tree**: JXA (`osascript -l JavaScript`) over `CoreGraphics` +
//!   `AppKit` (`NSRunningApplication`) + `System Events` AX hierarchy.
//! - **Clipboard**: `pbpaste` / `pbcopy`.

use super::coords::{Shot, TempImagePath, decode_shot};
use super::host::{HostA11yNode, HostBackend, HostWindow, MouseButton, WindowAction};
use super::keys::Chord;
use super::macos_keys::{self, cg_flags};
use async_trait::async_trait;
use std::ffi::c_void;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use turnout_protocol::desktop::{DesktopPermission, HostDesktopStatusInfo};

// ---- Native CoreGraphics / ApplicationServices / CoreFoundation FFI ----

#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct CGPoint {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct CGSize {
    width: f64,
    height: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct CGRect {
    origin: CGPoint,
    size: CGSize,
}

type CGEventRef = *mut c_void;
type CGEventSourceRef = *const c_void;
type CGDisplayModeRef = *const c_void;
type CFTypeRef = *const c_void;
type CGDirectDisplayID = u32;

const K_CG_HID_EVENT_TAP: u32 = 0;
const K_CG_MOUSE_EVENT_CLICK_STATE: u32 = 1;
const K_CG_SCROLL_EVENT_UNIT_LINE: u32 = 1;

const K_CG_EVENT_LEFT_MOUSE_DOWN: u32 = 1;
const K_CG_EVENT_LEFT_MOUSE_UP: u32 = 2;
const K_CG_EVENT_RIGHT_MOUSE_DOWN: u32 = 3;
const K_CG_EVENT_RIGHT_MOUSE_UP: u32 = 4;
const K_CG_EVENT_MOUSE_MOVED: u32 = 5;
const K_CG_EVENT_LEFT_MOUSE_DRAGGED: u32 = 6;
const K_CG_EVENT_RIGHT_MOUSE_DRAGGED: u32 = 7;
const K_CG_EVENT_OTHER_MOUSE_DOWN: u32 = 25;
const K_CG_EVENT_OTHER_MOUSE_UP: u32 = 26;
const K_CG_EVENT_OTHER_MOUSE_DRAGGED: u32 = 27;

const K_CG_MOUSE_BUTTON_LEFT: u32 = 0;
const K_CG_MOUSE_BUTTON_RIGHT: u32 = 1;
const K_CG_MOUSE_BUTTON_CENTER: u32 = 2;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(cf: CFTypeRef);
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> u8;
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGPreflightScreenCaptureAccess() -> u8;
    fn CGMainDisplayID() -> CGDirectDisplayID;
    fn CGDisplayBounds(display: CGDirectDisplayID) -> CGRect;
    fn CGDisplayCopyDisplayMode(display: CGDirectDisplayID) -> CGDisplayModeRef;
    fn CGDisplayModeGetPixelWidth(mode: CGDisplayModeRef) -> usize;
    fn CGDisplayModeGetPixelHeight(mode: CGDisplayModeRef) -> usize;
    fn CGDisplayModeRelease(mode: CGDisplayModeRef);

    fn CGEventCreateMouseEvent(
        source: CGEventSourceRef,
        mouse_type: u32,
        mouse_cursor_position: CGPoint,
        mouse_button: u32,
    ) -> CGEventRef;
    fn CGEventCreateKeyboardEvent(
        source: CGEventSourceRef,
        virtual_key: u16,
        key_down: bool,
    ) -> CGEventRef;
    fn CGEventKeyboardSetUnicodeString(
        event: CGEventRef,
        string_length: usize,
        unicode_string: *const u16,
    );
    fn CGEventCreateScrollWheelEvent2(
        source: CGEventSourceRef,
        units: u32,
        wheel_count: u32,
        wheel1: i32,
        wheel2: i32,
        wheel3: i32,
    ) -> CGEventRef;
    fn CGEventSetFlags(event: CGEventRef, flags: u64);
    fn CGEventSetIntegerValueField(event: CGEventRef, field: u32, value: i64);
    fn CGEventPost(tap: u32, event: CGEventRef);
}

fn accessibility_granted() -> bool {
    // SAFETY: pure TCC query returning Boolean (0/1).
    unsafe { AXIsProcessTrusted() != 0 }
}

fn screen_recording_granted() -> bool {
    // SAFETY: pure TCC query available since macOS 10.15.
    unsafe { CGPreflightScreenCaptureAccess() != 0 }
}

/// Logical `(width, height)` and physical `(pixel_width, pixel_height)` of the main display.
fn main_display_geometry() -> ((u32, u32), (u32, u32)) {
    // SAFETY: standard CoreGraphics display queries with proper CGDisplayModeRelease.
    unsafe {
        let id = CGMainDisplayID();
        let bounds = CGDisplayBounds(id);
        let lw = bounds.size.width.round().max(1.0) as u32;
        let lh = bounds.size.height.round().max(1.0) as u32;
        let mode = CGDisplayCopyDisplayMode(id);
        let (pw, ph) = if !mode.is_null() {
            let pw = CGDisplayModeGetPixelWidth(mode).max(1) as u32;
            let ph = CGDisplayModeGetPixelHeight(mode).max(1) as u32;
            CGDisplayModeRelease(mode);
            (pw, ph)
        } else {
            (lw, lh)
        };
        ((lw, lh), (pw, ph))
    }
}

pub fn status() -> HostDesktopStatusInfo {
    let ax = accessibility_granted();
    let sr = screen_recording_granted();
    let available = ax && sr;

    let permissions = vec![
        DesktopPermission {
            name: "Accessibility".into(),
            granted: ax,
            detail: if ax {
                "Granted — mouse, keyboard, and AXUIElement inspection active.".into()
            } else {
                "Required for mouse/keyboard input and UI tree inspection. Enable Turnout in System Settings → Privacy & Security → Accessibility."
                    .into()
            },
        },
        DesktopPermission {
            name: "Screen Recording".into(),
            granted: sr,
            detail: if sr {
                "Granted — screen capture and window listing active.".into()
            } else {
                "Required to capture screen contents and window titles. Enable Turnout in System Settings → Privacy & Security → Screen & System Audio Recording."
                    .into()
            },
        },
    ];

    let (summary, detail) = match (ax, sr) {
        (true, true) => {
            let ((lw, lh), (pw, ph)) = main_display_geometry();
            let scale = ((f64::from(pw) / f64::from(lw)).round() as u32).max(1);
            (
                "macOS session ready".into(),
                format!(
                    "Native CoreGraphics + Accessibility CUA on main display ({lw}x{lh} logical, {scale}x Retina)."
                ),
            )
        }
        (false, false) => (
            "Permissions needed".into(),
            "Grant Accessibility and Screen Recording permissions to Turnout in System Settings → Privacy & Security."
                .into(),
        ),
        (false, true) => (
            "Accessibility needed".into(),
            "Grant Accessibility permission to Turnout in System Settings → Privacy & Security → Accessibility."
                .into(),
        ),
        (true, false) => (
            "Screen Recording needed".into(),
            "Grant Screen Recording permission to Turnout in System Settings → Privacy & Security → Screen & System Audio Recording."
                .into(),
        ),
    };

    HostDesktopStatusInfo {
        available,
        backend: "macos".into(),
        summary,
        detail,
        permissions,
    }
}

pub fn open() -> anyhow::Result<Arc<dyn HostBackend>> {
    let st = status();
    anyhow::ensure!(st.available, "macOS Host CUA is not ready: {}", st.detail);
    Ok(Arc::new(MacosHostBackend))
}

struct MacosHostBackend;

fn post_mouse(ev_type: u32, x: f64, y: f64, button: u32, click_count: i64, flags: u64) {
    // SAFETY: creates, posts, and releases a valid CGEvent.
    unsafe {
        let ev = CGEventCreateMouseEvent(std::ptr::null(), ev_type, CGPoint { x, y }, button);
        if ev.is_null() {
            return;
        }
        if click_count > 0 {
            CGEventSetIntegerValueField(ev, K_CG_MOUSE_EVENT_CLICK_STATE, click_count);
        }
        if flags != 0 {
            CGEventSetFlags(ev, flags);
        }
        CGEventPost(K_CG_HID_EVENT_TAP, ev);
        CFRelease(ev);
    }
}

fn cg_button(b: MouseButton) -> (u32, u32, u32, u32) {
    match b {
        MouseButton::Left => (
            K_CG_MOUSE_BUTTON_LEFT,
            K_CG_EVENT_LEFT_MOUSE_DOWN,
            K_CG_EVENT_LEFT_MOUSE_UP,
            K_CG_EVENT_LEFT_MOUSE_DRAGGED,
        ),
        MouseButton::Right => (
            K_CG_MOUSE_BUTTON_RIGHT,
            K_CG_EVENT_RIGHT_MOUSE_DOWN,
            K_CG_EVENT_RIGHT_MOUSE_UP,
            K_CG_EVENT_RIGHT_MOUSE_DRAGGED,
        ),
        MouseButton::Middle => (
            K_CG_MOUSE_BUTTON_CENTER,
            K_CG_EVENT_OTHER_MOUSE_DOWN,
            K_CG_EVENT_OTHER_MOUSE_UP,
            K_CG_EVENT_OTHER_MOUSE_DRAGGED,
        ),
    }
}

fn post_key_vk(vk: u16, down: bool, flags: u64) {
    // SAFETY: creates, posts, and releases a valid CGEvent.
    unsafe {
        let ev = CGEventCreateKeyboardEvent(std::ptr::null(), vk, down);
        if ev.is_null() {
            return;
        }
        CGEventSetFlags(ev, flags);
        CGEventPost(K_CG_HID_EVENT_TAP, ev);
        CFRelease(ev);
    }
}

fn post_unicode_char(ch: char) {
    let mut utf16 = [0u16; 2];
    let slice = ch.encode_utf16(&mut utf16);
    // SAFETY: passes valid UTF-16 buffer pointer & length for this CGEvent.
    unsafe {
        for down in [true, false] {
            let ev = CGEventCreateKeyboardEvent(std::ptr::null(), 0, down);
            if !ev.is_null() {
                CGEventKeyboardSetUnicodeString(ev, slice.len(), slice.as_ptr());
                CGEventPost(K_CG_HID_EVENT_TAP, ev);
                CFRelease(ev);
            }
        }
    }
}

/// JXA script listing visible on-screen macOS windows using CoreGraphics + AppKit.
const JXA_WINDOWS: &str = r#"
ObjC.import('CoreGraphics');
ObjC.import('AppKit');
const frontPid = $.NSWorkspace.sharedWorkspace.frontmostApplication
  ? $.NSWorkspace.sharedWorkspace.frontmostApplication.processIdentifier
  : -1;
const opts = $.kCGWindowListOptionOnScreenOnly | $.kCGWindowListExcludeDesktopElements;
const list = ObjC.deepUnwrap($.CGWindowListCopyWindowInfo(opts, $.kCGNullWindowID)) || [];
const out = [];
let frontSeen = false;
for (const w of list) {
  const layer = w.kCGWindowLayer || 0;
  if (layer !== 0) continue;
  const b = w.kCGWindowBounds || {};
  const width = Math.round(b.Width || 0);
  const height = Math.round(b.Height || 0);
  if (width < 40 || height < 24) continue;
  const pid = Number(w.kCGWindowOwnerPID || 0);
  const focused = !frontSeen && pid === frontPid;
  if (focused) frontSeen = true;
  out.push({
    id: Number(w.kCGWindowNumber || 0),
    app: String(w.kCGWindowOwnerName || ''),
    title: String(w.kCGWindowName || ''),
    pid: pid,
    rect: [Math.round(b.X || 0), Math.round(b.Y || 0), width, height],
    focused: focused,
  });
}
JSON.stringify(out);
"#;

/// JXA script reading the AXUIElement tree of the frontmost (or specified PID's) app window.
const JXA_A11Y_TREE: &str = r#"
ObjC.import('Foundation');
const targetPid = Number(ObjC.unwrap($.NSProcessInfo.processInfo.environment.objectForKey('TURNOUT_TARGET_PID')) || 0);
const se = Application('System Events');
const procs = se.applicationProcesses.whose(targetPid > 0 ? { unixId: targetPid } : { frontmost: true })();
function walk(el, depth, budget) {
  if (depth > 5 || budget.n <= 0) return null;
  budget.n--;
  let role = '';
  let name = '';
  let val = null;
  let rect = null;
  try { role = String(el.role() || ''); } catch (e) {}
  try { name = String(el.title() || el.description() || el.name() || ''); } catch (e) {}
  try {
    const v = el.value();
    if (v !== null && v !== undefined && typeof v !== 'object') val = String(v);
  } catch (e) {}
  try {
    const pos = el.position();
    const sz = el.size();
    if (pos && sz && sz[0] > 0 && sz[1] > 0) {
      rect = [Math.round(pos[0]), Math.round(pos[1]), Math.round(sz[0]), Math.round(sz[1])];
    }
  } catch (e) {}
  const children = [];
  if (depth < 5 && budget.n > 0) {
    let ui = [];
    try { ui = el.uiElements(); } catch (e) {}
    for (let i = 0; i < ui.length && budget.n > 0; i++) {
      const c = walk(ui[i], depth + 1, budget);
      if (c) children.push(c);
    }
  }
  return { role, name, value: val, states: [], rect, children };
}
const roots = [];
const budget = { n: 220 };
if (procs.length > 0) {
  const wins = procs[0].windows();
  for (let i = 0; i < Math.min(wins.length, 3); i++) {
    const node = walk(wins[i], 0, budget);
    if (node) roots.push(node);
  }
}
JSON.stringify(roots);
"#;

#[async_trait]
impl HostBackend for MacosHostBackend {
    fn name(&self) -> &'static str {
        "macos"
    }

    async fn screenshot(&self) -> anyhow::Result<Shot> {
        let ((lw, lh), _) = main_display_geometry();
        let tmp = TempImagePath::png();
        let path = tmp.path().to_owned();
        let out = Command::new("/usr/sbin/screencapture")
            .args(["-x", "-C", "-m", "-t", "png"])
            .arg(&path)
            .output()
            .await?;
        anyhow::ensure!(
            out.status.success(),
            "screencapture failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
        let bytes = tokio::fs::read(&path).await?;
        let shot = decode_shot(&bytes)?.with_logical(lw, lh);
        Ok(shot)
    }

    async fn windows(&self) -> anyhow::Result<Vec<HostWindow>> {
        let out = Command::new("/usr/bin/osascript")
            .args(["-l", "JavaScript", "-e", JXA_WINDOWS])
            .output()
            .await?;
        if !out.status.success() {
            return Ok(vec![]);
        }
        let val: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap_or_default();
        let Some(arr) = val.as_array() else {
            return Ok(vec![]);
        };
        Ok(arr
            .iter()
            .filter_map(|w| {
                let r = w["rect"].as_array()?;
                Some(HostWindow {
                    id: w["id"].as_i64()?,
                    app: w["app"].as_str().unwrap_or_default().to_owned(),
                    title: w["title"].as_str().unwrap_or_default().to_owned(),
                    pid: w["pid"].as_u64().map(|p| p as u32).filter(|&p| p > 0),
                    rect: (
                        r.first()?.as_i64()? as i32,
                        r.get(1)?.as_i64()? as i32,
                        r.get(2)?.as_i64()? as i32,
                        r.get(3)?.as_i64()? as i32,
                    ),
                    focused: w["focused"].as_bool().unwrap_or(false),
                })
            })
            .collect())
    }

    async fn accessibility_tree(
        &self,
        window_id: Option<i64>,
    ) -> anyhow::Result<Vec<HostA11yNode>> {
        let pid = if let Some(id) = window_id {
            self.windows()
                .await
                .ok()
                .and_then(|ws| ws.into_iter().find(|w| w.id == id))
                .and_then(|w| w.pid)
        } else {
            None
        };
        let mut cmd = Command::new("/usr/bin/osascript");
        cmd.args(["-l", "JavaScript", "-e", JXA_A11Y_TREE]);
        if let Some(p) = pid {
            cmd.env("TURNOUT_TARGET_PID", p.to_string());
        }
        let out = cmd.output().await?;
        if !out.status.success() {
            return Ok(vec![]);
        }
        let val: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap_or_default();
        Ok(parse_a11y_json(&val))
    }

    async fn mouse_move(&self, x: f64, y: f64) -> anyhow::Result<()> {
        tokio::task::spawn_blocking(move || {
            post_mouse(K_CG_EVENT_MOUSE_MOVED, x, y, K_CG_MOUSE_BUTTON_LEFT, 0, 0);
        })
        .await?;
        Ok(())
    }

    async fn mouse_button(
        &self,
        x: f64,
        y: f64,
        button: MouseButton,
        down: bool,
        mods: u32,
    ) -> anyhow::Result<()> {
        let (btn, ev_down, ev_up, _) = cg_button(button);
        let flags = cg_flags(mods);
        tokio::task::spawn_blocking(move || {
            post_mouse(if down { ev_down } else { ev_up }, x, y, btn, 1, flags);
        })
        .await?;
        Ok(())
    }

    async fn click(
        &self,
        x: f64,
        y: f64,
        button: MouseButton,
        count: u32,
        mods: u32,
    ) -> anyhow::Result<()> {
        let (btn, ev_down, ev_up, _) = cg_button(button);
        let flags = cg_flags(mods);
        tokio::task::spawn_blocking(move || {
            post_mouse(K_CG_EVENT_MOUSE_MOVED, x, y, btn, 0, flags);
            for i in 1..=i64::from(count) {
                post_mouse(ev_down, x, y, btn, i, flags);
                std::thread::sleep(Duration::from_millis(12));
                post_mouse(ev_up, x, y, btn, i, flags);
                if i < i64::from(count) {
                    std::thread::sleep(Duration::from_millis(35));
                }
            }
        })
        .await?;
        Ok(())
    }

    async fn drag(
        &self,
        from: (f64, f64),
        to: (f64, f64),
        button: MouseButton,
        mods: u32,
        steps: u32,
    ) -> anyhow::Result<()> {
        let (btn, ev_down, ev_up, ev_drag) = cg_button(button);
        let flags = cg_flags(mods);
        tokio::task::spawn_blocking(move || {
            post_mouse(K_CG_EVENT_MOUSE_MOVED, from.0, from.1, btn, 0, flags);
            post_mouse(ev_down, from.0, from.1, btn, 1, flags);
            for i in 1..=steps {
                let t = f64::from(i) / f64::from(steps);
                let x = from.0 + (to.0 - from.0) * t;
                let y = from.1 + (to.1 - from.1) * t;
                post_mouse(ev_drag, x, y, btn, 0, flags);
                std::thread::sleep(Duration::from_millis(8));
            }
            post_mouse(ev_up, to.0, to.1, btn, 1, flags);
        })
        .await?;
        Ok(())
    }

    async fn scroll(&self, x: f64, y: f64, dx: i32, dy: i32) -> anyhow::Result<()> {
        tokio::task::spawn_blocking(move || {
            post_mouse(K_CG_EVENT_MOUSE_MOVED, x, y, K_CG_MOUSE_BUTTON_LEFT, 0, 0);
            // SAFETY: creates, posts, and releases a CGEvent scroll wheel event.
            // macOS CGEvent scroll: positive wheel1 scrolls UP, so negate `dy` (down = positive).
            unsafe {
                let ev = CGEventCreateScrollWheelEvent2(
                    std::ptr::null(),
                    K_CG_SCROLL_EVENT_UNIT_LINE,
                    2,
                    -dy * 3,
                    -dx * 3,
                    0,
                );
                if !ev.is_null() {
                    CGEventPost(K_CG_HID_EVENT_TAP, ev);
                    CFRelease(ev);
                }
            }
        })
        .await?;
        Ok(())
    }

    async fn type_text(&self, text: &str) -> anyhow::Result<()> {
        let s = text.to_owned();
        tokio::task::spawn_blocking(move || {
            for ch in s.chars() {
                match ch {
                    '\n' | '\r' => {
                        post_key_vk(0x24, true, 0);
                        post_key_vk(0x24, false, 0);
                    }
                    '\t' => {
                        post_key_vk(0x30, true, 0);
                        post_key_vk(0x30, false, 0);
                    }
                    c => post_unicode_char(c),
                }
                std::thread::sleep(Duration::from_millis(4));
            }
        })
        .await?;
        Ok(())
    }

    async fn key_chord(&self, chord: &Chord) -> anyhow::Result<()> {
        let c = chord.clone();
        tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
            if let Some((vk, flags)) = macos_keys::chord_to_macos(&c) {
                post_key_vk(vk, true, flags);
                std::thread::sleep(Duration::from_millis(8));
                post_key_vk(vk, false, flags);
                return Ok(());
            }
            if c.mods == 0
                && let Some(ch) = macos_keys::sym_char(&c.sym)
            {
                post_unicode_char(ch);
                return Ok(());
            }
            anyhow::bail!("unsupported macOS key chord {:?}", c.sym)
        })
        .await??;
        Ok(())
    }

    async fn window_action(&self, win: &HostWindow, action: WindowAction) -> anyhow::Result<()> {
        let pid = win
            .pid
            .ok_or_else(|| anyhow::anyhow!("window {} has no PID", win.id))?;
        // Resolve the target window by title (passed via TURNOUT_TARGET_TITLE env var, never
        // string-interpolated into JS) with fallback to the app's frontmost window.
        let pick_win = format!(
            "ObjC.import('Foundation');\n\
             const targetTitle = String(ObjC.unwrap($.NSProcessInfo.processInfo.environment.objectForKey('TURNOUT_TARGET_TITLE')) || '');\n\
             const se = Application('System Events');\n\
             const p = se.applicationProcesses.whose({{ unixId: {pid} }})()[0];\n\
             let w = null;\n\
             if (p && p.windows.length > 0) {{\n\
               if (targetTitle) {{\n\
                 for (let i = 0; i < p.windows.length; i++) {{\n\
                   try {{ if (String(p.windows[i].name() || '') === targetTitle) {{ w = p.windows[i]; break; }} }} catch (e) {{}}\n\
                 }}\n\
               }}\n\
               if (!w) w = p.windows[0];\n\
             }}\n"
        );
        let script = match action {
            WindowAction::Focus => format!(
                "{pick_win}\
                 ObjC.import('AppKit');\n\
                 const app = $.NSRunningApplication.runningApplicationWithProcessIdentifier({pid});\n\
                 if (app) app.activateWithOptions($.NSApplicationActivateIgnoringOtherApps);\n\
                 if (w) {{ try {{ w.actions['AXRaise'].perform(); }} catch (e) {{}} }}"
            ),
            WindowAction::Move { x, y } => format!("{pick_win}if (w) w.position = [{x}, {y}];"),
            WindowAction::Resize { width, height } => {
                format!("{pick_win}if (w) w.size = [{width}, {height}];")
            }
            WindowAction::Maximize => {
                let ((lw, lh), _) = main_display_geometry();
                format!(
                    "{pick_win}if (w) {{ w.position = [0, 25]; w.size = [{lw}, {}]; }}",
                    lh.saturating_sub(25)
                )
            }
            WindowAction::Close => format!(
                "{pick_win}if (w) {{ const b = w.buttons.whose({{ subrole: 'AXCloseButton' }})(); if (b.length > 0) b[0].click(); }}"
            ),
        };
        let out = Command::new("/usr/bin/osascript")
            .args(["-l", "JavaScript", "-e", &script])
            .env("TURNOUT_TARGET_TITLE", &win.title)
            .output()
            .await?;
        anyhow::ensure!(
            out.status.success(),
            "macOS window action failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
        Ok(())
    }

    async fn clipboard_read(&self) -> anyhow::Result<String> {
        let out = Command::new("/usr/bin/pbpaste")
            .env("LANG", "en_US.UTF-8")
            .output()
            .await?;
        anyhow::ensure!(out.status.success(), "pbpaste failed");
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    async fn clipboard_write(&self, text: &str) -> anyhow::Result<()> {
        let mut child = Command::new("/usr/bin/pbcopy")
            .env("LANG", "en_US.UTF-8")
            .stdin(std::process::Stdio::piped())
            .spawn()?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(text.as_bytes()).await?;
        }
        let status = child.wait().await?;
        anyhow::ensure!(status.success(), "pbcopy failed");
        Ok(())
    }
}

fn parse_a11y_json(val: &serde_json::Value) -> Vec<HostA11yNode> {
    fn one(v: &serde_json::Value) -> Option<HostA11yNode> {
        let obj = v.as_object()?;
        let rect = obj.get("rect").and_then(|r| r.as_array()).and_then(|a| {
            Some((
                a.first()?.as_i64()? as i32,
                a.get(1)?.as_i64()? as i32,
                a.get(2)?.as_i64()? as i32,
                a.get(3)?.as_i64()? as i32,
            ))
        });
        let children = obj
            .get("children")
            .and_then(|c| c.as_array())
            .map(|arr| arr.iter().filter_map(one).collect())
            .unwrap_or_default();
        Some(HostA11yNode {
            role: obj
                .get("role")
                .and_then(|s| s.as_str())
                .unwrap_or_default()
                .to_owned(),
            name: obj
                .get("name")
                .and_then(|s| s.as_str())
                .unwrap_or_default()
                .to_owned(),
            value: obj.get("value").and_then(|s| s.as_str()).map(str::to_owned),
            states: vec![],
            rect,
            children,
        })
    }
    val.as_array()
        .map(|arr| arr.iter().filter_map(one).collect())
        .unwrap_or_default()
}
