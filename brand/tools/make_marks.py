#!/usr/bin/env python3
"""Draw the Lataris marks as exact SVG (brand/BRAND.md).

    <python with fontTools> -I brand/tools/make_marks.py

fontTools is needed for the wordmark's outlines (pip install fonttools in any throwaway venv; it is not
a dependency of the project). Writes brand/logo/*.svg, every app's public/favicon.svg and the kit's
geometry map apps/ui-kit/src/marks.ts. Deterministic: the same script and font give the same bytes.
Change the script, never the files it writes.

The installable apps' icons take one tile tone per app, the same mark in each: the wallet's is the
brand's (the light mark on the ink tile; the website and the faucet keep it too), the explorer's the
ink mark on the light steel tile, and the point of sale's the brand's tile with the red key tag at the
mark's foot, inside the maskable icon's safe circle. Each app's favicon is its tile in the mark's own
24-unit square (APP_TONE).

The mark is "the box door": a square steel plate with a keyhole cut through it whose slot turns into
an L. Drawn on a 24-unit grid, one even-odd path: the plate, and the keyhole as one contour (round
bow, slot, foot). Refinements over the comp geometry
(M1 1H23V23H1Z M12 11.5V14.9H16.6V17.6H9.2V11.5A3.4 3.4 0 1 1 12 11.5Z):
- the plate's edges sit on whole pixels at 16 and 32 px (1.5 to 22.5, multiples of 1.5 units) and it
  takes a half-unit corner: a machined edge at 192 px, nothing at 16 px (a 1-unit corner read as a soft
  app tile at large sizes);
- slot and foot are both 3 units (2 px at 16 px; the comp's 2.8 and 2.7 blurred to one grey pixel);
- the bow is a little larger (r 3.6) and the slot centred under it, so the keyhole reads before the L;
- the foot ends 6 units short of the plate's edge, matching the bow's margin on the left.

The wordmark is LATARIS in Archivo at its widest (wdth 125), weight 700, capitals tracked 0.14 em,
converted to outlines (no live text in a logo file), kerned with the font's own pair kerning.
"""
import math
import pathlib
import re

from fontTools.pens.svgPathPen import SVGPathPen
from fontTools.pens.transformPen import TransformPen
from fontTools.ttLib import TTFont
from fontTools.varLib import instancer

ROOT = pathlib.Path(__file__).resolve().parents[2]
OUT = ROOT / "brand" / "logo"
FONT = ROOT / "brand" / "fonts" / "Archivo[wdth,wght].ttf"
KIT_MAP = ROOT / "apps" / "ui-kit" / "src" / "marks.ts"
APPS = ["website", "explorer-web", "wallet-web", "pos", "faucet-web", "desktop"]

# The kit's palette (apps/ui-kit/src/styles.css): engraving ink, the light steel, the key-tag red.
INK = "#111315"
STEEL = "#D3D6D9"
STEEL_LIGHT = "#E6E8EA"
RED = "#C2261C"

WORD = "LATARIS"
WDTH, WGHT = 125, 700
TRACKING = 0.14  # em
CAP = 9.5  # cap height of the wordmark in the lockup, in mark units (the plate is 21 tall)
GAP = 7.0  # from the plate's right edge to the wordmark, in mark units


def f(x: float) -> str:
    """A coordinate with at most two decimals, without trailing zeros."""
    s = f"{x:.2f}".rstrip("0").rstrip(".")
    return "0" if s in ("-0", "") else s


# --- The mark -------------------------------------------------------------------------------------

PLATE = (1.5, 22.5)  # left/top and right/bottom edge
CORNER = 0.5
SLOT = (9.0, 12.0)  # the slot's left and right edges (3 wide)
BOW_R = 3.6
BOW_C = ((SLOT[0] + SLOT[1]) / 2, 8.6)  # the bow's centre, over the slot
FOOT = (15.0, 18.0, 16.5)  # top, bottom, right end
MASKABLE = 0.56  # the plate's share of a maskable icon's tile

# The point of sale's key tag, in mark units: the kit's key tag (styles.css .button-primary) in small, its
# angled left end and punched hole at the same proportions of its height, centred under the plate. Its
# far corners sit 39 % of the maskable tile from the centre, inside the 40 % safe circle.
TAG_W, TAG_H = 7.0, 2.6
TAG_GAP = 1.1  # from the plate's foot
TAG_CUT = 0.7  # the angled end, 12/44 of the height as in the kit
TAG_HOLE = (1.0, 0.28)  # the hole's centre from the angled end, and its radius

