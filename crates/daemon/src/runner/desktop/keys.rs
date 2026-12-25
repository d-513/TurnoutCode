//! Keys for the virtual keyboard: its own XKB keymap, where every key the agent needs has a
//! keycode of its own (the `wtype` way), so any Unicode text can be typed whatever the layout.

/// Modifier bits of `zwp_virtual_keyboard_v1.modifiers` (XKB's real modifiers).
pub const SHIFT: u32 = 1;
pub const CONTROL: u32 = 1 << 2;
pub const ALT: u32 = 1 << 3;
pub const SUPER: u32 = 1 << 6;

/// The modifier keys come first in every keymap, mapped to their modifiers.
const MODIFIERS: &[(&str, &str)] = &[
    ("Shift_L", "Shift"),
    ("Control_L", "Control"),
    ("Alt_L", "Mod1"),
    ("Super_L", "Mod4"),
];

/// Keymaps never get longer than this; then they start again.
const MAX_KEYS: usize = 240;

/// The keysyms that have a key now, in keycode order.
#[derive(Clone, Debug, Default)]
pub struct Keymap {
    syms: Vec<String>,
}

impl Keymap {
    pub fn new() -> Self {
        Self {
            syms: MODIFIERS.iter().map(|(k, _)| (*k).to_owned()).collect(),
        }
    }

    /// The evdev code of each keysym, adding those that have no key yet. `true` in the answer:
    /// the keymap changed and has to be sent again.
    pub fn codes(&mut self, syms: &[String]) -> (Vec<u32>, bool) {
        let mut changed = false;
        if self.syms.len() + syms.len() > MAX_KEYS {
            *self = Self::new();
            changed = true;
        }
        let codes = syms
            .iter()
            .map(|s| {
                let i = match self.syms.iter().position(|k| k == s) {
                    Some(i) => i,
                    None => {
                        self.syms.push(s.clone());
                        changed = true;
                        self.syms.len() - 1
                    }
                };
                // XKB keycode 9 + i is evdev code 1 + i.
                i as u32 + 1
            })
            .collect();
        (codes, changed)
    }

    /// The keymap as text (XKB v1 format), NUL-terminated as the protocol wants it.
    pub fn text(&self) -> String {
        let mut s = String::from("xkb_keymap {\nxkb_keycodes \"(unnamed)\" {\nminimum = 8;\n");
        s.push_str(&format!("maximum = {};\n", self.syms.len() + 9));
        for i in 0..self.syms.len() {
            s.push_str(&format!("<K{}> = {};\n", i + 1, i + 9));
        }
        s.push_str("};\nxkb_types \"(unnamed)\" { include \"complete\" };\n");
        s.push_str("xkb_compatibility \"(unnamed)\" { include \"complete\" };\n");
        s.push_str("xkb_symbols \"(unnamed)\" {\n");
        for (i, sym) in self.syms.iter().enumerate() {
            s.push_str(&format!("key <K{}> {{[{sym}]}};\n", i + 1));
        }
        for (i, (_, m)) in MODIFIERS.iter().enumerate() {
            s.push_str(&format!("modifier_map {m} {{ <K{}> }};\n", i + 1));
        }
        s.push_str("};\n};\n\0");
        s
    }
}

/// The keysym of a character, as a name XKB knows.
pub fn char_sym(c: char) -> String {
    match c {
        '\n' | '\r' => "Return".into(),
        '\t' => "Tab".into(),
        ' ' => "space".into(),
        c => format!("U{:04X}", c as u32),
    }
}

/// Names agents use for keys -> XKB keysym names.
const NAMED: &[(&str, &str)] = &[
    ("enter", "Return"),
    ("return", "Return"),
    ("tab", "Tab"),
    ("escape", "Escape"),
    ("esc", "Escape"),
    ("backspace", "BackSpace"),
    ("delete", "Delete"),
    ("del", "Delete"),
    ("insert", "Insert"),
    ("home", "Home"),
    ("end", "End"),
    ("pageup", "Prior"),
    ("page_up", "Prior"),
    ("pagedown", "Next"),
    ("page_down", "Next"),
    ("left", "Left"),
    ("right", "Right"),
    ("up", "Up"),
    ("down", "Down"),
    ("arrowleft", "Left"),
    ("arrowright", "Right"),
    ("arrowup", "Up"),
    ("arrowdown", "Down"),
    ("space", "space"),
    ("menu", "Menu"),
    ("print", "Print"),
    ("capslock", "Caps_Lock"),
    ("minus", "minus"),
    ("plus", "plus"),
    ("equal", "equal"),
    ("comma", "comma"),
    ("period", "period"),
    ("slash", "slash"),
];

