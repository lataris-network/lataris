#!/usr/bin/env bash
# Render brand/exports/ and the desktop app's icons (apps/desktop/src-tauri/icons/) from the marks in
# brand/logo/ and the link-preview card (tools/og-card.html):
#   exports/favicon.ico (16, 32, 48) and favicon-32.png   from logo/favicon.svg, ink on a transparent ground
#   exports/apple-touch-icon.png (180), icon-192.png, icon-512.png   from logo/lataris-app-icon.svg
#   exports/og-card.png (1200 × 630)   from tools/og-card.html, also copied to apps/website/public/
#   the desktop icons, same names and sizes as before   from logo/lataris-app-icon.svg
#   exports/icon-maskable-192.png and -512.png   from logo/lataris-app-icon-maskable.svg (mark at 56 %)
#   exports/icon-monochrome-512.png   from logo/lataris-app-icon-monochrome.svg (its alpha is the mark)
#   exports/<tone>/ the same five tile icons (not the monochrome one, which every app shares) for each
#     other tile tone (make_marks.py TONES): explorer/ from logo/lataris-app-icon-explorer*.svg, pos/ from
#     logo/lataris-app-icon-pos*.svg; exports/ itself is the brand's tone
# and copies the installable apps' icons (the web app manifest's, and the Apple touch icon) into the
# public/ folder of each app that has a manifest (apps/ui-kit/src/pwa-config.ts: ICON_FILES, PWA_APPS),
# each app its own tone's (PWA_APP_TONES; make_marks.py APP_TONE says the same for the favicons).
# `export.sh --pwa` renders and copies only those icons, leaving every other export as it is.
# Playwright's Chromium (the one the web apps' end-to-end tests use) draws the app icon and the card:
# ImageMagick's own SVG renderer draws the keyhole's round bow as a polygon at large sizes. ImageMagick
# draws the small favicons (on a transparent ground, at each size, so the plate's edges land on whole
# pixels) and packs favicon.ico; a few lines of Python pack the desktop's icon.ico and icon.icns. A render:
# run it through the lock,
#   HEAVY_LABEL=brand-export scripts/heavy.sh brand/tools/export.sh
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
B="$ROOT/brand"; OUT="$B/exports"; ICONS="$ROOT/apps/desktop/src-tauri/icons"
PW="$ROOT/apps/wallet-web/node_modules/.bin/playwright"
TMP="$(mktemp -d)"; trap 'rm -rf "$TMP"' EXIT
mkdir -p "$OUT" "$ICONS"
PWA_ONLY=0
[ "${1:-}" = "--pwa" ] && PWA_ONLY=1
# The files each app with a web app manifest keeps in public/ (pwa-config.ts says the same).
PWA_ICON_FILES="icon-192.png icon-512.png icon-maskable-192.png icon-maskable-512.png icon-monochrome-512.png apple-touch-icon.png"
# Each app's tile tone: the wallet, the website and the faucet wear the brand's (the ink tile).
PWA_APP_TONES="explorer-web:explorer pos:pos wallet-web:brand website:brand faucet-web:brand"
PWA_TONES="brand explorer pos"

# An SVG drawn by Chromium at $2 px square onto a white page, as 8-bit RGBA.
render() { # svg size output
  printf '<!doctype html><body style="margin:0;background:#fff"><img src="file://%s" style="display:block;width:%spx;height:%spx">' \
    "$1" "$2" "$2" > "$TMP/p.html"
  "$PW" screenshot --viewport-size="$2,$2" "file://$TMP/p.html" "$TMP/shot.png" > /dev/null
  convert "$TMP/shot.png" "PNG32:$3"
}

# A tone's export folder, and the logo file of its icon ("" for the plain one, "-maskable").
tone_dir() { if [ "$1" = brand ]; then echo "$OUT"; else echo "$OUT/$1"; fi; }
tone_svg() { if [ "$1" = brand ]; then echo "$B/logo/lataris-app-icon$2.svg"; else echo "$B/logo/lataris-app-icon-$1$2.svg"; fi; }

