#!/usr/bin/env python3
"""Generate the send-to-claude app icon (512x512 and 256x256 PNGs).

Run from the repo root:

    python3 packaging/make_icon.py

Draws a supersampled dark rounded-square tile with a gradient selection frame,
a paper plane ("send") and a crosshair badge. Requires Pillow.
"""

from pathlib import Path

from PIL import Image, ImageDraw, ImageFilter

HERE = Path(__file__).resolve().parent
S = 4  # supersampling factor
SIZE = 512
W = SIZE * S


def sc(*vals):
    return [int(round(v * S)) for v in vals]


def lerp(a, b, t):
    return tuple(int(round(a[i] + (b[i] - a[i]) * t)) for i in range(len(a)))


def gradient_image(size, stops, angle=45.0, box=None):
    """Linear gradient across `size` (w, h) with color stops [(t, (r,g,b,a))].

    If `box` (x0, y0, x1, y1) is given, the gradient's t=0..1 range spans the
    projection of that box's diagonal instead of the whole canvas.
    """
    import math

    w, h = 256, 256
    img = Image.new("RGBA", (w, h))
    px = img.load()
    rad = math.radians(angle)
    dx, dy = math.cos(rad), math.sin(rad)
    if box is not None:
        bx0, by0, bx1, by1 = box
        projs = [bx0 * dx + by0 * dy, bx1 * dx + by0 * dy,
                 bx0 * dx + by1 * dy, bx1 * dx + by1 * dy]
        pmin, pmax = min(projs), max(projs)
        off_x = -pmin
        scale_x = size[0] / w
        scale_y = size[1] / h
    else:
        denom = abs(dx) * w + abs(dy) * h
        off_x = 0.5 * denom
        pmax = denom
    for y in range(h):
        for x in range(w):
            if box is not None:
                cx = x * scale_x
                cy = y * scale_y
            else:
                cx = x
                cy = y
            t = ((cx + 0.5) * dx + (cy + 0.5) * dy + off_x) / pmax
            t = min(1.0, max(0.0, t))
            for i in range(len(stops) - 1):
                t0, c0 = stops[i]
                t1, c1 = stops[i + 1]
                if t <= t1:
                    f = 0.0 if t1 == t0 else (t - t0) / (t1 - t0)
                    px[x, y] = lerp(c0, c1, f)
                    break
    if size != (w, h):
        img = img.resize(size, Image.BICUBIC)
    return img


def mask_from_draw(draw_fn, size=(W, W)):
    m = Image.new("L", size, 0)
    d = ImageDraw.Draw(m)
    draw_fn(d)
    return m


