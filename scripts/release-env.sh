# Sourced by scripts/repro.sh, scripts/repro_containers.sh, scripts/release.sh and
# apps/desktop/scripts/bundle-linux.sh: one definition of what a release holds and how it is built.
#
# A release binary must not depend on where it was built. The only path-dependent bytes are the
# file names in panic messages and debug information, so the source directory and the cargo home are
# remapped to fixed names: for rustc through RUSTFLAGS, and for the C compiler through CFLAGS, because
# build scripts compile C (ring compiles its C and assembly with -g3, and the cc crate does not pass
# RUSTFLAGS' --remap-path-prefix on to the C compiler). Everything else (toolchain 1.100.1 from
# rust-toolchain.toml, Cargo.lock, the release profile) is already pinned. The Windows programs need two
# things more (release_build_windows, RELEASE_WINDOWS_DIR).

# The programs a release ships (bin/ of lataris-VERSION-TARGET.tar.gz): every binary of the workspace
# (scripts/release_test.sh checks that against `cargo metadata`).
RELEASE_BINS=(latarisd lataris-cli ltr-miner ltr-walletd ltr-wallet-cli ltr-explorer ltr-faucet ltr-pool ltr-maker)

# The Windows release, cross-built on Linux in the pinned image (MinGW-w64): the programs of
# lataris-VERSION-x86_64-pc-windows-gnu.zip (bin/, with web/walletd for ltr-walletd --web-dir), which the
# desktop app's Windows installer carries too. The miner is not among them: until the programs are
# code-signed, antivirus software quarantines an unsigned miner (docs/RELEASE.md). It is built in the
# same run (RELEASE_WINDOWS_MINER_BIN) and shipped as a file of its own,
# lataris-miner-VERSION-x86_64-pc-windows-gnu.zip (release_windows_miner_zip), which the desktop app
# installer knows by its SHA-256 (bundle-windows.sh --miner-zip) and accepts when the person chooses it.
RELEASE_WINDOWS_TRIPLE=x86_64-pc-windows-gnu
RELEASE_WINDOWS_BINS=(latarisd lataris-cli ltr-walletd ltr-wallet-cli)
RELEASE_WINDOWS_MINER_BIN=ltr-miner

# Where the Windows programs and the desktop app for Windows are built from in the pinned image: the same
# work directory, which release.sh --in-image mounts here as well as at RELEASE_CONTAINER_DIR, with the
# cache (cargo home) at RELEASE_WINDOWS_DIR/cache. A Windows program depends on the paths it was linked
# from, which no remapping reaches: GNU ld orders the import table by the path of each library it links
# (the crates' rlibs in the target directory among MinGW-w64's in /usr and the toolchain's), and cargo
# hashes the absolute path of a path dependency outside the workspace into its symbols (the desktop app's
# ltr-windows). Built from this one directory, the programs do not depend on where the work directory is.
RELEASE_WINDOWS_DIR=/lataris-windows

# The DLLs a Windows program of the release may import (release_pe_check): parts of Windows itself, by
# lower-case name, and the API sets (api-ms-win-*, ext-ms-win-*), which the loader maps to them. Anything
# else would have to travel with the program, and a MinGW runtime DLL (libgcc_s_seh-1.dll,
# libwinpthread-1.dll, libstdc++-6.dll) is the usual way one sneaks in. The desktop app may also import
# WebView2Loader.dll, which its installer puts beside it.
RELEASE_PE_SYSTEM_DLLS=(
  advapi32.dll bcrypt.dll bcryptprimitives.dll cfgmgr32.dll combase.dll comctl32.dll comdlg32.dll crypt32.dll
  d2d1.dll d3d11.dll dbghelp.dll dnsapi.dll dwmapi.dll dwrite.dll dxgi.dll gdi32.dll gdiplus.dll imm32.dll
  iphlpapi.dll kernel32.dll kernelbase.dll msimg32.dll msvcrt.dll mswsock.dll ncrypt.dll netapi32.dll
  ntdll.dll ole32.dll oleaut32.dll opengl32.dll powrprof.dll propsys.dll psapi.dll rpcrt4.dll secur32.dll
  setupapi.dll shcore.dll shell32.dll shlwapi.dll sspicli.dll ucrtbase.dll urlmon.dll user32.dll
  userenv.dll uxtheme.dll version.dll winhttp.dll wininet.dll winmm.dll winspool.drv ws2_32.dll
  wtsapi32.dll
)

# The web pages built by pnpm, in web/ of the same tarball (NAME:APP_DIR, from APP_DIR/dist): web/walletd,
# the web wallet as ltr-walletd serves it with --web-dir (the desktop app's copy, and a server's wallet
# service); web/explorer and web/faucet, which ltr-explorer and ltr-faucet serve; web/website, the website (a
# static file server's). contrib/deploy/provision.sh installs them from there.
RELEASE_WEB=(walletd:apps/wallet-web explorer:apps/explorer-web faucet:apps/faucet-web website:apps/website)

