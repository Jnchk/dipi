# Icon

`assets/` contains the self-drawn MIT-licensed pixel-art `pd` dipi icon:
`dipi-icon.svg` source, 16/32/256 PNGs, `dipi.ico` (16/32/256), `dipi.rc`, and the
stdlib generator `generate_icon.py`. The yellow `p` (upper-left) and cyan `d`
(lower-right, 180-degree rotation of the `p`) form a centrally symmetric pair, with
the green dot below `p`'s vertical stroke mirrored by the orange dot above `d`'s
vertical stroke. Windows builds compile `dipi.rc` via MinGW
`windres` (auto-detected; override with `WINDRES`) and link the compiled COFF
resource into `dipi.exe` (`crates/dipi-cli/build.rs`); Linux/macOS builds are
unaffected, and a Windows build without `windres` warns and continues without the
resource. See `assets/README.md`.