def main():
    # --- Base tile with rounded corners and soft drop shadow -----------------
    margin = 16 * S
    radius = 112 * S
    tile_box = [margin, margin, W - margin, W - margin]

    shadow = Image.new("RGBA", (W, W), (0, 0, 0, 0))
    sd = ImageDraw.Draw(shadow)
    sd.rounded_rectangle(
        [margin + 4 * S, margin + 12 * S, W - margin + 4 * S, W - margin + 12 * S],
        radius=radius,
        fill=(0, 0, 0, 120),
    )
    shadow = shadow.filter(ImageFilter.GaussianBlur(14 * S))

    tile_mask = mask_from_draw(
        lambda d: d.rounded_rectangle(tile_box, radius=radius, fill=255)
    )
    tile_grad = gradient_image(
        (W, W),
        [
            (0.0, (32, 37, 60, 255)),
            (0.45, (20, 23, 38, 255)),
            (1.0, (11, 13, 21, 255)),
        ],
        angle=110,
    )
    # Soft colored glow in the upper-left / center of the tile.
    glow = Image.new("RGBA", (W, W), (0, 0, 0, 0))
    gd = ImageDraw.Draw(glow)
    gd.ellipse(sc(20, -40, 520, 420), fill=(91, 124, 250, 90))
    gd.ellipse(sc(220, 120, 620, 520), fill=(160, 108, 255, 60))
    glow = glow.filter(ImageFilter.GaussianBlur(110 * S))

    base = Image.new("RGBA", (W, W), (0, 0, 0, 0))
    base.alpha_composite(shadow)
    tile = Image.new("RGBA", (W, W), (0, 0, 0, 0))
    tile.alpha_composite(tile_grad)
    tile.alpha_composite(glow)
    base.paste(tile, (0, 0), tile_mask)

    # Inner rim highlight.
    rim = Image.new("RGBA", (W, W), (0, 0, 0, 0))
    rd = ImageDraw.Draw(rim)
    rd.rounded_rectangle(
        [margin + 2 * S, margin + 2 * S, W - margin - 2 * S, W - margin - 2 * S],
        radius=radius - 2 * S,
        outline=(255, 255, 255, 36),
        width=2 * S,
    )
    base.alpha_composite(rim)

    # --- Gradient palette (app accent blue -> violet -> teal) ----------------
    grad = gradient_image(
        (W, W),
        [
            (0.0, (91, 124, 250, 255)),   # #5b7cfa app accent
            (0.38, (150, 108, 255, 255)),  # violet
            (0.82, (54, 214, 196, 255)),   # teal
            (1.0, (54, 214, 196, 255)),
        ],
        angle=50,
        box=sc(108, 96, 386, 340),
    )

    # --- Selection frame (rounded rect, gradient stroke + glow) --------------
    fx0, fy0, fx1, fy1 = sc(108, 96, 386, 340)
    frame_w = 24 * S
    frad = 44 * S

    def draw_frame(d):
        d.rounded_rectangle(
            [fx0, fy0, fx1, fy1], radius=frad, outline=255, width=frame_w
        )

    frame_mask = mask_from_draw(draw_frame)
    frame_layer = Image.new("RGBA", (W, W), (0, 0, 0, 0))
    frame_layer.paste(grad, (0, 0), frame_mask)

    frame_glow = frame_layer.filter(ImageFilter.GaussianBlur(12 * S))
    base.alpha_composite(Image.composite(frame_glow, Image.new("RGBA", (W, W), (0, 0, 0, 0)), Image.new("L", (W, W), 150)))

    # Subtle dark glass fill inside the frame.
    inner = Image.new("RGBA", (W, W), (0, 0, 0, 0))
    idd = ImageDraw.Draw(inner)
    idd.rounded_rectangle(
        [fx0 + frame_w // 2, fy0 + frame_w // 2, fx1 - frame_w // 2, fy1 - frame_w // 2],
        radius=frad - frame_w // 2,
        fill=(12, 14, 24, 150),
    )
    base.alpha_composite(inner)
    base.alpha_composite(frame_layer)

    # --- Paper plane inside the frame ---------------------------------------
    # Material-style "send" silhouette rotated to point upper-right.
    import math

    angle = math.radians(-34.0)
    ca, sa = math.cos(angle), math.sin(angle)
    scale = 7.8
    # Local vertices (x right, y down), centered around (12.5, 12).
    raw = [
        (2.0, 21.0),   # back bottom corner
        (23.0, 12.0),  # nose tip
        (2.0, 3.0),    # back top corner
        (2.0, 10.0),   # notch upper
        (17.0, 12.0),  # notch inner point
        (2.0, 14.0),   # notch lower
    ]
    cx0, cy0 = 247.0, 214.0
    pts = []
    for x, y in raw:
        lx, ly = (x - 12.5) * scale, (y - 12.0) * scale
        rx = cx0 + lx * ca - ly * sa
        ry = cy0 + lx * sa + ly * ca
        pts.append((rx * S, ry * S))
    a, b, c, d, e, f_ = pts  # bottom-back, nose, top-back, notch-up, inner, notch-low
    # Outline corners: nose (b), back-top (c), inner notch (e), back-bottom (a).
    # Material's silhouette is a single polygon: a -> b -> c -> d -> e -> f -> a.
    plane_poly = [a, b, c, d, e, f_]
    plane_box = (min(p[0] for p in pts) / S, min(p[1] for p in pts) / S,
                 max(p[0] for p in pts) / S, max(p[1] for p in pts) / S)

    plane_glow = Image.new("RGBA", (W, W), (0, 0, 0, 0))
    ImageDraw.Draw(plane_glow).polygon(plane_poly, fill=(130, 165, 255, 190))
    plane_glow = plane_glow.filter(ImageFilter.GaussianBlur(18 * S))
    base.alpha_composite(plane_glow)

    plane_mask = Image.new("L", (W, W), 0)
    ImageDraw.Draw(plane_mask).polygon(plane_poly, fill=255)
    plane_fill = gradient_image(
        (W, W),
        [
            (0.0, (255, 255, 255, 255)),
            (0.55, (214, 224, 255, 255)),
            (1.0, (126, 226, 222, 255)),
        ],
        angle=55,
        box=sc(*plane_box),
    )
    base.paste(plane_fill, (0, 0), plane_mask)

    # Subtle crease from the nose to the inner notch.
    crease = Image.new("RGBA", (W, W), (0, 0, 0, 0))
    ImageDraw.Draw(crease).line([b, e], fill=(40, 62, 120, 80), width=3 * S)
    base.alpha_composite(crease)

    # --- Crosshair badge at bottom-right corner ------------------------------
    cx, cy = 392 * S, 392 * S
    r_outer = 62 * S
    r_inner = 42 * S

    # Badge shadow/glow.
    badge_glow = Image.new("RGBA", (W, W), (0, 0, 0, 0))
    bgl = ImageDraw.Draw(badge_glow)
    bgl.ellipse([cx - r_outer - 10 * S, cy - r_outer - 10 * S, cx + r_outer + 10 * S, cy + r_outer + 10 * S], fill=(120, 120, 255, 120))
    base.alpha_composite(badge_glow.filter(ImageFilter.GaussianBlur(16 * S)))

    # Dark disc with gradient ring.
    badge = Image.new("RGBA", (W, W), (0, 0, 0, 0))
    bd = ImageDraw.Draw(badge)
    bd.ellipse([cx - r_outer, cy - r_outer, cx + r_outer, cy + r_outer], fill=(16, 18, 28, 255))
    base.alpha_composite(badge)

    ring_mask = Image.new("L", (W, W), 0)
    ImageDraw.Draw(ring_mask).ellipse(
        [cx - r_outer, cy - r_outer, cx + r_outer, cy + r_outer],
        outline=255,
        width=(r_outer - r_inner),
    )
    ring_grad = gradient_image(
        (W, W),
        [
            (0.0, (91, 124, 250, 255)),
            (0.4, (150, 108, 255, 255)),
            (0.82, (54, 214, 196, 255)),
            (1.0, (54, 214, 196, 255)),
        ],
        angle=45,
        box=[cx - r_outer, cy - r_outer, cx + r_outer, cy + r_outer],
    )
    ring = Image.new("RGBA", (W, W), (0, 0, 0, 0))
    ring.paste(ring_grad, (0, 0), ring_mask)
    base.alpha_composite(ring)

    # Crosshair ticks inside the badge.
    ticks = Image.new("RGBA", (W, W), (0, 0, 0, 0))
    td = ImageDraw.Draw(ticks)
    tick_w = 10 * S
    gap = 8 * S
    arm_end = r_inner - 8 * S
    white = (255, 255, 255, 255)
    # vertical/horizontal strokes, split at center
    td.rounded_rectangle([cx - tick_w // 2, cy - arm_end, cx + tick_w // 2, cy - gap], radius=tick_w // 2, fill=white)
    td.rounded_rectangle([cx - tick_w // 2, cy + gap, cx + tick_w // 2, cy + arm_end], radius=tick_w // 2, fill=white)
    td.rounded_rectangle([cx - arm_end, cy - tick_w // 2, cx - gap, cy + tick_w // 2], radius=tick_w // 2, fill=white)
    td.rounded_rectangle([cx + gap, cy - tick_w // 2, cx + arm_end, cy + tick_w // 2], radius=tick_w // 2, fill=white)
    # center dot
    dot = 9 * S
    td.ellipse([cx - dot, cy - dot, cx + dot, cy + dot], fill=(101, 200, 255, 255))
    base.alpha_composite(ticks)

    # --- Downsample and save -------------------------------------------------
    out_512 = base.resize((SIZE, SIZE), Image.LANCZOS)
    out_512.save(HERE / "send-to-claude.png", optimize=True)
    out_256 = out_512.resize((256, 256), Image.LANCZOS)
    out_256.save(HERE / "send-to-claude-256.png", optimize=True)

    # Preview sheet on dark + light backgrounds, plus 32px samples.
    prev = Image.new("RGB", (SIZE * 2 + 40, SIZE + 120), (24, 26, 34))
    pd = ImageDraw.Draw(prev)
    pd.rectangle([SIZE + 20, 0, SIZE * 2 + 40, SIZE + 120], fill=(242, 243, 246))
    prev.paste(out_512, (20, 20), out_512)
    prev.paste(out_512, (SIZE + 40, 20), out_512)
    small = out_512.resize((32, 32), Image.LANCZOS)
    for i in range(4):
        prev.paste(small, (20 + i * 44, SIZE + 50), small)
    prev.save("/tmp/s2c-icon-preview.png")
    print("wrote", HERE / "send-to-claude.png", "and send-to-claude-256.png")


if __name__ == "__main__":
    main()
