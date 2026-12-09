"""Make all of ROMFetcher's icon files from one drawing: a Nintendo 64
style cartridge with a 1990s N64 style "ROM FETCHER" sticker.

    python assets/icon-source/make_icons.py

The title font is Luckiest Guy (LuckiestGuy-Regular.ttf, Apache License 2.0,
see LuckiestGuy-LICENSE.txt). The script puts the font into the SVG files, so
the icon looks the same on each machine.

The script writes two SVG files, renders them with a Chromium-based browser
in headless mode (set CHROME to its path if it is not found), and then
writes these files:

- assets/icon.png: 1024 px, with a rounded body and a margin (Linux and
  the macOS icon.icns for macOS 12 to 15).
- assets/icon-256.png: 256 px (Linux).
- assets/icon.ico: 16 to 256 px (Windows). The body fills the whole square
  and has a light edge, and the cartridge is larger, so that the icon has
  the same size as other icons on the taskbar.
- packaging/macos/ROMFetcher.icon/Assets/artwork.png: full-bleed artwork for
  macOS 26, which masks it to its own icon shape.
"""

import base64
import math
import os
import shutil
import subprocess
import tempfile
from pathlib import Path

from PIL import Image

ROOT = Path(__file__).resolve().parents[2]
SOURCE = Path(__file__).resolve().parent

# A Nintendo 64 style cartridge, traced from a photo of a real one (800 x 525
# px): a wide grey shell with straight sides, a flat bottom and one wide arc
# over the top. Two grooves cut it into a centre panel and two side panels,
# and each side panel has a step near the bottom. A portrait sticker sits on
# the centre panel. The sticker is in the style of a 1990s N64 game: a sunny
# sky, clouds and green hills, with a bouncy cartoon "ROM FETCHER" title. The shell is drawn in the photo's
# coordinates and then scaled into the icon.


def grey(l: float) -> str:
    l = max(0, min(255, round(l)))
    return f"#{max(0, l - 3):02x}{min(255, l + 1):02x}{l:02x}"


# The light across the shell (x: luminance), measured on the photo.
PROFILE = [
    (3, 90), (4, 57), (5, 68), (6, 73), (7, 81), (8, 85), (10, 95), (12, 100),
    (15, 110), (20, 122), (25, 134), (30, 142), (35, 150), (40, 161), (45, 171),
    (50, 163), (55, 155), (62, 150), (400, 150), (750, 150), (755, 154),
    (760, 146), (765, 135), (770, 129), (775, 123), (782, 115), (786, 106),
    (790, 97), (794, 80), (797, 64), (799, 50),
]
R, CX, CY = 1000, 400, 1002  # the top arc
L, RR, B = 3, 799, 525  # left, right and bottom edges


def arc_y(x: float) -> float:
    return CY - math.sqrt(R * R - (x - CX) ** 2)


def slope(x: float) -> float:
    return (x - CX) / math.sqrt(R * R - (x - CX) ** 2)


TOP = (
    f"M {L} 110 C {L} 66 96 {arc_y(100) - slope(100) * 4:.1f} 100 {arc_y(100):.1f} "
    f"A {R} {R} 0 0 1 700 {arc_y(700):.1f} "
    f"C 704 {arc_y(700) + slope(700) * 4:.1f} {RR} 66 {RR} 110"
)
OUTLINE = f"{TOP} V {B - 3} Q {RR} {B} {RR - 3} {B} H {L + 12} Q {L} {B} {L} {B - 12} Z"
STICKER = (215, 45, 590, 478, 22)  # x0, y0, x1, y1, corner radius


FONT = SOURCE / "LuckiestGuy-Regular.ttf"  # Apache 2.0, from Google Fonts
INK = "#14093A"  # the dark outline colour


