//! Terminal capability detection and ANSI color degradation.
//!
//! Capabilities are detected from standard environment variables (`TERM`,
//! `COLORTERM`, `NO_COLOR`) plus explicit `DIPI_*` overrides. Pure helpers make
//! detection and color degradation testable without mutating process env.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorDepth {
    Mono,
    Ansi16,
    Ansi256,
    TrueColor,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalCapabilities {
    pub color_depth: ColorDepth,
    pub synchronized_output: bool,
    pub bracketed_paste: bool,
    pub mouse: bool,
    pub osc52: bool,
    pub osc8: bool,
}

impl TerminalCapabilities {
    pub const fn full() -> Self {
        Self {
            color_depth: ColorDepth::Ansi256,
            synchronized_output: true,
            bracketed_paste: true,
            mouse: true,
            osc52: true,
            osc8: true,
        }
    }

    pub fn detect_from_env() -> Self {
        Self::detect_with(|name| std::env::var(name).ok())
    }

    pub fn detect_with<F>(get: F) -> Self
    where
        F: Fn(&str) -> Option<String>,
    {
        Self::detect_with_platform(get, cfg!(windows))
    }

    fn detect_with_platform<F>(get: F, windows: bool) -> Self
    where
        F: Fn(&str) -> Option<String>,
    {
        let term = get("TERM").unwrap_or_default().to_ascii_lowercase();
        let colorterm = get("COLORTERM").unwrap_or_default().to_ascii_lowercase();
        let dumb = term == "dumb";
        let no_color = get("NO_COLOR").is_some_and(|value| !value.is_empty());

        let env_depth = get("DIPI_COLOR_DEPTH").and_then(|value| {
            match value.trim().to_ascii_lowercase().as_str() {
                "mono" | "none" | "no" | "off" | "0" => Some(ColorDepth::Mono),
                "16" | "ansi16" | "ansi" => Some(ColorDepth::Ansi16),
                "256" | "ansi256" => Some(ColorDepth::Ansi256),
                "truecolor" | "24bit" | "true" => Some(ColorDepth::TrueColor),
                _ => None,
            }
        });
        let windows_terminal = windows
            && ["WT_SESSION", "WT_PROFILE_ID"]
                .iter()
                .any(|key| get(key).is_some_and(|value| !value.trim().is_empty()));
        let color_depth = if no_color {
            ColorDepth::Mono
        } else if let Some(depth) = env_depth {
            depth
        } else if dumb {
            ColorDepth::Mono
        } else if colorterm.contains("truecolor") || colorterm.contains("24bit") {
            ColorDepth::TrueColor
        } else if term.contains("256color") {
            ColorDepth::Ansi256
        } else if windows_terminal {
            // Windows Terminal supports 24-bit SGR natively; the old TUI
            // detection fell back to Ansi16 when TERM/COLORTERM were unset,
            // stripping the 256-color model/thinking/footer palette.
            ColorDepth::TrueColor
        } else if windows {
            // The Windows terminal layer enables VT processing and runs on
            // Windows 10+ / Windows Terminal, which accept 256-color SGR
            // without requiring the user to set TERM/COLORTERM.
            ColorDepth::Ansi256
        } else {
            ColorDepth::Ansi16
        };

        let flag = |name: &str, default: bool| match get(name) {
            Some(value) => match value.trim().to_ascii_lowercase().as_str() {
                "0" | "false" | "off" | "no" => false,
                "1" | "true" | "on" | "yes" => true,
                _ => default,
            },
            None => default,
        };

        Self {
            color_depth,
            synchronized_output: flag("DIPI_SYNC_OUTPUT", !dumb),
            bracketed_paste: flag("DIPI_BRACKETED_PASTE", !dumb),
            mouse: flag("DIPI_MOUSE", !dumb),
            osc52: flag("DIPI_OSC52", !dumb),
            osc8: flag("DIPI_OSC8", !dumb),
        }
    }
}

