//! Which keys type a text, on the keyboard that the VM has.

use anyhow::{Result, bail};

pub const SHIFT: u32 = 0x2a;
pub const CTRL: u32 = 0x1d;
pub const ALT: u32 = 0x38;
const ALTGR: u32 = 0xb8;
const SPACE: u32 = 0x39;

/// Row by row: the first key, and what each key types alone and with Shift.
type Rows = &'static [(u32, &'static str, &'static str)];
const US: Rows = &[
    (0x29, "`", "~"),
    (0x02, "1234567890-=", "!@#$%^&*()_+"),
    (0x10, "qwertyuiop[]", "QWERTYUIOP{}"),
    (0x1e, "asdfghjkl;'", "ASDFGHJKL:\""),
    (0x2b, "\\", "|"),
    (0x2c, "zxcvbnm,./", "ZXCVBNM<>?"),
];
const SE: Rows = &[
    (0x29, "§", "½"),
    (0x02, "1234567890+´", "!\"#¤%&/()=?`"),
    (0x10, "qwertyuiopå¨", "QWERTYUIOPÅ^"),
    (0x1e, "asdfghjklöä", "ASDFGHJKLÖÄ"),
    (0x2b, "'", "*"),
    (0x56, "<", ">"),
    (0x2c, "zxcvbnm,.-", "ZXCVBNM;:_"),
];
/// With AltGr on a Swedish keyboard.
const SE_ALTGR: &[(char, u32)] = &[('@', 3), ('£', 4), ('$', 5), ('{', 8), ('[', 9), (']', 10), ('}', 11), ('\\', 12), ('~', 0x1b), ('|', 0x56), ('€', 0x12)];
/// These wait for the next letter there, so a space follows.
const SE_DEAD: &str = "´`¨^~";
/// Letters made of two keys there.
const SE_ACCENTS: &[(char, &str)] = &[('´', "éeáaíióoúuÉEÁAÍIÓOÚU"), ('`', "èeàaìiòoùuÈEÀA"), ('¨', "üuëeïiÜUËE"), ('^', "êeâaîiôoûuÊEÂA"), ('~', "ñnãaõoÑN")];

/// Keys that go down together, one group after the other.
pub type Strokes = Vec<Vec<u32>>;

fn one(c: char, swedish: bool) -> Option<Vec<u32>> {
    match c {
        ' ' => return Some(vec![SPACE]),
        '\n' => return Some(vec![0x1c]),
        '\t' => return Some(vec![0x0f]),
        _ => {}
    }
    for (first, plain, shifted) in if swedish { SE } else { US } {
        if let Some(i) = plain.chars().position(|p| p == c) {
            return Some(vec![first + i as u32]);
        }
        if let Some(i) = shifted.chars().position(|p| p == c) {
            return Some(vec![SHIFT, first + i as u32]);
        }
    }
    let altgr = SE_ALTGR.iter().find(|(a, _)| swedish && *a == c);
    altgr.map(|(_, key)| vec![ALTGR, *key])
}

pub fn text(text: &str, keyboard: &str) -> Result<Strokes> {
    let swedish = keyboard != "us";
    let mut strokes = vec![];
    for c in text.replace("\r\n", "\n").chars() {
        if let Some(keys) = one(c, swedish) {
            strokes.push(keys);
            if swedish && SE_DEAD.contains(c) {
                strokes.push(vec![SPACE]);
            }
            continue;
        }
        let accent = SE_ACCENTS.iter().filter(|_| swedish).find_map(|(dead, pairs)| {
            let pairs: Vec<char> = pairs.chars().collect();
            pairs.chunks(2).find(|p| p[0] == c).map(|p| (*dead, p[1]))
        });
        let Some((dead, letter)) = accent else { bail!("\"{c}\" is not on the VM's keyboard. Nothing was typed") };
        strokes.extend([one(dead, swedish), one(letter, swedish)].into_iter().flatten());
    }
    Ok(strokes)
}

/// Keys pressed together, by name: "ctrl", "shift", "f5", "a".
pub fn chord(names: &[&str], keyboard: &str) -> Result<Vec<u32>> {
    names.iter().map(|name| {
        let lower = name.to_lowercase();
        Ok(match &*lower {
            "ctrl" | "control" => CTRL,
            "shift" => SHIFT,
            "alt" => ALT,
            "altgr" => ALTGR,
            "win" | "super" | "meta" | "cmd" => 0xdb,
            "enter" | "return" => 0x1c,
            "tab" => 0x0f,
            "esc" | "escape" => 0x01,
            "backspace" => 0x0e,
            "space" => SPACE,
            "delete" | "del" => 0xd3,
            "insert" => 0xd2,
            "home" => 0xc7,
            "end" => 0xcf,
            "pageup" | "page_up" => 0xc9,
            "pagedown" | "page_down" => 0xd1,
            "up" => 0xc8,
            "down" => 0xd0,
            "left" => 0xcb,
            "right" => 0xcd,
            "menu" => 0xdd,
            "printscreen" => 0xb7,
            "capslock" => 0x3a,
            f if f.len() > 1 && f.starts_with('f') && f[1..].parse::<u32>().is_ok_and(|n| (1..=12).contains(&n)) => match f[1..].parse::<u32>()? {
                11 => 0x57,
                12 => 0x58,
                n => 0x3a + n,
            },
            c if c.chars().count() == 1 => match one(c.chars().next().unwrap_or(' '), keyboard != "us").as_deref() {
                // The plain key: what Shift does with it is asked for by name.
                Some([.., key]) => *key,
                _ => bail!("there is no key \"{name}\" on the VM's keyboard"),
            },
            _ => bail!("the key \"{name}\" is not known"),
        })
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::{chord, text};

    #[test]
    fn both_keyboards_type_what_was_asked() {
        // On a Swedish keyboard "/" is Shift+7, and "@" AltGr+2.
        assert_eq!(text("a/@\n", "se").unwrap(), [vec![0x1e], vec![0x2a, 8], vec![0xb8, 3], vec![0x1c]]);
        assert_eq!(text("a/@", "us").unwrap(), [vec![0x1e], vec![0x35], vec![0x2a, 3]]);
        assert_eq!(text("~é", "se").unwrap(), [vec![0xb8, 0x1b], vec![0x39], vec![0x0d], vec![0x12]]);
        assert!(text("å", "us").is_err() && text("漢", "se").is_err());
        // All of ASCII can be typed on both.
        for keyboard in ["se", "us"] {
            text(&(' '..='~').collect::<String>(), keyboard).unwrap();
        }
        assert_eq!(chord(&["Ctrl", "Shift", "F11"], "se").unwrap(), [0x1d, 0x2a, 0x57]);
        assert_eq!(chord(&["ctrl", "c"], "us").unwrap(), [0x1d, 0x2e]);
        assert!(chord(&["f13"], "us").is_err() && chord(&["hyper"], "us").is_err());
    }
}
