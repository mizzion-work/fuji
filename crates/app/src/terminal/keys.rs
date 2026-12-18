//! Keystroke → bytes for the PTY (xterm conventions), and paste encoding.
//!
//! Plain functions, no GPUI window needed. `⌘` shortcuts are never turned
//! into bytes: they stay app shortcuts (copy, paste, close tab, ...).
//! Which keys the view sends from here and which it leaves to the IME is
//! decided by [`super::ime::route_key`].

use gpui_kit::Keystroke;

/// Terminal state that changes what a key sends.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct KeyMode {
    /// DECCKM: arrows / Home / End send `ESC O x` instead of `ESC [ x`.
    pub app_cursor: bool,
    /// Option (Alt) acts as Meta: sends `ESC` + the unmodified key instead
    /// of the character macOS composes (`ß` for ⌥S).
    pub option_as_meta: bool,
}

/// xterm modifier parameter: 1 + shift + 2·alt + 4·ctrl.
fn modifier_param(shift: bool, alt: bool, ctrl: bool) -> u8 {
    1 + shift as u8 + 2 * alt as u8 + 4 * ctrl as u8
}

/// `ESC [ 1 ; m X` with modifiers, `ESC [ X` / `ESC O X` without.
fn cursor_key(letter: char, shift: bool, alt: bool, ctrl: bool, mode: KeyMode) -> Vec<u8> {
    let m = modifier_param(shift, alt, ctrl);
    if m > 1 {
        format!("\x1b[1;{m}{letter}").into_bytes()
    } else if mode.app_cursor {
        format!("\x1bO{letter}").into_bytes()
    } else {
        format!("\x1b[{letter}").into_bytes()
    }
}

/// `ESC [ n ~` / `ESC [ n ; m ~`.
fn tilde_key(n: u8, shift: bool, alt: bool, ctrl: bool) -> Vec<u8> {
    let m = modifier_param(shift, alt, ctrl);
    if m > 1 {
        format!("\x1b[{n};{m}~").into_bytes()
    } else {
        format!("\x1b[{n}~").into_bytes()
    }
}

/// Control code for ctrl + `key` (`ctrl-a` → 0x01, `ctrl-[` → ESC, ...).
fn control_byte(key: &str) -> Option<u8> {
    let mut chars = key.chars();
    let c = chars.next()?;
    if chars.next().is_some() {
        return None;
    }
    match c.to_ascii_lowercase() {
        c @ 'a'..='z' => Some(c as u8 - b'a' + 1),
        '@' | '2' | ' ' => Some(0),
        '[' | '3' => Some(0x1b),
        '\\' | '4' => Some(0x1c),
        ']' | '5' => Some(0x1d),
        '^' | '6' | '~' => Some(0x1e),
        '_' | '-' | '7' | '/' => Some(0x1f),
        '?' | '8' => Some(0x7f),
        _ => None,
    }
}

fn with_meta(alt: bool, mut bytes: Vec<u8>) -> Vec<u8> {
    if alt {
        bytes.insert(0, 0x1b);
    }
    bytes
}

/// Non-printing keys that always go to the PTY through [`key_to_bytes`],
/// whatever the modifiers (`space` is text unless ctrl is held).
pub fn is_special_key(key: &str) -> bool {
    matches!(
        key,
        "enter"
            | "backspace"
            | "tab"
            | "escape"
            | "up"
            | "down"
            | "left"
            | "right"
            | "home"
            | "end"
            | "insert"
            | "delete"
            | "pageup"
            | "pagedown"
            | "f1"
            | "f2"
            | "f3"
            | "f4"
            | "f5"
            | "f6"
            | "f7"
            | "f8"
            | "f9"
            | "f10"
            | "f11"
            | "f12"
    )
}