/// One key press: modifiers and the key.
#[derive(Clone, Debug, PartialEq)]
pub struct Chord {
    pub mods: u32,
    pub sym: String,
}

/// `ctrl+shift+p`, `Return`, `alt+F4`, `super`, `ctrl+plus`. A lone modifier is that key.
pub fn chord(s: &str) -> anyhow::Result<Chord> {
    let parts: Vec<&str> = s.split('+').map(str::trim).collect();
    // `ctrl++` = ctrl and the plus key.
    let parts: Vec<&str> = if s.ends_with("++") {
        let mut p = parts[..parts.len().saturating_sub(2)].to_vec();
        p.push("plus");
        p
    } else {
        parts
    };
    anyhow::ensure!(
        !parts.is_empty() && parts.iter().all(|p| !p.is_empty()),
        "no key in {s:?}"
    );
    let mut mods = 0;
    let (last, front) = parts.split_last().expect("not empty");
    for m in front {
        mods |= modifier(m)
            .ok_or_else(|| anyhow::anyhow!("{m:?} is not a modifier (ctrl, shift, alt, super)"))?;
    }
    if let (Some(bit), true) = (modifier(last), front.is_empty()) {
        let sym = MODIFIERS[[SHIFT, CONTROL, ALT, SUPER]
            .iter()
            .position(|b| *b == bit)
            .unwrap_or(0)]
        .0;
        return Ok(Chord {
            mods: 0,
            sym: sym.into(),
        });
    }
    Ok(Chord {
        mods,
        sym: key_sym(last)?,
    })
}

fn modifier(m: &str) -> Option<u32> {
    match m.to_ascii_lowercase().as_str() {
        "ctrl" | "control" => Some(CONTROL),
        "shift" => Some(SHIFT),
        "alt" | "option" => Some(ALT),
        "super" | "meta" | "cmd" | "win" | "logo" => Some(SUPER),
        _ => None,
    }
}

fn key_sym(k: &str) -> anyhow::Result<String> {
    let lower = k.to_ascii_lowercase();
    if let Some((_, s)) = NAMED.iter().find(|(n, _)| *n == lower) {
        return Ok((*s).into());
    }
    if let Some(n) = lower.strip_prefix('f').and_then(|n| n.parse::<u32>().ok())
        && (1..=24).contains(&n)
    {
        return Ok(format!("F{n}"));
    }
    let mut chars = k.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        // A letter with ctrl is the lower-case one, as a keyboard sends it.
        return Ok(char_sym(c.to_lowercase().next().unwrap_or(c)));
    }
    // XKB's own names (`Return`, `KP_Enter`, `XF86AudioMute`): letters, digits and `_` only.
    anyhow::ensure!(
        k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'),
        "unknown key {k:?}"
    );
    Ok(k.to_owned())
}

/// X11 / RFB keysym number for a keysym name produced by [`char_sym`] or [`chord`].
/// Used by RFB `KeyEvent` (macOS Tart VM backend).
pub fn keysym_code(sym: &str) -> Option<u32> {
    if let Some(hex) = sym.strip_prefix('U')
        && let Ok(cp) = u32::from_str_radix(hex, 16)
    {
        return Some(if cp <= 0xff { cp } else { 0x0100_0000 | cp });
    }
    if let Some(n) = sym
        .strip_prefix('F')
        .and_then(|n| n.parse::<u32>().ok())
        .filter(|n| (1..=24).contains(n))
    {
        return Some(0xffbd + n);
    }
    Some(match sym {
        "Return" => 0xff0d,
        "Tab" => 0xff09,
        "Escape" => 0xff1b,
        "BackSpace" => 0xff08,
        "Delete" => 0xffff,
        "Insert" => 0xff63,
        "Home" => 0xff50,
        "End" => 0xff57,
        "Prior" => 0xff55,
        "Next" => 0xff56,
        "Left" => 0xff51,
        "Up" => 0xff52,
        "Right" => 0xff53,
        "Down" => 0xff54,
        "space" => 0x0020,
        "Menu" => 0xff67,
        "Print" => 0xff61,
        "Caps_Lock" => 0xffe5,
        "Shift_L" => 0xffe1,
        "Control_L" => 0xffe3,
        "Alt_L" => 0xffe9,
        "Super_L" => 0xffeb,
        "minus" => 0x002d,
        "plus" => 0x002b,
        "equal" => 0x003d,
        "comma" => 0x002c,
        "period" => 0x002e,
        "slash" => 0x002f,
        _ => return None,
    })
}

