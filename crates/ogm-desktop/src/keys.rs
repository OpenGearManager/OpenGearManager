// SPDX-License-Identifier: MIT
//! Key names and their codes: Linux evdev (`linux/input-event-codes.h`) and Windows
//! virtual-key codes (Microsoft "Virtual-Key Codes" documentation).

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Key {
    pub name: &'static str,
    pub evdev: u16,
    pub vk: u16,
    /// Modifier keys are held while the rest of a combo is pressed.
    pub modifier: bool,
}

const fn k(name: &'static str, evdev: u16, vk: u16) -> Key {
    Key {
        name,
        evdev,
        vk,
        modifier: false,
    }
}

const fn m(name: &'static str, evdev: u16, vk: u16) -> Key {
    Key {
        name,
        evdev,
        vk,
        modifier: true,
    }
}

/// Every key name accepted in combos (lower case).
pub const KEYS: &[Key] = &[
    m("ctrl", 29, 0x11),
    m("shift", 42, 0x10),
    m("alt", 56, 0x12),
    m("super", 125, 0x5b),
    m("altgr", 100, 0xa5),
    k("a", 30, 0x41),
    k("b", 48, 0x42),
    k("c", 46, 0x43),
    k("d", 32, 0x44),
    k("e", 18, 0x45),
    k("f", 33, 0x46),
    k("g", 34, 0x47),
    k("h", 35, 0x48),
    k("i", 23, 0x49),
    k("j", 36, 0x4a),
    k("k", 37, 0x4b),
    k("l", 38, 0x4c),
    k("m", 50, 0x4d),
    k("n", 49, 0x4e),
    k("o", 24, 0x4f),
    k("p", 25, 0x50),
    k("q", 16, 0x51),
    k("r", 19, 0x52),
    k("s", 31, 0x53),
    k("t", 20, 0x54),
    k("u", 22, 0x55),
    k("v", 47, 0x56),
    k("w", 17, 0x57),
    k("x", 45, 0x58),
    k("y", 21, 0x59),
    k("z", 44, 0x5a),
    k("1", 2, 0x31),
    k("2", 3, 0x32),
    k("3", 4, 0x33),
    k("4", 5, 0x34),
    k("5", 6, 0x35),
    k("6", 7, 0x36),
    k("7", 8, 0x37),
    k("8", 9, 0x38),
    k("9", 10, 0x39),
    k("0", 11, 0x30),
    k("f1", 59, 0x70),
    k("f2", 60, 0x71),
    k("f3", 61, 0x72),
    k("f4", 62, 0x73),
    k("f5", 63, 0x74),
    k("f6", 64, 0x75),
    k("f7", 65, 0x76),
    k("f8", 66, 0x77),
    k("f9", 67, 0x78),
    k("f10", 68, 0x79),
    k("f11", 87, 0x7a),
    k("f12", 88, 0x7b),
    k("f13", 183, 0x7c),
    k("f14", 184, 0x7d),
    k("f15", 185, 0x7e),
    k("f16", 186, 0x7f),
    k("f17", 187, 0x80),
    k("f18", 188, 0x81),
    k("f19", 189, 0x82),
    k("f20", 190, 0x83),
    k("f21", 191, 0x84),
    k("f22", 192, 0x85),
    k("f23", 193, 0x86),
    k("f24", 194, 0x87),
    k("enter", 28, 0x0d),
    k("esc", 1, 0x1b),
    k("tab", 15, 0x09),
    k("space", 57, 0x20),
    k("backspace", 14, 0x08),
    k("delete", 111, 0x2e),
    k("insert", 110, 0x2d),
    k("home", 102, 0x24),
    k("end", 107, 0x23),
    k("pageup", 104, 0x21),
    k("pagedown", 109, 0x22),
    k("up", 103, 0x26),
    k("down", 108, 0x28),
    k("left", 105, 0x25),
    k("right", 106, 0x27),
    k("capslock", 58, 0x14),
    k("printscreen", 99, 0x2c),
    k("menu", 127, 0x5d),
    k("minus", 12, 0xbd),
    k("equal", 13, 0xbb),
    k("comma", 51, 0xbc),
    k("period", 52, 0xbe),
    k("slash", 53, 0xbf),
    k("semicolon", 39, 0xba),
    k("apostrophe", 40, 0xde),
    k("bracketleft", 26, 0xdb),
    k("bracketright", 27, 0xdd),
    k("backslash", 43, 0xdc),
    k("grave", 41, 0xc0),
    k("media_play_pause", 164, 0xb3),
    k("media_next", 163, 0xb0),
    k("media_previous", 165, 0xb1),
    k("media_stop", 166, 0xb2),
    k("volume_up", 115, 0xaf),
    k("volume_down", 114, 0xae),
    k("volume_mute", 113, 0xad),
];

