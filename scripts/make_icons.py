"""Regenerate the app icons from assets/icon.svg.

    pip install cairosvg pillow && python3 scripts/make_icons.py
"""
from pathlib import Path

import cairosvg
from PIL import Image

assets = Path(__file__).resolve().parent.parent / "assets"
svg = str(assets / "icon.svg")
cairosvg.svg2png(url=svg, write_to=str(assets / "icon.png"), output_width=1024, output_height=1024)
cairosvg.svg2png(url=svg, write_to=str(assets / "icon-128.png"), output_width=128, output_height=128)
big = Image.open(assets / "icon.png").convert("RGBA")
big.save(assets / "rongo.icns")  # macOS app bundle
big.save(assets / "rongo.ico", sizes=[(s, s) for s in (16, 24, 32, 48, 64, 128, 256)])  # Windows exe
print("icons written to", assets)
