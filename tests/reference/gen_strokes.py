#!/usr/bin/env python3
"""Generates the stroke shapes used to compare the Rust port with stroke.c.

Output: one stroke per line, "name x,y x,y ...". Deterministic (fixed seed).
"""
import math
import random

rng = random.Random(1234)


def line(x0, y0, x1, y1, n):
    return [(x0 + (x1 - x0) * i / n, y0 + (y1 - y0) * i / n) for i in range(n + 1)]


def poly(*corners, n=15):
    pts = [corners[0]]
    for a, b in zip(corners, corners[1:]):
        pts += line(*a, *b, n)[1:]
    return pts


def arc(cx, cy, r, a0, a1, n):
    return [(cx + r * math.cos(a0 + (a1 - a0) * i / n), cy + r * math.sin(a0 + (a1 - a0) * i / n)) for i in range(n + 1)]


def noisy(pts, amp):
    return [(x + rng.uniform(-amp, amp), y + rng.uniform(-amp, amp)) for x, y in pts]


shapes = {
    "right": line(0, 0, 300, 0, 30),
    "right_short": line(10, 5, 90, 6, 8),
    "left": line(300, 0, 0, 0, 30),
    "down": line(0, 0, 0, 300, 30),
    "up": line(0, 300, 0, 0, 25),
    "diag": line(0, 0, 200, 200, 20),
    "L": poly((0, 0), (0, 200), (150, 200)),
    "L_wide": poly((0, 0), (0, 100), (300, 100), n=20),
    "V": poly((0, 0), (100, 200), (200, 0)),
    "Z": poly((0, 0), (200, 0), (0, 200), (200, 200), n=12),
    "N": poly((0, 200), (0, 0), (150, 200), (150, 0), n=12),
    "circle_cw": arc(100, 100, 100, 0, 2 * math.pi, 60),
    "circle_ccw": arc(100, 100, 100, 0, -2 * math.pi, 60),
    "C": arc(100, 100, 100, -0.25 * math.pi, -1.75 * math.pi, 45),
    "S": arc(100, 50, 50, -0.5 * math.pi, -1.5 * math.pi, 20)[:-1] + arc(100, 150, 50, -0.5 * math.pi, 0.5 * math.pi, 20),
    "zigzag": poly((0, 0), (50, 100), (100, 0), (150, 100), (200, 0), n=8),
}
shapes["right_noisy"] = noisy(shapes["right"], 6)
shapes["L_noisy"] = noisy(shapes["L"], 8)
shapes["circle_noisy"] = noisy(shapes["circle_cw"], 7)
shapes["Z_noisy"] = noisy(shapes["Z"], 10)
shapes["random_walk"] = [(sum(rng.uniform(-10, 10) for _ in range(i)), sum(rng.uniform(-10, 12) for _ in range(i))) for i in range(40)]

for name, pts in shapes.items():
    print(name, " ".join(f"{x!r},{y!r}" for x, y in pts))