# The web wallet's browser builds in web/ of the same tarball (NAME:NETWORK:DIR), one per network: web/wallet,
# main's (VITE_WALLET_NETWORK=main into dist-browser-main/, served as wallet.<domain>), and web/wallet-testnet,
# the testnet's (into dist-browser/, served as testnet-wallet.<domain>); provision.sh links the one of the network
# it deploys as /srv/lataris/wallet. Each is apps/wallet-web built with VITE_WALLET_BACKEND=browser, once
# apps/wallet-web knows that variable (release_browser_wallet_wanted), from that network's wallet core
# (release_build_wasm), and carries release/current.json and release/SHA256SUMS (release_wallet_files, names
# under NAME/), which the build's pinned service worker reads (docs/RELEASE.md, "The browser wallet"). The
# release's SHA256SUMS.NAME is a copy of each one's release/SHA256SUMS, signed on its own.
RELEASE_BROWSER_WALLETS=(wallet:main:apps/wallet-web/dist-browser-main wallet-testnet:testnet:apps/wallet-web/dist-browser)

# The public addresses the website is built with, when contrib/deploy/site.env does not give them
# (release_site_env): the public repository's files (where the website's documentation links point; the
# documentation lives there), the explorer, the status probe's status.json (the website's status page),
# the website.
RELEASE_SITE_DEFAULTS=(
  VITE_LTR_SOURCE_BASE=https://github.com/lataris-network/lataris/blob/main/
  VITE_LTR_EXPLORER_URL=https://explorer.lataris.com/
  VITE_LTR_STATUS_URL=https://status.lataris.com/status.json
  LTR_WEBSITE_URL=https://lataris.com/
)

# The newest glibc the Linux artifacts may need: Debian 12's, the system of contrib/build-image.
RELEASE_GLIBC_MAX=2.36

# release_remap_check SRC CARGO_HOME: refuse paths RUSTFLAGS and CFLAGS cannot carry (they are split at
# white space, so a path with a space cannot be remapped).
release_remap_check() {
  case "$1$2" in
    *[[:space:]]*)
      echo "release_build: the source directory and the cargo home must not contain white space ($1, $2)" >&2
      return 2 ;;
  esac
}

# release_build SRC TARGET_DIR: build the release binaries of the tree in SRC into TARGET_DIR.
release_build() {
  local src target cargo_home
  src="$(cd "$1" && pwd -P)"
  target="$2"
  cargo_home="${CARGO_HOME:-$HOME/.cargo}"
  release_remap_check "$src" "$cargo_home" || return 2
  (
    cd "$src"
    CARGO_TARGET_DIR="$target" \
      RUSTFLAGS="--remap-path-prefix=$src=/lataris --remap-path-prefix=$cargo_home=/cargo" \
      CFLAGS="${CFLAGS:+$CFLAGS }-ffile-prefix-map=$src=/lataris -ffile-prefix-map=$cargo_home=/cargo" \
      cargo build --release --locked --bins
  )
}

# release_pay_page_build SRC [PNPM_OPTION…]: install the packages of pnpm-lock.yaml in the tree SRC and build the pay page
# that ltr-walletd embeds (docs/PAY.md, "The page's files"). Before release_build, which with LTR_PAY_PAGE=required fails
# without it. The options are `pnpm install`'s own (--offline, --store-dir).
release_pay_page_build() {
  local src="$1"
  shift
  (cd "$src" && pnpm install --frozen-lockfile "$@" && pnpm -r --filter '@ltr/pay-page...' --if-present run build)
}

# release_pay_page_check SRC PROGRAM: exit 0 when PROGRAM, an ltr-walletd, carries the pay page built in
# SRC/apps/pay-page/dist (each file under assets/ by its hashed name; docs/PAY.md, "The page's files") and not the
# variable that lets the tests' debug builds open the pay listener without it. 1, with the reason, otherwise.
release_pay_page_check() {
  local dist="$1/apps/pay-page/dist" program="$2" names f
  [ -f "$dist/index.html" ] || { echo "release_pay_page_check: $dist holds no index.html: the pay page was not built" >&2; return 1; }
  [ -f "$program" ] || { echo "release_pay_page_check: no program $program" >&2; return 1; }
  names="$(cd "$dist" && find . -path './assets/*' -type f | sed 's|^\./||' | LC_ALL=C sort)"
  [ -n "$names" ] || { echo "release_pay_page_check: $dist has no files under assets/" >&2; return 1; }
  while IFS= read -r f; do
    LC_ALL=C grep -qaF -- "$f" "$program" || { echo "release_pay_page_check: $program does not carry the pay page's $f" >&2; return 1; }
  done <<<"$names"
  if LC_ALL=C grep -qaF -- LTR_WALLET_PAY_TEST_NO_PAGE "$program"; then
    echo "release_pay_page_check: $program is a debug build: it knows LTR_WALLET_PAY_TEST_NO_PAGE" >&2
    return 1
  fi
}

