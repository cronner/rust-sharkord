"""Regenerate assets/sharkord.ico and assets/sharkord.png from the logo
geometry in crates/sharkord-app/src/branding.rs.

Only needed when the drawn logo changes. Requires Pillow.
Run from the repository root: python assets/make_icon.py
"""

import math
from pathlib import Path

from PIL import Image

ROOT = Path(__file__).resolve().parent
FIN = [(0.30, 0.70), (0.53, 0.26), (0.61, 0.44), (0.70, 0.70)]
RADIUS = 0.22
TOP = (99, 112, 248)
BOTTOM = (71, 82, 200)


def wave_y(x):
    t = min(1.0, max(0.0, (x - 0.22) / 0.56))
    return 0.80 + 0.032 * math.sin(t * math.tau * 1.5)


def point_in_poly(x, y, poly):
    inside = False
    j = len(poly) - 1
    for i in range(len(poly)):
        xi, yi = poly[i]
        xj, yj = poly[j]
        if (yi > y) != (yj > y) and x < (xj - xi) * (y - yi) / (yj - yi) + xi:
            inside = not inside
        j = i
    return inside


def in_rounded_square(u, v, radius):
    rx = abs(u - 0.5) - (0.5 - radius)
    ry = abs(v - 0.5) - (0.5 - radius)
    outside = max(rx, 0.0) ** 2 + max(ry, 0.0) ** 2
    if rx > 0 and ry > 0:
        return math.sqrt(outside) <= radius
    return max(rx, ry) <= radius


def sample(u, v):
    if not in_rounded_square(u, v, RADIUS):
        return (0.0, 0.0, 0.0, 0.0)
    t = min(1.0, max(0.0, v))
    r = TOP[0] + (BOTTOM[0] - TOP[0]) * t
    g = TOP[1] + (BOTTOM[1] - TOP[1]) * t
    b = TOP[2] + (BOTTOM[2] - TOP[2]) * t
    fin = 1.0 if (0.24 <= v <= 0.72 and point_in_poly(u, v, FIN)) else 0.0
    wave = 1.0 if (0.22 <= u <= 0.78 and abs(v - wave_y(u)) <= 0.0225) else 0.0
    w = max(fin, wave)
    if w > 0:
        r = r * (1 - w) + 255 * w
        g = g * (1 - w) + 255 * w
        b = b * (1 - w) + 255 * w
    return (r, g, b, 1.0)


def render(size, ss=4):
    n = size * ss
    out = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    px = out.load()
    acc = [[[0.0, 0.0, 0.0, 0.0] for _ in range(size)] for _ in range(size)]
    for py in range(n):
        y = py + 0.5
        for px_ in range(n):
            x = px_ + 0.5
            s = sample(x / n, y / n)
            a = acc[py // ss][px_ // ss]
            a[0] += s[0]
            a[1] += s[1]
            a[2] += s[2]
            a[3] += s[3]
    samples = float(ss * ss)
    for y in range(size):
        for x in range(size):
            a = acc[y][x]
            coverage = a[3] / samples
            if coverage > 0:
                # Divide by coverage so partially transparent edge pixels keep
                # the logo colour instead of blending toward transparent black.
                red = (a[0] / samples) / coverage
                green = (a[1] / samples) / coverage
                blue = (a[2] / samples) / coverage
                px[x, y] = (
                    int(min(255.0, max(0.0, red))),
                    int(min(255.0, max(0.0, green))),
                    int(min(255.0, max(0.0, blue))),
                    int(min(255.0, coverage * 255.0)),
                )
    return out


def main():
    base = render(256, 3)
    base.save(ROOT / "sharkord.png")
    base.save(
        ROOT / "sharkord.ico",
        format="ICO",
        sizes=[(256, 256), (128, 128), (64, 64), (48, 48), (32, 32), (24, 24), (16, 16)],
    )
    print("Wrote sharkord.ico and sharkord.png")


if __name__ == "__main__":
    main()