pwa_icons() {
  for tone in $PWA_TONES; do
    d="$(tone_dir "$tone")"; mkdir -p "$d"
    render "$(tone_svg "$tone" "")" 180 "$d/apple-touch-icon.png"
    render "$(tone_svg "$tone" "")" 192 "$d/icon-192.png"
    render "$(tone_svg "$tone" "")" 512 "$d/icon-512.png"
    render "$(tone_svg "$tone" -maskable)" 192 "$d/icon-maskable-192.png"
    render "$(tone_svg "$tone" -maskable)" 512 "$d/icon-maskable-512.png"
  done
  # The monochrome icon: drawn in black on white, its darkness becomes the alpha of an ink fill (a
  # platform keeps only the alpha), so the keyhole's round bow keeps Chromium's smooth edge.
  sed 's#fill="\#111315"#fill="\#000000"#' "$B/logo/lataris-app-icon-monochrome.svg" > "$TMP/mono.svg"
  render "$TMP/mono.svg" 512 "$TMP/mono.png"
  convert "$TMP/mono.png" -colorspace Gray -negate "$TMP/mono-alpha.png"
  convert -size 512x512 xc:'#111315' "$TMP/mono-alpha.png" -alpha off -compose CopyOpacity -composite "PNG32:$OUT/icon-monochrome-512.png"
  for pair in $PWA_APP_TONES; do
    app="${pair%%:*}"; d="$(tone_dir "${pair#*:}")"
    for f in $PWA_ICON_FILES; do
      src="$d/$f"; [ "$f" = icon-monochrome-512.png ] && src="$OUT/$f"
      cp "$src" "$ROOT/apps/$app/public/$f"
    done
  done
}

if [ "$PWA_ONLY" = 1 ]; then
  pwa_icons
  ls -l "$OUT"
  exit 0
fi

# The app icon at $1 px square (a full-bleed tile, so the page behind it never shows), as 8-bit RGBA.
app_icon() { # size output
  printf '<!doctype html><body style="margin:0"><img src="file://%s" style="display:block;width:%spx;height:%spx">' \
    "$B/logo/lataris-app-icon.svg" "$1" "$1" > "$TMP/p.html"
  "$PW" screenshot --viewport-size="$1,$1" "file://$TMP/p.html" "$TMP/shot.png" > /dev/null
  convert "$TMP/shot.png" "PNG32:$2"
}
for s in 16 24 32 48 64 128 180 192 256 512 1024; do app_icon "$s" "$TMP/app-$s.png"; done

# Favicons: favicon.svg in its light-chrome ink (its <style> turns it light on dark chrome; a bitmap has
# one colour), drawn at each size. ImageMagick's SVG density is per 96 px, so 4 × size draws 24 units at size.
sed -e 's#<style>[^<]*</style>##' -e 's#<path #<path fill="\#111315" #' "$B/logo/favicon.svg" > "$TMP/favicon.svg"
for s in 16 32 48; do convert -background none -density $((4 * s)) "$TMP/favicon.svg" "PNG32:$TMP/fav-$s.png"; done
cp "$TMP/fav-32.png" "$OUT/favicon-32.png"
convert "$TMP/fav-16.png" "$TMP/fav-32.png" "$TMP/fav-48.png" "$OUT/favicon.ico"

# apple-touch-icon.png, icon-192.png and icon-512.png come with each tone's set.
pwa_icons
"$PW" screenshot --wait-for-timeout=300 --viewport-size=1200,630 "file://$B/tools/og-card.html" "$OUT/og-card.png" > /dev/null
# The website's link-preview card (its pages' og:image, apps/website/src/seo.ts).
cp "$OUT/og-card.png" "$ROOT/apps/website/public/og-card.png"

# The desktop app's icons (tauri.conf.json names the PNGs; Tauri wants them RGBA).
cp "$TMP/app-32.png" "$ICONS/32x32.png"
cp "$TMP/app-128.png" "$ICONS/128x128.png"
cp "$TMP/app-256.png" "$ICONS/128x128@2x.png"
cp "$TMP/app-512.png" "$ICONS/icon.png"
for s in 16 32; do convert "$TMP/app-$s.png" -depth 8 "rgba:$TMP/app-$s.rgba"; done
python3 -I - "$TMP" "$ICONS" <<'PY'
# icon.ico: 16 to 256 px, each entry a PNG (ImageMagick would store them as bitmaps, 300 kB).
# icon.icns: PNG entries for 32 to 1024 px, and the classic 16 and 32 px RGB entries (run-length coded,
# one channel after another) with their 8-bit masks, as macOS reads them.
import struct, sys
tmp, icons = sys.argv[1], sys.argv[2]

pngs = [open(f"{tmp}/app-{s}.png", "rb").read() for s in (16, 24, 32, 48, 64, 256)]
head, at = struct.pack("<HHH", 0, 1, len(pngs)), 6 + 16 * len(pngs)
for s, d in zip((16, 24, 32, 48, 64, 256), pngs):
    head += struct.pack("<BBBBHHII", s % 256, s % 256, 0, 0, 1, 32, len(d), at)
    at += len(d)
open(f"{icons}/icon.ico", "wb").write(head + b"".join(pngs))

def rle(ch: bytes) -> bytes:
    o, i, n = bytearray(), 0, len(ch)
    while i < n:
        j = i
        while j < n and ch[j] == ch[i] and j - i < 130:
            j += 1
        if j - i >= 3:
            o += bytes([0x80 + j - i - 3, ch[i]])
            i = j
            continue
        start = i
        while i < n and i - start < 128 and not (i + 2 < n and ch[i] == ch[i + 1] == ch[i + 2]):
            i += 1
        o += bytes([i - start - 1]) + ch[start:i]
    return bytes(o)

def classic(size: int) -> tuple[bytes, bytes]:
    px = open(f"{tmp}/app-{size}.rgba", "rb").read()
    rgb = b"".join(rle(px[c::4]) for c in range(3))
    return rgb, px[3::4]

entries = []
rgb, mask = classic(16)
entries += [(b"is32", rgb), (b"s8mk", mask)]
rgb, mask = classic(32)
entries += [(b"il32", rgb), (b"l8mk", mask)]
for kind, size in [(b"ic11", 32), (b"ic12", 64), (b"ic07", 128), (b"ic13", 256), (b"ic08", 256),
                   (b"ic14", 512), (b"ic09", 512), (b"ic10", 1024)]:
    entries.append((kind, open(f"{tmp}/app-{size}.png", "rb").read()))
body = b"".join(k + struct.pack(">I", len(d) + 8) + d for k, d in entries)
open(f"{icons}/icon.icns", "wb").write(b"icns" + struct.pack(">I", len(body) + 8) + body)
PY

ls -l "$OUT" "$ICONS"
