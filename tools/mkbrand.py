#!/usr/bin/env python3
"""Draw the Native Stash brand masters: `assets/logo-master.png` and `assets/splash-master.png`.

    python3 tools/mkbrand.py
    python3 tools/mkicons.py assets/logo-master.png --splash=assets/splash-master.png

The mark is Stash for webOS's open storage box redrawn as a solid object: a lit left face, a
shaded right face, a dark interior, four open flaps and a soft shadow on the floor, with the
"Stash" label set onto the front face in perspective. A warm play triangle rises out of the open
box, which is what this client adds: it plays your Stash natively on the TV.

Everything is drawn here from geometry (no traced artwork), the label is set in the app's own
bold face so the splash and the UI share one typeface, and the whole image is rendered at 4x and
downsampled so edges come out anti-aliased.

Coordinates are fractions of the square canvas, so the same drawing serves the 1254 px icon
master and the smaller mark placed on the splash.
"""
import math
import pathlib
import sys

from PIL import Image, ImageChops, ImageDraw, ImageFilter, ImageFont

ROOT = pathlib.Path(__file__).resolve().parent.parent
# Supersampling factor: draw at SS times the output size, then downsample.
SS = 4

# The tile colour. `pkg/appinfo.json`'s `iconColor` must equal it (ci/check-package.py compares
# the icon's corner pixel against `iconColor`), so change both together.
BG = (14, 11, 9)
# Cardboard, from the light face to the shaded one; the interior is darker still.
CARD_LIGHT = (176, 128, 94)
CARD_MID = (138, 98, 70)
CARD_DARK = (96, 66, 47)
CARD_INNER = (44, 30, 22)
CARD_EDGE = (214, 170, 132)
# The play triangle's gold, and its glow.
GOLD_HOT = (255, 214, 120)
GOLD = (247, 170, 62)
LABEL = (250, 244, 236)
INK = (246, 240, 232)
MUTED = (168, 150, 134)


def lerp(a, b, t):
    """The colour `t` of the way from `a` to `b` (both RGB tuples)."""
    return tuple(round(x + (y - x) * t) for x, y in zip(a, b))


