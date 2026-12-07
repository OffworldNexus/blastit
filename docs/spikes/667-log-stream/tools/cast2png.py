# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte", "pillow"]
# ///
"""Render the final screen of an asciicast v2 to PNG (light or dark theme), plus a .txt.

uv run cast2png.py IN.cast OUT_PREFIX [--rows N]   -> OUT_PREFIX-dark.png, -light.png, .txt
The screen is as tall as the content (no scrolling loss): rows default 300, trimmed.
"""

import json
import sys

import pyte
from PIL import Image, ImageDraw, ImageFont

FONT = "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf"
FONT_B = "/usr/share/fonts/truetype/dejavu/DejaVuSansMono-Bold.ttf"
THEMES = {
    "dark": {
        "bg": (24, 24, 27),
        "fg": (220, 220, 220),
        "black": (40, 40, 40),
        "red": (240, 82, 82),
        "green": (90, 200, 110),
        "brown": (230, 160, 40),
        "yellow": (230, 160, 40),
        "blue": (100, 150, 245),
        "magenta": (200, 120, 220),
        "cyan": (80, 200, 210),
        "white": (230, 230, 230),
        "dim": (130, 130, 135),
    },
    "light": {
        "bg": (252, 252, 250),
        "fg": (30, 30, 30),
        "black": (20, 20, 20),
        "red": (190, 30, 30),
        "green": (20, 130, 50),
        "brown": (180, 100, 0),
        "yellow": (180, 100, 0),
        "blue": (30, 80, 200),
        "magenta": (150, 40, 160),
        "cyan": (0, 120, 140),
        "white": (90, 90, 90),
        "dim": (130, 130, 130),
    },
}


def colour(name, theme, bold):
    t = THEMES[theme]
    if name == "default":
        return t["fg"]
    if name in t:
        return t[name]
    if isinstance(name, str) and len(name) == 6:
        try:
            return tuple(int(name[i : i + 2], 16) for i in (0, 2, 4))
        except ValueError:
            pass
    return t["fg"]


def main():
    src, prefix = sys.argv[1], sys.argv[2]
    rows = int(sys.argv[sys.argv.index("--rows") + 1]) if "--rows" in sys.argv else 300
    lines = open(src).read().splitlines()
    hdr = json.loads(lines[0])
    cols = hdr["width"]
    screen = pyte.Screen(cols, rows)
    stream = pyte.Stream(screen)
    for l in lines[1:]:
        t, kind, data = json.loads(l)
        if kind == "o":
            stream.feed(data.replace("\x1b[?1049h", "").replace("\x1b[?1049l", ""))
    used = [i for i in range(rows) if screen.display[i].strip()]
    last = (used[-1] + 1) if used else 1
    with open(prefix + ".txt", "w") as f:
        f.write("\n".join(screen.display[i].rstrip() for i in range(last)) + "\n")
    font = ImageFont.truetype(FONT, 15)
    fontb = ImageFont.truetype(FONT_B, 15)
    cw = int(font.getlength("M"))
    ch = 20
    for theme in ("dark", "light"):
        img = Image.new("RGB", (cols * cw + 24, last * ch + 24), THEMES[theme]["bg"])
        d = ImageDraw.Draw(img)
        for y in range(last):
            row = screen.buffer[y]
            for x in range(cols):
                c = row[x]
                if not c.data.strip():
                    continue
                fg = colour(c.fg, theme, c.bold)
                if getattr(c, "dim", False) if hasattr(c, "dim") else False:
                    fg = THEMES[theme]["dim"]
                if c.fg in ("brightblack",):
                    fg = THEMES[theme]["dim"]
                d.text(
                    (12 + x * cw, 12 + y * ch),
                    c.data,
                    font=fontb if c.bold else font,
                    fill=fg,
                )
        img.save(f"{prefix}-{theme}.png")


if __name__ == "__main__":
    main()
