#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Generate the macOS .icns application icon for Idunn.

The drawing mirrors packaging/idunn.svg (rounded dark tile, monitor outline,
stand and violet play triangle) using Pillow, then packs PNG frames into a
modern .icns container. Run from the repository root:

    python3 scripts/gen-icons.py [packaging/idunn.icns]
"""

import struct
import sys
from pathlib import Path

from PIL import Image, ImageDraw

SIZE = 1024


def scaled(value: float) -> int:
    return round(value * SIZE / 128)


def draw_icon() -> Image.Image:
    image = Image.new("RGBA", (SIZE, SIZE), (0, 0, 0, 0))
    draw = ImageDraw.Draw(image)
    draw.rounded_rectangle(
        [scaled(8), scaled(8), scaled(120), scaled(120)],
        radius=scaled(24),
        fill=(0x22, 0x1F, 0x3A, 255),
    )
    draw.rounded_rectangle(
        [scaled(26), scaled(34), scaled(102), scaled(82)],
        radius=scaled(6),
        outline=(0xF5, 0xF3, 0xFF, 255),
        width=scaled(5),
    )
    draw.line(
        [scaled(50), scaled(98), scaled(78), scaled(98)],
        fill=(0xF5, 0xF3, 0xFF, 255),
        width=scaled(5),
    )
    draw.line(
        [scaled(64), scaled(82), scaled(64), scaled(98)],
        fill=(0xF5, 0xF3, 0xFF, 255),
        width=scaled(5),
    )
    draw.polygon(
        [(scaled(57), scaled(50)), (scaled(77), scaled(62)), (scaled(57), scaled(74))],
        fill=(0x8B, 0x7B, 0xFF, 255),
    )
    return image


def build_icns(base: Image.Image) -> bytes:
    frames = [
        (b"icp4", 16),
        (b"icp5", 32),
        (b"ic11", 32),
        (b"icp6", 64),
        (b"ic12", 64),
        (b"ic07", 128),
        (b"ic08", 256),
        (b"ic13", 256),
        (b"ic09", 512),
        (b"ic14", 512),
        (b"ic10", 1024),
    ]
    chunks = []
    for kind, size in frames:
        png = base.resize((size, size), Image.Resampling.LANCZOS)
        buffer = __import__("io").BytesIO()
        png.save(buffer, format="PNG", optimize=True)
        payload = buffer.getvalue()
        chunks.append(kind + struct.pack(">I", len(payload) + 8) + payload)
    body = b"".join(chunks)
    return b"icns" + struct.pack(">I", len(body) + 8) + body


def main() -> None:
    output = Path(sys.argv[1] if len(sys.argv) > 1 else "packaging/idunn.icns")
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_bytes(build_icns(draw_icon()))
    print(f"wrote {output} ({output.stat().st_size} bytes)")


if __name__ == "__main__":
    main()
