"""Make the full-bleed artwork of the macOS 26 icon from assets/icon.png.

macOS 26 masks the artwork of an Icon Composer icon to its own rounded
shape. Thus the artwork must fill the whole square: this script removes the
rounded body and the margin of assets/icon.png, and continues the background
gradient to the edges.

    python packaging/macos/make_icon_artwork.py
"""

from pathlib import Path

from PIL import Image

ROOT = Path(__file__).resolve().parents[2]
SOURCE = ROOT / "assets" / "icon.png"
OUT = ROOT / "packaging" / "macos" / "ROMFetcher.icon" / "Assets" / "artwork.png"

# The rounded body of assets/icon.png, and a box that holds all the content
# (the card and the bar) and only background colour around it.
BODY = (61, 61, 964, 964)
CONTENT = (230, 180, 800, 845)
# Two rows of plain background, for the vertical gradient.
TOP, BOTTOM, SAMPLE_X = 100, 900, 200

icon = Image.open(SOURCE).convert("RGBA")
top = icon.getpixel((SAMPLE_X, TOP))
bottom = icon.getpixel((SAMPLE_X, BOTTOM))

filled = Image.new("RGBA", icon.size)
for y in range(icon.height):
    t = (y - TOP) / (BOTTOM - TOP)
    colour = tuple(round(a + (b - a) * t) for a, b in zip(top[:3], bottom[:3])) + (255,)
    filled.paste(colour, (0, y, icon.width, y + 1))
filled.paste(icon.crop(CONTENT), CONTENT[:2])

art = filled.crop(BODY).resize((1024, 1024), Image.LANCZOS).convert("RGB")
art.save(OUT, optimize=True)
print(f"wrote {OUT}")
