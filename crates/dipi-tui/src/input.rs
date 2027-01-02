use crate::events::TuiMsg;
use crate::terminal::{esc_timeout_ms, read_byte_blocking, read_byte_timeout, read_utf8_char};
use tokio::sync::mpsc;

#[derive(Debug, Clone)]
pub(crate) enum Key {
    Char(char),
    Paste(String),
    Enter,
    CtrlEnter,
    CtrlE,
    Newline,
    Backspace,
    Delete,
    Left,
    Right,
    Up,
    Down,
    PageUp,
    PageDown,
    JumpBottom,
    WheelUp { x: usize, y: usize },
    WheelDown { x: usize, y: usize },
    MouseDown { x: usize, y: usize },
    MouseDrag { x: usize, y: usize },
    MouseUp { x: usize, y: usize },
    MouseMove { x: usize, y: usize },
    Home,
    End,
    ShiftHome,
    ShiftEnd,
    ShiftUp,
    ShiftDown,
    ShiftLeft,
    ShiftRight,
    CtrlLeft,
    CtrlRight,
    CtrlZ,
    CtrlY,
    Tab,
    Esc,
    CtrlC,
    CtrlB,
    CtrlF,
    CtrlT,
    CtrlN,
    CtrlU,
    CtrlG,
    CtrlO,
    CtrlP,
    CtrlQ,
    CtrlR,
    ShiftTab,
}

pub(crate) fn spawn_input_thread(tx: mpsc::UnboundedSender<TuiMsg>) {
    std::thread::spawn(move || {
        while let Some(first) = read_byte_blocking() {
            let key = if first == 0x1b {
                parse_escape()
            } else {
                match first {
                    0x02 => Some(Key::CtrlB),
                    0x03 => Some(Key::CtrlC),
                    0x05 => Some(Key::CtrlE),
                    0x06 => Some(Key::CtrlF),
                    0x0d => Some(Key::Enter),
                    0x0a => Some(Key::Newline),
                    0x0e => Some(Key::CtrlN),
                    0x7f | 0x08 => Some(Key::Backspace),
                    0x07 => Some(Key::CtrlG),
                    0x09 => Some(Key::Tab),
                    0x0f => Some(Key::CtrlO),
                    0x10 => Some(Key::CtrlP),
                    0x11 => Some(Key::CtrlQ),
                    0x12 => Some(Key::CtrlR),
                    0x14 => Some(Key::CtrlT),
                    0x15 => Some(Key::CtrlU),
                    0x19 => Some(Key::CtrlY),
                    0x1a => Some(Key::CtrlZ),
                    b if b < 0x20 => None,
                    b => Some(Key::Char(read_utf8_char(b))),
                }
            };
            if let Some(key) = key
                && tx.send(TuiMsg::Key(key)).is_err()
            {
                break;
            }
        }
    });
}

pub(crate) fn parse_escape() -> Option<Key> {
    let timeout = esc_timeout_ms();
    let Some(next) = read_byte_timeout(timeout) else {
        return Some(Key::Esc);
    };
    if next == b'\r' || next == b'\n' {
        // Legacy Alt+Enter sequence kept as a compatibility alias for Ctrl+Enter
        // (the Windows Terminal Alt+Enter shortcut is intercepted by the terminal).
        return Some(Key::CtrlEnter);
    }
    if next == b'O' {
        let b = read_byte_timeout(timeout)?;
        return parse_ss3_sequence(b as char);
    }
    if next != b'[' {
        return Some(Key::Esc);
    }
    let mut seq = String::new();
    loop {
        let b = read_byte_timeout(timeout)?;
        let c = b as char;
        seq.push(c);
        if b.is_ascii_alphabetic() || b == b'~' {
            break;
        }
        if seq.len() > 32 {
            return None;
        }
    }
    parse_csi_sequence(&seq)
}

pub(crate) fn parse_ss3_sequence(final_byte: char) -> Option<Key> {
    match final_byte {
        'A' => Some(Key::Up),
        'B' => Some(Key::Down),
        'C' => Some(Key::Right),
        'D' => Some(Key::Left),
        'H' => Some(Key::Home),
        'F' => Some(Key::End),
        _ => None,
    }
}