def title(text: str, x: float, y: float, size: int, width: int, fill: str,
          rotate: str, dy: str) -> str:
    """A bouncy cartoon title, as on 1990s N64 labels: each letter has its
    own tilt and height, a gradient fill, a dark outline and a 3D edge."""
    style = (
        f'text-anchor="middle" textLength="{width}" lengthAdjust="spacingAndGlyphs" '
        f'rotate="{rotate}" dy="{dy}" '
        f"style=\"font-family:'Luckiest Guy';font-size:{size}px\""
    )
    parts = [
        f'<text x="{x + d * 0.6:.1f}" y="{y + d:.1f}" {style} fill="{INK}" '
        f'stroke="{INK}" stroke-width="16" stroke-linejoin="round">{text}</text>'
        for d in (10, 8, 6, 4, 2)
    ]
    parts.append(
        f'<text x="{x}" y="{y}" {style} fill="#FFFFFF" stroke="#FFFFFF" '
        f'stroke-width="16" stroke-linejoin="round" opacity="0.9">{text}</text>'
    )
    parts.append(
        f'<text x="{x}" y="{y}" {style} fill="url(#{fill})" stroke="{INK}" '
        f'stroke-width="8" stroke-linejoin="round" paint-order="stroke">{text}</text>'
    )
    return "".join(parts)


def sticker() -> str:
    x0, y0, x1, y1, r = STICKER
    cx, cy = (x0 + x1) / 2, 215
    rays = []
    for i in range(16):
        a0 = math.radians(i * 22.5)
        a1 = math.radians(i * 22.5 + 11)
        rays.append(
            f'<polygon points="{cx},{cy} {cx + 600 * math.cos(a0):.0f},{cy + 600 * math.sin(a0):.0f} '
            f'{cx + 600 * math.cos(a1):.0f},{cy + 600 * math.sin(a1):.0f}"/>'
        )

    def cloud(x: float, y: float, k: float) -> str:
        return (
            f'<g fill="#FFFFFF" transform="translate({x} {y}) scale({k})">'
            '<ellipse cx="0" cy="0" rx="34" ry="20"/><ellipse cx="-26" cy="8" rx="24" ry="15"/>'
            '<ellipse cx="28" cy="8" rx="26" ry="15"/><ellipse cx="2" cy="12" rx="40" ry="13"/></g>'
        )

    return f"""
  <defs>
    <linearGradient id="sky" x1="0" y1="0" x2="0" y2="1">
      <stop offset="0" stop-color="#0A2FB8"/><stop offset="0.55" stop-color="#2D8CFF"/>
      <stop offset="1" stop-color="#9BE2FF"/></linearGradient>
    <radialGradient id="sun"><stop offset="0" stop-color="#FFF6A8"/>
      <stop offset="0.45" stop-color="#FFD23F" stop-opacity="0.85"/>
      <stop offset="1" stop-color="#FFD23F" stop-opacity="0"/></radialGradient>
    <linearGradient id="hot" x1="0" y1="0" x2="0" y2="1">
      <stop offset="0" stop-color="#FFF65C"/><stop offset="0.5" stop-color="#FFC400"/>
      <stop offset="1" stop-color="#FF7A00"/></linearGradient>
    <linearGradient id="red" x1="0" y1="0" x2="0" y2="1">
      <stop offset="0" stop-color="#FF8A6A"/><stop offset="0.45" stop-color="#F0231E"/>
      <stop offset="1" stop-color="#A80C1C"/></linearGradient>
    <linearGradient id="hill" x1="0" y1="0" x2="0" y2="1">
      <stop offset="0" stop-color="#5BE05B"/><stop offset="1" stop-color="#1C9A3A"/></linearGradient>
  </defs>
  <clipPath id="sticker"><rect x="{x0}" y="{y0}" width="{x1 - x0}" height="{y1 - y0}" rx="{r}"/></clipPath>
  <g clip-path="url(#sticker)">
    <rect x="{x0}" y="{y0}" width="{x1 - x0}" height="{y1 - y0}" fill="url(#sky)"/>
    <g fill="#FFFFFF" fill-opacity="0.14">{"".join(rays)}</g>
    <circle cx="{cx}" cy="{cy}" r="190" fill="url(#sun)"/>
    {cloud(262, 400, 0.9)}{cloud(552, 385, 1.1)}
    <path d="M {x0} 430 Q 290 380 400 418 Q 500 450 {x1} 400 V {y1} H {x0} Z" fill="#1C9A3A"/>
    <path d="M {x0} 455 Q 330 418 450 448 Q 530 468 {x1} 440 V {y1} H {x0} Z" fill="url(#hill)"/>
    {title("ROM", cx, 212, 172, 300, "hot", "-7 4 -4", "0 -12 18")}
    {title("FETCHER", cx, 330, 100, 350, "red", "-5 3 -4 4 -3 5 -4", "0 -6 8 -8 7 -6 6")}
  </g>
  <rect x="{x0}" y="{y0}" width="{x1 - x0}" height="{y1 - y0}" rx="{r}" fill="none" stroke="{INK}" stroke-width="3"/>"""