# release_browser_wallet_wanted SRC: exit 0 when the tree SRC's web wallet has a browser build to give (its
# source or vite config reads VITE_WALLET_BACKEND), 1 while it has none.
release_browser_wallet_wanted() {
  local app="$1/apps/wallet-web" f configs=()
  for f in "$app"/vite.config.*; do [ -f "$f" ] && configs+=("$f"); done
  grep -rqs -E 'VITE_WALLET_BACKEND' --include='*.ts' --include='*.tsx' --include='*.mts' --include='*.js' \
    --include='*.mjs' "$app/src" ${configs[@]+"${configs[@]}"}
}

# release_build_wasm SRC TARGET_DIR OUT_DIR [NETWORK]: the browser wallet's core (crates/ltr-wallet-web for
# wasm32, with its wasm-bindgen glue) of the tree in SRC for NETWORK (main or testnet, the default), built by
# scripts/build-wallet-wasm.sh into OUT_DIR, with the paths remapped as for the binaries (the wasm names the
# source files of its panic messages). apps/wallet-web reads OUT_DIR as LTR_WALLET_WASM_DIR.
release_build_wasm() {
  local src target out cargo_home network
  src="$(cd "$1" && pwd -P)"
  target="$2"
  out="$3"
  network="${4:-testnet}"
  cargo_home="${CARGO_HOME:-$HOME/.cargo}"
  release_remap_check "$src" "$cargo_home" || return 2
  (
    cd "$src"
    CARGO_TARGET_DIR="$target" \
      RUSTFLAGS="--remap-path-prefix=$src=/lataris --remap-path-prefix=$cargo_home=/cargo" \
      CFLAGS="${CFLAGS:+$CFLAGS }-ffile-prefix-map=$src=/lataris -ffile-prefix-map=$cargo_home=/cargo" \
      scripts/build-wallet-wasm.sh --network "$network" --out "$out"
  )
}

# release_wallet_files DIR VERSION [NAME]: the files the browser wallet's service worker checks a new build against
# (apps/wallet-web/src/sw/sw.ts, manifest.ts), written to DIR/release/ of the browser build in DIR:
#   current.json   {"build": N, "version": VERSION}: N is the build's number (build.json's "number": the
#                  commit's time, which the worker embeds and refuses to go below), VERSION what the page shows
#   SHA256SUMS     the SHA-256 of every file of DIR, current.json and sw.js among them (sha256sum format, sorted),
#                  each name the file's path in the release's web/ folder, NAME/… (NAME wallet, the default, for
#                  main's build, wallet-testnet for the testnet's): wallet/sw.js, wallet/release/current.json,
#                  wallet/assets/… The worker accepts exactly NAME/sw.js and NAME/release/current.json, and
#                  the service worker holds the SHA-384 of the rest of its build, so signing these lines signs the
#                  build and its number. Two maintainers sign it offline as SHA256SUMS.NAME (a copy of it is a
#                  file of the release), namespace lataris-release; provision.sh serves each signature as
#                  release/SHA256SUMS.<name>.sig.
# Refuses a DIR that has no sw.js or index.html, one whose build.json has no number (the build ran without
# SOURCE_DATE_EPOCH), one that holds the regtest core (the marker release_wallet_marker names), one that already
# has a release/, a file that is not a plain file, and a name that sha256sum could not write back as it is.
release_wallet_files() {
  local dir="$1" version="$2" name="${3:-wallet}" names number
  [ -f "$dir/index.html" ] && [ -f "$dir/sw.js" ] || {
    echo "release_wallet_files: $dir is not a browser build (no index.html and sw.js: the pinned service worker, apps/wallet-web/vite/pinned-sw.ts)" >&2
    return 1
  }
  [ ! -e "$dir/release" ] || { echo "release_wallet_files: $dir already has a release/" >&2; return 1; }
  [[ "$version" =~ ^[0-9A-Za-z.+-]{1,40}$ ]] || { echo "release_wallet_files: '$version' is not a version the service worker shows" >&2; return 1; }
  number="$(release_wallet_number "$dir")" || return 1
  release_wallet_marker "$dir" || return 1
  if [ -n "$(find "$dir" ! -type d ! -type f -print -quit)" ]; then
    echo "release_wallet_files: $dir holds a file that is not a plain file" >&2
    return 1
  fi
  mkdir "$dir/release"
  printf '{\n  "build": %s,\n  "version": "%s"\n}\n' "$number" "$version" >"$dir/release/current.json"
  names="$(cd "$dir" && find . -type f -printf '%P\n' | LC_ALL=C sort)"
  if grep -qvE '^[A-Za-z0-9._@+/-]+$' <<<"$names"; then
    echo "release_wallet_files: a file name in $dir holds more than letters, digits and . _ @ + - /" >&2
    rm -r "$dir/release"
    return 1
  fi
  (cd "$dir" && xargs -d '\n' sha256sum -- <<<"$names" | sed -E "s#^([0-9a-f]{64})  #\\1  $name/#") >"$dir/release/SHA256SUMS"
}

