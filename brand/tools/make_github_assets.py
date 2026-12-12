#!/usr/bin/env python3
"""Draw the GitHub presence's pictures from the brand's own geometry and palette (brand/BRAND.md).

    <python with fontTools> -I brand/tools/make_github_assets.py [--org DIR]

Writes docs/assets/banner.svg and banner-dark.svg (the repository README's header, in the light and the
blackened-steel scheme) and docs/assets/social-preview.svg and org-avatar.svg (rendered to PNG by
brand/tools/export.sh's browser step, or any browser: 1280x640 and 500x500). With --org DIR it also writes
DIR/profile/assets/header.svg and header-dark.svg, the organisation profile's header.

The pictures are the room the brand describes: a wall of numbered box doors with seams and keyholes
(the mark's own keyhole), engraved ink, and the key tag in the one red, used once. All text is converted
to outlines (an SVG shown by GitHub as an image cannot load a font). Imports the mark, the key tag, the
wordmark and the kerning from make_marks.py, so the geometry is the brand's and nothing is redrawn here.
Deterministic: the same fonts give the same bytes.
"""
import argparse
import pathlib
import sys

from fontTools.pens.svgPathPen import SVGPathPen
from fontTools.pens.transformPen import TransformPen
from fontTools.ttLib import TTFont
from fontTools.varLib import instancer

HERE = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import make_marks as mm  # noqa: E402

ROOT = HERE.parents[1]

# The kit's palette (apps/ui-kit/src/styles.css): steel for the light scheme, blackened steel for the dark.
LIGHT = dict(
    wall="#D3D6D9", plate="#E3E5E7", name="#ECEEEF", sheet="#F1F2F3", seam="#A3A8AD", screw="#767b81",
    ink="#111315", second="#41454A", red="#C2261C", lit="#F1F2F3", lit_opacity="0.9", hole="#111315",
    engrave_dy=1.0, engrave="#F8F9F9", number="#6A6F75",
)
DARK = dict(
    wall="#17191C", plate="#1F2226", name="#2A2E33", sheet="#131518", seam="#3A3F45", screw="#676d74",
    ink="#E6E8EA", second="#A4A9AE", red="#D6382D", lit="#3A3F45", lit_opacity="0.8", hole="#E6E8EA",
    engrave_dy=-1.0, engrave="#0B0C0D", number="#868C93",
)


def f(x: float) -> str:
    return mm.f(x)


# --- Text as outlines -----------------------------------------------------------------------------

_FONTS: dict[tuple[int, int], TTFont] = {}


def font(wdth: int, wght: int) -> TTFont:
    if (wdth, wght) not in _FONTS:
        _FONTS[(wdth, wght)] = instancer.instantiateVariableFont(TTFont(mm.FONT), {"wdth": wdth, "wght": wght})
    return _FONTS[(wdth, wght)]


def text(s: str, size: float, wdth: int = 100, wght: int = 600, tracking: float = 0.0) -> tuple[str, float]:
    """The string as one path with its baseline at y = 0 and its left ink edge at x = 0, and its width."""
    ft = font(wdth, wght)
    upm = ft["head"].unitsPerEm
    k = size / upm
    cmap = ft.getBestCmap()
    kern = mm.kerning(ft)
    glyphs = ft.getGlyphSet()
    pen = SVGPathPen(glyphs, ntos=f)
    names = [cmap[ord(c)] for c in s]
    x, left, right = 0.0, None, 0.0
    for i, name in enumerate(names):
        g = glyphs[name]
        g.draw(TransformPen(pen, (k, 0, 0, -k, x, 0)))
        if ft["glyf"][name].numberOfContours:
            if left is None:
                left = ft["glyf"][name].xMin * k
            right = x + ft["glyf"][name].xMax * k
        nxt = names[i + 1] if i + 1 < len(names) else None
        x += (g.width + (kern.get((name, nxt), 0) if nxt else 0)) * k + tracking * size
    return mm.move(pen.getCommands(), dx=-(left or 0.0)), right - (left or 0.0)


# Box numbers use the digits 0 to 9 drawn once per picture and placed with <use>: tabular figures.
NUM_SIZE, NUM_TRACK = 10, 0.12
_DIGITS: dict[str, tuple[str, float]] = {}


