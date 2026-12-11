#!/usr/bin/env bash
# The desktop app's Windows installer, cross-built on Linux from the Windows release zip, reproducibly
# (docs/RELEASE.md, "Windows"). scripts/release.sh --in-image runs this in the pinned image
# (contrib/build-image), which has every tool it needs and tauri's NSIS plugin; on another Linux system with
# MinGW-w64, NSIS, 7-Zip and network (CI's windows-package job) it builds the same installer from that
# system's tools, which is a test of the app, not a release.
#
#   bash apps/desktop/scripts/bundle-windows.sh --from-release dist/lataris-VERSION-x86_64-pc-windows-gnu.zip --out DIR
#
# Writes DIR/Lataris_<version>_x64-setup.exe (<version>: the desktop app's, src-tauri/tauri.conf.json):
# 1. scripts/stage.mjs --target x86_64-pc-windows-gnu --from-release: latarisd.exe, ltr-walletd.exe,
#    ltr-wallet-cli.exe and the web wallet, byte for byte the zip's.
# 2. tauri build --bundles nsis for x86_64-pc-windows-gnu with src-tauri/tauri.bundle.windows.conf.json (and
#    tauri.windows.conf.json: per-user, English, the template src-tauri/windows/installer.nsi). The app is
#    linked by MinGW-w64 without a time stamp, its source directory and cargo home remapped and its
#    import libraries made by scripts/release-dlltool.sh, as in scripts/release-env.sh
#    (release_build_windows); scripts/release.sh runs this from RELEASE_WINDOWS_DIR. webview2-com-sys puts
#    WebView2Loader.dll beside it (a windows-gnu program cannot link the loader statically), and the
#    bundler installs it next to lataris-desktop.exe.
# 3. The DLL gate (release_pe_check): the app and the three programs import only Windows' own DLLs, the app
#    WebView2Loader.dll besides, and none carries a link time stamp.
# 4. The installer's contents: 7-Zip unpacks it, and every file it installs must be one of the expected files
#    with the expected SHA-256 (the app, the loader, the staged programs, web wallet and BUILD-INFO.txt), and
#    every expected file must be there. Besides them it holds only NSIS's own plugins ($PLUGINSDIR) and its
#    uninstaller.
#
# Needs SOURCE_DATE_EPOCH (scripts/release.sh sets the commit time), makensis, x86_64-w64-mingw32-gcc and
# -objdump, 7z, node, pnpm (the workspace installed) and python3. LTR_TAURI_TOOLS_CACHE, when set (the
# image sets it), is copied into XDG_CACHE_HOME, where the bundler finds nsis_tauri_utils.dll instead of
# downloading it.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
app="$(dirname "$here")"
repo="$(cd "$app/../.." && pwd -P)"
tauri="$app/src-tauri"
# shellcheck source=../../../scripts/release-env.sh
. "$repo/scripts/release-env.sh"
triple="$RELEASE_WINDOWS_TRIPLE"

fail() {
  echo "bundle-windows: $*" >&2
  exit 1
}

zip="" out=""
while [ $# -gt 0 ]; do
  case "$1" in
    --from-release) zip="${2:-}"; shift 2 ;;
    --out) out="${2:-}"; shift 2 ;;
    --) shift ;;
    *) fail "unknown argument '$1' (usage: bundle-windows.sh --from-release <zip> --out <dir>)" ;;
  esac
done
[ -n "$zip" ] && [ -n "$out" ] || fail "usage: bundle-windows.sh --from-release <zip> --out <dir>"
[ -f "$zip" ] || fail "$zip not found"
zip="$(cd "$(dirname "$zip")" && pwd -P)/$(basename "$zip")"
mkdir -p "$out"
out="$(cd "$out" && pwd -P)"
epoch="${SOURCE_DATE_EPOCH:-}"
case "$epoch" in '' | *[!0-9]*) fail "SOURCE_DATE_EPOCH must be set (scripts/release.sh sets the commit time)" ;; esac
for t in makensis x86_64-w64-mingw32-gcc x86_64-w64-mingw32-objdump 7z node pnpm python3; do
  command -v "$t" >/dev/null || fail "$t is needed (the pinned image has it)"
done

name="$(release_desktop_name "$repo")_x64-setup.exe"
main_exe="$(python3 -I -c 'import json,sys; print(json.load(open(sys.argv[1]))["mainBinaryName"])' "$tauri/tauri.conf.json").exe"
release="$tauri/target/$triple/release"
tmp="$(mktemp -d "${TMPDIR:-/tmp}/ltr-bundle-win.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT

echo "==> stage from $(basename "$zip")"
node "$here/stage.mjs" --target "$triple" --from-release "$zip"

echo "==> tauri build --target $triple --bundles nsis"
cargo_home="${CARGO_HOME:-$HOME/.cargo}"
release_remap_check "$repo" "$cargo_home" || exit 2
if [ -n "${LTR_TAURI_TOOLS_CACHE:-}" ]; then
  mkdir -p "${XDG_CACHE_HOME:-$HOME/.cache}"
  cp -R "$LTR_TAURI_TOOLS_CACHE/." "${XDG_CACHE_HOME:-$HOME/.cache}/"