def cartridge() -> str:
    stops = "".join(
        f'<stop offset="{x / 800:.4f}" stop-color="{grey(l)}"/>' for x, l in PROFILE
    )
    x0, y0, x1, y1, r = STICKER
    ga, gb = arc_y(167) - 6, arc_y(635) - 6
    rec = 6  # the recess around the sticker
    return f"""
<g transform="translate(102 243) scale(1.025)">
  <defs>
    <linearGradient id="shell" gradientUnits="userSpaceOnUse" x1="0" y1="0" x2="800" y2="0">{stops}</linearGradient>
    <linearGradient id="bottom" x1="0" y1="0" x2="0" y2="1">
      <stop offset="0" stop-color="#000" stop-opacity="0"/>
      <stop offset="0.55" stop-color="#000" stop-opacity="0.07"/>
      <stop offset="0.8" stop-color="#000" stop-opacity="0.25"/>
      <stop offset="1" stop-color="#000" stop-opacity="0.7"/>
    </linearGradient>
    <clipPath id="outline"><path d="{OUTLINE}"/></clipPath>
  </defs>
  <path d="{OUTLINE}" fill="url(#shell)"/>
  <g clip-path="url(#outline)">
    <path d="{TOP}" fill="none" stroke="{grey(140)}" stroke-width="8"/>
    <path d="{TOP}" fill="none" stroke="{grey(132)}" stroke-width="4"/>
    <path d="{TOP}" fill="none" stroke="{grey(112)}" stroke-width="2"/>
    <rect x="0" y="{B - 16}" width="800" height="16" fill="url(#bottom)"/>
    <line x1="167" y1="{ga:.0f}" x2="167" y2="{B}" stroke="{grey(100)}" stroke-width="5"/>
    <line x1="172" y1="{ga:.0f}" x2="172" y2="{B}" stroke="{grey(165)}" stroke-width="3"/>
    <line x1="635" y1="{gb:.0f}" x2="635" y2="{B}" stroke="{grey(101)}" stroke-width="5"/>
    <line x1="640" y1="{gb:.0f}" x2="640" y2="{B}" stroke="{grey(165)}" stroke-width="3"/>
    <path d="M 0 369 H 55 Q 66 369 66 380 V {B + 2}" fill="none" stroke="{grey(130)}" stroke-width="3"/>
    <path d="M 0 372 H 55 Q 70 372 70 386 V {B + 2}" fill="none" stroke="{grey(168)}" stroke-width="2"/>
    <path d="M 800 369 H 746 Q 735 369 735 380 V {B + 2}" fill="none" stroke="{grey(101)}" stroke-width="5"/>
    <path d="M 800 373 H 746 Q 741 373 741 384 V {B + 2}" fill="none" stroke="{grey(160)}" stroke-width="2"/>
    <rect x="{x0 - rec}" y="{y0 - rec}" width="{x1 - x0 + 2 * rec}" height="{y1 - y0 + 2 * rec}" rx="{r + rec}" fill="{grey(141)}"/>
    {sticker()}
  </g>
</g>"""


CARTRIDGE = cartridge()