/// Bytes to send for a key press, or `None` when the terminal should not
/// consume it (⌘ shortcuts, bare modifier keys, unknown keys).
pub fn key_to_bytes(ks: &Keystroke, mode: KeyMode) -> Option<Vec<u8>> {
    let m = ks.modifiers;
    if m.platform {
        return None;
    }
    let (shift, ctrl) = (m.shift, m.control);
    // Option counts as a modifier for special keys always, and for text
    // only when it acts as Meta.
    let alt = m.alt;
    let key = ks.key.as_str();
    let named = match key {
        "enter" => Some(with_meta(alt, b"\r".to_vec())),
        "backspace" => Some(with_meta(alt, vec![if ctrl { 0x08 } else { 0x7f }])),
        "tab" if shift => Some(b"\x1b[Z".to_vec()),
        "tab" => Some(with_meta(alt, b"\t".to_vec())),
        "escape" => Some(with_meta(alt, b"\x1b".to_vec())),
        "space" if ctrl => Some(with_meta(alt, vec![0])),
        "up" => Some(cursor_key('A', shift, alt, ctrl, mode)),
        "down" => Some(cursor_key('B', shift, alt, ctrl, mode)),
        "right" => Some(cursor_key('C', shift, alt, ctrl, mode)),
        "left" => Some(cursor_key('D', shift, alt, ctrl, mode)),
        "home" => Some(cursor_key('H', shift, alt, ctrl, mode)),
        "end" => Some(cursor_key('F', shift, alt, ctrl, mode)),
        "insert" => Some(tilde_key(2, shift, alt, ctrl)),
        "delete" => Some(tilde_key(3, shift, alt, ctrl)),
        "pageup" => Some(tilde_key(5, shift, alt, ctrl)),
        "pagedown" => Some(tilde_key(6, shift, alt, ctrl)),
        "f1" | "f2" | "f3" | "f4" => {
            let letter = match key {
                "f1" => 'P',
                "f2" => 'Q',
                "f3" => 'R',
                _ => 'S',
            };
            let p = modifier_param(shift, alt, ctrl);
            Some(if p > 1 {
                format!("\x1b[1;{p}{letter}").into_bytes()
            } else {
                format!("\x1bO{letter}").into_bytes()
            })
        }
        "f5" => Some(tilde_key(15, shift, alt, ctrl)),
        "f6" => Some(tilde_key(17, shift, alt, ctrl)),
        "f7" => Some(tilde_key(18, shift, alt, ctrl)),
        "f8" => Some(tilde_key(19, shift, alt, ctrl)),
        "f9" => Some(tilde_key(20, shift, alt, ctrl)),
        "f10" => Some(tilde_key(21, shift, alt, ctrl)),
        "f11" => Some(tilde_key(23, shift, alt, ctrl)),
        "f12" => Some(tilde_key(24, shift, alt, ctrl)),
        _ => None,
    };
    if named.is_some() {
        return named;
    }

    // ctrl + key → control code (option adds ESC when it acts as Meta).
    if ctrl {
        let b = control_byte(key)?;
        return Some(with_meta(alt && mode.option_as_meta, vec![b]));
    }

    // Option as Meta: ESC + the key itself (shifted if shift is down).
    if alt && mode.option_as_meta {
        let base = if key == "space" { " " } else { key };
        if base.chars().count() == 1 {
            let s = if shift {
                base.to_uppercase()
            } else {
                base.to_string()
            };
            return Some(with_meta(true, s.into_bytes()));
        }
        return None;
    }

    // Printable text (what the keyboard layout composed).
    match ks.key_char.as_deref() {
        Some(text) if !text.is_empty() => Some(text.as_bytes().to_vec()),
        _ if key == "space" => Some(b" ".to_vec()),
        _ => None,
    }
}

/// Bytes for pasting `text`: wrapped in `ESC[200~ … ESC[201~` when the
/// application enabled bracketed paste, otherwise with newlines turned into
/// carriage returns (what a typed Enter sends).
pub fn paste_bytes(text: &str, bracketed: bool) -> Vec<u8> {
    if bracketed {
        // A pasted end marker must not end the paste early.
        let clean = text.replace("\x1b[201~", "");
        let mut out = b"\x1b[200~".to_vec();
        out.extend_from_slice(clean.as_bytes());
        out.extend_from_slice(b"\x1b[201~");
        out
    } else {
        text.replace("\r\n", "\r").replace('\n', "\r").into_bytes()
    }
}

/// What a file drop types: each path quoted for the shell, separated and
/// followed by a space (as Terminal.app, iTerm2 and Ghostty do), so an agent
/// such as Claude Code sees a path it can attach.
pub fn dropped_paths_text<P: AsRef<std::path::Path>>(paths: &[P], windows: bool) -> String {
    let mut out = String::new();
    for p in paths {
        out.push_str(&quote_path(&p.as_ref().to_string_lossy(), windows));
        out.push(' ');
    }
    out
}