def linear_fill(size, start, end, c0, c1):
    """An RGB image of `size` shaded from `c0` at point `start` to `c1` at point `end`.

    Computed on a small grid and scaled up: a shading gradient has no detail worth the cost of a
    full-resolution per-pixel loop."""
    w, h = size
    small = (max(2, w // 8), max(2, h // 8))
    img = Image.new("RGB", small)
    px = img.load()
    (sx, sy), (ex, ey) = start, end
    dx, dy = ex - sx, ey - sy
    length2 = dx * dx + dy * dy or 1.0
    for y in range(small[1]):
        for x in range(small[0]):
            fx, fy = x * w / small[0], y * h / small[1]
            t = ((fx - sx) * dx + (fy - sy) * dy) / length2
            px[x, y] = lerp(c0, c1, min(1.0, max(0.0, t)))
    return img.resize(size, Image.BICUBIC)


def polygon_mask(size, points):
    """An 8-bit mask with the polygon `points` filled."""
    m = Image.new("L", size, 0)
    ImageDraw.Draw(m).polygon(points, fill=255)
    return m


def paint(canvas, points, start, end, c0, c1):
    """Fill the polygon `points` on `canvas` with a gradient from `c0` (at `start`) to `c1`."""
    canvas.paste(linear_fill(canvas.size, start, end, c0, c1), (0, 0), polygon_mask(canvas.size, points))


def edge(draw, a, b, width, colour):
    """A highlight line along one box edge."""
    draw.line([a, b], fill=colour, width=max(1, round(width)), joint="curve")


def label_layer(size, text, font, face):
    """`text` set onto the parallelogram `face` (front-left top, front-left bottom, and the
    matching right corners), as an RGBA layer: the label follows the box's perspective.

    The text is drawn flat on its own canvas, then mapped onto the face with an affine transform
    taken from three of the face's corners."""
    tl, tr, br, bl = face
    flat_w = int(math.dist(tl, tr))
    flat_h = int(math.dist(tl, bl))
    flat = Image.new("L", (flat_w, flat_h), 0)
    d = ImageDraw.Draw(flat)
    box = d.textbbox((0, 0), text, font=font)
    tw, th = box[2] - box[0], box[3] - box[1]
    d.text(((flat_w - tw) / 2 - box[0], (flat_h - th) / 2 - box[1]), text, font=font, fill=255)
    # PIL's affine transform maps OUTPUT pixels to INPUT pixels, so invert the face's basis:
    # out = tl + u * (tr - tl) / flat_w + v * (bl - tl) / flat_h.
    ax, ay = (tr[0] - tl[0]) / flat_w, (tr[1] - tl[1]) / flat_w
    bx, by = (bl[0] - tl[0]) / flat_h, (bl[1] - tl[1]) / flat_h
    det = ax * by - ay * bx
    ia, ib = by / det, -bx / det
    ic, id_ = -ay / det, ax / det
    coeffs = (ia, ib, -(ia * tl[0] + ib * tl[1]), ic, id_, -(ic * tl[0] + id_ * tl[1]))
    mask = flat.transform(size, Image.AFFINE, coeffs, resample=Image.BICUBIC)
    layer = Image.new("RGBA", size, LABEL + (0,))
    layer.putalpha(mask)
    return layer


def soft_glow(size, centre, radius, colour, strength):
    """A blurred disc of `colour` as an RGBA layer."""
    g = Image.new("L", size, 0)
    cx, cy = centre
    ImageDraw.Draw(g).ellipse((cx - radius, cy - radius, cx + radius, cy + radius), fill=int(255 * strength))
    g = g.filter(ImageFilter.GaussianBlur(radius * 0.55))
    layer = Image.new("RGBA", size, colour + (0,))
    layer.putalpha(g)
    return layer


def rounded_play(size, centre, height, radius):
    """A right-pointing play triangle of `height`, its corners rounded by `radius`, as a mask."""
    cx, cy = centre
    half = height / 2
    width = height * math.sqrt(3) / 2
    verts = [(cx - width / 3, cy - half), (cx + 2 * width / 3, cy), (cx - width / 3, cy + half)]
    m = Image.new("L", size, 0)
    d = ImageDraw.Draw(m)
    # Rounded by drawing the polygon thick: a stroke of `radius` on a shrunken triangle.
    gx = sum(v[0] for v in verts) / 3
    gy = sum(v[1] for v in verts) / 3
    shrink = [(gx + (vx - gx) * (1 - radius * 2.2 / height), gy + (vy - gy) * (1 - radius * 2.2 / height))
              for vx, vy in verts]
    d.polygon(shrink, fill=255)
    d.line(shrink + [shrink[0]], fill=255, width=int(radius * 2), joint="curve")
    for vx, vy in shrink:
        d.ellipse((vx - radius, vy - radius, vx + radius, vy + radius), fill=255)
    return m


def mark(side, background=None):
    """The mark, `side` px square (already downsampled), on transparency or on `background`."""
    S = side * SS
    size = (S, S)
    img = Image.new("RGBA", size, (background or (0, 0, 0)) + ((255,) if background else (0,)))

    def P(x, y):
        """A point given as fractions of the canvas."""
        return (x * S, y * S)

    # The box: its top opening is a rhombus (back, right, front, left); the body hangs below it.
    cx = 0.5
    back, right, front, left = P(cx, 0.36), P(cx + 0.30, 0.47), P(cx, 0.58), P(cx - 0.30, 0.47)
    drop = 0.30 * S
    down = lambda p: (p[0], p[1] + drop)  # noqa: E731 - one-line geometry helper

    # Floor shadow first, so everything else sits on it.
    shadow = Image.new("L", size, 0)
    ImageDraw.Draw(shadow).ellipse((*P(0.17, 0.83), *P(0.83, 0.95)), fill=150)
    shadow = shadow.filter(ImageFilter.GaussianBlur(S * 0.03))
    img.alpha_composite(Image.merge("RGBA", (*Image.new("RGB", size, (0, 0, 0)).split(), shadow)))

    canvas = Image.new("RGB", size)
    faces = Image.new("L", size, 0)

    def face(points, start, end, c0, c1):
        """Paint one face of the box and remember its coverage."""
        paint(canvas, points, start, end, c0, c1)
        faces.paste(255, (0, 0), polygon_mask(size, points))

    def flush():
        """Composite the faces painted so far onto the image, and start a fresh set."""
        layer = Image.new("RGBA", size)
        layer.paste(canvas, (0, 0), faces)
        img.alpha_composite(layer)
        faces.paste(0, (0, 0, S, S))

    # Back flaps stand up behind the opening, leaning outwards.
    face([left, back, P(cx - 0.05, 0.18), P(cx - 0.36, 0.30)], P(0.2, 0.2), P(0.5, 0.45), CARD_MID, CARD_DARK)
    face([back, right, P(cx + 0.36, 0.30), P(cx + 0.05, 0.18)], P(0.8, 0.2), P(0.5, 0.45), CARD_DARK, CARD_INNER)
    # The interior: the opening, dark at the back wall and lighter towards the front rim.
    face([back, right, front, left], P(0.5, 0.38), P(0.5, 0.58), CARD_INNER, (70, 49, 36))
    flush()

    # The play triangle rises out of the opening: drawn after the back flaps and the interior,
    # and before the front faces, which cover its base as if it stood inside the box.
    play_centre = P(0.515, 0.34)
    img.alpha_composite(soft_glow(size, play_centre, S * 0.20, GOLD, 0.60))
    play = rounded_play(size, play_centre, S * 0.34, S * 0.03)
    play_fill = linear_fill(size, P(0.42, 0.18), P(0.62, 0.50), GOLD_HOT, GOLD)
    layer = Image.new("RGBA", size)
    layer.paste(play_fill, (0, 0), play)
    img.alpha_composite(layer)

    # The body's two visible faces: the left one lit, the right one in shade.
    face([left, front, down(front), down(left)], P(0.2, 0.5), P(0.5, 0.85), CARD_LIGHT, CARD_MID)
    face([front, right, down(right), down(front)], P(0.5, 0.5), P(0.8, 0.85), CARD_MID, CARD_DARK)
    # Front flaps fold outwards and down, over the body's top edge.
    face([left, front, P(cx - 0.04, 0.66), P(cx - 0.40, 0.53)], P(0.2, 0.47), P(0.45, 0.66), CARD_EDGE, CARD_LIGHT)
    face([front, right, P(cx + 0.40, 0.53), P(cx + 0.04, 0.66)], P(0.55, 0.6), P(0.85, 0.5), CARD_MID, CARD_DARK)

    flush()

    # Edge highlights: thin light lines where faces meet catch the eye as depth.
    hi = Image.new("RGBA", size, (0, 0, 0, 0))
    hd = ImageDraw.Draw(hi)
    w = S * 0.006
    edge(hd, front, down(front), w, CARD_EDGE + (200,))
    edge(hd, left, front, w, CARD_EDGE + (230,))
    edge(hd, front, right, w, CARD_EDGE + (120,))
    edge(hd, down(left), down(front), w * 0.8, (60, 40, 28, 255))
    edge(hd, down(front), down(right), w * 0.8, (40, 27, 19, 255))
    img.alpha_composite(hi)

    # The label, on the lit left face, following its slant.
    font = ImageFont.truetype(str(ROOT / "pkg/appfont-bold.ttf"), int(S * 0.07))
    lf = 0.16  # inset of the label area from the face's edges, as a fraction of the face
    tl = lerp_point(lerp_point(left, front, lf), lerp_point(down(left), down(front), lf), 0.30)
    tr = lerp_point(lerp_point(left, front, 1 - lf * 0.6), lerp_point(down(left), down(front), 1 - lf * 0.6), 0.30)
    bl = lerp_point(lerp_point(left, front, lf), lerp_point(down(left), down(front), lf), 0.72)
    br = lerp_point(lerp_point(left, front, 1 - lf * 0.6), lerp_point(down(left), down(front), 1 - lf * 0.6), 0.72)
    img.alpha_composite(label_layer(size, "Stash", font, (tl, tr, br, bl)))

    return img.resize((side, side), Image.LANCZOS)


def lerp_point(a, b, t):
    """The point `t` of the way from `a` to `b`."""
    return (a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t)


def logo_master(path, side=1254):
    """The square icon master. A flat tile: the launcher paints `iconColor` behind it, and
    `tools/mkicons.py` samples the corner for that colour and measures anything off the tile
    colour as the logo's ink."""
    img = Image.new("RGBA", (side, side), BG + (255,))
    img.alpha_composite(mark(side))
    img.convert("RGB").save(path)


def splash_master(path, w=1920, h=1080):
    """The 1920x1080 launch splash: the mark, the wordmark and a one-line description."""
    img = Image.new("RGBA", (w, h), BG + (255,))
    img = Image.alpha_composite(img, soft_glow((w, h), (w / 2, h * 0.36), 380, GOLD, 0.10))
    m = mark(430)
    img.alpha_composite(m, ((w - m.width) // 2, int(h * 0.38 - m.height / 2) - 30))

    bold = ImageFont.truetype(str(ROOT / "pkg/appfont-bold.ttf"), 96 * SS)
    reg = ImageFont.truetype(str(ROOT / "pkg/appfont.ttf"), 30 * SS)
    text = Image.new("RGBA", (w * SS, h * SS), (0, 0, 0, 0))
    td = ImageDraw.Draw(text)
    word_y = int(h * 0.38 + 170) * SS
    a, b = "Native ", "Stash"
    wa = td.textlength(a, font=bold)
    wb = td.textlength(b, font=bold)
    x = (w * SS - (wa + wb)) / 2
    td.text((x, word_y), a, font=bold, fill=INK)
    # "Stash" carries the play triangle's gold.
    smask = Image.new("L", text.size, 0)
    ImageDraw.Draw(smask).text((x + wa, word_y), b, font=bold, fill=255)
    sbox = smask.getbbox()
    if sbox:
        grad = linear_fill((sbox[2] - sbox[0], sbox[3] - sbox[1]), (0, 0), (sbox[2] - sbox[0], 0), GOLD_HOT, GOLD)
        text.paste(grad, sbox[:2], smask.crop(sbox))
    spaced = " ".join("A NATIVE STASH CLIENT FOR LG TVS")
    wt = td.textlength(spaced, font=reg)
    td.text(((w * SS - wt) / 2, word_y + 150 * SS), spaced, font=reg, fill=MUTED)
    img = Image.alpha_composite(img, text.resize((w, h), Image.LANCZOS))
    img.convert("RGB").save(path)


def main():
    out = ROOT / "assets"
    logo_master(out / "logo-master.png")
    splash_master(out / "splash-master.png")
    print("wrote", out / "logo-master.png", "and", out / "splash-master.png")
    return 0


if __name__ == "__main__":
    sys.exit(main())