def digit(c: str) -> tuple[str, float]:
    if c not in _DIGITS:
        d, w = text(c, NUM_SIZE, wdth=125, wght=600)
        _DIGITS[c] = (d, w)
    return _DIGITS[c]


def digit_defs() -> str:
    return "".join(f'<path id="n{c}" d="{digit(c)[0]}"/>' for c in "0123456789")


# --- Pieces ---------------------------------------------------------------------------------------


_ids = 0
_TAGS: list[str] = []  # the key tag is drawn last, over any veil, so its red stays the one true red
_DEFS: list[str] = []


def engraved(d: str, t: dict, x: float, y: float, scale: float = 1.0, fill: str | None = None, evenodd: bool = False) -> str:
    """A path engraved into the plate: ink with a 1 px highlight below (light) or a shadow above (dark)."""
    fill = fill or t["ink"]
    rule = ' fill-rule="evenodd"' if evenodd else ""
    global _ids
    _ids += 1
    ident = f"e{_ids}"
    tr = f"translate({f(x)} {f(y)}) scale({f(scale)})"
    tr_hi = f"translate({f(x)} {f(y + t['engrave_dy'])}) scale({f(scale)})"
    # The highlight reuses the ink's outline: the shape is written once, in the picture's defs.
    _DEFS.append(f'<path id="{ident}"{rule} d="{d}"/>')
    return (
        f'<use href="#{ident}" transform="{tr_hi}" fill="{t["engrave"]}"/>'
        f'<use href="#{ident}" transform="{tr}" fill="{fill}"/>'
    )


def lockup(t: dict, x: float, y: float, height: float) -> tuple[str, float]:
    """The brand lockup (mark, then LATARIS) engraved, `height` tall; returns the markup and its width."""
    word_d, word_w, word_h = mm.wordmark_outline()
    wx = mm.PLATE[1] + mm.GAP
    wy = 12 - word_h / 2
    width = wx + word_w + mm.PLATE[0]
    d = mm.MARK_D + mm.move(word_d, dx=wx, dy=wy)
    k = height / 24
    return engraved(d, t, x, y, k, evenodd=True), width * k


def door(t: dict, x: float, y: float, w: float, h: float, number: str, tag: bool = False) -> str:
    """One box door: a raised plate with its seam, a lit top edge, a keyhole and its engraved number."""
    parts = [
        f'<rect x="{f(x + .5)}" y="{f(y + .5)}" width="{f(w - 1)}" height="{f(h - 1)}" rx="2" fill="{t["plate"]}" stroke="{t["seam"]}"/>',
        f'<path d="M{f(x + 2)} {f(y + 1.5)}H{f(x + w - 2)}" stroke="{t["lit"]}" stroke-opacity="{t["lit_opacity"]}" fill="none"/>',
    ]
    kh = mm.keyhole_path()
    s = min(1.3, h / 52)
    kx = x + w / 2 - 12 * s
    ky = y + h * 0.6 - 11.5 * s
    parts.append(f'<path transform="translate({f(kx)} {f(ky)}) scale({f(s)})" fill="{t["hole"]}" d="{kh}"/>')
    cell = NUM_SIZE * 0.95  # the advance of a tabular figure at this size, with its tracking
    parts.append(
        f'<g fill="{t["number"]}">'
        + "".join(f'<use href="#n{c}" x="{f(x + 12 + i * cell)}" y="{f(y + 16)}"/>' for i, c in enumerate(number))
        + "</g>"
    )
    if tag:
        # The key tag, hung on the door: the brand's own shape, once, in the one red.
        td = mm.tag_path(0.0)
        tk = 5.5
        tw = mm.TAG_W * tk
        _TAGS.append(
            f'<path transform="translate({f(x + 12 - (12 - mm.TAG_W / 2) * tk)} {f(y + h - 14 - mm.TAG_H * tk)}) scale({f(tk)})" '
            f'fill="{t["red"]}" fill-rule="evenodd" d="{td}"/>'
        )
        _ = tw
    return "".join(parts)


