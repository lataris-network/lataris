#!/usr/bin/env bash
# Build the installable zip of the WooCommerce plugin, the same bytes for the same sources:
#
#   plugins/woocommerce/build.sh            -> plugins/woocommerce/dist/lataris-pay-<version>.zip
#
# The zip holds the folder lataris-pay/ with every file of the plugin except its tests, in sorted
# order, each with the same fixed time (2026-01-01 00:00:00), mode 0644 and maximum deflate. It
# refuses to build when languages/lataris-pay.pot is not current or a languages/*.mo is not what
# tools/make-mo.php makes from its .po. The .po and .mo files are in the zip. Needs php and python3.
set -euo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
SRC="$HERE/lataris-pay"
OUT="$HERE/dist"

php "$HERE/tools/make-pot.php" --check
php "$HERE/tools/make-mo.php" --check
VERSION="$(sed -n 's/^ \* Version: *\([0-9][0-9.]*\)$/\1/p' "$SRC/lataris-pay.php")"
[ -n "$VERSION" ] || { echo "no Version in the plugin header" >&2; exit 1; }
mkdir -p "$OUT"
ZIP="$OUT/lataris-pay-$VERSION.zip"

python3 -I - "$SRC" "$ZIP" <<'PY'
import os, sys, zipfile
src, out = sys.argv[1], sys.argv[2]
files = []
for root, dirs, names in os.walk(src):
    dirs[:] = [d for d in dirs if d != "tests" or root != src]
    for n in names:
        p = os.path.join(root, n)
        if os.path.islink(p):
            sys.exit("refusing a symbolic link: " + p)
        files.append(os.path.relpath(p, src).replace(os.sep, "/"))
files.sort()
tmp = out + ".tmp"
with zipfile.ZipFile(tmp, "w") as z:
    for rel in files:
        info = zipfile.ZipInfo("lataris-pay/" + rel, date_time=(2026, 1, 1, 0, 0, 0))
        info.compress_type = zipfile.ZIP_DEFLATED
        info.external_attr = (0o100644 << 16)
        info.create_system = 3
        with open(os.path.join(src, rel), "rb") as f:
            z.writestr(info, f.read(), compresslevel=9)
os.replace(tmp, out)
print(f"{out}: {len(files)} files")
PY
sha256sum "$ZIP"
