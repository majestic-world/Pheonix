//! Keys reach programs in the terminal as Windows Terminal sends them: ConPTY's
//! win32-input-mode (`CSI Vk ; Sc ; Uc ; Kd ; Cs ; Rc _`) carries the virtual key, the
//! character and every modifier, so the console delivers the same key events a
//! native console would and each program decodes its shortcuts itself.
use gpui::Keystroke;
use windows::Win32::UI::Input::KeyboardAndMouse::{MAPVK_VK_TO_VSC, MapVirtualKeyW, VkKeyScanW};

const LEFT_ALT: u32 = 0x2;
const LEFT_CTRL: u32 = 0x8;
const SHIFT: u32 = 0x10;
const ENHANCED: u32 = 0x100;

/// A key press and release for `vk`, carrying `unicode` and the console modifier `state`.
fn event(vk: u16, unicode: u16, state: u32) -> Vec<u8> {
    let scan = unsafe { MapVirtualKeyW(u32::from(vk), MAPVK_VK_TO_VSC) };
    format!("\x1b[{vk};{scan};{unicode};1;{state};1_\x1b[{vk};{scan};{unicode};0;{state};1_")
        .into_bytes()
}

/// Virtual key, the character it types unmodified, and whether it is an extended key.
fn virtual_key(key: &str) -> Option<(u16, u16, bool)> {
    let named = match key {
        "enter" => (0x0d, 13, false),
        "tab" => (0x09, 9, false),
        "escape" => (0x1b, 27, false),
        "backspace" => (0x08, 8, false),
        "space" => (0x20, 32, false),
        "pageup" => (0x21, 0, true),
        "pagedown" => (0x22, 0, true),
        "end" => (0x23, 0, true),
        "home" => (0x24, 0, true),
        "left" => (0x25, 0, true),
        "up" => (0x26, 0, true),
        "right" => (0x27, 0, true),
        "down" => (0x28, 0, true),
        "insert" => (0x2d, 0, true),
        "delete" => (0x2e, 0, true),
        _ => {
            if let Some(n) = key.strip_prefix('f').and_then(|n| n.parse::<u16>().ok())
                && (1..=24).contains(&n)
            {
                return Some((0x6f + n, 0, false));
            }
            let mut chars = key.chars();
            let (Some(c), None) = (chars.next(), chars.next()) else {
                return None;
            };
            let unit = u16::try_from(u32::from(c)).ok()?;
            if c.is_ascii_alphanumeric() {
                return Some((c.to_ascii_uppercase() as u16, unit, false));
            }
            // Punctuation sits on layout-specific keys; ask the active layout.
            let scan = unsafe { VkKeyScanW(unit) };
            if scan == -1 {
                return None;
            }
            return Some(((scan as u16) & 0xff, unit, false));
        }
    };
    Some(named)
}

/// What a console delivers as the character of `base` with Ctrl held.
fn control_char(base: u16) -> u16 {
    match base {
        0x40..=0x5f => base - 0x40,
        0x60..=0x7f => base - 0x60,
        0x2d => 0x1f,
        _ => 0,
    }
}

/// Text is delivered by the OS input handler, with its layout, Caps Lock and composition.
/// Only encode physical keys and shortcuts that weren't translated to printable text.
pub fn encode(k: &Keystroke, prefer_character_input: bool) -> Option<Vec<u8>> {
    if k.key_char.is_some() && ((!k.modifiers.control && !k.modifiers.alt)
        || (k.modifiers.control && k.modifiers.alt && prefer_character_input)) {
        return None;
    }
    let (vk, base, enhanced) = virtual_key(&k.key)?;
    let m = &k.modifiers;
    let mut state = 0;
    if m.shift {
        state |= SHIFT;
    }
    if m.control {
        state |= LEFT_CTRL;
    }
    if m.alt {
        state |= LEFT_ALT;
    }
    if enhanced {
        state |= ENHANCED;
    }
    let shifted = if m.shift && base < 0x80 && (base as u8).is_ascii_alphabetic() {
        (base as u8).to_ascii_uppercase() as u16
    } else {
        base
    };
    // Ctrl turns printable keys into control characters; Enter, Tab and the like keep theirs.
    let unicode = if m.control && !m.alt && base >= 0x20 {
        control_char(shifted)
    } else {
        shifted
    };
    Some(event(vk, unicode, state))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(text: &'static str) -> String {
        String::from_utf8(encode(&Keystroke::parse(text).unwrap(), false).unwrap()).unwrap()
    }

    #[test]
    fn translated_text_is_not_sent_again_as_a_physical_key() {
        for (physical, typed, prefer_text) in [
            ("a", "A", false), ("shift-a", "a", false), ("ctrl-alt-q", "@", true),
        ] {
            let mut key = Keystroke::parse(physical).unwrap();
            key.key_char = Some(typed.into());
            assert!(encode(&key, prefer_text).is_none());
        }
    }

    #[test]
    fn modified_keys_carry_their_virtual_key_character_and_modifiers() {
        // An unhandled clipboard format forwards the original shortcut.
        assert_eq!(keys("ctrl-v"), "\x1b[86;47;22;1;8;1_\x1b[86;47;22;0;8;1_");
        assert_eq!(keys("alt-v"), "\x1b[86;47;118;1;2;1_\x1b[86;47;118;0;2;1_");
        assert_eq!(keys("shift-enter"), "\x1b[13;28;13;1;16;1_\x1b[13;28;13;0;16;1_");
        assert_eq!(keys("shift-tab"), "\x1b[9;15;9;1;16;1_\x1b[9;15;9;0;16;1_");
        assert_eq!(keys("ctrl-left"), "\x1b[37;75;0;1;264;1_\x1b[37;75;0;0;264;1_");
        assert_eq!(keys("ctrl-space"), "\x1b[32;57;0;1;8;1_\x1b[32;57;0;0;8;1_");
        assert_eq!(keys("f5"), "\x1b[116;63;0;1;0;1_\x1b[116;63;0;0;0;1_");
        assert!(encode(&Keystroke::parse("ctrl-shift-t").unwrap(), false).is_some());
    }
}