# The tile tones (tile, mark, key tag) and which app wears which; the desktop app keeps the brand's
# favicon (its window has no tab).
TONES = {"brand": (INK, STEEL_LIGHT, False), "explorer": (STEEL_LIGHT, INK, False), "pos": (INK, STEEL_LIGHT, True)}
APP_TONE = {"website": "brand", "wallet-web": "brand", "faucet-web": "brand", "explorer-web": "explorer", "pos": "pos"}


def plate_path() -> str:
    a, b, r = PLATE[0], PLATE[1], CORNER
    return (
        f"M{f(a + r)} {f(a)}H{f(b - r)}A{f(r)} {f(r)} 0 0 1 {f(b)} {f(a + r)}"
        f"V{f(b - r)}A{f(r)} {f(r)} 0 0 1 {f(b - r)} {f(b)}"
        f"H{f(a + r)}A{f(r)} {f(r)} 0 0 1 {f(a)} {f(b - r)}"
        f"V{f(a + r)}A{f(r)} {f(r)} 0 0 1 {f(a + r)} {f(a)}Z"
    )


def keyhole_path() -> str:
    """The bow, the slot and the foot as one contour, starting where the slot's right edge leaves the bow."""
    cx, cy = BOW_C
    half = (SLOT[1] - SLOT[0]) / 2
    y = cy + math.sqrt(BOW_R**2 - half**2)  # where the slot's edges meet the bow
    top, bottom, end = FOOT
    return (
        f"M{f(SLOT[1])} {f(y)}V{f(top)}H{f(end)}V{f(bottom)}H{f(SLOT[0])}V{f(y)}"
        f"A{f(BOW_R)} {f(BOW_R)} 0 1 1 {f(SLOT[1])} {f(y)}Z"
    )


MARK_D = plate_path() + keyhole_path()


def tag_path(top: float, hole: bool = True) -> str:
    """The key tag with its top edge at `top`: the outline (angled left end), then the hole (even-odd)."""
    x0, x1, b, c = 12 - TAG_W / 2, 12 + TAG_W / 2, top + TAG_H, TAG_CUT
    d = f"M{f(x0 + c)} {f(top)}H{f(x1)}V{f(b)}H{f(x0 + c)}L{f(x0)} {f(b - c)}V{f(top + c)}Z"
    if hole:
        hx, hy, r = x0 + TAG_HOLE[0], top + TAG_H / 2, TAG_HOLE[1]
        d += f"M{f(hx - r)} {f(hy)}A{f(r)} {f(r)} 0 1 0 {f(hx + r)} {f(hy)}A{f(r)} {f(r)} 0 1 0 {f(hx - r)} {f(hy)}Z"
    return d


TAG_D = tag_path(PLATE[1] + TAG_GAP)


def svg(view_box: str, body: str, label: str = "Lataris") -> str:
    return (
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="{view_box}" role="img" aria-label="{label}">'
        f"<title>{label}</title>{body}</svg>\n"
    )


def mark(color: str) -> str:
    return svg("0 0 24 24", f'<path fill="{color}" fill-rule="evenodd" d="{MARK_D}"/>')


def on_tile(share: float, tile: str, color: str, tag: bool) -> str:
    """The mark on a full-bleed 512 tile, its plate `share` of the tile; with the key tag at its foot."""
    k = 512 * share / (PLATE[1] - PLATE[0])
    off = 256 - 12 * k
    place = f'transform="translate({f(off)} {f(off)}) scale({f(k)})"'
    body = f'<rect width="512" height="512" fill="{tile}"/><path fill="{color}" fill-rule="evenodd" {place} d="{MARK_D}"/>'
    if tag:
        body += f'<path fill="{RED}" fill-rule="evenodd" {place} d="{TAG_D}"/>'
    return svg("0 0 512 512", body)


def app_icon(tile: str, color: str, tag: bool = False) -> str:
    """The mark on a full-bleed tile (platforms round the corners themselves), its plate 62 % of the tile."""
    return on_tile(0.62, tile, color, tag)


def app_icon_maskable(tile: str, color: str, tag: bool = False) -> str:
    """The installable apps' maskable icon (a web app manifest's purpose "maskable"): the mark on a
    full-bleed tile, its plate 56 % of the tile, so a platform's mask (a circle of 80 % at the smallest)
    never cuts it: the plate's corners sit 39.6 % from the centre, the key tag's far corners 39 %."""
    return on_tile(MASKABLE, tile, color, tag)


