"""Make all of ROMFetcher's icon files from one drawing: a game cartridge
with a magnifying glass on its label.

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

# The cartridge, in a 1024 px square. The upper part is wide, with grip
# ribs at the top; the lower part steps in at the sides. The label carries
# the magnifying glass.
CARTRIDGE = """
  <g filter="url(#shadow)">
    <path d="M 222 250 Q 512 222 802 250 Q 862 250 862 310 V 598 L 822 638 V 752
             Q 822 776 798 776 H 226 Q 202 776 202 752 V 638 L 162 598
             V 310 Q 162 250 222 250 Z" fill="url(#shell)"/>
  </g>
  <path d="M 222 250 Q 512 222 802 250 Q 862 250 862 310 V 598 L 822 638 V 752
           Q 822 776 798 776 H 226 Q 202 776 202 752 V 638 L 162 598
           V 310 Q 162 250 222 250 Z" fill="none" stroke="#6B7280"
        stroke-width="6" stroke-opacity="0.55"/>
  <g stroke="#7C8494" stroke-width="12" stroke-linecap="round">
    <line x1="212" y1="292" x2="292" y2="292"/>
    <line x1="212" y1="322" x2="292" y2="322"/>
    <line x1="212" y1="352" x2="292" y2="352"/>
    <line x1="732" y1="292" x2="812" y2="292"/>
    <line x1="732" y1="322" x2="812" y2="322"/>
    <line x1="732" y1="352" x2="812" y2="352"/>
  </g>
  <rect x="322" y="276" width="380" height="18" rx="9" fill="#7C8494" fill-opacity="0.55"/>
  <rect x="246" y="392" width="532" height="318" rx="30" fill="#5B6271" fill-opacity="0.35"/>
  <rect x="254" y="398" width="516" height="302" rx="26" fill="url(#label)"/>
  <g stroke-linecap="round">
    <line x1="560" y1="604" x2="652" y2="672" stroke="#1E3A8A" stroke-width="54"/>
    <circle cx="492" cy="530" r="104" fill="#DBEAFE" stroke="#2563EB" stroke-width="36"/>
    <path d="M 432 486 A 70 70 0 0 1 488 452" fill="none" stroke="#FFFFFF"
          stroke-width="20" stroke-opacity="0.9"/>
  </g>
"""

DEFS = """
  <defs>
    <linearGradient id="bg" x1="0" y1="0" x2="0" y2="1">
      <stop offset="0" stop-color="#3B82F6"/>
      <stop offset="1" stop-color="#312E81"/>
    </linearGradient>
    <linearGradient id="shell" x1="0" y1="0" x2="0" y2="1">
      <stop offset="0" stop-color="#E5E7EB"/>
      <stop offset="1" stop-color="#A3AAB8"/>
    </linearGradient>
    <linearGradient id="label" x1="0" y1="0" x2="0" y2="1">
      <stop offset="0" stop-color="#FFFFFF"/>
      <stop offset="1" stop-color="#E8EEF9"/>
    </linearGradient>
    <filter id="shadow" x="-20%" y="-20%" width="140%" height="150%">
      <feDropShadow dx="0" dy="14" stdDeviation="16" flood-color="#0B1240"
                    flood-opacity="0.45"/>
    </filter>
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
