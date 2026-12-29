//! Pure macOS virtual keycode (`kVK_*`) and `CGEventFlags` mapping from [`super::keys::Chord`].
//!
//! Kept platform-independent so every keycode & modifier mapping is unit-tested on Linux too.

use super::keys::{self, Chord};

/// `CGEventFlags` bitmasks from `<CoreGraphics/CGEventTypes.h>`.
pub const FLAG_SHIFT: u64 = 0x0002_0000;
pub const FLAG_CONTROL: u64 = 0x0004_0000;
pub const FLAG_ALTERNATE: u64 = 0x0008_0000;
pub const FLAG_COMMAND: u64 = 0x0010_0000;

/// Convert Turnout's modifier bitmask (`keys::SHIFT | CONTROL | ALT | SUPER`) to macOS
/// `CGEventFlags`.
pub fn cg_flags(mods: u32) -> u64 {
    let mut f = 0u64;
    if mods & keys::SHIFT != 0 {
        f |= FLAG_SHIFT;
    }
    if mods & keys::CONTROL != 0 {
        f |= FLAG_CONTROL;
    }
    if mods & keys::ALT != 0 {
        f |= FLAG_ALTERNATE;
    }
    if mods & keys::SUPER != 0 {
        f |= FLAG_COMMAND;
    }
    f
}

/// Map a Turnout [`Chord`] to `(macos_virtual_keycode, cg_event_flags)`.
/// Returns `None` if the keysym has no standard ANSI virtual keycode (caller may fall back to
/// `CGEventKeyboardSetUnicodeString`).
pub fn chord_to_macos(chord: &Chord) -> Option<(u16, u64)> {
    let code = sym_to_vk(&chord.sym)?;
    Some((code, cg_flags(chord.mods)))
}

/// ANSI macOS virtual keycodes (`Events.h` / Carbon `HIToolbox`).
pub fn sym_to_vk(sym: &str) -> Option<u16> {
    if let Some(hex) = sym.strip_prefix('U')
        && let Ok(cp) = u32::from_str_radix(hex, 16)
        && let Some(ch) = char::from_u32(cp)
    {
        return char_to_vk(ch);
    }
    Some(match sym {
        "Return" | "KP_Enter" => 0x24,
        "Tab" => 0x30,
        "space" => 0x31,
        "BackSpace" => 0x33,
        "Escape" => 0x35,
        "Delete" => 0x75, // Forward Delete
        "Home" => 0x73,
        "End" => 0x77,
        "Prior" => 0x74, // Page Up
        "Next" => 0x79,  // Page Down
        "Left" => 0x7B,
        "Right" => 0x7C,
        "Down" => 0x7D,
        "Up" => 0x7E,
        "Caps_Lock" => 0x39,
        "Shift_L" => 0x38,
        "Control_L" => 0x3B,
        "Alt_L" => 0x3A,
        "Super_L" => 0x37,
        "minus" => 0x1B,
        "equal" | "plus" => 0x18,
        "comma" => 0x2B,
        "period" => 0x2F,
        "slash" => 0x2C,
        "F1" => 0x7A,
        "F2" => 0x78,
        "F3" => 0x63,
        "F4" => 0x76,
        "F5" => 0x60,
        "F6" => 0x61,
        "F7" => 0x62,
        "F8" => 0x64,
        "F9" => 0x65,
        "F10" => 0x6D,
        "F11" => 0x67,
        "F12" => 0x6F,
        "F13" => 0x69,
        "F14" => 0x6B,
        "F15" => 0x71,
        "F16" => 0x6A,
        "F17" => 0x40,
        "F18" => 0x4F,
        "F19" => 0x50,
        "F20" => 0x5A,
        _ => return None,
    })
}

fn char_to_vk(ch: char) -> Option<u16> {
    Some(match ch.to_ascii_lowercase() {
        'a' => 0x00,
        's' => 0x01,
        'd' => 0x02,
        'f' => 0x03,
        'h' => 0x04,
        'g' => 0x05,
        'z' => 0x06,
        'x' => 0x07,
        'c' => 0x08,
        'v' => 0x09,
        'b' => 0x0B,
        'q' => 0x0C,
        'w' => 0x0D,
        'e' => 0x0E,
        'r' => 0x0F,
        'y' => 0x10,
        't' => 0x11,
        '1' => 0x12,
        '2' => 0x13,
        '3' => 0x14,
        '4' => 0x15,
        '6' => 0x16,
        '5' => 0x17,
        '=' => 0x18,
        '9' => 0x19,
        '7' => 0x1A,
        '-' => 0x1B,
        '8' => 0x1C,
        '0' => 0x1D,
        ']' => 0x1E,
        'o' => 0x1F,
        'u' => 0x20,
        '[' => 0x21,
        'i' => 0x22,
        'p' => 0x23,
        'l' => 0x25,
        'j' => 0x26,
        '\'' => 0x27,
        'k' => 0x28,
        ';' => 0x29,
        '\\' => 0x2A,
        ',' => 0x2B,
        '/' => 0x2C,
        'n' => 0x2D,
        'm' => 0x2E,
        '.' => 0x2F,
        '`' => 0x32,
        ' ' => 0x31,
        _ => return None,
    })
}

/// Extract a single Unicode scalar from a keysym like `"U00E9"` for fallback typing.
pub fn sym_char(sym: &str) -> Option<char> {
    let hex = sym.strip_prefix('U')?;
    let cp = u32::from_str_radix(hex, 16).ok()?;
    char::from_u32(cp)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_common_macos_shortcuts() {
        let cmd_c = keys::chord("cmd+c").unwrap();
        assert_eq!(chord_to_macos(&cmd_c), Some((0x08, FLAG_COMMAND)));

        let cmd_shift_p = keys::chord("cmd+shift+p").unwrap();
        assert_eq!(
            chord_to_macos(&cmd_shift_p),
            Some((0x23, FLAG_COMMAND | FLAG_SHIFT))
        );

        let ret = keys::chord("Return").unwrap();
        assert_eq!(chord_to_macos(&ret), Some((0x24, 0)));

        let alt_tab = keys::chord("option+Tab").unwrap();
        assert_eq!(chord_to_macos(&alt_tab), Some((0x30, FLAG_ALTERNATE)));

        let f4 = keys::chord("F4").unwrap();
        assert_eq!(chord_to_macos(&f4), Some((0x76, 0)));
    }

    #[test]
    fn unicode_fallback_extracts_char() {
        assert_eq!(sym_to_vk("U017C"), None);
        assert_eq!(sym_char("U017C"), Some('ż'));
        assert_eq!(sym_char("U1F600"), Some('😀'));
    }
}