pub(crate) fn parse_csi_sequence(seq: &str) -> Option<Key> {
    if let Some(body) = seq.strip_prefix('<') {
        // SGR mouse report: <button;x;yM (press/wheel) or m (release).
        let pressed = seq.ends_with('M');
        let body = body.trim_end_matches(['M', 'm']);
        let fields: Vec<&str> = body.split(';').collect();
        let code = fields.first()?.parse::<u32>().ok()?;
        let base = code & !(4 | 8 | 16); // strip Shift/Alt/Ctrl modifier bits
        let x = fields.get(1)?.parse::<usize>().ok()?;
        let y = fields.get(2)?.parse::<usize>().ok()?;
        return match base {
            64 => Some(Key::WheelUp { x, y }),
            65 => Some(Key::WheelDown { x, y }),
            0 if pressed => Some(Key::MouseDown { x, y }),
            0 if !pressed => Some(Key::MouseUp { x, y }),
            32 if pressed => Some(Key::MouseDrag { x, y }),
            35 if pressed => Some(Key::MouseMove { x, y }),
            _ => None,
        };
    }
    if seq == "1;5F" || seq == "1;5~" {
        return Some(Key::JumpBottom);
    }
    if is_shift_enter_csi(seq) {
        return Some(Key::Newline);
    }
    if is_ctrl_enter_csi(seq) {
        return Some(Key::CtrlEnter);
    }
    if is_plain_enter_csi(seq) {
        return Some(Key::Enter);
    }
    if let Some(key) = parse_modified_arrow(seq) {
        return Some(key);
    }
    match seq {
        "A" => Some(Key::Up),
        "B" => Some(Key::Down),
        "C" => Some(Key::Right),
        "D" => Some(Key::Left),
        "H" | "1~" | "7~" => Some(Key::Home),
        "F" | "4~" | "8~" => Some(Key::End),
        "3~" => Some(Key::Delete),
        "5~" => Some(Key::PageUp),
        "6~" => Some(Key::PageDown),
        "2A" => Some(Key::ShiftUp),
        "2B" => Some(Key::ShiftDown),
        "2C" => Some(Key::ShiftRight),
        "2D" => Some(Key::ShiftLeft),
        "5C" => Some(Key::CtrlRight),
        "5D" => Some(Key::CtrlLeft),
        "Z" => Some(Key::ShiftTab),
        "200~" => {
            let bytes = read_bracketed_paste_with(10 * 1024 * 1024, || read_byte_timeout(2000));
            Some(Key::Paste(String::from_utf8_lossy(&bytes).into_owned()))
        }
        _ => None,
    }
}

/// Read bracketed-paste payload until `ESC[201~`, storing at most `max_bytes`
/// and continuing to drain the remainder so overflow bytes never leak back into
/// the keyboard input stream.
fn read_bracketed_paste_with(
    max_bytes: usize,
    mut next_byte: impl FnMut() -> Option<u8>,
) -> Vec<u8> {
    const MARKER: &[u8] = b"\x1b[201~";
    let mut bytes = Vec::new();
    let mut pending: Vec<u8> = Vec::new();
    let store = |data: &[u8], bytes: &mut Vec<u8>| {
        let room = max_bytes.saturating_sub(bytes.len());
        bytes.extend_from_slice(&data[..room.min(data.len())]);
    };
    while let Some(b) = next_byte() {
        if !pending.is_empty() {
            if b == MARKER[pending.len()] {
                pending.push(b);
                if pending.len() == MARKER.len() {
                    return bytes;
                }
                continue;
            }
            store(&pending, &mut bytes);
            pending.clear();
        }
        if b == MARKER[0] {
            pending.push(b);
        } else {
            store(&[b], &mut bytes);
        }
    }
    if !pending.is_empty() {
        store(&pending, &mut bytes);
    }
    bytes
}

fn is_plain_enter_csi(seq: &str) -> bool {
    let Some(body) = seq.strip_suffix('u') else {
        return false;
    };
    let fields: Vec<&str> = body.split(';').collect();
    let Some(code) = fields.first().and_then(|v| v.parse::<u32>().ok()) else {
        return false;
    };
    if !matches!(code, 13 | 57414) {
        return false;
    }
    matches!(fields.get(1), None | Some(&"1"))
}

pub(crate) fn parse_modified_arrow(seq: &str) -> Option<Key> {
    let last = seq.chars().last()?;
    let body = &seq[..seq.len() - last.len_utf8()];
    let mut parts = body.split(';');
    let first = parts.next()?;
    let modifier = parts.next()?.parse::<u32>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    if first != "1" {
        return None;
    }
    match (modifier, last) {
        (2, 'A') => Some(Key::ShiftUp),
        (2, 'B') => Some(Key::ShiftDown),
        (2, 'C') => Some(Key::ShiftRight),
        (2, 'D') => Some(Key::ShiftLeft),
        (2, 'H') => Some(Key::ShiftHome),
        (2, 'F') => Some(Key::ShiftEnd),
        (5, 'C') => Some(Key::CtrlRight),
        (5, 'D') => Some(Key::CtrlLeft),
        _ => None,
    }
}

