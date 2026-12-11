#!/usr/bin/env bash
# The desktop app's Linux installers, from a release tarball, reproducibly (docs/DESKTOP.md, "Installers").
# scripts/release.sh --in-image runs this in the pinned image (contrib/build-image), which has every tool
# it needs; anywhere else it stops at the first missing one.
#
#   bash apps/desktop/scripts/bundle-linux.sh --from-release dist/lataris-VERSION-TARGET.tar.gz --out DIR
#   (pnpm --filter @ltr/desktop run desktop:bundle -- --from-release … --out …)
#
# Writes DIR/Lataris_<version>_amd64.deb and DIR/Lataris_<version>_amd64.AppImage:
# 1. scripts/stage.mjs --from-release: the programs and the web wallet, byte for byte the tarball's.
# 2. tauri build --bundles deb with src-tauri/tauri.bundle.conf.json: the app, its source directory and
#    cargo home remapped as in scripts/release-env.sh. Tauri's own .deb is an intermediate only: it dates
#    every file with the build time and orders some lists as the file system returns them.
# 3. The .deb, packed again from Tauri's: every file dated SOURCE_DATE_EPOCH and owned by root, modes 0755
#    or 0644, Depends worked out by dpkg-shlibdeps from every ELF file in the package (the program, the
#    four programs it runs, Tauri's GStreamer plugin) and libayatana-appindicator3-1, which the tray icon
#    loads at run time and no ELF file names, Installed-Size counted from the files, md5sums in
#    name order, dpkg-deb --root-owner-group with xz on one thread.
# 4. The AppImage, assembled as the Tauri CLI does (its AppRun, the WebKit helper programs, linuxdeploy
#    with the GTK plugin Tauri embeds), with two differences. The programs, the web wallet and
#    BUILD-INFO.txt are added after linuxdeploy has run, so they stay byte for byte the tarball's (linuxdeploy
#    would set a RUNPATH in the programs). And the file system image is made here by mksquashfs (names
#    sorted, owner root, no extended attributes, every date and the image's own time SOURCE_DATE_EPOCH),
#    after the pinned type2 runtime, instead of by linuxdeploy's AppImage plugin. libcups is left out (the
#    system's is used), so the AppImage needs glibc 2.35 at most: Ubuntu 22.04 and newer. libasound and
#    libharfbuzz are carried although linuxdeploy's excludelist leaves them out (not every system has
#    libasound; the bundled pango needs a newer HarfBuzz than Ubuntu 22.04's).
# 5. scripts/verify-bundle.mjs on both, with the dates, the owners, the glibc floor and, in the AppImage,
#    every library its ELF files ask for.
#
# Needs SOURCE_DATE_EPOCH, and what the image provides: LTR_LINUXDEPLOY, LTR_LINUXDEPLOY_GTK_PLUGIN,
# LTR_APPRUN, LTR_APPIMAGE_RUNTIME, LTR_TAURI_TOOLS_CACHE (copied into XDG_CACHE_HOME, where the Tauri CLI
# finds its GStreamer plugin instead of downloading it), dpkg-deb, dpkg-shlibdeps, mksquashfs, unsquashfs,
# objdump, node and pnpm with the workspace installed.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
app="$(dirname "$here")"
repo="$(cd "$app/../.." && pwd -P)"
tauri="$app/src-tauri"
# shellcheck source=../../../scripts/release-env.sh
. "$repo/scripts/release-env.sh"

fail() {
  echo "bundle-linux: $*" >&2
  exit 1
}

tarball="" out=""
while [ $# -gt 0 ]; do
  case "$1" in
    --from-release) tarball="${2:-}"; shift 2 ;;
    --out) out="${2:-}"; shift 2 ;;
    --) shift ;;
    *) fail "unknown argument '$1' (usage: bundle-linux.sh --from-release <tar.gz> --out <dir>)" ;;
  esac