# A wall of safe-deposit boxes: columns of different widths, each split into 2 to 4 doors.
COLS = [(96, 5), (72, 3), (96, 4), (72, 5), (120, 2), (72, 4), (96, 5), (72, 2), (96, 3), (120, 4), (72, 5), (96, 3), (72, 4), (120, 2), (96, 5)]
GAP = 8


def wall(t: dict, x0: float, width: float, height: float, tag_at: tuple[int, int] | None = None, seed: int = 3) -> str:
    out = []
    x = x0
    col = 0
    n = seed * 100
    while x < x0 + width + 200:
        cw, rows = COLS[col % len(COLS)]
        rh = (height - GAP * (rows - 1)) / rows
        for r in range(rows):
            n += 7 + (col * 3 + r) % 5
            tag = tag_at == (col, r)
            out.append(door(t, x, r * (rh + GAP), cw, rh, f"{n % 9000 + 1000:04d}"[-4:], tag))
        x += cw + GAP
        col += 1
    return "".join(out)


def svg(w: int, h: int, body: str, label: str, defs: str = "") -> str:
    defs += "".join(_DEFS) + (digit_defs() if "#n" in body else "")
    _DEFS.clear()
    return (
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}" role="img" aria-label="{label}">'
        f"<title>{label}</title><defs>{defs}</defs>{body}</svg>\n"
    )


def fade(t: dict, x1: float, x2: float, h: float) -> tuple[str, str]:
    """A wall-coloured veil from x1 (solid) to x2 (clear), so the text side stays clean."""
    defs = (
        f'<linearGradient id="veil" gradientUnits="userSpaceOnUse" x1="{f(x1)}" y1="0" x2="{f(x2)}" y2="0">'
        f'<stop offset="0" stop-color="{t["wall"]}" stop-opacity="1"/><stop offset="1" stop-color="{t["wall"]}" stop-opacity="0"/></linearGradient>'
    )
    return defs, f'<rect x="0" y="0" width="{f(x2)}" height="{f(h)}" fill="url(#veil)"/>'


# --- The pictures ---------------------------------------------------------------------------------

TAGLINE = "Money that outlasts the machine."
FACTS = ["Post-quantum signatures", "RandomX proof of work", "One-minute blocks"]


def banner(t: dict) -> str:
    w, h = 1280, 320
    body = [f'<rect width="{w}" height="{h}" fill="{t["wall"]}"/>', wall(t, 800, w - 800, h, tag_at=(1, 2))]
    defs, veil = fade(t, 770, 900, h)
    body.append(veil)
    body.extend(_TAGS)
    _TAGS.clear()
    lk, lw = lockup(t, 72, 64, 76)
    body.append(lk)
    d, tw = text(TAGLINE, 38, wght=600)
    body.append(engraved(d, t, 72, 196))
    x = 72
    for i, fact in enumerate(FACTS):
        d, fw = text(fact, 20, wght=500)
        body.append(f'<path transform="translate({f(x)} 256)" fill="{t["second"]}" d="{d}"/>')
        x += fw
        if i < len(FACTS) - 1:
            body.append(f'<path d="M{f(x + 18)} 240V257" stroke="{t["seam"]}" stroke-width="1.5"/>')
            x += 36
    return svg(w, h, "".join(body), "Lataris. Money that outlasts the machine.", defs)


def screws(t: dict, x: float, y: float, w: float, h: float, inset: float = 15) -> str:
    out = []
    for cx, cy, rot in ((x + inset, y + inset, 35), (x + w - inset, y + inset, -20), (x + inset, y + h - inset, -55), (x + w - inset, y + h - inset, 10)):
        out.append(
            f'<circle cx="{f(cx)}" cy="{f(cy)}" r="4" fill="{t["plate"]}" stroke="{t["seam"]}"/>'
            f'<path transform="rotate({rot} {f(cx)} {f(cy)})" d="M{f(cx - 2.4)} {f(cy)}H{f(cx + 2.4)}" stroke="{t["screw"]}" stroke-width="1.2"/>'
        )
    return "".join(out)