# release_wallet_number DIR: the build number of the browser build in DIR (build.json, written by
# vite/pinned-sw.ts from SOURCE_DATE_EPOCH): a whole number above 0, else an error.
release_wallet_number() {
  python3 -I - "$1/build.json" <<'EOF' || {
import json, sys
try:
    n = json.load(open(sys.argv[1]))["number"]
except Exception as e:
    sys.exit(f"{sys.argv[1]}: {e}")
if not isinstance(n, int) or isinstance(n, bool) or n < 1:
    sys.exit(f"{sys.argv[1]}: no build number (the build ran without SOURCE_DATE_EPOCH)")
print(n)
EOF
    echo "release_wallet_number: the browser build has no usable build number" >&2
    return 1
  }
}

# release_wallet_marker DIR: fails when a file of the browser build in DIR names the export only the regtest
# core has (scripts/build-wallet-wasm.sh --test-net, its test hooks): a release must never carry it.
release_wallet_marker() {
  if grep -rqF -- ltr_test_net_build "$1"; then
    echo "release_wallet_marker: $1 holds the regtest wallet core (it names ltr_test_net_build): a release carries the release core only" >&2
    return 1
  fi
}

# release_build_windows SRC TARGET_DIR: build RELEASE_WINDOWS_BINS, and RELEASE_WINDOWS_MINER_BIN, of the tree in SRC for
# RELEASE_WINDOWS_TRIPLE into TARGET_DIR/<triple>/release, with MinGW-w64. The paths are remapped as for
# Linux, and the linker writes no time stamp into the PE header (--no-insert-timestamp; it would otherwise
# write the build's time). rustc makes the import libraries of raw-dylib crates with
# scripts/release-dlltool.sh, which names them after the crate instead of a random directory (-C dlltool).
# With --target, RUSTFLAGS reach the target's crates only, not build scripts.
release_build_windows() {
  local src target cargo_home b bins=()
  src="$(cd "$1" && pwd -P)"
  target="$2"
  cargo_home="${CARGO_HOME:-$HOME/.cargo}"
  release_remap_check "$src" "$cargo_home" || return 2
  for b in "${RELEASE_WINDOWS_BINS[@]}" "$RELEASE_WINDOWS_MINER_BIN"; do bins+=(--bin "$b"); done
  (
    cd "$src"
    CARGO_TARGET_DIR="$target" \
      RUSTFLAGS="--remap-path-prefix=$src=/lataris --remap-path-prefix=$cargo_home=/cargo -C link-arg=-Wl,--no-insert-timestamp -C dlltool=$src/scripts/release-dlltool.sh" \
      CFLAGS="${CFLAGS:+$CFLAGS }-ffile-prefix-map=$src=/lataris -ffile-prefix-map=$cargo_home=/cargo" \
      cargo build --release --locked --target "$RELEASE_WINDOWS_TRIPLE" "${bins[@]}"
  )
}