done
[ -n "$tarball" ] && [ -n "$out" ] || fail "usage: bundle-linux.sh --from-release <tar.gz> --out <dir>"
[ -f "$tarball" ] || fail "$tarball not found"
tarball="$(cd "$(dirname "$tarball")" && pwd -P)/$(basename "$tarball")"
mkdir -p "$out"
out="$(cd "$out" && pwd -P)"
epoch="${SOURCE_DATE_EPOCH:-}"
case "$epoch" in '' | *[!0-9]*) fail "SOURCE_DATE_EPOCH must be set (scripts/release.sh sets the commit time)" ;; esac
for v in LTR_LINUXDEPLOY LTR_LINUXDEPLOY_GTK_PLUGIN LTR_APPRUN LTR_APPIMAGE_RUNTIME LTR_TAURI_TOOLS_CACHE; do
  [ -e "${!v:-}" ] || fail "$v is not set or missing: build in the pinned image (scripts/release.sh --in-image)"
done
for t in dpkg-deb dpkg-shlibdeps mksquashfs unsquashfs objdump node pnpm python3; do
  command -v "$t" >/dev/null || fail "$t is needed (the pinned image has it)"
done

product="$(python3 -I -c 'import json,sys; print(json.load(open(sys.argv[1]))["productName"])' "$tauri/tauri.conf.json")"
dversion="$(python3 -I -c 'import json,sys; print(json.load(open(sys.argv[1]))["version"])' "$tauri/tauri.conf.json")"
deb_name="${product}_${dversion}_amd64.deb"
appimage_name="${product}_${dversion}_amd64.AppImage"
tmp="$(mktemp -d "${TMPDIR:-/tmp}/ltr-bundle.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT

# Every date SOURCE_DATE_EPOCH; directories 0755, files 0755 when executable and 0644 otherwise.
normalise() {
  find "$1" -type d -exec chmod 0755 {} +
  find "$1" -type f -perm /111 -exec chmod 0755 {} +
  find "$1" -type f ! -perm /111 -exec chmod 0644 {} +
  find "$1" -exec touch -h -d "@$epoch" {} +
}
is_elf() { [ "$(head -c 4 "$1" | od -An -tx1 | tr -d ' \n')" = 7f454c46 ]; }

echo "==> stage from $(basename "$tarball")"
node "$here/stage.mjs" --from-release "$tarball"

echo "==> tauri build --bundles deb"
cargo_home="${CARGO_HOME:-$HOME/.cargo}"
release_remap_check "$repo" "$cargo_home" || exit 2
mkdir -p "${XDG_CACHE_HOME:-$HOME/.cache}"
cp -R "$LTR_TAURI_TOOLS_CACHE/." "${XDG_CACHE_HOME:-$HOME/.cache}/"
rm -rf "$tauri/target/release/bundle"
(
  cd "$app"
  RUSTFLAGS="--remap-path-prefix=$repo=/lataris --remap-path-prefix=$cargo_home=/cargo" \
    CFLAGS="${CFLAGS:+$CFLAGS }-ffile-prefix-map=$repo=/lataris -ffile-prefix-map=$cargo_home=/cargo" \
    CI=true pnpm exec tauri build --ci --config src-tauri/tauri.bundle.conf.json --bundles deb -- --locked
)
tauri_deb="$tauri/target/release/bundle/deb/$deb_name"
[ -f "$tauri_deb" ] || fail "tauri build wrote no $tauri_deb"

echo "==> $deb_name: packed again"
# dpkg-shlibdeps wants the package's files in debian/<package>, beside a debian/control.
pkg="$(dpkg-deb -f "$tauri_deb" Package)"
root="$tmp/deb/debian/$pkg"
mkdir -p "$tmp/deb/debian"
dpkg-deb -R "$tauri_deb" "$root"
[ "$(cd "$root/DEBIAN" && ls)" = "$(printf 'control\nmd5sums')" ] ||
  fail "Tauri's .deb has control files besides control and md5sums: $(cd "$root/DEBIAN" && ls | tr '\n' ' ')"
