"""Stamp the vermilion seal (낙관) onto Charlotte's icon painting.

    python add_seal.py art/NAME/dark.png OUT.png [TEXT]

TEXT (default 샬롯) is stacked top to bottom in a tall seal, as name
seals are. The seal is drawn here, not generated, because image generation
garbles Hangul. The characters are cut out (음각), so they show the black
paper. It sits in the painting's empty lower right, well inside the corner
that macOS rounds off.

Copied from lisette's add_seal.py (itself from Flora's, Liane's and artty's). Needs rsvg-convert and Pillow
(run with `uv run --no-project --with pillow`).
"""
import subprocess
import sys
import tempfile
from pathlib import Path

from PIL import Image

# Seal box on the 1024 canvas: left, top, width; height follows the text.
X, Y, W = 800, 760, 100  # below the magpie's lower wing
FONT = 58          # character size
STEP = 60          # vertical advance per character
PAD = 18           # border-to-text margin, top and bottom
RED, CUT = "#d23a22", "#000000"


def seal_svg(text):
    h = PAD * 2 + STEP * len(text)
    cx = X + W / 2
    chars = "\n".join(
        f'    <text x="{cx}" y="{Y + PAD + STEP * (i + 1) - (STEP - FONT) / 2 - 7}" '
        f'font-family="NanumMyeongjoExtraBold, Nanum Myeongjo" font-weight="800" '
        f'font-size="{FONT}" fill="{CUT}" stroke="{CUT}" stroke-width="2" text-anchor="middle">{c}</text>'
        for i, c in enumerate(text)
    )
    return f"""<svg xmlns="http://www.w3.org/2000/svg" width="1024" height="1024" viewBox="0 0 1024 1024">
  <defs>
    <filter id="seal" x="-10%" y="-10%" width="120%" height="120%">
      <feTurbulence type="fractalNoise" baseFrequency="0.08" numOctaves="3" seed="21" result="t"/>
      <feDisplacementMap in="SourceGraphic" in2="t" scale="6" xChannelSelector="R" yChannelSelector="G" result="d"/>
      <feTurbulence type="fractalNoise" baseFrequency="0.35" numOctaves="2" seed="4" result="s"/>
      <feColorMatrix in="s" type="matrix" values="0 0 0 0 0  0 0 0 0 0  0 0 0 0 0  0 0 0 -6 4.6" result="k"/>
      <feComposite in="d" in2="k" operator="in"/>
    </filter>
  </defs>
  <g filter="url(#seal)" transform="rotate(-3 {cx} {Y + h / 2})">
    <rect x="{X}" y="{Y}" width="{W}" height="{h}" rx="10" fill="{RED}"/>
    <rect x="{X + 8}" y="{Y + 8}" width="{W - 16}" height="{h - 16}" rx="5" fill="none" stroke="{CUT}" stroke-width="3.5"/>
{chars}
  </g>
</svg>"""


def stamp(art_path, out_path, text):
    art = Image.open(art_path).convert("RGB").resize((1024, 1024), Image.LANCZOS)
    with tempfile.TemporaryDirectory() as tmp:
        svg, png = Path(tmp) / "seal.svg", Path(tmp) / "seal.png"
        svg.write_text(seal_svg(text))
        subprocess.run(["rsvg-convert", "-w", "1024", "-h", "1024", str(svg), "-o", str(png)], check=True)
        seal = Image.open(png).convert("RGBA")
    art.paste(seal, (0, 0), seal)
    art.save(out_path)


if __name__ == "__main__":
    art, out = sys.argv[1], Path(sys.argv[2])
    text = sys.argv[3] if len(sys.argv) > 3 else "샬롯"
    out.parent.mkdir(parents=True, exist_ok=True)
    stamp(art, out, text)
    print("stamped", out)
