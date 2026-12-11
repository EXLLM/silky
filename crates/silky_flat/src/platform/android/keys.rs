//! Android 的 KeyEvent 键码与修饰键状态 → 界面的按键

use crate::input::{Chord, Mods};

// android.view.KeyEvent meta state bits.
const META_SHIFT_ON: i32 = 0x1;
const META_ALT_ON: i32 = 0x2;
const META_FUNCTION_ON: i32 = 0x8;
const META_CTRL_ON: i32 = 0x1000;
const META_META_ON: i32 = 0x10000;

pub(crate) fn mods_of(meta_state: i32) -> Mods {
    Mods {
        ctrl: meta_state & META_CTRL_ON != 0,
        alt: meta_state & META_ALT_ON != 0,
        shift: meta_state & META_SHIFT_ON != 0,
        meta: meta_state & META_META_ON != 0,
        fn_key: meta_state & META_FUNCTION_ON != 0,
    }
}

/// the UI's name for an Android key code, or `None` for keys the UI has no use for
/// (volume, media, camera...), which must be left to the system.
fn key_name(key_code: i32) -> Option<&'static str> {
    const LETTERS: [&str; 26] = [
        "a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l", "m", "n", "o", "p", "q", "r",
        "s", "t", "u", "v", "w", "x", "y", "z",
    ];
    const DIGITS: [&str; 10] = ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9"];
    const FUNCTION_KEYS: [&str; 12] = [
        "f1", "f2", "f3", "f4", "f5", "f6", "f7", "f8", "f9", "f10", "f11", "f12",
    ];
    Some(match key_code {
        7..=16 => DIGITS[(key_code - 7) as usize],
        29..=54 => LETTERS[(key_code - 29) as usize],
        131..=142 => FUNCTION_KEYS[(key_code - 131) as usize],
        144..=153 => DIGITS[(key_code - 144) as usize],
        19 => "up",
        20 => "down",
        21 => "left",
        22 => "right",
        55 => ",",
        56 => ".",
        61 => "tab",
        62 => "space",
        66 | 160 => "enter",
        67 => "backspace",
        68 => "`",
        69 => "-",
        70 => "=",
        71 => "[",
        72 => "]",
        73 => "\\",
        74 => ";",
        75 => "'",
        76 => "/",
        77 => "@",
        81 => "+",
        92 => "pageup",
        93 => "pagedown",
        111 => "escape",
        112 => "delete",
        122 => "home",
        123 => "end",
        124 => "insert",
        154 => "/",
        155 => "*",
        156 => "-",
        157 => "+",
        158 => ".",
        _ => return None,
    })
}

/// Builds the chord for a key event. `unicode_char` is
/// `KeyEvent.getUnicodeChar(metaState)` with Ctrl/Alt/Meta masked out, so it
/// carries the character the key types with Shift and Caps Lock applied.
pub(crate) fn chord_of(key_code: i32, unicode_char: i32, meta_state: i32) -> Option<Chord> {
    let mods = mods_of(meta_state);
    let typed = char::from_u32(unicode_char as u32).filter(|c| !c.is_control());
    let key = match key_name(key_code) {
        Some(name) => name.to_string(),
        // Keys the UI has no name for that still type a character (dead keys
        // already resolved by the OS, keys from non-Latin layouts).
        None => typed?.to_lowercase().to_string(),
    };
    let text = match key.as_str() {
        "enter" => Some("\n".to_string()),
        "tab" => Some("\t".to_string()),
        "space" => Some(" ".to_string()),
        _ => typed.map(String::from),
    }
    .filter(|_| !mods.ctrl && !mods.meta && !mods.alt);
    Some(Chord {
        mods,
        key,
        text,
    })
}
