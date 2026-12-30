# dipi icon assets

Self-drawn pixel-art `pd` monogram for dipi. Style: pixel art, bright colors on a
deep-purple tile with cyan/pink border, yellow `p`, and cyan `d`. The glyphs form a
centrally symmetric pair: `d` is the 180-degree rotation of `p`, with the green dot
under `p`'s vertical stroke mirrored by the orange dot above `d`'s vertical stroke.

| File | Purpose |
|---|---|
| `dipi-icon.svg` | Vector pixel source (`viewBox="0 0 16 16"`, crisp edges, transparent corners) |
| `dipi-icon-16.png` | 16×16 RGBA PNG |
| `dipi-icon-32.png` | 32×32 RGBA PNG |
| `dipi-icon-256.png` | 256×256 RGBA PNG |
| `dipi.ico` | Windows ICO containing 16×16, 32×32 (32-bit BMP DIB), and 256×256 (PNG) images |
| `dipi.rc` | Windows resource script referencing `dipi.ico` |
| `generate_icon.py` | Stdlib-only generator for the PNG/ICO/SVG assets |

License: original work created for this repository, released under the project's
MIT license. No third-party restricted artwork, fonts, or trademarks are used.

Embedding: `crates/dipi-cli/build.rs` compiles `dipi.rc` with MinGW `windres`
(auto-detected as `$WINDRES`, `<target>-windres`, `x86_64-w64-mingw32-windres`,
`windres`, or `llvm-windres`) for Windows targets and passes the compiled COFF
resource object as a link arg to the `dipi` binary. Linux/macOS builds are
unaffected; if no `windres` is available on a Windows build the script emits a
Cargo warning and still builds without the resource.
