#!/usr/bin/env python3
"""Draws MRVS's placeholder icon: 75% colour bars on a rounded dark tile, as a 256x256 RGBA PNG.

Usage: python3 -I packaging/icons/make_icon.py packaging/icons/mrvs.png
No dependencies beyond the standard library; the output is deterministic.
"""

import struct
import sys
import zlib

SIZE = 256
RADIUS = 40  # corner radius of the tile
MARGIN = 24  # tile edge to bars
BARS = [  # 75% colour bars, left to right
    (191, 191, 191),
    (191, 191, 0),
    (0, 191, 191),
    (0, 191, 0),
    (191, 0, 191),
    (191, 0, 0),
    (0, 0, 191),
]
TILE = (24, 24, 28)


def tile_alpha(x: float, y: float) -> float:
    """Coverage of the rounded tile at pixel centre (x, y), antialiased over one pixel."""
    cx = min(max(x, RADIUS), SIZE - RADIUS)
    cy = min(max(y, RADIUS), SIZE - RADIUS)
    d = ((x - cx) ** 2 + (y - cy) ** 2) ** 0.5
    return min(max(RADIUS - d + 0.5, 0.0), 1.0)


def pixel(px: int, py: int) -> tuple[int, int, int, int]:
    x, y = px + 0.5, py + 0.5
    a = round(255 * tile_alpha(x, y))
    inner = SIZE - 2 * MARGIN
    if MARGIN <= px < SIZE - MARGIN and MARGIN <= py < SIZE - MARGIN:
        bars_bottom = MARGIN + inner * 2 // 3
        if py < bars_bottom:
            colour = BARS[(px - MARGIN) * len(BARS) // inner]
        else:
            # A luma ramp below the bars, black to white.
            v = (px - MARGIN) * 255 // (inner - 1)
            colour = (v, v, v)
        return (*colour, a)
    return (*TILE, a)


def png(width: int, height: int, rows: list[bytes]) -> bytes:
    def chunk(kind: bytes, data: bytes) -> bytes:
        body = kind + data
        return struct.pack(">I", len(data)) + body + struct.pack(">I", zlib.crc32(body))

    raw = b"".join(b"\0" + row for row in rows)
    header = struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0)
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", header)
        + chunk(b"IDAT", zlib.compress(raw, 9))
        + chunk(b"IEND", b"")
    )


def main() -> None:
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    rows = [bytes(c for px in range(SIZE) for c in pixel(px, py)) for py in range(SIZE)]
    with open(sys.argv[1], "wb") as f:
        f.write(png(SIZE, SIZE, rows))


if __name__ == "__main__":
    main()
