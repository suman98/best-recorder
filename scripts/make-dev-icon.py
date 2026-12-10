"""Build the dev-build app icon from the release icon: blues recolored to amber plus a "DEV" ribbon.

Usage (macOS fonts):
  python3 scripts/make-dev-icon.py src-tauri/icons/source.png src-tauri/icons/dev/source.png
  pnpm tauri icon src-tauri/icons/dev/source.png -o src-tauri/icons/dev   # then delete dev/android, dev/ios
"""
import sys, numpy as np
from PIL import Image, ImageDraw, ImageFont, ImageFilter
src = Image.open(sys.argv[1]).convert("RGBA")
alpha = src.getchannel("A")
hsv = np.array(src.convert("RGB").convert("HSV")).astype(np.float32)
h, s = hsv[..., 0], hsv[..., 1]
# Weight: 1 for blue/cyan hues (PIL hue 0-255, blue ~170), fading out toward red/purple.
center, half = 160.0, 55.0
w = np.clip(1 - (np.abs(h - center) - half) / 15.0, 0, 1)
target = 18.0  # amber/orange
hsv[..., 0] = np.where(w > 0, (h * (1 - w) + target * w), h)
out = Image.fromarray(hsv.astype(np.uint8), "HSV").convert("RGBA")
out.putalpha(alpha)

# "DEV" ribbon across the top-right corner, inside the tile (tile spans 100..924, radius ~158).
W = out.width
S = 4
x1, y0, D, half = 924, 100, 250, 52   # tile corner, ribbon offset along edges, half band width
rib = Image.new("RGBA", (W * S, W * S), (0, 0, 0, 0))
d = ImageDraw.Draw(rib)
k = half * 2 ** 0.5
# extend past the tile edges so clipping gives clean ends
poly = [(x1 - D - k - 200, y0 - 200), (x1 - D + k - 200, y0 - 200), (x1 + 200, y0 + D - k + 200), (x1 + 200, y0 + D + k + 200)]
d.polygon([(x * S, y * S) for x, y in poly], fill=(255, 205, 0, 255))
rib = rib.resize((W, W), Image.LANCZOS)
font = ImageFont.truetype("/System/Library/Fonts/Supplemental/Arial Black.ttf", 70)
t = Image.new("RGBA", (360, 140), (0, 0, 0, 0))
td = ImageDraw.Draw(t)
bb = td.textbbox((0, 0), "DEV", font=font)
td.text(((360 - (bb[2] - bb[0])) / 2 - bb[0], (140 - (bb[3] - bb[1])) / 2 - bb[1]), "DEV", font=font, fill=(25, 18, 6, 255))
t = t.rotate(-45, expand=True, resample=Image.BICUBIC)
cx, cy = x1 - D / 2, y0 + D / 2
rib.alpha_composite(t, (int(cx - t.width / 2), int(cy - t.height / 2)))
# shadow under ribbon
shadow = Image.new("RGBA", rib.size, (0, 0, 0, 0))
shadow.putalpha(rib.getchannel("A").point(lambda v: v * 0.6).filter(ImageFilter.GaussianBlur(10)))
clip = alpha
layer = Image.new("RGBA", out.size, (0, 0, 0, 0))
layer.alpha_composite(shadow, (0, 6))
layer.alpha_composite(rib)
a = np.minimum(np.array(layer.getchannel("A")), np.array(clip))
layer.putalpha(Image.fromarray(a))
out.alpha_composite(layer)
out.save(sys.argv[2])

