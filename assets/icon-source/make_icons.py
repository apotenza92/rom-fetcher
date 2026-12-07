"""Make all of ROMFetcher's icon files from one drawing: a Nintendo 64
style cartridge with a magnifying glass on its label.

    python assets/icon-source/make_icons.py

The script writes two SVG files, renders them with a Chromium-based browser
in headless mode (set CHROME to its path if it is not found), and then
writes these files:

- assets/icon.png: 1024 px, with a rounded body and a margin (Windows,
  Linux and the macOS icon.icns for macOS 12 to 15).
- assets/icon-256.png: 256 px (Linux).
- assets/icon.ico: 16 to 256 px (Windows).
- packaging/macos/ROMFetcher.icon/Assets/artwork.png: full-bleed artwork for
  macOS 26, which masks it to its own icon shape.
"""

import os
import shutil
import subprocess
import tempfile
from pathlib import Path

from PIL import Image

ROOT = Path(__file__).resolve().parents[2]
SOURCE = Path(__file__).resolve().parent

# A Nintendo 64 style cartridge, in flat colours, in a 1024 px square: a
# wide grey shell whose lower end steps in, grip grooves at the left and
# right, and a large label with a magnifying glass between them.
CARTRIDGE = """
  <path d="M 220 292 H 804 Q 852 292 852 340 V 616 Q 852 640 828 646
           Q 822 648 822 660 V 716 Q 822 732 806 732 H 218 Q 202 732 202 716
           V 660 Q 202 648 196 646 Q 172 640 172 616 V 340 Q 172 292 220 292 Z"
        fill="#5B616E"/>
  <g stroke="#454A55" stroke-width="14" stroke-linecap="round">
    <line x1="206" y1="372" x2="262" y2="372"/>
    <line x1="762" y1="372" x2="818" y2="372"/>
    <line x1="206" y1="408" x2="262" y2="408"/>
    <line x1="762" y1="408" x2="818" y2="408"/>
    <line x1="206" y1="444" x2="262" y2="444"/>
    <line x1="762" y1="444" x2="818" y2="444"/>
    <line x1="206" y1="480" x2="262" y2="480"/>
    <line x1="762" y1="480" x2="818" y2="480"/>
    <line x1="206" y1="516" x2="262" y2="516"/>
    <line x1="762" y1="516" x2="818" y2="516"/>
    <line x1="206" y1="552" x2="262" y2="552"/>
    <line x1="762" y1="552" x2="818" y2="552"/>
    <line x1="206" y1="588" x2="262" y2="588"/>
    <line x1="762" y1="588" x2="818" y2="588"/>
  </g>
  <rect x="292" y="330" width="440" height="290" rx="24" fill="#FFFFFF"/>
  <g stroke="#2563EB" stroke-linecap="round" fill="none">
    <circle cx="494" cy="458" r="74" stroke-width="30"/>
    <line x1="548" y1="512" x2="604" y2="568" stroke-width="40"/>
  </g>
"""

DEFS = """
  <defs>
    <linearGradient id="bg" x1="0" y1="0" x2="0" y2="1">
      <stop offset="0" stop-color="#3B82F6"/>
      <stop offset="1" stop-color="#312E81"/>
    </linearGradient>
  </defs>
"""


def svg(body: str) -> str:
    return (
        '<svg xmlns="http://www.w3.org/2000/svg" width="1024" height="1024" '
        f'viewBox="0 0 1024 1024">{DEFS}{body}</svg>\n'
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
    '<g transform="translate(512 512) scale(1.135) translate(-512 -512)">'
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
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp)
        rounded = work / "rounded.png"
        full = work / "full.png"
        render(ROUNDED, rounded, work)
        render(FULL, full, work)
        icon = Image.open(rounded).convert("RGBA")
        icon.save(ROOT / "assets" / "icon.png", optimize=True)
        icon.resize((256, 256), Image.LANCZOS).save(
            ROOT / "assets" / "icon-256.png", optimize=True
        )
        icon.save(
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