/// One path quoted for the shell. Unix: backslash before every ASCII
/// character the shell treats specially (non-ASCII letters such as Thai stay
/// as they are); a path with control characters goes in single quotes, since
/// a backslash before a newline would join lines. Windows: double quotes
/// when the path holds a space or a character cmd/PowerShell treat specially.
fn quote_path(path: &str, windows: bool) -> String {
    if windows {
        let plain = path
            .chars()
            .all(|c| !c.is_whitespace() && !"&()[]{}^=;!'+,`~$@#%".contains(c));
        return if plain || path.is_empty() {
            path.to_string()
        } else {
            format!("\"{path}\"")
        };
    }
    if path.chars().any(char::is_control) {
        return format!("'{}'", path.replace('\'', "'\\''"));
    }
    let mut out = String::with_capacity(path.len());
    for c in path.chars() {
        let safe = !c.is_ascii() || c.is_ascii_alphanumeric() || "_-./,:@+%=".contains(c);
        if !safe {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::Modifiers;

    fn ks(key: &str, ch: Option<&str>, f: impl FnOnce(&mut Modifiers)) -> Keystroke {
        let mut modifiers = Modifiers::default();
        f(&mut modifiers);
        Keystroke {
            modifiers,
            key: key.into(),
            key_char: ch.map(Into::into),
        }
    }

    fn plain(key: &str, ch: Option<&str>) -> Keystroke {
        ks(key, ch, |_| {})
    }

    fn bytes(k: &Keystroke) -> Vec<u8> {
        key_to_bytes(k, KeyMode::default()).unwrap()
    }

    #[test]
    fn printable_text_and_basic_keys() {
        assert_eq!(bytes(&plain("a", Some("a"))), b"a");
        assert_eq!(bytes(&ks("a", Some("A"), |m| m.shift = true)), b"A");
        assert_eq!(bytes(&plain("q", Some("ๆ"))), "ๆ".as_bytes());
        assert_eq!(bytes(&plain("space", Some(" "))), b" ");
        assert_eq!(bytes(&plain("enter", None)), b"\r");
        assert_eq!(bytes(&plain("backspace", None)), b"\x7f");
        assert_eq!(bytes(&plain("tab", None)), b"\t");
        assert_eq!(bytes(&ks("tab", None, |m| m.shift = true)), b"\x1b[Z");
        assert_eq!(bytes(&plain("escape", None)), b"\x1b");
    }

    #[test]
    fn arrows_respect_app_cursor_mode() {
        assert_eq!(bytes(&plain("up", None)), b"\x1b[A");
        assert_eq!(bytes(&plain("left", None)), b"\x1b[D");
        let app = KeyMode {
            app_cursor: true,
            ..Default::default()
        };
        assert_eq!(key_to_bytes(&plain("up", None), app).unwrap(), b"\x1bOA");
        assert_eq!(key_to_bytes(&plain("home", None), app).unwrap(), b"\x1bOH");
        // Modifiers always use the CSI form.
        assert_eq!(
            key_to_bytes(&ks("right", None, |m| m.control = true), app).unwrap(),
            b"\x1b[1;5C"
        );
        assert_eq!(bytes(&ks("up", None, |m| m.shift = true)), b"\x1b[1;2A");
    }

    #[test]
    fn navigation_and_function_keys() {
        assert_eq!(bytes(&plain("home", None)), b"\x1b[H");
        assert_eq!(bytes(&plain("end", None)), b"\x1b[F");
        assert_eq!(bytes(&plain("pageup", None)), b"\x1b[5~");
        assert_eq!(bytes(&plain("pagedown", None)), b"\x1b[6~");
        assert_eq!(bytes(&plain("delete", None)), b"\x1b[3~");
        assert_eq!(bytes(&plain("f1", None)), b"\x1bOP");
        assert_eq!(bytes(&plain("f4", None)), b"\x1bOS");
        assert_eq!(bytes(&plain("f5", None)), b"\x1b[15~");
        assert_eq!(bytes(&plain("f12", None)), b"\x1b[24~");
        assert_eq!(bytes(&ks("f5", None, |m| m.shift = true)), b"\x1b[15;2~");
        assert_eq!(bytes(&ks("f1", None, |m| m.control = true)), b"\x1b[1;5P");
    }

    #[test]
    fn control_letters() {
        assert_eq!(bytes(&ks("c", Some("c"), |m| m.control = true)), [0x03]);
        assert_eq!(bytes(&ks("a", None, |m| m.control = true)), [0x01]);
        assert_eq!(bytes(&ks("z", None, |m| m.control = true)), [0x1a]);
        assert_eq!(bytes(&ks("[", None, |m| m.control = true)), [0x1b]);
        assert_eq!(bytes(&ks("space", None, |m| m.control = true)), [0x00]);
        assert_eq!(bytes(&ks("backspace", None, |m| m.control = true)), [0x08]);
        assert!(key_to_bytes(&ks("=", None, |m| m.control = true), KeyMode::default()).is_none());
    }

    #[test]
    fn option_as_meta_or_composed_text() {
        let meta = KeyMode {
            option_as_meta: true,
            ..Default::default()
        };
        let opt_b = ks("b", Some("∫"), |m| m.alt = true);
        assert_eq!(key_to_bytes(&opt_b, meta).unwrap(), b"\x1bb");
        assert_eq!(
            key_to_bytes(&opt_b, KeyMode::default()).unwrap(),
            "∫".as_bytes()
        );
        let opt_shift_b = ks("b", Some("ı"), |m| {
            m.alt = true;
            m.shift = true
        });
        assert_eq!(key_to_bytes(&opt_shift_b, meta).unwrap(), b"\x1bB");
        // Option + special keys always add the modifier.
        assert_eq!(bytes(&ks("enter", None, |m| m.alt = true)), b"\x1b\r");
        assert_eq!(bytes(&ks("left", None, |m| m.alt = true)), b"\x1b[1;3D");
        let ctrl_meta = ks("x", None, |m| {
            m.alt = true;
            m.control = true
        });
        assert_eq!(key_to_bytes(&ctrl_meta, meta).unwrap(), [0x1b, 0x18]);
    }

    #[test]
    fn command_shortcuts_are_not_terminal_input() {
        let k = ks("c", Some("c"), |m| m.platform = true);
        assert!(key_to_bytes(&k, KeyMode::default()).is_none());
        assert!(key_to_bytes(&plain("shift", None), KeyMode::default()).is_none());
    }

    #[test]
    fn every_special_key_has_bytes() {
        for key in [
            "enter",
            "backspace",
            "tab",
            "escape",
            "up",
            "down",
            "left",
            "right",
            "home",
            "end",
            "insert",
            "delete",
            "pageup",
            "pagedown",
            "f1",
            "f2",
            "f3",
            "f4",
            "f5",
            "f6",
            "f7",
            "f8",
            "f9",
            "f10",
            "f11",
            "f12",
        ] {
            assert!(is_special_key(key), "{key}");
            assert!(
                key_to_bytes(&plain(key, None), KeyMode::default()).is_some(),
                "{key}"
            );
        }
        assert!(!is_special_key("space"));
        assert!(!is_special_key("a"));
    }

    #[test]
    fn paste_encoding() {
        assert_eq!(paste_bytes("a\nb\r\nc", false), b"a\rb\rc");
        assert_eq!(paste_bytes("ls\n", true), b"\x1b[200~ls\n\x1b[201~");
        assert_eq!(
            paste_bytes("x\x1b[201~y", true),
            b"\x1b[200~xy\x1b[201~".to_vec()
        );
    }

    #[test]
    fn dropped_paths_are_shell_quoted() {
        let t = |p: &[&str]| dropped_paths_text(p, false);
        assert_eq!(t(&["/tmp/shot.png"]), "/tmp/shot.png ");
        assert_eq!(
            t(&["/Users/mee/Desktop/Screen Shot (1).png"]),
            "/Users/mee/Desktop/Screen\\ Shot\\ \\(1\\).png "
        );
        assert_eq!(t(&["/a/it's & $x"]), "/a/it\\'s\\ \\&\\ \\$x ");
        assert_eq!(t(&["/รูป/ภาพ.png"]), "/รูป/ภาพ.png ");
        assert_eq!(t(&["/a", "/b c"]), "/a /b\\ c ");
        assert_eq!(t(&["/a\nb'c"]), "'/a\nb'\\''c' ");
        let w = |p: &[&str]| dropped_paths_text(p, true);
        assert_eq!(w(&["C:\\img.png"]), "C:\\img.png ");
        assert_eq!(w(&["C:\\My Pics\\a.png"]), "\"C:\\My Pics\\a.png\" ");
    }
}
