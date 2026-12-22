#!/usr/bin/env python3
"""Draws the program's icon: a Tandy 2000 with its CM-1 monitor, from the
front, on a grid of 64 x 64 dots.

    icon.py FILE.png SIZE     SIZE is 16, 32 or a multiple of 64
"""
import struct
import sys
import zlib

N = 64
SKY, DUSK, FLOOR, SHADOW = 0x3B3F8F, 0x2A2C6B, 0x1E1F4D, 0x12132F
LIGHT, CREAM, SHADE, DARK = 0xFFFCF0, 0xE6E0CF, 0xB9B2A0, 0x7E786B
BLACK, BEZEL, GREY = 0x141418, 0x2C2C34, 0x5A5A66
GLASS, SHINE, TEXT = 0x123A36, 0x1F5A52, 0x66FF7A
GOLD, SILVER, RED, GREEN, BLUE = 0xD9A92B, 0xC4C9D2, 0xE8413C, 0x3CCB4F, 0x3F7BEA

dots = [[(0, 0, 0)] * N for _ in range(N)]


def box(x0, y0, x1, y1, colour, cut=0):
    """Fill, both ends included, leaving out `cut` dots at each corner."""
    for y in range(y0, y1 + 1):
        for x in range(x0, x1 + 1):
            if min(x - x0, x1 - x) + min(y - y0, y1 - y) >= cut:
                dots[y][x] = (colour >> 16, colour >> 8 & 255, colour & 255)


def picture(x, y, rows, colour):
    for j, row in enumerate(rows):
        for i, c in enumerate(row):
            if c == "#":
                box(x + i, y + j, x + i, y + j, colour)


# The background, with dithered bands. `outline` cuts it to shape.
for y in range(N):
    for x in range(N):
        odd = (x + y) % 2
        level = SKY if y < 22 or y < 26 and odd else DUSK if y < 49 or y < 51 and odd else FLOOR
        box(x, y, x, y, level)

# Shadow and feet
box(12, 53, 51, 54, SHADOW, 1)
box(14, 51, 16, 53, DARK)
box(47, 51, 49, 53, DARK)

# The case
box(10, 38, 53, 51, DARK, 1)
box(10, 38, 53, 50, CREAM, 1)
box(11, 38, 52, 38, LIGHT)
box(10, 39, 10, 49, LIGHT)
box(53, 39, 53, 50, SHADE)
box(11, 50, 52, 50, SHADE)

# Left: the name plate and the openings beside it
box(12, 40, 23, 48, BLACK, 1)
box(14, 42, 18, 46, SILVER)
box(15, 43, 17, 43, BLACK)
box(15, 45, 17, 45, BLACK)
box(20, 42, 22, 43, GREY)
box(20, 45, 22, 46, GREY)

# Right: drive B above drive A
box(35, 40, 51, 48, BLACK, 1)
for y in (41, 45):
    box(37, y + 1, 50, y + 1, GREY)
    box(37, y, 37, y + 2, LIGHT)
    box(39, y + 2, 39, y + 2, RED)
    box(42, y, 45, y + 2, BEZEL)
    box(43, y + 1, 44, y + 1, SILVER)

# The monitor
box(18, 36, 45, 37, DARK)
box(18, 36, 45, 36, SHADE)
box(15, 9, 48, 35, SHADE, 1)
box(15, 9, 47, 34, CREAM, 1)
box(16, 9, 47, 9, LIGHT)
box(15, 10, 15, 34, LIGHT)
box(17, 11, 46, 31, BLACK)
box(18, 12, 45, 30, BEZEL)
box(19, 13, 44, 29, BLACK, 1)
box(20, 14, 43, 28, GLASS, 2)
for i in range(6):  # Light on the glass
    box(35 + i, 15 + i, 37 + i, 15 + i, SHINE)
picture(23, 17, [" ## ", "#  #", "####", "#  #", "#  #"], TEXT)
picture(28, 17, ["#  ", " # ", "  #", " # ", "#  "], TEXT)
box(33, 17, 35, 21, TEXT)

# Its gold badge with three colours, and the power button
box(17, 32, 28, 33, GOLD)
box(18, 32, 21, 33, BLACK)
for x, colour in ((23, RED), (25, GREEN), (27, BLUE)):
    box(x, 32, x, 33, colour)
box(42, 32, 43, 33, SHADE)
box(42, 32, 43, 32, RED)


def outline(x, y, size):
    """How much of a dot is inside the shape of a Mac icon, 0 to 1. macOS
    puts icons of any other shape on a plate of its own."""
    half, radius = 412 / 1024 * size, 185.4 / 1024 * size
    inside = 0
    for i in range(4):
        for j in range(4):
            dx = max(abs(x + (i + 0.5) / 4 - size / 2) - half + radius, 0)
            dy = max(abs(y + (j + 0.5) / 4 - size / 2) - half + radius, 0)
            inside += dx * dx + dy * dy <= radius * radius
    return inside / 16


def scaled(size):
    rows = []
    for y in range(size):
        row = []
        for x in range(size):
            if size >= N:
                c = dots[y * N // size][x * N // size]
            else:
                k = N // size
                p = [dots[y * k + j][x * k + i] for j in range(k) for i in range(k)]
                c = [sum(v[i] for v in p) // len(p) for i in range(3)]
            row.append((*c[:3], round(255 * outline(x, y, size))))
        rows.append(row)
    return rows


def png(rows):
    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

    raw = b"".join(b"\0" + bytes(v for c in row for v in c) for row in rows)
    head = struct.pack(">IIBBBBB", len(rows), len(rows), 8, 6, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", head) + chunk(b"IDAT", zlib.compress(raw, 9)) + chunk(b"IEND", b"")


if len(sys.argv) != 3 or not sys.argv[2].isdigit() or int(sys.argv[2]) not in (16, 32, *range(N, 1025, N)):
    sys.exit(__doc__)
with open(sys.argv[1], "wb") as f:
    f.write(png(scaled(int(sys.argv[2]))))
