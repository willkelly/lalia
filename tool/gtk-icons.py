#!/usr/bin/env python3
"""Replace eight GTK 3 fallback icons. Run in the unpacked GTK source root."""

from pathlib import Path
from struct import pack
import zlib


ICONS = Path("gtk/icons")


def chunk(kind, data):
    return pack(">I", len(data)) + kind + data + pack(">I", zlib.crc32(kind + data))


def png(rows):
    """16x16, straight RGBA, no scanline filters or ancillary chunks."""
    if len(rows) != 16 or any(len(row) != 16 for row in rows):
        raise ValueError("Expected a 16x16 icon")
    pixels = b"".join(b"\0" + b"".join(row) for row in rows)
    return (b"\x89PNG\r\n\x1a\n"
            + chunk(b"IHDR", pack(">2I5B", 16, 16, 8, 6, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(pixels))
            + chunk(b"IEND", b""))


PALETTE = {
    ".": bytes(4),
    "#": bytes.fromhex("344456ff"),  # outline
    "s": bytes.fromhex("8799adff"),
    "S": bytes.fromhex("c6d3dfff"),
    "w": bytes.fromhex("f6fbffff"),
    "b": bytes.fromhex("2868aeff"),
    "B": bytes.fromhex("69b6fcff"),
    "y": bytes.fromhex("be711cff"),
    "Y": bytes.fromhex("ffd36aff"),
    "g": bytes.fromhex("59e396ff"),
}


def actions():
    for name, drawing in {
        "drive-harddisk": """
            ................
            ................
            ....########....
            ...#wwwwwwww#...
            ...#SSSSSSSS#...
            ..#SSSSSSSSSS#..
            ..#SSSSSSSSSS#..
            .#SSSSSSSSSSSS#.
            .##############.
            .#ssssssssssss#.
            .#s######ssggs#.
            .#ssssssssssss#.
            .##############.
            ................
            ................
            ................""",
        "folder": """
            ................
            ................
            ..#####.........
            .#YYYYY#........
            .#Yyyyyy######..
            .#ywwwwwwwwww#..
            .##############.
            .#wwwwwwwwwwww#.
            .#YYYYYYYYYYYY#.
            .#YYYYYYYYYYYY#.
            .#YYYYYYYYYYYY#.
            .#YYYYYYYYYYYY#.
            .#yyyyyyyyyyyy#.
            ..############..
            ................
            ................""",
        "media-removable": """
            ................
            .....######.....
            .....#wwww#.....
            .....#s##s#.....
            .....#SSSS#.....
            ...##########...
            ...#BBBBBBBB#...
            ...#Bbbbbbbb#...
            ...#Bbbbbbbb#...
            ...#Bbbbbbbb#...
            ...#Bbbbbbbb#...
            ...#Bbbwwbbb#...
            ...#bbbbbbbb#...
            ....########....
            ................
            ................""",
        "media-optical": """
            ................
            ......####......
            ....##SSSS##....
            ...#wwSSSSBB#...
            ..#SwwSSSBBBS#..
            ..#SSwssssBSS#..
            .#SSSs####sSSS#.
            .#SSSs#..#sSSS#.
            .#SSSs#..#sSSS#.
            .#SSSs####sSSS#.
            ..#SSBsssswSS#..
            ..#SBBBSSSwwS#..
            ...#BBSSSSww#...
            ....##SSSS##....
            ......####......
            ................""",
    }.items():
        yield ICONS / "16x16/actions" / (name + ".png"), png(
            [[PALETTE[c] for c in row] for row in drawing.split()])


def arrows():
    # A chevron with 45-degree edges. At integer vertices a diagonal
    # through a pixel's centre covers exactly half of that pixel.
    def pixel(x, y):
        dx = abs(x + 0.5 - 8)
        dy = y + 0.5
        inside = min(dy - dx - 4, dx + 8 - dy, 16 - dx - dy)
        # GTK reserves RGB for success/warning/error. Foreground uses alpha alone.
        return bytes((0, 0, 0, 255 if inside > 0 else 128 if inside == 0 else 0))

    rows = [[pixel(x, y) for x in range(16)] for y in range(16)]
    for turn, direction in enumerate(("up", "end", "down", "start")):
        name = f"pan-{direction}-symbolic"
        yield ICONS / "16x16/status" / (name + ".symbolic.png"), png(rows)
        svg = ('<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16">\n'
               f'  <path transform="rotate({90 * turn} 8 8)" '
               'd="M2 10L8 4L14 10L12 12L8 8L4 12Z"/>\n</svg>\n')
        yield ICONS / "scalable/status" / (name + ".svg"), svg.encode()
        rows = list(zip(*reversed(rows)))


if __name__ == "__main__":
    replacements = [*actions(), *arrows()]
    for path, _ in replacements:
        if not path.is_file():
            raise FileNotFoundError(path)
    for path, data in replacements:
        path.write_bytes(data)
