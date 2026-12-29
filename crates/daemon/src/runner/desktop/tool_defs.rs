//! Shared `desktop_*` MCP tool definitions used by both Isolated Virtual Screen (`DesktopMode::Isolated`)
//! and Host / User Session CUA (`DesktopMode::Host`) across Linux and macOS.

use serde_json::{Value, json};

pub const BATCH_MAX: usize = 20;

pub fn is_tool(name: &str) -> bool {
    name.starts_with("desktop_")
}

pub fn definitions() -> Vec<Value> {
    let text = |d: &str| json!({"type": "string", "description": d});
    let flag = |d: &str| json!({"type": "boolean", "description": d});
    let int = |d: &str| json!({"type": "integer", "description": d});
    let num = |d: &str| json!({"type": "number", "description": d});
    let r = text("A ref like e12, from desktop_snapshot");
    let point = json!({"type": "array", "items": {"type": "number"}, "minItems": 2, "maxItems": 2, "description": "[x, y] in screenshot pixels"});
    let region = json!({"type": "array", "items": {"type": "integer"}, "minItems": 4, "maxItems": 4, "description": "[x, y, width, height] in screenshot pixels"});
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
            "List windows on this chat's screen (isolated virtual screen or host desktop session depending on chat mode): id, app, title, pid, size, focused, and accessibility status. Starts/attaches the screen if needed.",
            json!({}),
            &[],
        ),
        tool(
            "desktop_snapshot",
            "The windows as text: controls with role, name, state, value and a ref (e12) for the other tools; cut at 12 KB. Read this before screenshots and act on refs when available; otherwise use coordinates.",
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
            "A JPEG of the screen, a window or a region; the user sees it in the chat too. x,y of the other tools are pixels of the whole-screen screenshot (Retina/HiDPI scaling is mapped automatically). desktop_snapshot is cheaper for reading.",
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
                "Click a ref or a point. A ref with an accessibility action is pressed semantically; otherwise the pointer clicks its centre. {changes}"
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
                "Press keys: ctrl+s, cmd+c, ctrl+shift+p, Return, Escape, Tab, alt+F4, Down, a single character. {changes}"
            ),
            json!({"keys": text("The key, modifiers joined by +"), "repeat": int("How many times (default 1)")}),
            &["keys"],
        ),
        tool(
            "desktop_set",
            &format!(
                "Set a control (text field, slider, check box, switch) and read it back. {changes}"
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
            "Focus, move, resize, maximize or close a window.",
            json!({"id": int("Window id from desktop_windows"), "action": json!({"type": "string", "enum": ["focus", "move", "resize", "maximize", "close"]}), "x": int("move: left edge"), "y": int("move: top edge"), "width": int("resize"), "height": int("resize")}),
            &["id", "action"],
        ),
        tool(
            "desktop_clipboard",
            "Read or write the clipboard (isolated screen's clipboard in isolated mode, or host clipboard in host mode).",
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
            "Change an isolated virtual screen's size: a phone-sized screen, or HiDPI with scale 2.",
            json!({"width": int("Pixels"), "height": int("Pixels"), "scale": int("1 or 2")}),
            &["width", "height"],
        ),
        tool(
            "desktop_close",
            "End this chat's screen session (closes isolated apps, or releases host desktop control).",
            json!({}),
            &[],
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_tool_definitions_are_well_formed() {
        let defs = definitions();
        assert_eq!(defs.len(), 17);
        for t in &defs {
            assert!(is_tool(t["name"].as_str().unwrap()));
            assert_eq!(t["inputSchema"]["type"], "object");
        }
    }
}
