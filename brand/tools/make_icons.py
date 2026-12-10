#!/usr/bin/env python3
"""Draw the Lataris interface icons as exact SVG (brand/BRAND.md).

    python3 -I brand/tools/make_icons.py

Writes brand/icons/<name>.svg and the kit's import map apps/ui-kit/src/icons.ts. Deterministic: the
same script gives the same bytes. Change the script, never the SVG files or icons.ts.

The set is cut like the lettering on the box doors: one 2 px stroke on a 24 px grid, square caps,
mitred joins, no fill, currentColor, a <title> each. Stroke centres sit on whole pixels, so at 24 px
every edge lands on the pixel grid. Shapes are the plain ones a person already knows (an arrow, a
lens, a padlock); the world shows only in the cut (square ends, straight joins) and in two drawings
taken from the room: the address is a key tag with its punched hole, the lock has a round keyhole.
"""
import pathlib

ROOT = pathlib.Path(__file__).resolve().parents[2]
OUT = ROOT / "brand" / "icons"
KIT_MAP = ROOT / "apps" / "ui-kit" / "src" / "icons.ts"

STROKE = 2


def f(x: float) -> str:
    """A coordinate with at most two decimals, without trailing zeros."""
    s = f"{x:.2f}".rstrip("0").rstrip(".")
    return "0" if s in ("-0", "") else s


def line(*pts: tuple[float, float], close: bool = False) -> str:
    d = "M" + "L".join(f"{f(x)} {f(y)}" for x, y in pts)
    return d + ("Z" if close else "")


def circle(cx: float, cy: float, r: float) -> str:
    """A circle as two arcs, so every icon is one path."""
    return f"M{f(cx - r)} {f(cy)}A{f(r)} {f(r)} 0 1 0 {f(cx + r)} {f(cy)}A{f(r)} {f(r)} 0 1 0 {f(cx - r)} {f(cy)}Z"


def dot(x: float, y: float) -> str:
    """A point: a very short stroke, which the square cap draws as a 2 px square."""
    return f"M{f(x)} {f(y)}h0.01"


# --- The set ---------------------------------------------------------------------------------------


def send() -> list[str]:
    # Up and away to the right, out of the box.
    return [line((6, 18), (18, 6)), line((9, 6), (18, 6), (18, 15))]


def receive() -> list[str]:
    # Down into the tray.
    return [line((12, 3), (12, 14)), line((7, 9), (12, 14), (17, 9)), line((4, 14), (4, 20), (20, 20), (20, 14))]


def block() -> list[str]:
    # A box seen from above a corner: three faces.
    return [line((12, 3), (20, 7.5), (20, 16.5), (12, 21), (4, 16.5), (4, 7.5), close=True), line((4, 7.5), (12, 12), (20, 7.5)), line((12, 12), (12, 21))]


def transaction() -> list[str]:
    # Value out above, value in below.
    return [line((4, 8), (20, 8)), line((16, 4), (20, 8), (16, 12)), line((20, 16), (4, 16)), line((8, 12), (4, 16), (8, 20))]


def address() -> list[str]:
    # A key tag: the angled end and its punched hole, as on the primary button.
    return [line((3, 12), (8, 6), (21, 6), (21, 18), (8, 18), close=True), circle(9, 12, 1.5)]


def copy() -> list[str]:
    # The copy in front, the original behind.
    return [line((9, 9), (20, 9), (20, 20), (9, 20), close=True), line((15, 9), (15, 4), (4, 4), (4, 15), (9, 15))]


def search() -> list[str]:
    return [circle(10.5, 10.5, 6.5), line((15.5, 15.5), (20, 20))]


def network() -> list[str]:
    # Three nodes, each joined to the others.
    nodes = [(5, 18), (19, 18), (12, 5)]
    r = 2
    return [
        *(circle(x, y, r) for x, y in nodes),
        line((8, 18), (16, 18)),
        line((6.5, 15.3), (10.6, 7.6)),
        line((17.5, 15.3), (13.4, 7.6)),
    ]