rm "$root/DEBIAN/md5sums"
printf 'Source: %s\nMaintainer: %s\n\nPackage: %s\nArchitecture: amd64\n' \
  "$pkg" "$(dpkg-deb -f "$tauri_deb" Maintainer)" "$pkg" >"$tmp/deb/debian/control"
elfs=()
while IFS= read -r f; do
  if is_elf "$root/$f"; then elfs+=("-edebian/$pkg/$f"); fi
done < <(cd "$root" && find . -type f ! -path './DEBIAN/*' -printf '%P\n' | LC_ALL=C sort)
[ ${#elfs[@]} -ge 5 ] || fail "expected at least 5 ELF files in the .deb (the app and its four programs), found ${#elfs[@]}"
depends="$(cd "$tmp/deb" && dpkg-shlibdeps -O "${elfs[@]}" | sed -n 's/^shlibs:Depends=//p')"
[ -n "$depends" ] || fail "dpkg-shlibdeps gave no Depends"
# The tray icon's library is not linked: tray-icon (libappindicator-sys) loads it with dlopen at run time, so
# dpkg-shlibdeps cannot see it, and the app stops at start without it. Tauri's own .deb names it (the package
# of the pkg-config module its CLI finds on the build system: ayatana-appindicator3-0.1, which the pinned
# image installs); the packing above would drop that, so it is named here.
depends="$depends, libayatana-appindicator3-1"
# dpkg's own rule for Installed-Size: KiB of each file rounded up, 1 for every other entry.
size="$(cd "$root" && find . -mindepth 1 ! -path './DEBIAN' ! -path './DEBIAN/*' -printf '%y %s\n' |
  awk '$1 == "f" { n += int(($2 + 1023) / 1024); next } { n += 1 } END { print n + 0 }')"
awk -v depends="$depends" -v size="$size" '
  /^Depends:/ { next }
  /^Installed-Size:/ { print "Installed-Size: " size; next }
  /^Maintainer:/ { print; print "Depends: " depends; next }
  { print }' "$root/DEBIAN/control" >"$tmp/control"
mv "$tmp/control" "$root/DEBIAN/control"
(cd "$root" && find . -type f ! -path './DEBIAN/*' -printf '%P\n' | LC_ALL=C sort | xargs -d '\n' md5sum) \
  >"$root/DEBIAN/md5sums"
normalise "$root"
rm -f "$out/$deb_name"
dpkg-deb --root-owner-group -Zxz --threads-max=1 --build "$root" "$out/$deb_name" >/dev/null
echo "    Depends: $depends"

echo "==> $appimage_name"
appdir="$tmp/appimage/$product.AppDir"
tools="$tmp/appimage/tools"
mkdir -p "$appdir" "$tools"
# The .deb's files, less what is added after linuxdeploy and the GStreamer plugin, which Tauri's AppImages
# carry only with its media framework (bundle.linux.appimage.bundleMediaFramework, off here).
cp -a "$root/usr" "$appdir/usr"
res="usr/lib/$product"
rm -rf "${appdir:?}/$res/bin" "${appdir:?}/$res/wallet-web" "${appdir:?}/$res/BUILD-INFO.txt" "${appdir:?}/$res/gstreamer-1.0"
mkdir -p "$appdir/usr/bin" "$appdir/usr/lib"
# WebKitGTK's helper programs (it starts them by absolute path; the GTK plugin rewrites that path).
for f in WebKitNetworkProcess WebKitWebProcess WebKitGPUProcess injected-bundle/libwebkit2gtkinjectedbundle.so; do
  for d in /usr/lib/x86_64-linux-gnu /usr/lib64 /usr/lib /usr/libexec; do
    if [ -e "$d/webkit2gtk-4.1/$f" ]; then install -D -m 0755 "$d/webkit2gtk-4.1/$f" "$appdir$d/webkit2gtk-4.1/$f"; fi
  done
done
[ -e "$appdir/usr/lib/x86_64-linux-gnu/webkit2gtk-4.1/WebKitWebProcess" ] || fail "no WebKitWebProcess on this system"
# Tauri marks the app with the kind of package it ships in (tauri-bundler's patch_binary): DEB in the .deb,
# APP in an AppImage, as the Tauri CLI's own AppImage has it.
python3 -I - "$appdir/usr/bin/lataris-desktop" <<'EOF'
import sys
path = sys.argv[1]
data = open(path, "rb").read()
old, new = b"__TAURI_BUNDLE_TYPE_VAR_DEB", b"__TAURI_BUNDLE_TYPE_VAR_APP"
if data.count(old) != 1:
    sys.exit(f"bundle-linux: {path}: expected one {old.decode()}, found {data.count(old)}")
open(path, "wb").write(data.replace(old, new))
EOF
install -m 0755 "$LTR_APPRUN" "$appdir/AppRun"
desktop_files=("$appdir"/usr/share/applications/*.desktop)
[ ${#desktop_files[@]} = 1 ] && [ -f "${desktop_files[0]}" ] || fail "expected one .desktop file in usr/share/applications"
# The largest square icon, as Tauri picks it (PNG width and height from the IHDR chunk).
icon="$(cd "$appdir" && for p in usr/share/icons/hicolor/*/apps/*.png; do
  printf '%d %d %s\n' "0x$(od -An -tx1 -j16 -N4 "$p" | tr -d ' \n')" "0x$(od -An -tx1 -j20 -N4 "$p" | tr -d ' \n')" "$p"
done | awk '$1 == $2' | LC_ALL=C sort -k1,1n -k3 | tail -1 | cut -d' ' -f3-)"
[ -n "$icon" ] || fail "no square icon in usr/share/icons/hicolor"
cp "$appdir/$icon" "$appdir/$product.png"
ln -s "$product.png" "$appdir/.DirIcon"
ln -s "usr/share/applications/$(basename "${desktop_files[0]}")" "$appdir/$product.desktop"
# linuxdeploy and the GTK plugin beside it, as the Tauri CLI runs them: extracted rather than mounted
# (no FUSE in a container), the AppImage magic bytes cleared so desktop integration tools leave it alone.
install -m 0755 "$LTR_LINUXDEPLOY" "$tools/linuxdeploy-x86_64.AppImage"
dd if=/dev/zero bs=1 count=3 seek=8 conv=notrunc of="$tools/linuxdeploy-x86_64.AppImage" 2>/dev/null
install -m 0755 "$LTR_LINUXDEPLOY_GTK_PLUGIN" "$tools/linuxdeploy-plugin-gtk.sh"
mkdir -p "$tmp/appimage/run"
# Left out of the AppImage: libcups and the two Avahi libraries only it needs. Their one user is GTK's CUPS
# print backend, a module GTK loads only for a print dialog: it takes the system's libcups where there is
# one (every desktop Debian and Ubuntu has it), and without one GTK prints to a file. Debian 12's libcups
# needs glibc 2.36 (arc4random); without it the newest glibc any file needs is 2.35 (WebKitGTK, cairo), so
# the AppImage starts on Ubuntu 22.04 (verify-bundle.mjs holds it there). An environment variable, not
# --exclude-library: the GTK plugin runs linuxdeploy again with its own arguments, and that run deploys the
# print backends and their libraries; it inherits the environment. Patterns separated by ";".
appimage_excluded='libcups.so*;libavahi-client.so*;libavahi-common.so*'
# Carried although linuxdeploy's own excludelist leaves it to the system: libasound.so.2 (ALSA), which
# WebKitGTK's speech library libflite needs. The excludelist leaves the sound libraries out so a bundled copy
# cannot miss the system's sound setup, not because every system has them: without it the AppImage stopped at
# start on Debian 12, Ubuntu 22.04 and 24.04 with GTK installed ("libasound.so.2: cannot open shared object
# file"). --library deploys a library whatever the excludelist says. Debian 12's needs glibc 2.34.
# Also carried although the excludelist leaves it to the system: libharfbuzz.so.0. The bundled pango (Debian
# 12's 1.50) calls three HarfBuzz functions that came with HarfBuzz 3.3 and 4.0 (hb_font_set_synthetic_slant,
# hb_ot_layout_get_baseline_with_fallback, hb_ot_layout_get_horizontal_baseline_tag_for_script); Ubuntu 22.04 has
# HarfBuzz 2.7.4, and there the AppImage stopped at start ("libpango-1.0.so.0: undefined symbol:
# hb_ot_layout_get_horizontal_baseline_tag_for_script", exit 127). Debian 12's HarfBuzz 6.0 needs glibc 2.33
# and nothing newer from FreeType than 22.04's 2.11; HarfBuzz keeps its ABI backwards compatible, so
# a system library that asks for libharfbuzz.so.0 is served by it too. The rest of the font stack stays the
# system's: run in ubuntu:22.04 with the AppImage's library path (ldd -r over every ELF file), the bundled
# pango, cairo, GTK and WebKitGTK need nothing newer from fontconfig 2.13, FreeType 2.11, FriBidi, expat or
# zlib than 22.04 has.
# verify-bundle.mjs checks that every library any ELF file asks for is carried or one the system provides.
system_library() {   # system_library NAME: the path of the build system's NAME
  local d
  for d in /usr/lib/x86_64-linux-gnu /lib/x86_64-linux-gnu /usr/lib64 /usr/lib; do
    if [ -e "$d/$1" ]; then echo "$d/$1" && return 0; fi
  done
  return 1
}
asound="$(system_library libasound.so.2)" || fail "no libasound.so.2 on this system (the pinned image has libasound2)"
harfbuzz="$(system_library libharfbuzz.so.0)" || fail "no libharfbuzz.so.0 on this system (the pinned image has libharfbuzz0b)"
if ! (cd "$tmp/appimage" && TMPDIR="$tmp/appimage/run" ARCH=x86_64 APPIMAGE_EXTRACT_AND_RUN=1 PATH="$tools:$PATH" \
  LINUXDEPLOY_EXCLUDED_LIBRARIES="$appimage_excluded" \
  "$tools/linuxdeploy-x86_64.AppImage" --appimage-extract-and-run --verbosity 1 --appdir "$appdir" \
  --library "$asound" --library "$harfbuzz" --plugin gtk \
  >"$tmp/linuxdeploy.log" 2>&1); then
  tail -40 "$tmp/linuxdeploy.log" >&2
  fail "linuxdeploy failed"
fi
grep -E '^(ERROR|WARNING)' "$tmp/linuxdeploy.log" | sed 's/^/    linuxdeploy: /' || true
mkdir -p "$appdir/$res"
cp -a "$root/$res/bin" "$root/$res/wallet-web" "$root/$res/BUILD-INFO.txt" "$appdir/$res/"
normalise "$appdir"
env -u SOURCE_DATE_EPOCH mksquashfs "$appdir" "$tmp/appimage/image.squashfs" -noappend -quiet -no-progress \
  -all-root -no-xattrs -reproducible -mkfs-time "$epoch" -all-time "$epoch" \
  -comp zstd -Xcompression-level 19 -b 1M >/dev/null
cat "$LTR_APPIMAGE_RUNTIME" "$tmp/appimage/image.squashfs" >"$out/$appimage_name"
chmod 0755 "$out/$appimage_name"
touch -d "@$epoch" "$out/$deb_name" "$out/$appimage_name"

echo "==> verify"
node "$here/verify-bundle.mjs" --deb "$out/$deb_name" --appimage "$out/$appimage_name" \
  --staged "$tauri/staged.sha256" --epoch "$epoch" --glibc-max "$RELEASE_GLIBC_MAX"