def name_plate(t: dict, x: float, y: float, w: float, h: float, content: str) -> str:
    return (
        f'<rect x="{f(x + .5)}" y="{f(y + .5)}" width="{f(w - 1)}" height="{f(h - 1)}" rx="2" fill="{t["name"]}" stroke="{t["seam"]}"/>'
        f'<path d="M{f(x + 2)} {f(y + 1.5)}H{f(x + w - 2)}" stroke="{t["lit"]}" stroke-opacity="{t["lit_opacity"]}" fill="none"/>'
        + screws(t, x, y, w, h)
        + content
    )


def centred(t: dict, cx: float, y: float, lock_h: float, tag_size: float, tag_gap: float) -> tuple[str, float]:
    """A centred lockup with the tagline under it; returns the markup and the bottom edge."""
    _, lw = lockup(t, 0, 0, lock_h)
    lk, _ = lockup(t, cx - lw / 2, y, lock_h)
    d, tw = text(TAGLINE, tag_size, wght=600)
    base = y + lock_h + tag_gap + tag_size * 0.72
    return lk + engraved(d, t, cx - tw / 2, base), base


def header(t: dict) -> str:
    """The organisation profile's header: the wall with one name plate."""
    w, h = 1280, 300
    pw, ph = 600, 188
    px, py = (w - pw) / 2, (h - ph) / 2
    content, _ = centred(t, w / 2, py + 40, 56, 26, 22)
    body = f'<rect width="{w}" height="{h}" fill="{t["wall"]}"/>' + wall(t, -40, w + 80, h, tag_at=(1, 2), seed=5)
    body += f'<rect width="{w}" height="{h}" fill="{t["wall"]}" fill-opacity="0.45"/>' + "".join(_TAGS)  # the wall steps back
    _TAGS.clear()
    body += name_plate(t, px, py, pw, ph, content)
    return svg(w, h, body, "Lataris. Money that outlasts the machine.")


def social(t: dict) -> str:
    """The repository's social preview, 1280x640 (GitHub's recommended size)."""
    w, h = 1280, 640
    pw, ph = 880, 300
    px, py = (w - pw) / 2, 150
    content, base = centred(t, w / 2, py + 62, 96, 40, 30)
    d, fw = text("  ·  ".join(FACTS), 21, wght=500)
    content += f'<path transform="translate({f(w / 2 - fw / 2)} {f(base + 52)})" fill="{t["second"]}" d="{d}"/>'
    body = f'<rect width="{w}" height="{h}" fill="{t["wall"]}"/>' + wall(t, -60, w + 120, h, tag_at=(1, 0), seed=9)
    body += f'<rect width="{w}" height="{h}" fill="{t["wall"]}" fill-opacity="0.45"/>' + "".join(_TAGS)  # the wall steps back
    _TAGS.clear()
    body += name_plate(t, px, py, pw, ph + 20, content)
    return svg(w, h, body, "Lataris. Money that outlasts the machine.")


def avatar() -> str:
    """The organisation's picture, 500x500: the mark on the ink tile, its plate 56 % of the tile so a
    circular crop never cuts it (the maskable proportions of the app icons)."""
    k = 500 * mm.MASKABLE / (mm.PLATE[1] - mm.PLATE[0])
    off = 250 - 12 * k
    body = (
        f'<rect width="500" height="500" fill="{mm.INK}"/>'
        f'<path fill="{mm.STEEL_LIGHT}" fill-rule="evenodd" transform="translate({f(off)} {f(off)}) scale({f(k)})" d="{mm.MARK_D}"/>'
    )
    return svg(500, 500, body, "Lataris")


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--org", type=pathlib.Path, help="the organisation profile repository to write the header into")
    args = ap.parse_args()
    out = ROOT / "docs" / "assets"
    out.mkdir(parents=True, exist_ok=True)
    files = {
        out / "banner.svg": banner(LIGHT),
        out / "banner-dark.svg": banner(DARK),
        out / "social-preview.svg": social(LIGHT),
        out / "org-avatar.svg": avatar(),
    }
    if args.org:
        assets = args.org / "profile" / "assets"
        assets.mkdir(parents=True, exist_ok=True)
        files[assets / "header.svg"] = header(LIGHT)
        files[assets / "header-dark.svg"] = header(DARK)
    for path, body in files.items():
        path.write_text(body, encoding="utf-8")
        print(f"wrote {path} ({len(body)} bytes)")


if __name__ == "__main__":
    main()