def warning() -> list[str]:
    return [line((12, 3), (22, 20), (2, 20), close=True), line((12, 9), (12, 14)), dot(12, 17)]


def settings() -> list[str]:
    # Three rails with their stops.
    parts = []
    for y, knob in ((5, 15), (12, 8), (19, 13)):
        parts.append(line((3, y), (knob - 2, y)))
        parts.append(line((knob + 2, y), (21, y)))
        parts.append(line((knob - 2, y - 2), (knob + 2, y - 2), (knob + 2, y + 2), (knob - 2, y + 2), close=True))
    return parts


def external() -> list[str]:
    # A page left open at its top right, and the send arrow leaving through it.
    return [line((10, 4), (4, 4), (4, 20), (20, 20), (20, 14)), line((12, 12), (20, 4)), line((14, 4), (20, 4), (20, 10))]


def lock() -> list[str]:
    # A padlock with a round keyhole.
    return [line((5, 11), (19, 11), (19, 21), (5, 21), close=True), "M8 11V7A4 4 0 0 1 16 7V11", line((12, 15), (12, 17))]


def menu() -> list[str]:
    return [line((3, y), (21, y)) for y in (6, 12, 18)]


def close() -> list[str]:
    return [line((5, 5), (19, 19)), line((19, 5), (5, 19))]


def check() -> list[str]:
    return [line((4, 12), (9, 17), (20, 6))]


def arrow_right() -> list[str]:
    # Onward: a link that stays on this site.
    return [line((3, 12), (20, 12)), line((14, 6), (20, 12), (14, 18))]


def disclosure() -> list[str]:
    # A chevron pointing down; open, it turns half a turn at once (styles.css), never animated.
    return [line((6, 9), (12, 15), (18, 9))]


ICONS: list[tuple[str, str, object]] = [
    ("send", "Send", send),
    ("receive", "Receive", receive),
    ("block", "Block", block),
    ("transaction", "Transaction", transaction),
    ("address", "Address", address),
    ("copy", "Copy", copy),
    ("search", "Search", search),
    ("network", "Network", network),
    ("warning", "Warning", warning),
    ("settings", "Settings", settings),
    ("external", "External link", external),
    ("lock", "Lock", lock),
    ("menu", "Menu", menu),
    ("close", "Close", close),
    ("check", "Done", check),
    ("arrow-right", "Onward", arrow_right),
    ("disclosure", "Show more", disclosure),
]


def svg(title: str, d: str) -> str:
    return (
        '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" width="24" height="24" fill="none" '
        f'stroke="currentColor" stroke-width="{f(STROKE)}" stroke-linecap="square" stroke-linejoin="miter" '
        f'role="img"><title>{title}</title><path d="{d}"/></svg>\n'
    )


def main() -> None:
    OUT.mkdir(parents=True, exist_ok=True)
    entries = []
    for name, title, draw in ICONS:
        d = "".join(draw())  # type: ignore[operator]
        (OUT / f"{name}.svg").write_text(svg(title, d), encoding="utf-8")
        entries.append((name, title, d))
    lines = [
        "// Generated by brand/tools/make_icons.py (brand/BRAND.md). Do not edit: change the script and run",
        "// `python3 -I brand/tools/make_icons.py`.",
        "",
        "/** The stroke every icon is drawn with, in px of its 24 px box. */",
        f"export const ICON_STROKE = {f(STROKE)};",
        "",
        "/** Each icon's path (one `d`, stroked, no fill) and its title. */",
        "export const ICONS = {",
    ]
    for name, title, d in entries:
        lines.append(f'  "{name}": {{ title: "{title}", d: "{d}" }},')
    lines += ["} as const;", "", "export type IconName = keyof typeof ICONS;", ""]
    KIT_MAP.write_text("\n".join(lines), encoding="utf-8")
    print(f"wrote {len(entries)} icons to {OUT.relative_to(ROOT)} and {KIT_MAP.relative_to(ROOT)}")


if __name__ == "__main__":
    main()