/// X11 keysyms of active modifier bits (`SHIFT | CONTROL | ALT | SUPER`).
pub fn modifier_keysyms(mods: u32) -> Vec<u32> {
    let mut out = vec![];
    if mods & SHIFT != 0 {
        out.push(0xffe1);
    }
    if mods & CONTROL != 0 {
        out.push(0xffe3);
    }
    if mods & ALT != 0 {
        out.push(0xffe9);
    }
    if mods & SUPER != 0 {
        out.push(0xffeb);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chords() {
        assert_eq!(
            chord("ctrl+shift+p").unwrap(),
            Chord {
                mods: CONTROL | SHIFT,
                sym: "U0070".into()
            }
        );
        assert_eq!(chord("Return").unwrap().sym, "Return");
        assert_eq!(chord("enter").unwrap().sym, "Return");
        assert_eq!(
            chord("alt+F4").unwrap(),
            Chord {
                mods: ALT,
                sym: "F4".into()
            }
        );
        assert_eq!(
            chord("ctrl++").unwrap(),
            Chord {
                mods: CONTROL,
                sym: "plus".into()
            }
        );
        assert_eq!(
            chord("super").unwrap(),
            Chord {
                mods: 0,
                sym: "Super_L".into()
            }
        );
        assert_eq!(chord("ctrl+A").unwrap().sym, "U0061");
        assert!(chord("hyper+x").is_err());
        assert!(chord("ctrl+").is_err());
        assert!(chord("not a key").is_err());
    }

    #[test]
    fn keymaps_grow_and_start_again() {
        let mut k = Keymap::new();
        let (codes, changed) = k.codes(&["U00E9".into(), "Return".into()]);
        assert_eq!(codes, [5, 6]);
        assert!(changed);
        let (codes, changed) = k.codes(&["Return".into(), "Control_L".into()]);
        assert_eq!(codes, [6, 2]);
        assert!(!changed);
        let text = k.text();
        assert!(text.contains("<K5> = 13;"));
        assert!(text.contains("key <K5> {[U00E9]};"));
        assert!(text.contains("modifier_map Control { <K2> };"));
        assert!(text.ends_with('\0'));
        let many: Vec<String> = (0..300).map(|i| format!("U{:04X}", 0x4E00 + i)).collect();
        let (codes, changed) = k.codes(&many[..200]);
        assert!(changed);
        assert_eq!(codes.len(), 200);
        let (codes, _) = k.codes(&many[200..]);
        // It started again: the modifiers, then these.
        assert_eq!(codes[0], 5);
    }

    #[test]
    fn characters() {
        assert_eq!(char_sym('a'), "U0061");
        assert_eq!(char_sym('\n'), "Return");
        assert_eq!(char_sym('ż'), "U017C");
        assert_eq!(char_sym('😀'), "U1F600");
        assert_eq!(keysym_code("U0061"), Some(0x0061));
        assert_eq!(keysym_code("U017C"), Some(0x0100_017c));
        assert_eq!(keysym_code("Return"), Some(0xff0d));
        assert_eq!(keysym_code("F4"), Some(0xffc1));
        assert_eq!(keysym_code("Super_L"), Some(0xffeb));
        assert_eq!(modifier_keysyms(CONTROL | SHIFT), vec![0xffe1, 0xffe3]);
    }
}