DEFS = """
  <defs>
    <linearGradient id="bg" x1="0" y1="0" x2="0.3" y2="1">
      <stop offset="0" stop-color="#2B2F77"/>
      <stop offset="1" stop-color="#0E1033"/>
    </linearGradient>
  </defs>
"""


def svg(body: str) -> str:
    # The font is in the file, so the icon looks the same on each machine.
    font = base64.b64encode(FONT.read_bytes()).decode()
    style = (
        "<style>@font-face{font-family:'Luckiest Guy';"
        f"src:url(data:font/ttf;base64,{font}) format('truetype')}}</style>"
    )
    return (
        '<svg xmlns="http://www.w3.org/2000/svg" width="1024" height="1024" '
        f'viewBox="0 0 1024 1024">{style}{DEFS}{body}</svg>\n'
    )


# With a rounded body and a margin, as on Windows and Linux.
ROUNDED = svg(
    '<rect x="61" y="61" width="902" height="902" rx="200" fill="url(#bg)"/>'
    + CARTRIDGE
)
# Full bleed for macOS 26. The cartridge scales up with the body, so that it
# has the same size in the icon shape.
FULL = svg(
    '<rect width="1024" height="1024" fill="url(#bg)"/>'
    '<g transform="translate(512 512) scale(1.1) translate(-512 -512)">'
    + CARTRIDGE
    + "</g>"
)

# Windows: the body fills the whole square, with a light edge, so that it is
# visible on a dark taskbar. The cartridge fills the width of the body.
CX, CY = 102 + 400 * 1.025, 243 + 262 * 1.025  # the centre of the cartridge
WINDOWS = svg(
    '<rect x="8" y="8" width="1008" height="1008" rx="180" fill="url(#bg)" '
    'stroke="#7C83E0" stroke-opacity="0.75" stroke-width="16"/>'
    f'<g transform="translate(512 512) scale(1.19) translate({-CX:.1f} {-CY:.1f})">'
    + CARTRIDGE
    + "</g>"
)


def chrome() -> str:
    candidates = [
        os.environ.get("CHROME"),
        r"C:\Program Files\Google\Chrome\Application\chrome.exe",
        r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        shutil.which("google-chrome") or "",
        shutil.which("chromium") or "",
    ]
    for c in candidates:
        if c and Path(c).exists():
            return c
    raise SystemExit("No Chromium-based browser found. Set CHROME to its path.")


def render(svg_text: str, out: Path, work: Path) -> None:
    src = work / (out.stem + ".svg")
    src.write_text(svg_text, encoding="utf-8")
    subprocess.run(
        [
            chrome(),
            "--headless=new",
            "--disable-gpu",
            "--hide-scrollbars",
            "--default-background-color=00000000",
            "--window-size=1024,1024",
            f"--user-data-dir={work / 'profile'}",
            f"--screenshot={out}",
            src.as_uri(),
        ],
        check=True,
        capture_output=True,
    )


def main() -> None:
    (SOURCE / "icon.svg").write_text(ROUNDED, encoding="utf-8")
    (SOURCE / "icon-full-bleed.svg").write_text(FULL, encoding="utf-8")
    (SOURCE / "icon-windows.svg").write_text(WINDOWS, encoding="utf-8")
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp)
        rounded = work / "rounded.png"
        full = work / "full.png"
        render(ROUNDED, rounded, work)
        render(FULL, full, work)
        windows = work / "windows.png"
        render(WINDOWS, windows, work)
        icon = Image.open(rounded).convert("RGBA")
        icon.save(ROOT / "assets" / "icon.png", optimize=True)
        icon.resize((256, 256), Image.LANCZOS).save(
            ROOT / "assets" / "icon-256.png", optimize=True
        )
        Image.open(windows).convert("RGBA").save(
            ROOT / "assets" / "icon.ico",
            sizes=[(16, 16), (24, 24), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)],
        )
        Image.open(full).convert("RGB").save(
            ROOT / "packaging" / "macos" / "ROMFetcher.icon" / "Assets" / "artwork.png",
            optimize=True,
        )
    print("wrote the icon files")


if __name__ == "__main__":
    main()