fi
rm -rf "$release/bundle"
(
  cd "$app"
  RUSTFLAGS="--remap-path-prefix=$repo=/lataris --remap-path-prefix=$cargo_home=/cargo -C link-arg=-Wl,--no-insert-timestamp -C dlltool=$repo/scripts/release-dlltool.sh" \
    CFLAGS="${CFLAGS:+$CFLAGS }-ffile-prefix-map=$repo=/lataris -ffile-prefix-map=$cargo_home=/cargo" \
    CI=true pnpm exec tauri build --ci --target "$triple" --config src-tauri/tauri.bundle.windows.conf.json \
    --bundles nsis -- --locked
)
installer="$release/bundle/nsis/$name"
[ -f "$installer" ] || fail "tauri build wrote no $installer"
[ -f "$release/WebView2Loader.dll" ] || fail "no $release/WebView2Loader.dll (webview2-com-sys puts it there for windows-gnu)"

echo "==> the DLLs the programs import"
release_pe_check x86_64-w64-mingw32-objdump WebView2Loader.dll "$release/$main_exe"
release_pe_check x86_64-w64-mingw32-objdump "" "$tauri"/resources/bin/*.exe
echo "  WebView2Loader.dll: $(sha256sum <"$release/WebView2Loader.dll" | cut -d' ' -f1) (from webview2-com-sys)"

echo "==> lataris: links (tauri.conf.json, plugins.deep-link)"
# The bundler writes them into the script it compiles (installer.nsi, "Register deep links"): each scheme under
# Software\Classes of the installing user (per-user installation), removed again by the uninstaller.
nsi="$release/nsis/x64/installer.nsi"
schemes="$(node --input-type=module -e '
  import { readFileSync } from "node:fs";
  import { pathToFileURL } from "node:url";
  const { deepLinkSchemes } = await import(pathToFileURL(process.argv[1]));
  console.log(deepLinkSchemes(JSON.parse(readFileSync(process.argv[2], "utf8"))).join(" "));' \
  "$here/stage-lib.mjs" "$tauri/tauri.conf.json")"
[ -n "$schemes" ] || fail "tauri.conf.json names no URL scheme (plugins.deep-link.desktop.schemes)"
for s in $schemes; do
  grep -qF "WriteRegStr SHCTX \"Software\\Classes\\$s\\shell\\open\\command\"" "$nsi" &&
    grep -qF "DeleteRegKey SHCTX \"Software\\Classes\\$s\"" "$nsi" ||
    fail "$nsi does not register and remove the $s: scheme"
  echo "  $s: registered for the user under Software\\Classes\\$s, removed on uninstall"
done

echo "==> what $name installs"
# The app as the installer carries it: the bundler marks the binary with the kind of package it ships in
# (tauri-bundler's patch_binary: __TAURI_BUNDLE_TYPE_VAR_NSS while it bundles) and puts the unmarked
# value (UNK) back afterwards.
python3 -I - "$release/$main_exe" "$tmp/$main_exe" <<'EOF' || fail "cannot work out the installed $main_exe"
import sys
data = open(sys.argv[1], "rb").read()
old, new = b"__TAURI_BUNDLE_TYPE_VAR_UNK", b"__TAURI_BUNDLE_TYPE_VAR_NSS"
if data.count(old) != 1:
    sys.exit(f"bundle-windows: {sys.argv[1]}: expected one {old.decode()}, found {data.count(old)}")
open(sys.argv[2], "wb").write(data.replace(old, new))
EOF
# The expected files: path inside the installation, then its source.
{
  printf '%s\t%s\n' "$main_exe" "$tmp/$main_exe" "WebView2Loader.dll" "$release/WebView2Loader.dll"
  (cd "$tauri/resources" && find bin wallet-web BUILD-INFO.txt -type f | LC_ALL=C sort) |
    while IFS= read -r f; do printf '%s\t%s\n' "$f" "$tauri/resources/$f"; done
} >"$tmp/expected"
7z x -y -bd -o"$tmp/x" "$installer" >"$tmp/7z.log" 2>&1 || { tail -20 "$tmp/7z.log" >&2; fail "7z could not unpack $name"; }
python3 -I - "$tmp/expected" "$tmp/x" <<'EOF' || fail "$name does not install exactly the expected files"
import hashlib, os, sys
expected_list, root = sys.argv[1:3]
sha = lambda p: hashlib.sha256(open(p, "rb").read()).hexdigest()
want = {}
for line in open(expected_list, encoding="utf-8"):
    rel, src = line.rstrip("\n").split("\t")
    want[rel] = sha(src)
have = {}
for top, dirs, files in os.walk(root):
    for f in files:
        rel = os.path.relpath(os.path.join(top, f), root).replace(os.sep, "/")
        # NSIS's own: its plugins (unpacked to a temporary folder at run time), the uninstaller it writes,
        # and the script 7-Zip reconstructs.
        if rel.startswith("$PLUGINSDIR/") or rel in ("uninstall.exe", "[NSIS].nsi"):
            continue
        have[rel] = sha(os.path.join(top, f))
problems = [f"missing: {r}" for r in sorted(set(want) - set(have))]
problems += [f"not expected: {r}" for r in sorted(set(have) - set(want))]
problems += [f"different bytes: {r}" for r in sorted(set(want) & set(have)) if want[r] != have[r]]
for p in problems:
    print(f"  {p}", file=sys.stderr)
print(f"  {len(have)} files, each the expected bytes" if not problems else f"  {len(problems)} problems")
sys.exit(1 if problems else 0)
EOF

cp "$installer" "$out/$name"
touch -d "@$epoch" "$out/$name"
echo "==> $out/$name ($(stat -c %s "$out/$name") bytes)"
