# Terminal Support

## Terminal capability detection and degradation

Terminal capabilities are detected at TUI startup from `TERM`, `COLORTERM`, and
`NO_COLOR` and applied to setup/teardown, rendering, and clipboard behavior:

- **Color depth**: `NO_COLOR` (non-empty) or `TERM=dumb` disables color; `COLORTERM`
  containing `truecolor`/`24bit` selects true-color; `TERM` containing `256color`
  uses 256 colors; on Windows, Windows Terminal (`WT_SESSION`/`WT_PROFILE_ID`)
  defaults to true-color and other Windows consoles default to 256 colors without
  requiring `TERM`/`COLORTERM`; other non-Windows terminals map 256/true-color SGR
  to the nearest ANSI 16 palette; monochrome strips color SGR but keeps
  bold/dim/reverse/italic/underline. Override with
  `DIPI_COLOR_DEPTH=mono|16|256|truecolor`.
- **Synchronized output**: emitted (`ESC[?2026h/l`) only when detected/overridden;
  `DIPI_SYNC_OUTPUT=0` disables it.
- **Bracketed paste** (`ESC[?2004h/l`) and **mouse tracking** (`1000/1002/1003/1006`):
  enabled by default except `TERM=dumb`; override with `DIPI_BRACKETED_PASTE=0|1`
  and `DIPI_MOUSE=0|1`.
- **OSC 52 clipboard**: enabled by default except `TERM=dumb` or `DIPI_OSC52=0|false|off|no`;
  when unavailable, copy actions show a clear `Copy unavailable` warning instead of
  emitting clipboard escapes (the selected content remains highlighted). OSC 8 link
  support remains controlled separately by `DIPI_OSC8`.

## Supported terminal matrix

`dipi` targets modern VT-compatible terminals with ANSI 256-color/true-color and
alternate screen support. Capabilities degrade automatically (see above); keyboard
sequences are normalized in the parser (see the key compatibility matrix).

| Environment | Colors | Sync output | Bracket paste / SGR mouse | OSC 8 / OSC 52 | Notes |
|---|---|---|---|---|---|
| Linux: xterm, foot, kitty, alacritty, wezterm, gnome-terminal, konsole | 256/true-color | supported by modern versions; ignored if unsupported | yes | OSC 8 yes; OSC 52 if terminal policy allows clipboard | Primary supported Linux targets; modified arrows/Home/End/PgUp/PgDn and CSI-u/modifyOtherKeys Enter variants parsed |
| macOS: iTerm2 / WezTerm / kitty | 256/true-color | yes (modern) | yes | OSC 8 yes; OSC 52 must be enabled in profile if disabled | Full modifier-key support |
| macOS: Terminal.app | 256 colors | ignored if unsupported | paste/mouse yes; bracketed paste depends version | OSC 8 okay; OSC 52 not supported | Use `Ctrl+E` for queueing and `Ctrl+J` for newline; use `DIPI_OSC52=0` to suppress copy warning |
| Windows Terminal (Windows 10+) | 256/true-color (auto-detected from `WT_SESSION`, no env setup needed) | yes (modern) | yes | OSC 8 yes; OSC 52 policy/version dependent | Bind `ctrl+enter`/`shift+enter` to `sendInput` (`ESC[13;5u`/`ESC[13;2u`) when not forwarded natively; native Windows Console without VT is rejected with a clear error |
| SSH / remote `--host` | server terminal's capabilities; set `TERM=xterm-256color` | depends on local terminal | depends on local terminal | OSC 52 must be allowed locally (ssh forwards output) | Use `--host` WebSocket with token or tunnel; tmux/screen inside SSH should enable extended keys |
| tmux | 256/true-color with `terminal-features`/`terminal-overrides` | recent tmux honors it; older tmux ignores | enable `set -g mouse on`; bracketed paste supported | OSC 52 requires `set -g set-clipboard on` (and local terminal support) | `Ctrl+E`/`Ctrl+J` work without extended keys; extended sequences for Ctrl+Enter are optional compatibility aliases |
| Dumb / `NO_COLOR` | mono (SGR colors stripped) | off | off when `TERM=dumb` | off when `TERM=dumb`; override with `DIPI_*` flags | Useful overrides: `DIPI_COLOR_DEPTH=16`, `DIPI_MOUSE=0`, `DIPI_BRACKETED_PASTE=0`, `DIPI_OSC52=1` |
