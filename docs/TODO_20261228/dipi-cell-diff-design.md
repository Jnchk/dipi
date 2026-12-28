# Cell-Level Frame Diffing for the TUI — Design

Status: **Implemented** in `crates/dipi-cli/src/cell_diff.rs` (patch: `dipi-cell-diff.patch`, base commit `14442e5`).

## 1. Motivation

The TUI (`crates/dipi-cli/src/tui.rs`) renders a frame as `Vec<String>`: one ANSI-styled string per terminal row. Until now, `frame_row_updates()` diffed whole rows and re-emitted any changed row in full:

```rust
for (idx, line) in frame.iter().enumerate() {
    if prev_frame.get(idx) != Some(line) {
        updates.push_str(&format!("\x1b[{};1H{}\x1b[0m\x1b[K", idx + 1, line));
    }
}
```

This is coarse for the frames that are actually repainted most often:

- the 8-cell activity scanner / spinner in the footer (changes every 40 ms while streaming),
- typing in the editor (1–2 rows, a handful of cells),
- notification pills with TTL refresh,
- accordion folds toggling one marker.

On a local terminal the extra bytes are invisible; over SSH or the `ws.rs` WebSocket transport to `dipi serve`, whole-row rewrites of ~200+ bytes (with repeated SGR) per 40 ms tick are avoidable. The goal is to emit only the cells that changed, without touching the frame construction code and without adding a dependency.

Non-goals:

- No general-purpose TUI framework.
- No widget tree or retained-mode renderer.
- No change to row composition helpers (`fixed_style`, `pad_display`, `styled_line`, transcript builder, …).
- No change to selection/copy semantics or hit-testing.

## 2. Constraints from the existing implementation

Facts that shape the design:

1. **Row strings are the source of truth and stay that way.** `prev_frame: Vec<String>` is read directly by `extract_selected_text_with_metadata()` for copy/selection (it strips ANSI itself), and many unit tests assert on row content. Changing rows to a structured type would ripple through thousands of lines.
2. **Styles are a small SGR subset.** An audit of `tui.rs` and its constants shows only:
   - attributes `1` (bold), `2` (dim), `3` (italic), `4` (underline), `7` (reverse), `9` (strike),
   - foreground/background basic codes `30–37`, `90–97`, `40–47`, `100–107`,
   - 256-color pairs `38;5;n` / `48;5;n`.
   No 24-bit color (`38;2/48;2`) and no OSC 8/hyperlinks are ever written into frame rows; `osc52_clipboard_sequence()` is emitted separately via `pending_clipboard_escape`.
3. **Width rules already exist:** `char_display_width()` (tab = 4, else `unicode_width::UnicodeWidthChar::width`, `None → 0`), `display_width()`, `truncate_chars()`, `pad_display()`. Text is wrapped/truncated using those rules.
4. **Output path:** `render()` builds `frame`; computes cursor position; on resize sends `\x1b[2J`; wraps updates and the cursor command in synchronized-update markers (`\x1b[?2026h` … `\x1b[?2026l`).

## 3. Architecture

A pure output-layer transform between the frame strings and the terminal:

```
render() builds frame: Vec<String>                 (unchanged)
        │
        ▼
FrameDiff::update(&mut prev_rows, &frame, cols)
   ├─ row fast path: prev_rows[i] == frame[i] → skip (no parsing)
   ├─ parse_row(line, cols) → Vec<Cell>           (only for changed rows)
   ├─ diff_row(prev_cells, next_cells)            (cell compare + run coalescing)
   ├─ emit_run(...)                               (CUP + minimal SGR + text, or EL)
   └─ store next_cells as the new previous grid; prev_rows[i] = line.clone()
        │
        ▼
updates string  → wrapped in ?2026 by render() exactly as before
```

`FrameDiff` owns only derived state (`cols`, `rows: Vec<Vec<Cell>>`, `pen: Style`). `prev_frame` remains the string list used for copy and tests.

### 3.1 Data model

```rust
enum Color { Basic(u8), Indexed(u8) }   // Basic holds the raw SGR code; Indexed the 38;5;n / 48;5;n index
struct Style { fg: Option<Color>, bg: Option<Color>, attrs: u8 }   // bitflags: BOLD/DIM/ITALIC/UNDERLINE/REVERSE/STRIKE

enum Symbol {
    Char(char),
    Text(Box<str>),      // base char + trailing zero-width chars kept together
    Continuation,        // right half of a double-width char; never written
}
struct Cell { symbol: Symbol, style: Style, width: u8 }
```

- `Cell` derives `PartialEq`; continuation cells always carry `Style::default()` and `width: 0`, so plain equality works for the diff.
- A default blank is `Cell { Char(' '), Style::default(), width: 1 }`.
- Inspirations borrowed from ratatui's buffer/diff design (conceptually, no code copied): fixed-size cell grid per row, `skip`-style marker cells for the trailing column(s) of wide symbols, per-cell comparison, run-wise output with style diffing.

### 3.2 Parsing (`parse_row`)

Input: one row string, target `cols`.