def app_favicon(tile: str, color: str, tag: bool = False) -> str:
    """An app's favicon: its tile in the mark's own 24-unit square, the plate at full size inside the tile's
    1.5-unit edge (so the keyhole reads as well at 16 px as on the bare mark), the tile's corners rounded as
    a browser tab does not round them. The key tag stands on the tile's foot, over the plate's plain edge
    under the L (no hole: under a pixel at 16 px)."""
    body = f'<rect width="24" height="24" rx="2" fill="{tile}"/><path fill="{color}" fill-rule="evenodd" d="{MARK_D}"/>'
    if tag:
        body += f'<path fill="{RED}" d="{tag_path(24 - TAG_H, hole=False)}"/>'
    return svg("0 0 24 24", body)


def app_icon_monochrome(color: str) -> str:
    """The manifest's monochrome icon (purpose "monochrome", for themed icons): the mark alone on a clear
    tile, at the maskable size; a platform keeps only its alpha and fills it with its own colour."""
    k = 512 * MASKABLE / (PLATE[1] - PLATE[0])
    off = 256 - 12 * k
    return svg(
        "0 0 512 512",
        f'<path fill="{color}" fill-rule="evenodd" transform="translate({f(off)} {f(off)}) scale({f(k)})" d="{MARK_D}"/>',
    )


def favicon() -> str:
    """The mark in ink, reversed to the light steel where the browser's chrome is dark."""
    return (
        '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" role="img" aria-label="Lataris">'
        f"<title>Lataris</title><style>path{{fill:{INK}}}@media (prefers-color-scheme:dark){{path{{fill:{STEEL_LIGHT}}}}}</style>"
        f'<path fill-rule="evenodd" d="{MARK_D}"/></svg>\n'
    )


# --- The wordmark ---------------------------------------------------------------------------------


def kerning(font: TTFont) -> dict[tuple[str, str], int]:
    """Pair adjustments (x advance of the first glyph) from the font's GPOS 'kern' feature."""
    gpos = font["GPOS"].table
    lookups = set()
    for rec in gpos.FeatureList.FeatureRecord:
        if rec.FeatureTag == "kern":
            lookups.update(rec.Feature.LookupListIndex)
    pairs: dict[tuple[str, str], int] = {}
    for i in sorted(lookups):
        lookup = gpos.LookupList.Lookup[i]
        for st in lookup.SubTable:
            if lookup.LookupType == 9:
                st = st.ExtSubTable
            if getattr(st, "LookupType", 2) != 2:
                continue
            if st.Format == 1:
                for first, pset in zip(st.Coverage.glyphs, st.PairSet):
                    for pv in pset.PairValueRecord:
                        v = getattr(pv.Value1, "XAdvance", 0) if pv.Value1 else 0
                        pairs.setdefault((first, pv.SecondGlyph), v or 0)
            elif st.Format == 2:
                c1 = st.ClassDef1.classDefs
                c2 = st.ClassDef2.classDefs
                for first in st.Coverage.glyphs:
                    rec1 = st.Class1Record[c1.get(first, 0)]
                    for second in font.getGlyphOrder():
                        rec2 = rec1.Class2Record[c2.get(second, 0)]
                        v = getattr(rec2.Value1, "XAdvance", 0) if rec2.Value1 else 0
                        if v:
                            pairs.setdefault((first, second), v)
    return pairs


def wordmark_outline() -> tuple[str, float, float]:
    """The wordmark as one path with its cap height CAP units tall, the baseline at y = CAP. Returns the
    path, its width and its height."""
    font = instancer.instantiateVariableFont(TTFont(FONT), {"wdth": WDTH, "wght": WGHT})
    upm = font["head"].unitsPerEm
    cap = font["OS/2"].sCapHeight
    k = CAP / cap
    cmap = font.getBestCmap()
    names = [cmap[ord(c)] for c in WORD]
    kern = kerning(font)
    glyphs = font.getGlyphSet()
    pen = SVGPathPen(glyphs, ntos=f)
    x = 0.0
    left = None
    right = 0.0
    for i, name in enumerate(names):
        g = glyphs[name]
        # Draw scaled and flipped (font units are y-up), the baseline at y = CAP.
        tp = TransformPen(pen, (k, 0, 0, -k, x, CAP))
        g.draw(tp)
        bounds = font["glyf"][name]
        if left is None:
            left = bounds.xMin * k  # the first glyph's ink starts here
        right = x + bounds.xMax * k
        if i + 1 < len(names):
            x += (g.width + kern.get((name, names[i + 1]), 0)) * k + TRACKING * upm * k
    d = pen.getCommands()
    # Shift so the ink starts at x = 0.
    assert left is not None
    return move(d, dx=-left), right - left, CAP