/// Parse a 256-color index into RGB using the standard xterm palette.
fn xterm256_rgb(index: u8) -> (u8, u8, u8) {
    const LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];
    if index < 16 {
        const PALETTE: [(u8, u8, u8); 16] = [
            (0, 0, 0),
            (128, 0, 0),
            (0, 128, 0),
            (128, 128, 0),
            (0, 0, 128),
            (128, 0, 128),
            (0, 128, 128),
            (192, 192, 192),
            (128, 128, 128),
            (255, 0, 0),
            (0, 255, 0),
            (255, 255, 0),
            (0, 0, 255),
            (255, 0, 255),
            (0, 255, 255),
            (255, 255, 255),
        ];
        PALETTE[index as usize]
    } else if index < 232 {
        let value = index - 16;
        (
            LEVELS[(value / 36) as usize],
            LEVELS[((value % 36) / 6) as usize],
            LEVELS[(value % 6) as usize],
        )
    } else {
        let gray = 8u16 + (index as u16 - 232) * 10;
        let gray = gray.min(255) as u8;
        (gray, gray, gray)
    }
}

fn nearest_ansi16(rgb: (u8, u8, u8)) -> u8 {
    let mut best = 0usize;
    let mut best_distance = u32::MAX;
    for idx in 0u8..16 {
        let p = xterm256_rgb(idx);
        let dr = i32::from(rgb.0) - i32::from(p.0);
        let dg = i32::from(rgb.1) - i32::from(p.1);
        let db = i32::from(rgb.2) - i32::from(p.2);
        let distance = (dr * dr + dg * dg + db * db) as u32;
        if distance < best_distance {
            best_distance = distance;
            best = idx as usize;
        }
    }
    if best < 8 {
        30 + best as u8
    } else {
        90 + (best - 8) as u8
    }
}

fn ansi16_from_256(index: u8) -> u8 {
    if index < 8 {
        30 + index
    } else if index < 16 {
        90 + (index - 8)
    } else {
        nearest_ansi16(xterm256_rgb(index))
    }
}

fn ansi16_bg_from_256(index: u8) -> u8 {
    ansi16_from_256(index) + 10
}

fn transform_sgr_params(params: &[u16], depth: ColorDepth) -> Vec<u16> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < params.len() {
        let code = params[i];
        match code {
            38 | 48 => {
                let is_fg = code == 38;
                if i + 1 < params.len() && params[i + 1] == 5 && i + 2 < params.len() {
                    let index = params[i + 2].min(255) as u8;
                    match depth {
                        ColorDepth::Mono => {}
                        ColorDepth::Ansi16 => {
                            let mapped = if is_fg {
                                ansi16_from_256(index)
                            } else {
                                ansi16_bg_from_256(index)
                            };
                            out.push(mapped as u16);
                        }
                        _ => out.extend_from_slice(&params[i..=i + 2]),
                    }
                    i += 3;
                    continue;
                }
                if i + 1 < params.len() && params[i + 1] == 2 && i + 4 < params.len() {
                    let rgb = (
                        params[i + 2].min(255) as u8,
                        params[i + 3].min(255) as u8,
                        params[i + 4].min(255) as u8,
                    );
                    match depth {
                        ColorDepth::Mono => {}
                        ColorDepth::Ansi16 => {
                            let mut mapped = nearest_ansi16(rgb);
                            if !is_fg {
                                mapped += 10;
                            }
                            out.push(mapped as u16);
                        }
                        _ => out.extend_from_slice(&params[i..=i + 4]),
                    }
                    i += 5;
                    continue;
                }
                // Malformed extended color: keep only for non-mono.
                if depth != ColorDepth::Mono {
                    out.push(code);
                }
                i += 1;
            }
            30..=37 | 90..=97 | 40..=47 | 100..=107 => {
                if depth != ColorDepth::Mono {
                    out.push(code);
                }
                i += 1;
            }
            39 | 49 => {
                if depth != ColorDepth::Mono {
                    out.push(code);
                }
                i += 1;
            }
            _ => {
                out.push(code);
                i += 1;
            }
        }
    }
    out
}