- Each row is parsed independently starting from `Style::default()`; frame row builders emit self-contained rows (styled spans end with `\x1b[0m` or rely on our emitted reset). Unbalanced trailing style is harmless because `pen` tracking (below) treats the terminal state as whatever we last emitted, and every `update()` ends in default pen.
- CSI sequences: consumed until the final byte in `@..=~`; only final `m` is interpreted (`apply_sgr`), everything else is ignored.
- OSC sequences: skipped until `BEL` or `ST` (defensive; none are emitted into frames today).
- SGR subset handled by `apply_sgr`:
  - `0` reset; `1/2/3/4/7/9` set; `22/23/24/27/29` clear; `39/49` default fg/bg;
  - `30–37 / 90–97` fg basic, `40–47 / 100–107` bg basic;
  - `38;5;n` / `48;5;n` indexed; `38;2;…` / `48;2;…` skipped as a unit (never produced by the TUI; guarding against mis-parsing channels as attributes).
- `\r` ignored.
- Width per character via `char_display_width` rules: tab expands to 4 styled spaces; width 2 emits `Cell(width 2)` followed by `Cell::continuation`, refused when it would cross `cols` (frame builders truncate using the same rules, so this is a safety net);
- width 0 (combining marks, variation selectors, ZWJ fragments) is appended to the previous non-continuation cell's symbol (`Symbol::Char` is upgraded to `Symbol::Text`). A zero-width char with no base (only possible at row start) is kept as a width-1 cell.
- Remaining columns are padded with default blank cells; result is truncated to exactly `cols` cells.

### 3.3 Diffing (`diff_row`)

1. Compare cells index by index; collect `dirty: Vec<bool>`.
2. Widen dirty positions so double-width characters are always repainted as a unit:
   - if a dirty cell is a `Continuation` **or** the new cell is one, mark the column to its left dirty;
   - if the old cell had `width == 2` or the new cell has `width == 2`, mark the column to its right dirty.
3. Walk `dirty`, coalescing maximal runs `[start, end)`, and call `emit_run` per run.

### 3.4 Emission (`emit_run`)