const ALIASES: &[(&str, &str)] = &[
    ("control", "ctrl"),
    ("win", "super"),
    ("meta", "super"),
    ("cmd", "super"),
    ("return", "enter"),
    ("escape", "esc"),
    ("del", "delete"),
    ("ins", "insert"),
    ("pgup", "pageup"),
    ("pgdn", "pagedown"),
    ("print", "printscreen"),
    ("-", "minus"),
    ("=", "equal"),
    (",", "comma"),
    (".", "period"),
    ("/", "slash"),
    (";", "semicolon"),
    ("'", "apostrophe"),
    ("[", "bracketleft"),
    ("]", "bracketright"),
    ("\\", "backslash"),
    ("`", "grave"),
];

/// Look up a key by name (case-insensitive, with aliases such as `win` or `escape`).
pub fn key(name: &str) -> Result<Key, String> {
    let lower = name.trim().to_ascii_lowercase();
    let canonical = ALIASES
        .iter()
        .find(|(a, _)| *a == lower)
        .map_or(lower.as_str(), |(_, c)| c);
    KEYS.iter()
        .find(|k| k.name == canonical)
        .copied()
        .ok_or_else(|| format!("unknown key `{name}`"))
}

/// Parse `ctrl+shift+t` into keys, modifiers first.
pub fn parse_combo(combo: &str) -> Result<Vec<Key>, String> {
    let mut keys = combo
        .split('+')
        .map(|part| {
            if part.is_empty() {
                Err(format!("bad key combo `{combo}`"))
            } else {
                key(part)
            }
        })
        .collect::<Result<Vec<_>, _>>()?;
    if keys.is_empty() {
        return Err("empty key combo".into());
    }
    keys.sort_by_key(|k| !k.modifier);
    Ok(keys)
}

/// US-layout key and shift state for typing an ASCII character.
pub fn us_char(c: char) -> Option<(Key, bool)> {
    const SHIFTED: &[(char, &str)] = &[
        ('!', "1"),
        ('@', "2"),
        ('#', "3"),
        ('$', "4"),
        ('%', "5"),
        ('^', "6"),
        ('&', "7"),
        ('*', "8"),
        ('(', "9"),
        (')', "0"),
        ('_', "minus"),
        ('+', "equal"),
        ('<', "comma"),
        ('>', "period"),
        ('?', "slash"),
        (':', "semicolon"),
        ('"', "apostrophe"),
        ('{', "bracketleft"),
        ('}', "bracketright"),
        ('|', "backslash"),
        ('~', "grave"),
    ];
    match c {
        'a'..='z' | '0'..='9' => key(&c.to_string()).ok().map(|k| (k, false)),
        'A'..='Z' => key(&c.to_ascii_lowercase().to_string())
            .ok()
            .map(|k| (k, true)),
        ' ' => key("space").ok().map(|k| (k, false)),
        '\n' => key("enter").ok().map(|k| (k, false)),
        '\t' => key("tab").ok().map(|k| (k, false)),
        _ => {
            if let Some((_, name)) = SHIFTED.iter().find(|(s, _)| *s == c) {
                return key(name).ok().map(|k| (k, true));
            }
            key(&c.to_string()).ok().map(|k| (k, false))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn combos() {
        let c = parse_combo("T+Ctrl+shift").unwrap();
        let names: Vec<_> = c.iter().map(|k| k.name).collect();
        assert_eq!(names, ["ctrl", "shift", "t"]);
        assert_eq!(parse_combo("win+e").unwrap()[0].name, "super");
        assert!(parse_combo("ctrl++").is_err());
        assert!(parse_combo("hyper+x").is_err());
    }

    #[test]
    fn names_unique() {
        for (i, a) in KEYS.iter().enumerate() {
            assert!(KEYS[i + 1..].iter().all(|b| b.name != a.name), "{}", a.name);
        }
    }

    #[test]
    fn typing() {
        assert_eq!(us_char('A').map(|(k, s)| (k.name, s)), Some(("a", true)));
        assert_eq!(
            us_char('?').map(|(k, s)| (k.name, s)),
            Some(("slash", true))
        );
        assert_eq!(
            us_char('/').map(|(k, s)| (k.name, s)),
            Some(("slash", false))
        );
        assert_eq!(us_char('é'), None);
    }
}
