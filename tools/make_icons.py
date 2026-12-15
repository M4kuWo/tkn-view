"""Builds the app's icons from the logo in assets/logo/ (needs Pillow).

- src-tauri/icons/tray.png       : 44x44 mono template (macOS menu bar): the
                                   logo's fills solid black, its tracks faint
- src-tauri/icons/tray-color.png : 32x32 colour logo (Windows tray)
- src-tauri/icons/app-source.png : 1024x1024 colour logo on a dark rounded
                                   square, fed to `tauri icon`

TKN View Dev (the separate test build, `npm run build:dev`) gets the same set
in src-tauri/icons-dev/, marked: a "DEV" tag on the app icon and a dot on
the tray icons, so the two apps are never mistaken for each other.

Run: npm run icons  (this script, then `tauri icon` for both sets)
"""
import colorsys
from pathlib import Path

from PIL import Image, ImageDraw, ImageFont

ROOT = Path(__file__).resolve().parent.parent
ICONS = ROOT / "src-tauri" / "icons"
DEV_ICONS = ROOT / "src-tauri" / "icons-dev"
DEV_MARK = (255, 95, 175, 255)  # pink: neither of the logo's colours
LOGO = ROOT / "assets" / "logo" / "tkn-view-mint-amber-icon.png"
TRACK_ALPHA = 0.38  # template: how strongly the grey tracks show
BG = (24, 27, 33, 255)  # app icon background, same as the panel


def squared(im, pad):
    """Crop to the artwork, then centre it on a transparent square with `pad` (fraction) margin."""
    im = im.crop(im.getbbox())
    side = round(max(im.size) * (1 + 2 * pad))
    out = Image.new("RGBA", (side, side), (0, 0, 0, 0))
    out.paste(im, ((side - im.width) // 2, (side - im.height) // 2), im)
    return out


def template(im):
    """Black glyph: saturated pixels (the fills) solid, grey pixels (the tracks) faint."""
    out = Image.new("RGBA", im.size, (0, 0, 0, 0))
    src, dst = im.load(), out.load()
    for y in range(im.height):
        for x in range(im.width):
            r, g, b, a = src[x, y]
            if a:
                _, _, s = colorsys.rgb_to_hls(r / 255, g / 255, b / 255)
                k = 1.0 if s > 0.35 else TRACK_ALPHA
                dst[x, y] = (0, 0, 0, round(a * k))
    return out


def app_icon(logo, size=1024):
    out = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    m = round(size * 0.06)
    ImageDraw.Draw(out).rounded_rectangle((m, m, size - m, size - m), radius=round(size * 0.2), fill=BG)
    art = logo.resize((round(size * 0.72),) * 2, Image.LANCZOS)
    out.paste(art, ((size - art.width) // 2,) * 2, art)
    return out


def bold_font(px):
    for name in ("arialbd.ttf", "/System/Library/Fonts/Supplemental/Arial Bold.ttf", "DejaVuSans-Bold.ttf"):
        try:
            return ImageFont.truetype(name, px)
        except OSError:
            pass
    raise SystemExit("no bold font found for the DEV tag")


def dev_tag(icon):
    """A "DEV" tag across the lower right corner of the app icon."""
    out = icon.copy()
    size = out.width
    d = ImageDraw.Draw(out)
    font = bold_font(round(size * 0.17))
    box = d.textbbox((0, 0), "DEV", font=font)
    w, h = box[2] - box[0], box[3] - box[1]
    pad_x, pad_y = round(size * 0.045), round(size * 0.03)
    right, bottom = size - round(size * 0.04), size - round(size * 0.05)
    rect = (right - w - 2 * pad_x, bottom - h - 2 * pad_y, right, bottom)
    d.rounded_rectangle(rect, radius=round(size * 0.06), fill=DEV_MARK, outline=BG, width=round(size * 0.018))
    d.text((rect[0] + pad_x - box[0], rect[1] + pad_y - box[1]), "DEV", font=font, fill=BG)
    return out


def dev_dot(im, color, ring):
    """A dot in the lower right corner of a tray icon (`ring`: cut-out around it)."""
    big = im.resize((im.width * 8, im.height * 8), Image.LANCZOS)
    d = ImageDraw.Draw(big)
    r = big.width * 0.16
    cx, cy = big.width - r - 1, big.height - r - 1
    gap = big.width * 0.06
    if ring:
        d.ellipse((cx - r - gap, cy - r - gap, cx + r + gap, cy + r + gap), fill=(0, 0, 0, 0))
    d.ellipse((cx - r, cy - r, cx + r, cy + r), fill=color)
    return big.resize(im.size, Image.LANCZOS)


if __name__ == "__main__":
    logo = squared(Image.open(LOGO).convert("RGBA"), pad=0.02)
    tray = template(logo).resize((44, 44), Image.LANCZOS)
    tray_color = logo.resize((32, 32), Image.LANCZOS)
    icon = app_icon(logo)
    tray.save(ICONS / "tray.png")
    tray_color.save(ICONS / "tray-color.png")
    icon.save(ICONS / "app-source.png")
    DEV_ICONS.mkdir(exist_ok=True)
    dev_dot(tray, (0, 0, 0, 255), ring=True).save(DEV_ICONS / "tray.png")
    dev_dot(tray_color, DEV_MARK, ring=True).save(DEV_ICONS / "tray-color.png")
    dev_tag(icon).save(DEV_ICONS / "app-source.png")
    print("icons written to", ICONS, "and", DEV_ICONS)