- **Tail blanks → EL.** Trim default-blank cells from the tail of the run; if everything from that point to the end of the row is a default blank and more than 3 columns remain, don't write spaces — `CUP` to the start of the non-blank part, reset pen if needed, then `\x1b[K` (erase to end of line). Erase uses the terminal's current background (BCE), which is why the pen is reset to default before `EL`.
- Otherwise: `CUP` (`\x1b[{row};{col}H`) to `start`, then write cells in order:
  - skip `Continuation` cells (the wide char's base already advanced the cursor two columns);
  - emit `Style::write_sgr()` (`\x1b[0;…m`, always reset-first) whenever the target style differs from `pen`, then update `pen`;
  - write `Symbol::Char` / `Symbol::Text` verbatim.
- `pen: Style` models the terminal's current SGR state across runs, rows, and frames. It is reset to `Style::default()` in `reset()` (terminal cleared/resized) and at the end of every `update()` (if non-default, `\x1b[0m` is appended), so each update is self-contained and the subsequent cursor command is emitted under default attributes.

### 3.5 Integration in `tui.rs`

- `TuiApp` gains `frame_diff: crate::cell_diff::FrameDiff` (init `FrameDiff::new()`).
- In the `resized` branch of `render()` (size changed or `prev_frame.len() != rows`):
  ```rust
  self.prev_frame = vec![String::new(); rows];
  self.frame_diff.reset(cols, rows);
  ```
  followed by the existing one-shot `\x1b[2J`.
- The single call site becomes:
  ```rust
  updates.push_str(&self.frame_diff.update(&mut self.prev_frame, &frame, cols));
  ```
  `frame_row_updates()` is deleted.
- Ordering relative to other output is unchanged: `pending_clipboard_escape` (OSC 52) → `updates` → cursor command, all inside `\x1b[?2026h/l`.
- `prev_frame` continues to be updated with the exact row strings, so `extract_selected_text_with_metadata(&self.prev_frame, …)` and the hit-test machinery are unaffected.
- `FrameDiff::update()` is defensive: if `cols`, row count, or `prev_rows.len()` disagree with the frame, it resets its grid and clears `prev_rows` so every row is re-emitted (correct, just not minimal).

## 4. Invariants and edge cases

| Case | Behaviour |
|---|---|
| Unchanged frame | `update()` returns `""`; `render()` skips the `?2026` wrapper unless the cursor moved (same as before). |
| Row string changed only in redundant ANSI (parsed cells identical) | No output; `prev_frame`/grid updated. |
| One narrow char changed mid-row | `CUP` to that column + that char only. |
| Style-only change over a span | `CUP` + one SGR + span text; trailing pen reset at end of update. |
| Wide char changed (symbol or style) | Whole wide char repainted once; continuation column never addressed separately. |
| Wide char replaced by narrow text (and vice versa) | Dirty + widened columns form one run; sequential write keeps columns aligned. |
| Row becomes shorter | Tail default blanks collapsed into `EL` after pen reset. |
| Styled padding (e.g. `fixed_style` bg bars) shrinks | Styled blanks vs default blanks compare unequal → repainted correctly. |
| Zero-width/combining marks | Carried inside the base cell's symbol; never emitted without their base. |
| Tabs in row strings | Expanded to 4 spaces styled with the active SGR; matches `char_display_width` = 4. |
| Resize or first frame | `reset()` + `\x1b[2J`; all non-empty rows re-emitted as diffs against blank grid. |
| `cols` shrinks | Parser truncates and pads to new width; grid reset by render. |
| Copy selection | Untouched; reads `prev_frame: Vec<String>`. |

Known limitations (accepted):

- **Grapheme clusters beyond zero-width joining.** Emoji ZWJ sequences are width-summed per `unicode-width` char (same as existing width helpers); clusters are preserved intact in `Symbol::Text` so a repaint never tears them, but column math for emoji sequences can still disagree with terminals, exactly as the existing renderer already does.
- **No truecolor.** `38;2/48;2` is skipped; the TUI never emits it. If it ever does, colors would fall back to unset on repaint (would need `Color::Rgb`).
- **No OSC 8 / inline controls in cells.** CSI/OSC other than SGR are ignored by the parser; frames don't contain them today.
- **Per-frame allocations.** `parse_row` allocates a `Vec<Cell>` per changed row (plus `String`/`Box<str>` for cluster text). Only changed rows are parsed; the fast path is a slice equality check on the row strings.

## 5. Performance

- Unchanged rows: one `String == String` compare (memcmp on equal length) — no parsing, no allocation.
- Streaming animation: only the footer row(s) change → parse ~`cols` cells, compare, emit a few cells + one `CUP` (+ SGR when the scanner highlight moves). Typical output drops from ~100–200 bytes + SGR per tick to tens of bytes.
- Full-screen changes (scrolling transcript, session switch): every row parses; O(rows × cols) character work, comparable to the existing per-row string formatting cost, and the emitted bytes are unchanged (full row repaint).
- No new dependencies; `unicode-width` was already a `dipi-cli` dependency.

## 6. Testing

Unit tests in `cell_diff.rs` (9):

1. `unchanged_frame_emits_nothing` — first frame emits rows; identical frame emits nothing.
2. `single_changed_cell_emits_only_that_cell` — `footer → fooler` emits `CUP(row,4)` + `l` and nothing else.
3. `style_change_repaints_run_with_sgr` — plain text turned red emits `\x1b[0;31m…` and ends with `\x1b[0m`.
4. `reset_pen_does_not_leak_into_unchanged_cells` — styled prefix unchanged, only suffix `ok → no` emitted at column 5.
5. `wide_character_repaints_both_columns` — style change on `中` emits the whole symbol with bold SGR.
6. `replacing_wide_character_with_narrow_text` — `中文 → abcd` emits the four narrow chars from column 1.
7. `shorter_row_clears_tail_with_el` — `0123456789 → ab` emits `ab` then `\x1b[K`, no digits.
8. `resize_emits_full_row_and_forgets_grid` — after `reset()`, all rows re-emitted.
9. `styled_padding_is_repainted_after_style_shrink` — bg-colored padding narrowing repaints the released columns.

Updated existing test in `tui.rs`:

- `row_diff_avoids_full_redraw` — now drives `FrameDiff` directly; footer edit asserts `\x1b[4;7H2` instead of a full-row rewrite; identical frame emits `""`.

Full suite run (with a crates.io mirror configured, e.g. `source.crates-io.replace-with="sjt"` → `sparse+https://mirrors.sjtug.sjtu.edu.cn/crates.io-index/`):

- `cargo test -p dipi-cli --lib`: 105 passed
- `cargo test -p dipi-cli` (integration): 27 passed
- `cargo build -p dipi-cli`: clean, no warnings

Suggested manual verification after applying elsewhere:

1. Run `dipi` over SSH (`ssh -C` optional) and trigger streaming output; observe footer animation still smooth and `tput`-level traffic reduced (`script -q -c dipi /tmp/out.typescript` then inspect escape volume).
2. Type CJK text in the editor and toggle folds; verify no column drift or color bleed.
3. Resize the terminal mid-stream; verify full repaint.
4. Drag-select and copy (OSC 52) a soft-wrapped paragraph; verify copied text is unchanged.

## 7. Files changed

| File | Change |
|---|---|
| `crates/dipi-cli/src/cell_diff.rs` | new: parser, cell grid, diff, emission, 9 unit tests |
| `crates/dipi-cli/src/lib.rs` | `pub mod cell_diff;` |
| `crates/dipi-cli/src/tui.rs` | `frame_diff` field + init, resize reset, single call-site swap, delete `frame_row_updates`, update `row_diff_avoids_full_redraw` |

## 8. Rollback

The change is confined to the output layer. To revert: delete `cell_diff.rs`, restore `frame_row_updates()` and its call site, drop the module declaration and field. No persisted state, protocol, or session format changes.