# release_windows_zip SRC TARGET_DIR STAGE OUT_DIR VERSION EPOCH: OUT_DIR/lataris-VERSION-<triple>.zip from
# the programs release_build_windows wrote to TARGET_DIR, staged in STAGE: bin/ (RELEASE_WINDOWS_BINS, .exe),
# web/walletd (SRC/apps/wallet-web/dist, built before: ltr-walletd's pages), README.md, SECURITY.md,
# WINDOWS.txt (SRC/contrib/windows/WINDOWS.txt: the quick start for the programs: starting the node, where its data
# goes, the wallet, mining with the miner's zip, another data folder) and LICENSE* of SRC. The
# programs pass release_pe_check first (x86_64-w64-mingw32-objdump).
release_windows_zip() {
  local src="$1" target="$2" stage="$3" outdir="$4" version="$5" epoch="$6" name f
  name="lataris-$version-$RELEASE_WINDOWS_TRIPLE"
  [ -f "$src/apps/wallet-web/dist/index.html" ] || { echo "release_windows_zip: build the web wallet first" >&2; return 1; }
  rm -rf "${stage:?}/$name"
  mkdir -p "$stage/$name/bin" "$stage/$name/web" "$outdir"
  for f in "${RELEASE_WINDOWS_BINS[@]}"; do
    install -m 0755 "$target/$RELEASE_WINDOWS_TRIPLE/release/$f.exe" "$stage/$name/bin/$f.exe"
  done
  cp -R "$src/apps/wallet-web/dist" "$stage/$name/web/walletd"
  cp "$src/README.md" "$src/SECURITY.md" "$stage/$name/"
  [ -f "$src/contrib/windows/WINDOWS.txt" ] || { echo "release_windows_zip: $src/contrib/windows/WINDOWS.txt is missing" >&2; return 1; }
  cp "$src/contrib/windows/WINDOWS.txt" "$stage/$name/WINDOWS.txt"
  for f in "$src"/LICENSE*; do
    if [ -e "$f" ]; then cp "$f" "$stage/$name/"; fi
  done
  find "$stage/$name" -type f ! -name '*.exe' -exec chmod 0644 {} +
  echo "    the DLLs the programs import (only Windows' own may be there):"
  release_pe_check x86_64-w64-mingw32-objdump "" "$stage/$name"/bin/*.exe || return 1
  release_zip "$stage" "$name" "$outdir/$name.zip" "$epoch"
}

# release_windows_miner_zip SRC TARGET_DIR STAGE OUT_DIR VERSION EPOCH: OUT_DIR/lataris-miner-VERSION-<triple>.zip,
# the Windows miner as a file of its own: ltr-miner.exe (from TARGET_DIR, built by release_build_windows),
# README.txt (SRC/contrib/windows-miner/README.txt: what it is, the antivirus warning, how to check it,
# how to use it) and the LICENSE* files of SRC. The program passes release_pe_check as the others do.
# Neither the program zip nor the installer holds it.
release_windows_miner_zip() {
  local src="$1" target="$2" stage="$3" outdir="$4" version="$5" epoch="$6" name f
  name="lataris-miner-$version-$RELEASE_WINDOWS_TRIPLE"
  [ -f "$src/contrib/windows-miner/README.txt" ] || { echo "release_windows_miner_zip: $src/contrib/windows-miner/README.txt is missing" >&2; return 1; }
  rm -rf "${stage:?}/$name"
  mkdir -p "$stage/$name" "$outdir"
  install -m 0755 "$target/$RELEASE_WINDOWS_TRIPLE/release/$RELEASE_WINDOWS_MINER_BIN.exe" "$stage/$name/$RELEASE_WINDOWS_MINER_BIN.exe"
  cp "$src/contrib/windows-miner/README.txt" "$stage/$name/README.txt"
  for f in "$src"/LICENSE*; do
    if [ -e "$f" ]; then cp "$f" "$stage/$name/"; fi
  done
  find "$stage/$name" -type f ! -name '*.exe' -exec chmod 0644 {} +
  echo "    the DLLs the miner imports (only Windows' own may be there):"
  release_pe_check x86_64-w64-mingw32-objdump "" "$stage/$name/$RELEASE_WINDOWS_MINER_BIN.exe" || return 1
  release_zip "$stage" "$name" "$outdir/$name.zip" "$epoch"
}

# release_windows_pair_check INSTALLER MINER_ZIP: the Windows installer and the miner's zip belong together. The
# app in the installer accepts only the ltr-miner.exe whose SHA-256 it was built with (LATARIS_WINDOWS_MINER_SHA256,
# compiled into lataris-desktop.exe as text), so the SHA-256 of the zip's ltr-miner.exe must be in the installer's
# app. A release patched in place must change both together, or neither: replacing one of them leaves an app that
# refuses the published miner. Uses 7-Zip (RELEASE_7Z, default 7z) to read the app out of the installer.
release_windows_pair_check() {
  local installer="$1" zip="$2" sevenz="${RELEASE_7Z:-7z}" want tmp rc=0
  command -v "$sevenz" >/dev/null || { echo "release_windows_pair_check: $sevenz is needed (7-Zip reads the app out of the installer)" >&2; return 1; }
  want="$(python3 -I -c '
import hashlib, sys, zipfile
z = zipfile.ZipFile(sys.argv[1])
names = [n for n in z.namelist() if n.endswith("/ltr-miner.exe")]
if len(names) != 1:
    sys.exit("the miner zip must hold exactly one ltr-miner.exe, it holds: " + repr(names))
print(hashlib.sha256(z.read(names[0])).hexdigest())
' "$zip")" || return 1
  tmp="$(mktemp -d "${TMPDIR:-/tmp}/ltr-pair.XXXXXX")"
  "$sevenz" e -y -so -bso0 -bsp0 "$installer" lataris-desktop.exe >"$tmp/app.exe" 2>/dev/null || rc=$?
  if [ "$rc" != 0 ] || [ ! -s "$tmp/app.exe" ]; then
    rm -rf "$tmp"
    echo "release_windows_pair_check: cannot read lataris-desktop.exe out of $(basename "$installer")" >&2
    return 1
  fi
  if grep -qaF "$want" "$tmp/app.exe"; then
    rm -rf "$tmp"
    echo "    $(basename "$installer") accepts the ltr-miner.exe of $(basename "$zip") (SHA-256 $want)"
    return 0
  fi
  rm -rf "$tmp"
  echo "release_windows_pair_check: FAILED: the app in $(basename "$installer") was not built for the ltr-miner.exe of $(basename "$zip") (SHA-256 $want)." >&2
  echo "  The installer and the miner's zip are a pair: replace both together (docs/RELEASE.md, \"Windows\")." >&2
  return 1
}

# release_pe_check OBJDUMP EXTRA FILE…: every FILE (a Windows program or DLL of the release) imports only
# DLLs of RELEASE_PE_SYSTEM_DLLS, an API set, or EXTRA (one DLL name, "" for none), and carries no link time
# stamp. Prints each file's imports; exit 1, naming the file and the DLL, on anything else.
release_pe_check() {
  local objdump="$1" extra="$2" f base stamp dll lower bad=0 dlls unknown
  shift 2
  extra="$(tr '[:upper:]' '[:lower:]' <<<"$extra")"
  for f in "$@"; do
    base="$(basename "$f")"
    if ! stamp="$(python3 -I -c 'import struct, sys
data = open(sys.argv[1], "rb").read(4096)
if data[:2] != b"MZ": sys.exit("no MZ header")
off, = struct.unpack_from("<I", data, 0x3c)
if data[off:off + 4] != b"PE\0\0": sys.exit("no PE header")
print(struct.unpack_from("<I", data, off + 8)[0])' "$f" 2>&1)"; then
      echo "release_pe_check: $base: not a Windows program ($stamp)" >&2
      bad=1
      continue
    fi
    if [ "$stamp" != 0 ]; then
      echo "release_pe_check: $base: link time stamp $stamp in the PE header (link with -Wl,--no-insert-timestamp)" >&2
      bad=1
    fi
    dlls="$("$objdump" -p "$f" | sed -n 's/^[[:space:]]*DLL Name: *//p' | tr -d '\r' | LC_ALL=C sort -u)"
    if [ -z "$dlls" ]; then
      echo "release_pe_check: $base: $objdump -p lists no imported DLL" >&2
      bad=1
      continue
    fi
    unknown=()
    while IFS= read -r dll; do
      lower="$(tr '[:upper:]' '[:lower:]' <<<"$dll")"
      case "$lower" in api-ms-win-*.dll | ext-ms-win-*.dll) continue ;; esac
      [ -n "$extra" ] && [ "$lower" = "$extra" ] && continue
      printf '%s\n' "${RELEASE_PE_SYSTEM_DLLS[@]}" | grep -qxF -- "$lower" && continue
      unknown+=("$dll")
    done <<<"$dlls"
    if [ ${#unknown[@]} -gt 0 ]; then
      echo "release_pe_check: $base: imports ${unknown[*]}, which Windows does not provide (allowed: Windows' own DLLs${extra:+ and $extra}; release-env.sh, RELEASE_PE_SYSTEM_DLLS)" >&2
      bad=1
    else
      echo "  $base: $(tr '\n' ' ' <<<"$dlls")"
    fi
  done
  return "$bad"
}

# release_zip PARENT NAME OUT EPOCH: PARENT/NAME as a zip whose bytes depend on the files only: names
# sorted (directories as entries of their own), every date EPOCH (UTC), Unix modes 0755 for directories and
# executable files and 0644 for the rest, deflate at level 9, no extra fields. Symbolic links are refused.
release_zip() {
  python3 -I - "$1" "$2" "$3" "$4" <<'EOF'
import os, stat, sys, time, zipfile
parent, name, out, epoch = sys.argv[1], sys.argv[2], sys.argv[3], int(sys.argv[4])
date = time.gmtime(epoch)[:6]
if date[0] < 1980:
    sys.exit("release_zip: a zip cannot hold a date before 1980")
entries = []
for top, dirs, files in os.walk(os.path.join(parent, name)):
    rel = os.path.relpath(top, parent).replace(os.sep, "/")
    entries.append((rel + "/", None))
    for f in files + [d for d in dirs if os.path.islink(os.path.join(top, d))]:
        p = os.path.join(top, f)
        if os.path.islink(p) or not os.path.isfile(p):
            sys.exit(f"release_zip: {p} is not a plain file")
        entries.append((rel + "/" + f, p))
entries.sort(key=lambda e: e[0].encode())
with zipfile.ZipFile(out, "w") as z:
    for arc, path in entries:
        info = zipfile.ZipInfo(arc, date_time=date)
        info.create_system = 3
        if path is None:
            info.external_attr = ((stat.S_IFDIR | 0o755) << 16) | 0x10
            info.compress_type = zipfile.ZIP_STORED
            z.writestr(info, b"")
        else:
            mode = 0o755 if os.stat(path).st_mode & 0o111 else 0o644
            info.external_attr = (stat.S_IFREG | mode) << 16
            info.compress_type = zipfile.ZIP_DEFLATED
            with open(path, "rb") as fh:
                z.writestr(info, fh.read(), compresslevel=9)
EOF
}

# The commit time: archives take their file dates from it, never from the clock.
release_epoch() {
  git log -1 --format=%ct "${1:-HEAD}"
}

# release_site_env [FILE]: the public addresses, one NAME=VALUE per line, in the order of
# RELEASE_SITE_DEFAULTS: VITE_LTR_SOURCE_BASE (the public repository, where the website's documentation
# links point), VITE_LTR_EXPLORER_URL, VITE_LTR_STATUS_URL and LTR_WEBSITE_URL. FILE is contrib/deploy/site.env
# of the commit (the deploy kit's one settings file). For each, in order: the variable itself in FILE, else
# https://<host>/ from FILE's EXPLORER_HOST or WEBSITE_HOST (https://<STATUS_HOST>/status.json), else the
# default (VITE_LTR_SOURCE_BASE has no host of its own). The file is read, never run: only lines
# `NAME=VALUE` or `export NAME=VALUE` count (VALUE may be in '…' or "…"), other names are ignored, and a
# value that is not a plain http(s) URL or host name is refused (exit 2) rather than passed to the build.
release_site_env() {
  local file="${1:-}" line name value def host key
  local -A got=()
  local -A from_host=([VITE_LTR_EXPLORER_URL]=EXPLORER_HOST [VITE_LTR_STATUS_URL]=STATUS_HOST
    [LTR_WEBSITE_URL]=WEBSITE_HOST)
  local -A host_path=([VITE_LTR_STATUS_URL]=status.json)
  if [ -n "$file" ] && [ -f "$file" ]; then
    while IFS= read -r line || [ -n "$line" ]; do
      line="${line%$'\r'}"
      [[ "$line" =~ ^[[:space:]]*(export[[:space:]]+)?(VITE_LTR_SOURCE_BASE|VITE_LTR_EXPLORER_URL|VITE_LTR_STATUS_URL|LTR_WEBSITE_URL|EXPLORER_HOST|STATUS_HOST|WEBSITE_HOST)=(.*)$ ]] || continue
      name="${BASH_REMATCH[2]}"
      value="${BASH_REMATCH[3]}"
      value="${value%"${value##*[![:space:]]}"}"
      if [[ "$value" =~ ^\'(.*)\'$ ]] || [[ "$value" =~ ^\"(.*)\"$ ]]; then value="${BASH_REMATCH[1]}"; fi
      case "$name" in
        *_HOST)
          if ! [[ "$value" =~ ^[A-Za-z0-9]([A-Za-z0-9.-]*[A-Za-z0-9])?(:[0-9]{1,5})?$ ]]; then
            echo "release_site_env: $file: $name is not a plain host name: '$value'" >&2
            return 2
          fi ;;
        *)
          if ! [[ "$value" =~ ^https?://[A-Za-z0-9.-]+(:[0-9]{1,5})?(/[A-Za-z0-9._~%/-]*)?$ ]]; then
            echo "release_site_env: $file: $name is not a plain http(s) URL: '$value'" >&2
            return 2
          fi ;;
      esac
      got["$name"]="$value"
    done <"$file"
  fi
  for def in "${RELEASE_SITE_DEFAULTS[@]}"; do
    name="${def%%=*}"
    key="${from_host[$name]:-}" host=""
    [ -z "$key" ] || host="${got[$key]:-}"
    if [ -n "${got[$name]:-}" ]; then
      echo "$name=${got[$name]}"
    elif [ -n "$host" ]; then
      echo "$name=https://$host/${host_path[$name]:-}"
    else
      echo "$def"
    fi
  done
}

# release_website_env SITE_ENV: the environment of the website's build, on one line: its base "/" and every
# address of SITE_ENV (release_site_env's output), LTR_WEBSITE_URL included (each page's canonical address,
# sitemap.xml and robots.txt: apps/website/src/seo.ts). release_site_env has checked every value, so none
# holds white space or a shell character.
release_website_env() {
  local line out="LTR_SITE_BASE=/"
  while IFS= read -r line; do [ -z "$line" ] || out+=" $line"; done <<<"$1"
  echo "$out"
}

# release_tar PARENT NAME OUT EPOCH: PARENT/NAME as a tar.gz whose bytes depend on the files only: names
# sorted, every date EPOCH, owner and group 0, directories 0755, files 0755 or 0644 (executable or not),
# gzip without a name or time.
release_tar() {
  local parent="$1" name="$2" out="$3" epoch="$4"
  find "$parent/$name" -type d -exec chmod 0755 {} +
  find "$parent/$name" -type f -perm /111 -exec chmod 0755 {} +
  find "$parent/$name" -type f ! -perm /111 -exec chmod 0644 {} +
  tar --sort=name --mtime="@$epoch" --owner=0 --group=0 --numeric-owner --format=gnu \
    -C "$parent" -cf - "$name" | gzip -n -9 >"$out"
}

# json_field FILE KEY: one top-level string of a JSON file.
json_field() {
  python3 -I -c 'import json, sys; print(json.load(open(sys.argv[1]))[sys.argv[2]])' "$1" "$2"
}

# release_latest_json SRC EPOCH VERSION: latest.json, which the desktop app's update notice reads (on the
# website, beside its signatures latest.json.<name>.sig, namespace lataris-update): the release's version, the
# commit's date (UTC, YYYY-MM-DD) and, when SRC/contrib/release-signers-next lists keys (allowed-signers
# format), "signers_next": each next key's name and key, which the current keys vouch for by signing this
# file. Nothing else: no text and no address, so a stolen key cannot send words or links to the app.
release_latest_json() {
  python3 -I - "$1/contrib/release-signers-next" "$2" "$3" <<'EOF'
import json, os, re, sys, time
next_file, epoch, version = sys.argv[1], int(sys.argv[2]), sys.argv[3]
if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?", version):
    sys.exit(f"release_latest_json: '{version}' is not a version")
doc = {"date": time.strftime("%Y-%m-%d", time.gmtime(epoch)), "version": version}
signers = []
if os.path.exists(next_file):
    for line in open(next_file, encoding="utf-8"):
        fields = line.split()
        if not fields or fields[0].startswith("#"):
            continue
        name = fields[0].split(",")[0]
        if not re.fullmatch(r"[A-Za-z0-9._-]+", name):
            sys.exit(f"release_latest_json: {next_file}: the name '{name}' may hold letters, digits, '.', '_' and '-' only")
        key = next((f"{fields[i]} {fields[i + 1]}" for i in range(1, len(fields) - 1)
                    if re.match(r"(ssh-|ecdsa-|sk-)", fields[i])), None)
        if key is None:
            sys.exit(f"release_latest_json: {next_file}: no key on the line of {name}")
        signers.append({"key": key, "name": name})
if signers:
    doc["signers_next"] = signers
json.dump(doc, sys.stdout, indent=2, sort_keys=True)
sys.stdout.write("\n")
EOF
}

# release_desktop_name SRC: the desktop app's installers' common prefix, PRODUCT_DVERSION (the app's own
# version, apps/desktop/src-tauri/tauri.conf.json).
release_desktop_name() {
  local conf="$1/apps/desktop/src-tauri/tauri.conf.json"
  echo "$(json_field "$conf" productName)_$(json_field "$conf" version)"
}

# release_artifacts SRC VERSION TRIPLE DESKTOP WINDOWS: the names of the files a release of the tree SRC
# holds, besides SHA256SUMS, sorted. DESKTOP=1 adds the desktop installers, WINDOWS=1 the Windows files
# (the program zip, the miner's zip, and with DESKTOP=1 the installer).
release_artifacts() {
  local src="$1" version="$2" triple="$3" desktop="$4" windows="$5" app
  {
    echo "lataris-$version-$triple.tar.gz"
    echo "lataris-pos-$version.tar.gz"
    echo "lataris-$version.cdx.json"
    echo "latest.json"
    # The browser wallets' sums (release_wallet_files), which the maintainers sign for their service workers.
    if release_browser_wallet_wanted "$src"; then echo "SHA256SUMS.wallet"; echo "SHA256SUMS.wallet-testnet"; fi
    if [ "$desktop" = 1 ]; then
      app="$(release_desktop_name "$src")"
      echo "${app}_amd64.deb"
      echo "${app}_amd64.AppImage"
      [ "$windows" != 1 ] || echo "${app}_x64-setup.exe"
    fi
    [ "$windows" != 1 ] || echo "lataris-$version-$RELEASE_WINDOWS_TRIPLE.zip"
    [ "$windows" != 1 ] || echo "lataris-miner-$version-$RELEASE_WINDOWS_TRIPLE.zip"
  } | LC_ALL=C sort
}
