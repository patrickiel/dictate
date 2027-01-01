"""Rebuild Dictate's icons (development only; requires Pillow)."""
from pathlib import Path

from PIL import Image, ImageDraw

ASSETS = Path(__file__).resolve().parents[1] / "assets"
SIZES = [(size, size) for size in (16, 20, 24, 32, 40, 48, 64, 256)]
BLUE = "#2684d9"
SCALE = 8  # The drawing below is 32 units wide.
ENLARGE = 30 / 23.5  # Then the microphone fills the icon.


def pixels(*points):
    return [
        (round(((x - 16) * ENLARGE + 16) * SCALE), round(((y - 5.5) * ENLARGE + 1) * SCALE))
        for x, y in points
    ]


def microphone(color):
    icon = Image.new("RGBA", (256, 256))
    draw = ImageDraw.Draw(icon)
    radius, width = round(4 * SCALE * ENLARGE), round(2 * SCALE * ENLARGE)
    draw.rounded_rectangle(pixels((12, 5.5), (20, 19.5)), radius=radius, fill=color)
    draw.arc(pixels((9, 11), (23, 25)), 0, 180, fill=color, width=width)
    draw.line(pixels((9, 14.5), (9, 18)), fill=color, width=width)
    draw.line(pixels((23, 14.5), (23, 18)), fill=color, width=width)
    draw.line(pixels((16, 24), (16, 28)), fill=color, width=width)
    draw.line(pixels((12, 28), (20, 28)), fill=color, width=width)
    return icon


microphone(BLUE).save(ASSETS / "icon.png")
for name, color in [
    ("icon", "#202020"),
    ("icon-white", "#ffffff"),
    ("icon-recording", "#ef4444"),
    ("icon-window", BLUE),
]:
    microphone(color).save(ASSETS / f"{name}.ico", sizes=SIZES, bitmap_format="bmp")