def move(d: str, dx: float = 0.0, dy: float = 0.0) -> str:
    """Move an absolute-command path (SVGPathPen writes M, L, H, V, Q, C and Z) by (dx, dy)."""
    out = []
    for cmd, args in re.findall(r"([MLHVQCZ])([^MLHVQCZ]*)", d):
        nums = [float(n) for n in re.findall(r"-?\d+(?:\.\d+)?", args)]
        if cmd == "H":
            moved = [n + dx for n in nums]
        elif cmd == "V":
            moved = [n + dy for n in nums]
        else:
            moved = [n + (dx if j % 2 == 0 else dy) for j, n in enumerate(nums)]
        out.append(cmd + " ".join(f(n) for n in moved))
    return "".join(out)


def main() -> None:
    OUT.mkdir(parents=True, exist_ok=True)
    for old in OUT.glob("lataris-*.svg"):
        old.unlink()
    word_d, word_w, word_h = wordmark_outline()
    # The lockup: the mark, then the wordmark's caps centred on the plate.
    wx = PLATE[1] + GAP
    wy = 12 - word_h / 2
    lockup_w = wx + word_w + PLATE[0]
    lockup_word_d = move(word_d, dx=wx, dy=wy)

    def lockup(color: str) -> str:
        return svg(
            f"0 0 {f(lockup_w)} 24",
            f'<path fill="{color}" fill-rule="evenodd" d="{MARK_D}"/><path fill="{color}" d="{lockup_word_d}"/>',
        )

    def wordmark(color: str) -> str:
        return svg(f"0 0 {f(word_w)} {f(word_h)}", f'<path fill="{color}" d="{word_d}"/>')

    files = {
        "lataris-mark.svg": mark(INK),
        "lataris-mark-reversed.svg": mark(STEEL_LIGHT),
        "lataris-mark-red.svg": mark(RED),
        "lataris-wordmark.svg": wordmark(INK),
        "lataris-wordmark-reversed.svg": wordmark(STEEL_LIGHT),
        "lataris-lockup.svg": lockup(INK),
        "lataris-lockup-reversed.svg": lockup(STEEL_LIGHT),
        "lataris-app-icon.svg": app_icon(INK, STEEL_LIGHT),
        "lataris-app-icon-steel.svg": app_icon(STEEL, INK),
        "lataris-app-icon-maskable.svg": app_icon_maskable(INK, STEEL_LIGHT),
        "lataris-app-icon-monochrome.svg": app_icon_monochrome(INK),
        "favicon.svg": favicon(),
    }
    # Each tone's icon, maskable icon and favicon (the brand's icons are the two above).
    for tone, (tile, color, tag) in TONES.items():
        if tone != "brand":
            files[f"lataris-app-icon-{tone}.svg"] = app_icon(tile, color, tag)
            files[f"lataris-app-icon-{tone}-maskable.svg"] = app_icon_maskable(tile, color, tag)
        files[f"favicon-{tone}.svg"] = app_favicon(tile, color, tag)
    for name, body in files.items():
        (OUT / name).write_text(body, encoding="utf-8")
        print(f"wrote brand/logo/{name} ({len(body)} bytes)")
    for app in APPS:
        target = ROOT / "apps" / app / "public" / "favicon.svg"
        name = f"favicon-{APP_TONE[app]}.svg" if app in APP_TONE else "favicon.svg"
        if target.parent.is_dir():
            target.write_text(files[name], encoding="utf-8")
            print(f"wrote apps/{app}/public/favicon.svg (brand/logo/{name})")
    KIT_MAP.write_text(
        "\n".join(
            [
                "// Generated by brand/tools/make_marks.py (brand/BRAND.md). Do not edit: change the script and run it",
                "// with a Python that has fontTools.",
                "",
                "/** The mark, \"the box door\": a 24-unit square plate with the keyhole cut through it (even-odd). */",
                f'export const MARK = {{ viewBox: "0 0 24 24", d: "{MARK_D}" }} as const;',
                "",
                "/** The horizontal lockup: the mark, then LATARIS in Archivo Expanded capitals as outlines. */",
                f'export const LOCKUP = {{ viewBox: "0 0 {f(lockup_w)} 24", width: {f(lockup_w)}, mark: MARK.d, word: "{lockup_word_d}" }} as const;',
                "",
            ]
        ),
        encoding="utf-8",
    )
    print(f"wrote {KIT_MAP.relative_to(ROOT)}")


if __name__ == "__main__":
    main()
