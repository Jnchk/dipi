#!/usr/bin/env python3
"""Generate the self-drawn dipi 'pd' pixel-art icon assets (MIT project asset)."""
import struct, zlib
from pathlib import Path

# 16x16 master pixel grid; '.' is transparent.
P_PIXELS = [
    "YYYYY",
    "YBBBY",
    "YBBBY",
    "YYYYY",
    "YBBBB",
    "YBBBB",
    "YBBBB",
]
# The lowercase 'd' is the 180-degree rotation of the 'p', placing the pair in
# central (point) symmetry around the icon center.
D_PIXELS = [row[::-1].replace("Y", "C") for row in reversed(P_PIXELS)]

GRID = 16
ROWS = [["." for _ in range(GRID)] for _ in range(GRID)]
for x in range(1, 15):
    ROWS[1][x] = "1"
    ROWS[14][x] = "1"
for y in range(2, 14):
    ROWS[y][1] = "2"
    ROWS[y][14] = "2"
    for x in range(2, 14):
        ROWS[y][x] = "B"


def stamp(x0, y0, glyph):
    for dy, row in enumerate(glyph):
        for dx, ch in enumerate(row):
            if ch != "B":
                ROWS[y0 + dy][x0 + dx] = ch


# 'p' upper-left, 'd' lower-right.
stamp(3, 3, P_PIXELS)
stamp(8, 6, D_PIXELS)
# Dots sit below p's vertical stroke and above d's vertical stroke.
ROWS[11][3] = "G"
ROWS[4][12] = "O"
ROWS = ["".join(row) for row in ROWS]
assert len(ROWS) == 16 and all(len(r) == 16 for r in ROWS)
_SYMMETRIC = {
    ".": ".",
    "B": "B",
    "1": "1",
    "2": "2",
    "Y": "C",
    "C": "Y",
    "G": "O",
    "O": "G",
}
assert all(
    _SYMMETRIC[ROWS[y][x]] == ROWS[15 - y][15 - x]
    for y in range(16)
    for x in range(16)
)

PALETTE = {
    ".": (0, 0, 0, 0),
    "B": (0x1B, 0x12, 0x36, 255),  # deep purple background
    "1": (0xFF, 0x4F, 0xA3, 255),  # hot pink border
    "2": (0x32, 0xE6, 0xFF, 255),  # cyan border
    "Y": (0xFF, 0xD2, 0x3F, 255),  # yellow 'p'
    "C": (0x3A, 0xE7, 0xFF, 255),  # cyan 'd'
    "G": (0x7D, 0xFF, 0x6B, 255),  # green sparkle
    "O": (0xFF, 0x8A, 0x3D, 255),  # orange sparkle
}


def rgba_grid(grid):
    return [[PALETTE[ch] for ch in row] for row in grid]


def scale_grid(grid, factor):
    out = []
    for row in grid:
        scaled_row = []
        for px in row:
            scaled_row.extend([px] * factor)
        for _ in range(factor):
            out.append(list(scaled_row))
    return out


def png_bytes(pixels):
    h = len(pixels)
    w = len(pixels[0])
    raw = bytearray()
    for row in pixels:
        raw.append(0)  # filter type 0
        for r, g, b, a in row:
            raw.extend((r, g, b, a))

    def chunk(tag, data):
        return (
            struct.pack(">I", len(data))
            + tag
            + data
            + struct.pack(">I", zlib.crc32(tag + data) & 0xFFFFFFFF)
        )

    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 6, 0, 0, 0))
        + chunk(b"IDAT", zlib.compress(bytes(raw), 9))
        + chunk(b"IEND", b"")
    )


def bmp_icon_entry(pixels):
    size = len(pixels)
    # 32-bit BGRA bottom-up XOR bitmap + 1-bit AND mask.
    xor = bytearray()
    for row in reversed(pixels):
        for r, g, b, a in row:
            xor.extend((b, g, r, a))
    row_bytes = ((size + 31) // 32) * 4
    and_mask = bytearray()
    for row in reversed(pixels):
        bits = bytearray(row_bytes)
        for x, (_, _, _, a) in enumerate(row):
            if a == 0:
                bits[x // 8] |= 0x80 >> (x % 8)
        and_mask.extend(bits)
    header = struct.pack(
        "<IiiHHIIiiII",
        40,
        size,
        size * 2,
        1,
        32,
        0,
        len(xor) + len(and_mask),
        0,
        0,
        0,
        0,
    )
    return header + bytes(xor) + bytes(and_mask)


def ico_bytes(images):
    # images: list of (size, encoded_payload)
    header = struct.pack("<HHH", 0, 1, len(images))
    offset = 6 + 16 * len(images)
    entries = bytearray()
    payloads = bytearray()
    for size, payload in images:
        w = 0 if size >= 256 else size
        h = 0 if size >= 256 else size
        entries.extend(struct.pack("<BBBBHHII", w, h, 0, 0, 1, 32, len(payload), offset))
        payloads.extend(payload)
        offset += len(payload)
    return header + bytes(entries) + bytes(payloads)


def svg_text(grid):
    rects = []
    for y, row in enumerate(grid):
        for x, ch in enumerate(row):
            r, g, b, a = PALETTE[ch]
            if a == 0:
                continue
            rects.append(
                f'  <rect x="{x}" y="{y}" width="1" height="1" fill="#{r:02x}{g:02x}{b:02x}"/>'
            )
    return (
        '<?xml version="1.0" encoding="UTF-8"?>\n'
        '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" width="256" height="256" '
        'shape-rendering="crispEdges" role="img" aria-label="dipi pd pixel icon">\n'
        "  <title>dipi</title>\n"
        "  <!-- Self-drawn pixel-art pd monogram; released under the project MIT license. -->\n"
        + "\n".join(rects)
        + "\n</svg>\n"
    )


def main():
    out = Path(__file__).resolve().parent
    master = rgba_grid(ROWS)
    png16 = png_bytes(master)
    png32 = png_bytes(scale_grid(master, 2))
    png256 = png_bytes(scale_grid(master, 16))
    (out / "dipi-icon.svg").write_text(svg_text(ROWS))
    (out / "dipi-icon-16.png").write_bytes(png16)
    (out / "dipi-icon-32.png").write_bytes(png32)
    (out / "dipi-icon-256.png").write_bytes(png256)
    ico = ico_bytes(
        [
            (16, bmp_icon_entry(master)),
            (32, bmp_icon_entry(scale_grid(master, 2))),
            (256, png256),
        ]
    )
    (out / "dipi.ico").write_bytes(ico)
    print("generated assets in", out)


if __name__ == "__main__":
    main()