pub(crate) fn csi_modifier_has_ctrl(modifier: u32) -> bool {
    modifier >= 1 && (modifier - 1) & 4 != 0
}

/// Recognize Shift+Enter (exact Shift modifier) terminal encodings:
/// CSI-u/kitty (`13;2u`, keypad `57414;2u`), xterm modifyOtherKeys
/// (`27;2;13~`), and variant `13;2~`.
pub(crate) fn is_shift_enter_csi(seq: &str) -> bool {
    if let Some(body) = seq.strip_suffix('u') {
        let fields: Vec<&str> = body.split(';').collect();
        let Some(code) = fields.first().and_then(|v| v.parse::<u32>().ok()) else {
            return false;
        };
        return matches!(code, 13 | 57414)
            && fields.get(1).and_then(|v| v.parse::<u32>().ok()) == Some(2);
    }
    if let Some(body) = seq.strip_suffix('~') {
        let fields: Vec<&str> = body.split(';').collect();
        if fields.len() == 3 && fields[0] == "27" && fields[2] == "13" {
            return fields[1] == "2";
        }
        if fields.len() == 2 && fields[0] == "13" {
            return fields[1] == "2";
        }
    }
    false
}

/// Recognize Ctrl+Enter terminal encodings:
/// - CSI-u / kitty keyboard: `13;5u` (with optional Shift/Alt bits; keypad 57414)
/// - xterm modifyOtherKeys: `27;5;13~`
/// - variant `13;5~`
pub(crate) fn is_ctrl_enter_csi(seq: &str) -> bool {
    if let Some(body) = seq.strip_suffix('u') {
        let fields: Vec<&str> = body.split(';').collect();
        let Some(code) = fields.first().and_then(|v| v.parse::<u32>().ok()) else {
            return false;
        };
        if !matches!(code, 13 | 57414) {
            return false;
        }
        let Some(modifier) = fields.get(1).and_then(|v| v.parse::<u32>().ok()) else {
            return false;
        };
        return csi_modifier_has_ctrl(modifier);
    }
    if let Some(body) = seq.strip_suffix('~') {
        let fields: Vec<&str> = body.split(';').collect();
        if fields.len() == 3 && fields[0] == "27" && fields[2] == "13" {
            return fields[1]
                .parse::<u32>()
                .map(csi_modifier_has_ctrl)
                .unwrap_or(false);
        }
        if fields.len() == 2 && fields[0] == "13" {
            return fields[1]
                .parse::<u32>()
                .map(csi_modifier_has_ctrl)
                .unwrap_or(false);
        }
    }
    false
}

#[cfg(test)]
mod paste_tests {
    use super::*;
    use std::collections::VecDeque;

    #[test]
    fn oversized_paste_drains_until_terminator_without_leaking() {
        let mut input: VecDeque<u8> = b"abcdef\x1b[201~XYZ".iter().copied().collect();
        let out = read_bracketed_paste_with(4, || input.pop_front());
        assert_eq!(out, b"abcd");
        let remaining: Vec<u8> = input.into_iter().collect();
        assert_eq!(remaining, b"XYZ");
    }

    #[test]
    fn paste_marker_split_and_unterminated_timeout_are_handled() {
        let mut input: VecDeque<u8> = b"hi\x1b[20".iter().copied().collect();
        input.extend(b"1~");
        let out = read_bracketed_paste_with(100, || input.pop_front());
        assert_eq!(out, b"hi");
        let out = read_bracketed_paste_with(100, || None);
        assert!(out.is_empty());
        let mut partial: VecDeque<u8> = b"abc".iter().copied().collect();
        let out = read_bracketed_paste_with(100, || partial.pop_front());
        assert_eq!(out, b"abc");
    }
}

#[cfg(test)]
mod eleventh_csi_enter_tests {
    use super::*;

    #[test]
    fn plain_csi_u_enter_is_enter_not_ctrl_enter() {
        assert!(!is_ctrl_enter_csi("13u"));
        assert!(!is_ctrl_enter_csi("57414u"));
        assert!(!is_ctrl_enter_csi("13;1u"));
        assert!(is_ctrl_enter_csi("13;5u"));
        assert!(is_ctrl_enter_csi("57414;5u"));
        assert!(matches!(parse_csi_sequence("13u"), Some(Key::Enter)));
        assert!(matches!(parse_csi_sequence("57414u"), Some(Key::Enter)));
        assert!(matches!(parse_csi_sequence("13;1u"), Some(Key::Enter)));
        assert!(matches!(parse_csi_sequence("13;5u"), Some(Key::CtrlEnter)));
    }
}