/// Degrade ANSI SGR color sequences in `line` for the target color depth.
/// `Ansi256`/`TrueColor` pass through unchanged; `Ansi16` maps extended colors
/// to nearest basic colors; `Mono` strips color parameters while preserving
/// other attributes (bold/dim/reverse/italic/underline/strike).
pub fn degrade_ansi_colors(line: &str, depth: ColorDepth) -> String {
    if matches!(depth, ColorDepth::Ansi256 | ColorDepth::TrueColor) {
        return line.to_string();
    }
    let mut out = String::with_capacity(line.len());
    let bytes = line.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == 0x1b && i + 1 < bytes.len() && bytes[i + 1] == b'[' {
            let mut end = i + 2;
            while end < bytes.len() && !(0x40..=0x7e).contains(&bytes[end]) {
                end += 1;
            }
            if end < bytes.len() && bytes[end] == b'm' {
                let params_str = &line[i + 2..end];
                let parsed: Vec<u16> = if params_str.is_empty() {
                    Vec::new()
                } else {
                    params_str
                        .split(';')
                        .map(|part| part.parse::<u16>().unwrap_or(0))
                        .collect()
                };
                let transformed = transform_sgr_params(&parsed, depth);
                if !transformed.is_empty() {
                    out.push_str("\x1b[");
                    for (idx, code) in transformed.iter().enumerate() {
                        if idx > 0 {
                            out.push(';');
                        }
                        out.push_str(&code.to_string());
                    }
                    out.push('m');
                } else if params_str.is_empty() {
                    out.push_str("\x1b[m");
                }
                i = end + 1;
                continue;
            }
        }
        let ch = line[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

pub fn clipboard_command_from_env() -> Option<String> {
    clipboard_command_from_lookup(|name| std::env::var(name).ok())
}

fn clipboard_command_from_lookup<F>(get: F) -> Option<String>
where
    F: Fn(&str) -> Option<String>,
{
    get("DIPI_CLIPBOARD_COMMAND")
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// Remove OSC 8 hyperlink sequences while preserving the visible link text.
pub fn strip_osc8_sequences(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let rest = line;
    let bytes = rest.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == 0x1b && i + 2 < bytes.len() && bytes[i + 1] == b']' && bytes[i + 2] == b'8' {
            // OSC 8: ESC ] 8 ; params ; URI (ST = ESC \ or BEL)
            let mut j = i + 3;
            let mut ended = None;
            while j < bytes.len() {
                if bytes[j] == 0x07 {
                    ended = Some(j + 1);
                    break;
                }
                if bytes[j] == 0x1b && j + 1 < bytes.len() && bytes[j + 1] == b'\\' {
                    ended = Some(j + 2);
                    break;
                }
                j += 1;
            }
            if let Some(end) = ended {
                i = end;
                continue;
            }
        }
        let ch = rest[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn caps(vars: &[(&str, &str)]) -> TerminalCapabilities {
        let map: BTreeMap<String, String> = vars
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        TerminalCapabilities::detect_with(|key| map.get(key).cloned())
    }

    #[test]
    fn windows_terminal_defaults_to_modern_colors_without_term_env() {
        let wt = [("WT_SESSION", "1"), ("WT_PROFILE_ID", "{abc}")];
        let map: BTreeMap<String, String> = wt
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        let caps = TerminalCapabilities::detect_with_platform(|key| map.get(key).cloned(), true);
        assert_eq!(caps.color_depth, ColorDepth::TrueColor);

        let plain: BTreeMap<String, String> = BTreeMap::new();
        let caps = TerminalCapabilities::detect_with_platform(|key| plain.get(key).cloned(), true);
        assert_eq!(caps.color_depth, ColorDepth::Ansi256);

        let no_color: BTreeMap<String, String> = [("NO_COLOR".to_string(), "1".to_string())]
            .into_iter()
            .collect();
        let caps =
            TerminalCapabilities::detect_with_platform(|key| no_color.get(key).cloned(), true);
        assert_eq!(caps.color_depth, ColorDepth::Mono);

        let forced: BTreeMap<String, String> = [
            ("WT_SESSION".to_string(), "1".to_string()),
            ("DIPI_COLOR_DEPTH".to_string(), "16".to_string()),
        ]
        .into_iter()
        .collect();
        let caps = TerminalCapabilities::detect_with_platform(|key| forced.get(key).cloned(), true);
        assert_eq!(caps.color_depth, ColorDepth::Ansi16);

        // Non-Windows still falls back to Ansi16 without TERM/COLORTERM.
        let caps = TerminalCapabilities::detect_with_platform(|_| None, false);
        assert_eq!(caps.color_depth, ColorDepth::Ansi16);
    }

    #[test]
    fn detects_color_depth_and_capabilities_from_env() {
        let modern = caps(&[("TERM", "xterm-256color"), ("COLORTERM", "truecolor")]);
        assert_eq!(modern.color_depth, ColorDepth::TrueColor);
        assert!(
            modern.synchronized_output && modern.bracketed_paste && modern.mouse && modern.osc52
        );

        let xterm = caps(&[("TERM", "xterm-256color")]);
        assert_eq!(xterm.color_depth, ColorDepth::Ansi256);

        let plain = caps(&[("TERM", "vt100")]);
        assert_eq!(plain.color_depth, ColorDepth::Ansi16);

        let no_color = caps(&[("TERM", "xterm-256color"), ("NO_COLOR", "1")]);
        assert_eq!(no_color.color_depth, ColorDepth::Mono);
        assert!(no_color.mouse && no_color.osc52);

        let dumb = caps(&[("TERM", "dumb")]);
        assert_eq!(dumb.color_depth, ColorDepth::Mono);
        assert!(
            !dumb.synchronized_output
                && !dumb.bracketed_paste
                && !dumb.mouse
                && !dumb.osc52
                && !dumb.osc8
        );

        let overrides = caps(&[
            ("TERM", "xterm-256color"),
            ("DIPI_COLOR_DEPTH", "16"),
            ("DIPI_SYNC_OUTPUT", "0"),
            ("DIPI_BRACKETED_PASTE", "false"),
            ("DIPI_MOUSE", "no"),
            ("DIPI_OSC52", "off"),
            ("DIPI_OSC8", "0"),
            ("DIPI_CLIPBOARD_COMMAND", "wl-copy"),
        ]);
        assert_eq!(overrides.color_depth, ColorDepth::Ansi16);
        assert!(!overrides.synchronized_output);
        assert!(!overrides.bracketed_paste);
        assert!(!overrides.mouse);
        assert!(!overrides.osc52);
        assert!(!overrides.osc8);
    }

    #[test]
    fn clipboard_command_env_override_is_optional() {
        assert_eq!(
            clipboard_command_from_lookup(
                |key| (key == "DIPI_CLIPBOARD_COMMAND").then(|| " wl-copy ".into())
            )
            .as_deref(),
            Some("wl-copy")
        );
        assert_eq!(
            clipboard_command_from_lookup(
                |key| (key == "DIPI_CLIPBOARD_COMMAND").then(|| "  ".into())
            ),
            None
        );
        assert_eq!(clipboard_command_from_lookup(|_| None), None);
    }

    #[test]
    fn strips_osc8_sequences_and_preserves_plain_text() {
        let line = "\x1b[32msee \x1b]8;;https://example.com\x1b\\link\x1b]8;;\x1b\\ now\x1b[0m";
        let stripped = strip_osc8_sequences(line);
        assert!(!stripped.contains("\x1b]8;"), "{stripped:?}");
        assert!(stripped.contains("see "));
        assert!(stripped.contains("link"));
        assert!(stripped.contains(" now"));
    }

    #[test]
    fn degrades_ansi256_colors_to_16_and_monochrome_preserving_attributes() {
        let style = "48;5;236;38;5;215";
        let sixteen =
            degrade_ansi_colors(&format!("\x1b[{style}mhello\x1b[0m"), ColorDepth::Ansi16);
        assert!(!sixteen.contains(";5;"), "{sixteen:?}");
        assert!(sixteen.contains("hello"));
        assert!(sixteen.starts_with("\x1b["));
        assert!(sixteen.contains('m'));
        assert!(sixteen.ends_with("\x1b[0m"));

        let mono = degrade_ansi_colors("\x1b[1;97;44mX\x1b[0m", ColorDepth::Mono);
        assert!(!mono.contains("97"), "{mono:?}");
        assert!(!mono.contains("44"), "{mono:?}");
        assert!(mono.starts_with("\x1b[1m"), "{mono:?}");
        assert!(mono.contains('X'));

        let true_bg = degrade_ansi_colors("\x1b[38;2;255;0;0mR\x1b[0m", ColorDepth::Ansi16);
        assert!(true_bg.contains("\x1b[91m"), "{true_bg:?}");

        let keep = "\x1b[38;5;215mX\x1b[0m";
        assert_eq!(degrade_ansi_colors(keep, ColorDepth::Ansi256), keep);
        assert_eq!(degrade_ansi_colors(keep, ColorDepth::TrueColor), keep);
    }
}
