#!/usr/bin/env bash
# Release packaging: from one commit, build every file a release ships and write them to dist/:
#   lataris-VERSION-TARGET.tar.gz    bin/ (RELEASE_BINS of scripts/release-env.sh: latarisd, lataris-cli,
#                                    ltr-miner, ltr-walletd, ltr-wallet-cli, ltr-explorer, ltr-faucet, ltr-pool);
#                                    web/walletd, web/explorer, web/faucet (the pages those programs serve
#                                    with --web-dir); web/wallet (the web wallet's browser build, served as
#                                    wallet.<domain>, once apps/wallet-web has one: RELEASE_BROWSER_WALLET);
#                                    web/website (the website's static build, base "/", its
#                                    addresses from contrib/deploy/site.env or the defaults in release-env.sh;
#                                    its documentation links point into the public repository);
#                                    README.md, SECURITY.md (and LICENSE* when the commit has one).
#                                    contrib/deploy/provision.sh installs a server from this file
#   lataris-pos-VERSION.tar.gz       the point-of-sale server and its page: `node server/dist/main.js`
#                                    (with its one run-time dependency, @ltr/sdk, in node_modules)
#   lataris-VERSION-x86_64-pc-windows-gnu.zip
#                                    the Windows programs (--in-image only): bin/ latarisd.exe, lataris-cli.exe,
#                                    ltr-walletd.exe, ltr-wallet-cli.exe (RELEASE_WINDOWS_BINS; not the miner),
#                                    web/walletd, README.md, SECURITY.md (and LICENSE*); cross-built with
#                                    MinGW-w64, every program checked to import only Windows' own DLLs
#   Lataris_DV_amd64.deb             the desktop app's Linux installers (--in-image only; DV is the desktop
#   Lataris_DV_amd64.AppImage        app's version, apps/desktop/src-tauri/tauri.conf.json), built from
#                                    the tarball above by apps/desktop/scripts/bundle-linux.sh
#   Lataris_DV_x64-setup.exe         the desktop app's Windows installer (--in-image only), built from the zip
#                                    above by apps/desktop/scripts/bundle-windows.sh
#   lataris-VERSION.cdx.json         the software bill of materials (CycloneDX 1.5: the Rust crates of the
#                                    workspace and of the desktop app for Linux and Windows, the Windows
#                                    installer's NSIS parts, the JS apps and their npm packages)
#   latest.json                      the desktop app's update notice: {"date", "version"} and, when
#                                    contrib/release-signers-next lists keys, "signers_next"
#   SHA256SUMS.wallet                the browser wallet's own sums: the SHA-256 of every file of web/wallet in the
#                                    Linux tarball (a copy of its release/SHA256SUMS, which, with
#                                    release/current.json, the wallet's service worker checks a new build
#                                    against; docs/RELEASE.md, "The browser wallet"). Left out while
#                                    apps/wallet-web has no browser build
#   SHA256SUMS                       the SHA-256 of every file above
#   SHA256SUMS.<name>.sig            with --sign KEY: an SSH signature of SHA256SUMS (namespace lataris-release)
#   SHA256SUMS.wallet.<name>.sig     with --sign KEY: the same of SHA256SUMS.wallet (namespace lataris-release)
#   latest.json.<name>.sig           with --sign KEY: an SSH signature of latest.json (namespace lataris-update)
# The macOS installers come from .github/workflows/release-desktop.yml with their own SHA256SUMS.macos
# (signed as SHA256SUMS.macos.<name>.sig); --verify checks them when they are in the directory.
#
# Usage: scripts/release.sh [--in-image] [--no-desktop] [--no-windows] [--sign KEY --signer NAME]
#                           [--dist DIR] [--work DIR] [COMMIT]
#        scripts/release.sh --wallet-only [--in-image] [--dist DIR] [--work DIR] [COMMIT]
#        scripts/release.sh --verify DIR [--signers FILE] [--min-signers N]
#
# --in-image builds in the pinned image of the commit's contrib/build-image/Dockerfile: the image is built
# (or taken from docker's cache), the commit's dependencies are fetched with network (`cargo fetch
# --locked` for the workspace and the desktop app, `pnpm fetch --frozen-lockfile`), and then the commit's
# own scripts/release.sh builds everything in one container with no network (`--network none`). This is
# how a release is made: the installers are built only this way, and only this way do two builders get
# the same bytes. Without --in-image the build runs on this machine (each step under scripts/heavy.sh),
# without the desktop installers and the Windows files. --no-desktop leaves the installers out of an
# --in-image build, --no-windows the Windows files.
# Environment for --in-image: RELEASE_JOBS (cargo jobs, default 4), RELEASE_MEMORY (the container's
# memory, default 8g), RELEASE_CACHE (downloaded crates and npm packages, kept between runs, default
# target/release-cache; it holds downloads only, never build output), RELEASE_CONTAINER_DIR (where the
# work directory is mounted in the container, default /work; the Windows files are built from a second
# mount of it at RELEASE_WINDOWS_DIR, /lataris-windows, release-env.sh) and RELEASE_HOSTNAME (default
# lataris-release); scripts/repro_release.sh changes the last two between its two builds.
# --dist and --work name the output and work directories (default dist/ and target/release-build/; both
# are emptied first).
# --wallet-only builds the browser wallet and nothing else: dist/ gets wallet/ (what the tarball carries as
# web/wallet, release/ included) and SHA256SUMS.wallet. It is the quick way to compare that part of a release
# built twice (docs/RELEASE.md, "Same bytes"); it is not a release.
#
# --verify checks a downloaded release directory: every file of SHA256SUMS (and of SHA256SUMS.macos, when
# there is one) is present with its hash, no other file is there (besides the sums files and the .sig
# files), and SHA256SUMS carries valid signatures (ssh-keygen -Y verify, namespace lataris-release) from at
# least N DISTINCT keys of the allowed-signers file (default contrib/release-signers, N = 2), as does
# SHA256SUMS.macos (SHA256SUMS.macos.*.sig) when present, and as SHA256SUMS.wallet (SHA256SUMS.wallet.*.sig),
# which must also be the release/SHA256SUMS of the tarball's web/wallet, whose files must match it.
# latest.json.*.sig, when present, must hold N valid signatures of latest.json in namespace lataris-update. Each signature is tried against each listed
# key on its own, so a key listed under two names, or one key signing twice, counts once. It fails while
# the signers file lists no key. Use a signers file from a copy of the repository you already trust, not
# one shipped with the release.
# Every byte except the signature is a function of the commit: the build reads `git archive` of it,
# never the working tree; archive dates are the commit time, owners are 0, gzip stores no name or time,
# the installers are dated and owned the same way, and the SBOM's time and serial number derive from
# the commit. Verify a release as in docs/RELEASE.md.
set -euo pipefail
# shellcheck source=scripts/release-env.sh
. "$(dirname "$0")/release-env.sh"

# release_signatures FILE NAMESPACE TMP SIG…: checks each SIG against FILE, namespace NAMESPACE, with each
# key of the array `keys` on its own (release_verify sets it), and prints a line per signature. Sets
# `signed_by` to the principals of the distinct keys that made a valid one (a key listed under two names,
# or one key signing twice, counts once).
release_signatures() {
  local file="$1" ns="$2" tmp="$3" sig line key principal good
  shift 3
  local -A good_keys=()
  for sig in "$@"; do
    good=""
    for line in "${keys[@]}"; do
      principal="${line%%[[:space:]]*}"
      principal="${principal%%,*}"
      # The key itself: the token after the key type (ssh-*, ecdsa-*, sk-*).
      key="$(awk '{ for (i = 1; i < NF; i++) if ($i ~ /^(ssh-|ecdsa-|sk-)/) { print $i " " $(i + 1); exit } }' <<<"$line")"
      [ -n "$key" ] || continue
      printf '%s\n' "$line" >"$tmp/one"
      if ssh-keygen -Y verify -f "$tmp/one" -I "$principal" -n "$ns" -s "$sig" <"$file" >/dev/null 2>&1; then
        good="$principal"
        good_keys["$key"]="$principal"
        printf '%s\n' "$key" >"$tmp/key.pub"
        break
      fi
    done
    if [ -n "$good" ]; then
      echo "  $(basename "$sig"): valid, by $good, key $(ssh-keygen -l -f "$tmp/key.pub" 2>/dev/null | cut -d' ' -f2 || echo '?')"
    else
      echo "  $(basename "$sig"): NOT a valid signature ($ns) by any key of the signers file" >&2
    fi
  done
  signed_by=("${good_keys[@]}")
}

# release_wallet_check TREE [VERSION]: TREE is the browser wallet's web/wallet. Its release/SHA256SUMS lists
# every file of TREE but itself and the signatures, each as wallet/<path> with its hash, wallet/sw.js,
# wallet/index.html and wallet/release/current.json among them (the service worker accepts exactly the first
# and the last), and no file it does not list is in TREE; release/current.json names the build's own number
# (build.json) and, as VERSION when given, the version; the regtest core is not there; release/ holds only
# SHA256SUMS, current.json and signatures. Prints the first thing wrong, and returns 1.
release_wallet_check() {
  local tree="$1" version="${2:-}" listed have f number sums
  [ -s "$tree/release/SHA256SUMS" ] || { echo "the browser wallet has no release/SHA256SUMS" >&2; return 1; }
  listed="$(sed -E 's/^[0-9a-fA-F]{64} [ *]//' "$tree/release/SHA256SUMS" | LC_ALL=C sort)"
  if grep -qv '^wallet/' <<<"$listed"; then
    echo "the browser wallet's release/SHA256SUMS names a file outside wallet/: the service worker takes wallet/sw.js only" >&2
    return 1
  fi
  listed="$(sed 's#^wallet/##' <<<"$listed")"
  sums="$(mktemp)"
  sed -E 's#^([0-9a-fA-F]{64} [ *])wallet/#\1#' "$tree/release/SHA256SUMS" >"$sums"
  (cd "$tree" && sha256sum --strict --quiet -c "$sums" >/dev/null 2>&1) || {
    rm -f "$sums"
    echo "the browser wallet's files do not match its release/SHA256SUMS" >&2
    return 1
  }
  rm -f "$sums"
  have="$(cd "$tree" && find . -mindepth 1 ! -type d ! -path ./release/SHA256SUMS ! -path './release/SHA256SUMS.*.sig' -printf '%P\n' | LC_ALL=C sort)"
  [ "$listed" = "$have" ] || {
    echo "the browser wallet's release/SHA256SUMS does not name exactly its files:" >&2
    diff <(echo "$listed") <(echo "$have") | sed 's/^/  /' >&2 || true
    return 1
  }
  for f in sw.js index.html release/current.json; do
    grep -qxF -- "$f" <<<"$listed" || { echo "the browser wallet's release/SHA256SUMS does not list wallet/$f" >&2; return 1; }
  done
  number="$(release_wallet_number "$tree")" || return 1
  release_wallet_marker "$tree" || return 1
  python3 -I - "$tree/release/current.json" "$version" "$number" <<'EOF' || return 1
import json, re, sys
try:
    doc = json.load(open(sys.argv[1]))
    v, n = doc["version"], doc["build"]
except Exception as e:
    sys.exit(f"the browser wallet's release/current.json: {e}")
if not isinstance(v, str) or not re.fullmatch(r"[0-9A-Za-z.+-]{1,40}", v):
    sys.exit(f"the browser wallet's release/current.json: '{v}' is not a version")
if sys.argv[2] and v != sys.argv[2]:
    sys.exit(f"the browser wallet's release/current.json says {v}, the release is {sys.argv[2]}")
if not isinstance(n, int) or isinstance(n, bool) or str(n) != sys.argv[3]:
    sys.exit(f"the browser wallet's release/current.json says build {n}, the service worker's own number is {sys.argv[3]}")
EOF
  have="$(cd "$tree/release" && find . -mindepth 1 -printf '%P\n' | grep -vxE 'SHA256SUMS|current.json|SHA256SUMS\.[A-Za-z0-9._-]+\.sig' || true)"
  [ -z "$have" ] || { echo "the browser wallet's release/ holds more than its sums, current.json and signatures: $have" >&2; return 1; }
}

# release_verify DIR SIGNERS MIN: exit 0 only if DIR passes every check above.
release_verify() {
  local dir="$1" signers="$2" min="$3" tmp name sig keys=() signed_by=() sums=(SHA256SUMS) s
  local sigs_main=() sigs_mac=() sigs_wallet=() sigs_latest=() listed="" extra=() report=""
  command -v ssh-keygen >/dev/null || { echo "release.sh --verify: ssh-keygen is needed" >&2; return 1; }
  [ -f "$dir/SHA256SUMS" ] || { echo "release.sh --verify: no SHA256SUMS in $dir" >&2; return 1; }
  [ -f "$signers" ] || { echo "release.sh --verify: no signers file $signers" >&2; return 1; }
  # The keys: every line that is not blank or a comment (allowed-signers format).
  mapfile -t keys < <(grep -vE '^[[:space:]]*(#|$)' "$signers" || true)
  if [ ${#keys[@]} -eq 0 ]; then
    echo "release.sh --verify: FAILED: $signers lists no keys, so no release can be verified yet" >&2
    echo "  (a maintainer adds their key first: docs/RELEASE.md, \"Keys\")" >&2
    return 1
  fi
  # SHA256SUMS, and SHA256SUMS.macos when the macOS installers are here (built on GitHub's macOS runners).
  [ ! -e "$dir/SHA256SUMS.macos" ] || sums+=(SHA256SUMS.macos)
  for s in "${sums[@]}"; do
    if [ ! -s "$dir/$s" ] || ! (cd "$dir" && sha256sum --strict -c "$s"); then
      echo "release.sh --verify: FAILED: the files do not match $s" >&2
      return 1
    fi
    listed+="$(sed -E 's/^[0-9a-fA-F]{64} [ *]//; s#^\./##' "$dir/$s")"$'\n'
  done
  # Nothing else may sit in DIR: a file no sums file names (an added install.sh, a second archive) is not
  # covered by any signature, and an OK for the directory would vouch for it.
  while IFS= read -r name; do
    case "$name" in
      SHA256SUMS | SHA256SUMS.macos | SHA256SUMS.*.sig | latest.json.*.sig) continue ;;
    esac
    grep -qxF -- "$name" <<<"$listed" || extra+=("$name")
  done < <(cd "$dir" && find . -mindepth 1 ! -type d -printf '%P\n' | LC_ALL=C sort)
  if [ ${#extra[@]} -gt 0 ]; then
    echo "release.sh --verify: FAILED: files that SHA256SUMS (or SHA256SUMS.macos) does not name (not covered by any signature):" >&2
    printf '  %s\n' "${extra[@]}" >&2
    echo "  (remove them, or verify a directory holding only the release's files)" >&2
    return 1
  fi
  # SHA256SUMS.<name>.sig signs SHA256SUMS, SHA256SUMS.macos.<name>.sig signs SHA256SUMS.macos (no signer is
  # called macos), latest.json.<name>.sig signs latest.json for the update notice (namespace lataris-update).
  for sig in "$dir"/SHA256SUMS.*.sig; do
    [ -e "$sig" ] || continue
    case "$(basename "$sig")" in
      SHA256SUMS.macos.*.sig) sigs_mac+=("$sig") ;;
      SHA256SUMS.wallet.*.sig) sigs_wallet+=("$sig") ;;
      *) sigs_main+=("$sig") ;;
    esac
  done
  for sig in "$dir"/latest.json.*.sig; do [ -e "$sig" ] && sigs_latest+=("$sig"); done
  tmp="$(mktemp -d)"
  # shellcheck disable=SC2064
  trap "rm -rf '$tmp'" RETURN
  release_signatures "$dir/SHA256SUMS" lataris-release "$tmp" ${sigs_main[@]+"${sigs_main[@]}"}
  if [ ${#signed_by[@]} -lt "$min" ]; then
    echo "release.sh --verify: FAILED: valid signatures from ${#signed_by[@]} distinct key(s); $min required" >&2
    return 1
  fi
  report="files match SHA256SUMS, signed by ${#signed_by[@]} distinct keys (${signed_by[*]})"
  if [ -e "$dir/SHA256SUMS.macos" ]; then
    release_signatures "$dir/SHA256SUMS.macos" lataris-release "$tmp" ${sigs_mac[@]+"${sigs_mac[@]}"}
    if [ ${#signed_by[@]} -lt "$min" ]; then
      echo "release.sh --verify: FAILED: SHA256SUMS.macos: valid signatures from ${#signed_by[@]} distinct key(s); $min required" >&2
      return 1
    fi
    report+="; files match SHA256SUMS.macos, signed by ${#signed_by[@]} distinct keys (${signed_by[*]})"
  elif [ ${#sigs_mac[@]} -gt 0 ]; then
    echo "release.sh --verify: FAILED: SHA256SUMS.macos signatures without a SHA256SUMS.macos" >&2
    return 1
  fi
  # SHA256SUMS.wallet (a file of the release, so SHA256SUMS holds its hash) is signed on its own: it is the
  # release/SHA256SUMS the browser wallet's service worker reads, and it must be the tarball's.
  if [ -e "$dir/SHA256SUMS.wallet" ]; then
    release_signatures "$dir/SHA256SUMS.wallet" lataris-release "$tmp" ${sigs_wallet[@]+"${sigs_wallet[@]}"}
    if [ ${#signed_by[@]} -lt "$min" ]; then
      echo "release.sh --verify: FAILED: SHA256SUMS.wallet: valid signatures from ${#signed_by[@]} distinct key(s); $min required" >&2
      return 1
    fi
    report+="; SHA256SUMS.wallet (the browser wallet's files): signed by ${#signed_by[@]} distinct keys (${signed_by[*]})"
    local tars=() top
    mapfile -t tars < <(cd "$dir" && ls -1 lataris-*-unknown-linux-gnu.tar.gz 2>/dev/null || true)
    if [ ${#tars[@]} -ne 1 ]; then
      echo "release.sh --verify: FAILED: SHA256SUMS.wallet without exactly one lataris-*-unknown-linux-gnu.tar.gz to hold it (found ${#tars[@]})" >&2
      return 1
    fi
    top="${tars[0]%.tar.gz}"
    mkdir "$tmp/wallet"
    tar -xzf "$dir/${tars[0]}" -C "$tmp/wallet" --strip-components=3 --wildcards "$top/web/wallet/*" 2>/dev/null || true
    [ -f "$tmp/wallet/release/SHA256SUMS" ] || { echo "release.sh --verify: FAILED: ${tars[0]} has no web/wallet/release/SHA256SUMS" >&2; return 1; }
    cmp -s "$tmp/wallet/release/SHA256SUMS" "$dir/SHA256SUMS.wallet" || {
      echo "release.sh --verify: FAILED: SHA256SUMS.wallet is not the tarball's web/wallet/release/SHA256SUMS" >&2
      return 1
    }
    release_wallet_check "$tmp/wallet" "$(sed -E 's/^lataris-(.*)-[^-]+-unknown-linux-gnu\.tar\.gz$/\1/' <<<"${tars[0]}")" ||
      { echo "release.sh --verify: FAILED: ${tars[0]}'s web/wallet" >&2; return 1; }
    report+="; its tarball's web/wallet matches it"
  elif [ ${#sigs_wallet[@]} -gt 0 ]; then
    echo "release.sh --verify: FAILED: SHA256SUMS.wallet signatures without a SHA256SUMS.wallet" >&2
    return 1
  fi
  if [ ${#sigs_latest[@]} -gt 0 ]; then
    [ -f "$dir/latest.json" ] || { echo "release.sh --verify: FAILED: latest.json signatures without a latest.json" >&2; return 1; }
    release_signatures "$dir/latest.json" lataris-update "$tmp" "${sigs_latest[@]}"
    if [ ${#signed_by[@]} -lt "$min" ]; then
      echo "release.sh --verify: FAILED: latest.json: valid signatures from ${#signed_by[@]} distinct key(s); $min required" >&2
      return 1
    fi
    report+="; latest.json: signed by ${#signed_by[@]} distinct keys for the update notice"
  fi
  echo "release.sh --verify: OK: $report"
}

if [ "${1:-}" = "--verify" ]; then
  [ -n "${2:-}" ] || { echo "usage: scripts/release.sh --verify DIR [--signers FILE] [--min-signers N]" >&2; exit 2; }
  vdir="$(cd "$2" && pwd)"
  shift 2
  vsigners="$(cd "$(dirname "$0")/.." && pwd)/contrib/release-signers" vmin=2
  while [ $# -gt 0 ]; do
    case "$1" in
      --signers) vsigners="$(cd "$(dirname "$2")" && pwd)/$(basename "$2")"; shift 2 ;;
      --min-signers) vmin="$2"; shift 2 ;;
      *) echo "release.sh --verify: unknown argument $1" >&2; exit 2 ;;
    esac
  done
  case "$vmin" in ''|*[!0-9]*|0) echo "release.sh --verify: --min-signers needs a number of at least 1" >&2; exit 2 ;; esac
  echo "==> verifying $vdir against $vsigners (at least $vmin distinct keys)"
  release_verify "$vdir" "$vsigners" "$vmin"
  exit $?
fi

# ---- the build -------------------------------------------------------------------------------------

# run_heavy LABEL COMMAND…: on this machine through scripts/heavy.sh (one heavy job at a time); in the build container directly, because the whole container already runs under heavy.sh.
run_heavy() {
  local label="$1"
  shift
  if [ -n "${RELEASE_HEAVY:-}" ]; then
    HEAVY_LABEL="$label" "$RELEASE_HEAVY" "$@"
  else
    "$@"
  fi
}

# wallet_stage DIR VERSION SUMS: write the release files of the browser build staged in DIR
# (release_wallet_files), check them (release_wallet_check), and copy its release/SHA256SUMS to SUMS.
wallet_stage() {
  release_wallet_files "$1" "$2"
  release_wallet_check "$1" "$2"
  cp "$1/release/SHA256SUMS" "$3"
  sed 's/^/    /' "$1/release/SHA256SUMS" | grep -E ' wallet/(sw\.js|index\.html|release/current\.json)$' || true
}

# build_wallet_only SRC WORK DIST EPOCH VERSION: --wallet-only: the browser wallet of the tree SRC, built as
# build_all builds it, into DIST/wallet (with its release/) and DIST/SHA256SUMS.wallet.
build_wallet_only() {
  local src="$1" work="$2" dist="$3" epoch="$4" version="$5"
  local pnpm_opts=(--frozen-lockfile --offline) wasm_pkg="$work/wallet-wasm/pkg"
  export SOURCE_DATE_EPOCH="$epoch"
  [ -z "${RELEASE_PNPM_STORE:-}" ] || pnpm_opts+=(--store-dir "$RELEASE_PNPM_STORE")
  release_browser_wallet_wanted "$src" || { echo "release.sh --wallet-only: apps/wallet-web has no browser build in this commit" >&2; return 1; }
  mkdir -p "$dist"
  echo "==> the browser wallet's core (wasm32): scripts/build-wallet-wasm.sh"
  run_heavy release-wasm bash -c "$(declare -f release_remap_check release_build_wasm); release_build_wasm '$src' '$work/target-wasm' '$wasm_pkg'"
  echo "==> the browser wallet (VITE_WALLET_BACKEND=browser)"
  run_heavy release-web bash -c "set -euo pipefail; cd '$src'
    pnpm install ${pnpm_opts[*]}
    pnpm -r --filter '@ltr/wallet-web^...' --if-present run build
    (cd apps/wallet-web && env -u LTR_WALLET_TEST_CORE VITE_WALLET_BACKEND=browser LTR_WALLET_WASM_DIR='$wasm_pkg' pnpm run build)"
  [ -f "$src/${RELEASE_BROWSER_WALLET#*:}/index.html" ] || { echo "release.sh: ${RELEASE_BROWSER_WALLET#*:}/index.html was not built" >&2; return 1; }
  cp -R "$src/${RELEASE_BROWSER_WALLET#*:}" "$dist/${RELEASE_BROWSER_WALLET%%:*}"
  wallet_stage "$dist/${RELEASE_BROWSER_WALLET%%:*}" "$version" "$dist/SHA256SUMS.wallet"
}

# build_all SRC WORK DIST REV EPOCH VERSION DESKTOP WINDOWS: build every file of a release of the tree SRC
# (the `git archive` of REV) into DIST, with WORK for the build; DESKTOP=1 adds the desktop installers,
# WINDOWS=1 the Windows files (the program zip, and with DESKTOP=1 the installer).
build_all() {
  local src="$1" work="$2" dist="$3" rev="$4" epoch="$5" version="$6" desktop="$7" windows="$8"
  local triple name stage site_env site_args w f imports want have line wname="" sbom_windows=()
  local pnpm_opts=(--frozen-lockfile --offline)
  triple="$(rustc -vV | sed -n 's/^host: //p')"
  name="lataris-$version-$triple"
  stage="$work/stage"
  export SOURCE_DATE_EPOCH="$epoch"
  [ -z "${RELEASE_PNPM_STORE:-}" ] || pnpm_opts+=(--store-dir "$RELEASE_PNPM_STORE")
  site_env="$(release_site_env "$src/contrib/deploy/site.env")"
  site_args="$(release_website_env "$site_env")"
  mkdir -p "$stage" "$dist"
  echo "==> commit $rev, version $version, $triple, SOURCE_DATE_EPOCH $epoch"
  echo "    addresses ($([ -f "$src/contrib/deploy/site.env" ] && echo "from contrib/deploy/site.env" || echo "defaults: no contrib/deploy/site.env")): $(tr '\n' ' ' <<<"$site_env")"

  echo "==> binaries: ${RELEASE_BINS[*]}"
  run_heavy release-bins bash -c "$(declare -f release_remap_check release_build); release_build '$src' '$work/target'"

  local browser=0 wasm_pkg="$work/wallet-wasm/pkg"
  if release_browser_wallet_wanted "$src"; then browser=1; fi
  if [ "$browser" = 1 ]; then
    echo "==> the browser wallet's core (wasm32): scripts/build-wallet-wasm.sh"
    run_heavy release-wasm bash -c "$(declare -f release_remap_check release_build_wasm); release_build_wasm '$src' '$work/target-wasm' '$wasm_pkg'"
  fi
  echo "==> web apps, website, point of sale$([ "$browser" = 0 ] || echo ", the web wallet's browser build")"
  # The SDK first: the point-of-sale server and the apps import its dist. The website on its own, with
  # its base and links. The web wallet's browser build after its ltr-walletd build, into dist-browser/, with
  # the wallet core built above.
  run_heavy release-web bash -c "set -euo pipefail; cd '$src'
    pnpm install ${pnpm_opts[*]}
    pnpm -r --filter './packages/*' --if-present run build
    pnpm -r --filter './apps/*' --filter '!./apps/website' --if-present run build
    (cd apps/website && env $site_args pnpm run build)
    if [ '$browser' = 1 ]; then (cd apps/wallet-web && env -u LTR_WALLET_TEST_CORE VITE_WALLET_BACKEND=browser LTR_WALLET_WASM_DIR='$wasm_pkg' pnpm run build); fi"

  echo "==> $name.tar.gz"
  mkdir -p "$stage/$name/bin" "$stage/$name/web"
  for f in "${RELEASE_BINS[@]}"; do install -m 0755 "$work/target/release/$f" "$stage/$name/bin/$f"; done
  for w in "${RELEASE_WEB[@]}"; do
    [ -f "$src/${w#*:}/dist/index.html" ] || { echo "release.sh: ${w#*:}/dist/index.html was not built" >&2; return 1; }
    cp -R "$src/${w#*:}/dist" "$stage/$name/web/${w%%:*}"
  done
  if [ "$browser" = 1 ]; then
    [ -f "$src/${RELEASE_BROWSER_WALLET#*:}/index.html" ] || {
      echo "release.sh: the web wallet's browser build is missing: apps/wallet-web reads VITE_WALLET_BACKEND, but" >&2
      echo "  VITE_WALLET_BACKEND=browser pnpm run build wrote no ${RELEASE_BROWSER_WALLET#*:}/index.html (web/${RELEASE_BROWSER_WALLET%%:*}," >&2
      echo "  which contrib/deploy/provision.sh serves as wallet.<domain>)" >&2
      return 1
    }
    cp -R "$src/${RELEASE_BROWSER_WALLET#*:}" "$stage/$name/web/${RELEASE_BROWSER_WALLET%%:*}"
    echo "==> SHA256SUMS.wallet: web/${RELEASE_BROWSER_WALLET%%:*}/release/ (current.json, SHA256SUMS)"
    wallet_stage "$stage/$name/web/${RELEASE_BROWSER_WALLET%%:*}" "$version" "$dist/SHA256SUMS.wallet"
  else
    echo "release.sh: warning: apps/wallet-web has no browser build yet (nothing in it reads VITE_WALLET_BACKEND):" \
      "$name.tar.gz is released without web/${RELEASE_BROWSER_WALLET%%:*}" >&2
  fi
  cp "$src/README.md" "$src/SECURITY.md" "$stage/$name/"
  for f in "$src"/LICENSE*; do
    if [ -e "$f" ]; then cp "$f" "$stage/$name/"; fi
  done
  release_tar "$stage" "$name" "$dist/$name.tar.gz" "$epoch"

  echo "==> lataris-pos-$version.tar.gz"
  local pos="$stage/lataris-pos-$version"
  mkdir -p "$pos/server" "$pos/node_modules/@ltr/sdk"
  cp -R "$src/apps/pos/server/dist" "$pos/server/dist"
  cp -R "$src/apps/pos/dist" "$pos/dist"
  cp -R "$src/packages/sdk/dist" "$pos/node_modules/@ltr/sdk/dist"
  cp "$src/packages/sdk/package.json" "$pos/node_modules/@ltr/sdk/package.json"
  if [ -f "$src/docs/POS.md" ]; then cp "$src/docs/POS.md" "$pos/POS.md"; fi
  # The server may import node: modules and @ltr/sdk only (the page is bundled by vite): anything else
  # would be missing at run time.
  imports="$(grep -rhoE "(from|import)[[:space:]]*\(?[\"'][^\"'./][^\"']*[\"']" --include='*.js' \
      "$pos/server/dist" "$pos/node_modules/@ltr/sdk/dist" |
    sed -E "s/.*[\"']([^\"']+)[\"']\$/\1/" | grep -vE '^(node:.*|@ltr/sdk|@ltr/sdk/node)$' | LC_ALL=C sort -u || true)"
  if [ -n "$imports" ]; then
    echo "release.sh: the point-of-sale server imports packages the bundle does not carry: $imports" >&2
    return 1
  fi
  python3 -I - "$src/apps/pos/package.json" "$src/packages/sdk/package.json" "$pos/package.json" <<'EOF'
import json, sys
pos, sdk = (json.load(open(p)) for p in sys.argv[1:3])
manifest = {
    "name": pos["name"], "version": pos["version"], "private": True, "description": pos.get("description", ""),
    "type": pos["type"], "engines": sdk.get("engines", {"node": ">=22"}),
    "scripts": {"start": "node server/dist/main.js"}, "dependencies": {sdk["name"]: sdk["version"]},
}
with open(sys.argv[3], "w") as f:
    json.dump(manifest, f, indent=2)
    f.write("\n")
EOF
  release_tar "$stage" "lataris-pos-$version" "$dist/lataris-pos-$version.tar.gz" "$epoch"

  # The Windows programs and the desktop app for Windows are built from RELEASE_WINDOWS_DIR, where
  # release.sh --in-image mounts the work directory and the cache too (release-env.sh says why).
  local wdir="$RELEASE_WINDOWS_DIR"
  if [ "$windows" = 1 ] && { ! [ "$wdir" -ef "$work" ] || ! [ "$wdir/src" -ef "$src" ] ||
    ! [ "$wdir/cache/cargo" -ef "${CARGO_HOME:-$HOME/.cargo}" ]; }; then
    echo "release.sh: the Windows files are built from $wdir, which is not the work directory $work with its cache (release.sh --in-image mounts them there)" >&2
    return 1
  fi

  if [ "$windows" = 1 ]; then
    wname="lataris-$version-$RELEASE_WINDOWS_TRIPLE"
    echo "==> $wname.zip: ${RELEASE_WINDOWS_BINS[*]} (built from $wdir)"
    run_heavy release-windows env CARGO_HOME="$wdir/cache/cargo" bash -c "$(declare -p RELEASE_WINDOWS_TRIPLE RELEASE_WINDOWS_BINS)
      $(declare -f release_remap_check release_build_windows); release_build_windows '$wdir/src' '$wdir/target-windows'"
    release_windows_zip "$src" "$work/target-windows" "$stage" "$dist" "$version" "$epoch"
  fi

  if [ "$desktop" = 1 ]; then
    echo "==> desktop installers, from $name.tar.gz${wname:+ and $wname.zip}"
    # stage.mjs checks the archive against a SHA256SUMS beside it, and BUILD-INFO.txt says so.
    (cd "$dist" && sha256sum "$name.tar.gz" ${wname:+"$wname.zip"} >SHA256SUMS)
    run_heavy release-desktop bash "$src/apps/desktop/scripts/bundle-linux.sh" \
      --from-release "$dist/$name.tar.gz" --out "$dist"
    if [ "$windows" = 1 ]; then
      # pnpm records the absolute paths of the workspace it installed (above, from $src): run from $wdir it
      # would install again before `pnpm exec tauri` and the bundler's `pnpm run build`, which needs the
      # network and empties node_modules/.pnpm without it. The install above is the one to use.
      run_heavy release-desktop-windows env CARGO_HOME="$wdir/cache/cargo" pnpm_config_verify_deps_before_run=false \
        bash "$wdir/src/apps/desktop/scripts/bundle-windows.sh" --from-release "$dist/$wname.zip" --out "$dist"
      # The installer's parts that are not crates, for the SBOM: NSIS's stub and plugins (Debian's
      # nsis-common) and tauri's NSIS plugin (the image's copy, the x86-unicode DLL the installer carries).
      sbom_windows=(--windows "$(dpkg-query -W -f '${Version}' nsis-common)" "$LATARIS_NSIS_TAURI_UTILS_VERSION"
        "$LATARIS_NSIS_TAURI_UTILS_X86_UNICODE_SHA256")
    fi
  fi

  echo "==> SBOM: the workspace, the desktop app, the JS apps${wname:+; the Rust crates for Windows too}"
  run_heavy release-sbom bash -c "set -euo pipefail; cd '$src'
    cargo cyclonedx --format json --spec-version 1.5 --all-features >/dev/null
    (cd apps/desktop/src-tauri && cargo cyclonedx --format json --spec-version 1.5 --all-features >/dev/null)
    if [ '$windows' = 1 ]; then
      w='--target $RELEASE_WINDOWS_TRIPLE --target-in-filename'
      cargo cyclonedx --format json --spec-version 1.5 --all-features \$w >/dev/null
      (cd apps/desktop/src-tauri && cargo cyclonedx --format json --spec-version 1.5 --all-features \$w >/dev/null)
    fi"
  python3 -I "$src/scripts/sbom_merge.py" "$src" "$rev" "$epoch" "$version" ${sbom_windows[@]+"${sbom_windows[@]}"} \
    >"$dist/lataris-$version.cdx.json"

  echo "==> latest.json"
  release_latest_json "$src" "$epoch" "$version" >"$dist/latest.json"
  sed 's/^/    /' "$dist/latest.json"

  # Exactly the expected files, then their hashes.
  want="$(release_artifacts "$src" "$version" "$triple" "$desktop" "$windows")"
  have="$(cd "$dist" && find . -maxdepth 1 ! -name . ! -name SHA256SUMS -printf '%P\n' | LC_ALL=C sort)"
  if [ "$want" != "$have" ]; then
    echo "release.sh: $dist does not hold exactly the release's files" >&2
    diff <(echo "$want") <(echo "$have") | sed 's/^/  /' >&2 || true
    return 1
  fi
  (cd "$dist" && xargs -d '\n' sha256sum <<<"$have" >SHA256SUMS)
}

# ---- in the container (scripts/release.sh --in-image starts this) --------------------------------------
if [ "${1:-}" = "--in-container" ]; then
  [ -n "${2:-}" ] || { echo "usage: scripts/release.sh --in-container DIR" >&2; exit 2; }
  cdir="$2"
  cd "$(dirname "$0")/.."
  # release.env is written by the --in-image caller; read, not run.
  declare -A renv=()
  while IFS='=' read -r k v; do renv["$k"]="$v"; done <"$cdir/release.env"
  for k in REV EPOCH VERSION DESKTOP WINDOWS; do
    [ -n "${renv[$k]:-}" ] || { echo "release.sh --in-container: $k missing from $cdir/release.env" >&2; exit 2; }
  done
  echo "==> in $(sed -n 's/^PRETTY_NAME=//p' /etc/os-release 2>/dev/null | tr -d '"'), as $(id -u):$(id -g), host $(hostname)"
  rustc -vV | sed -n 's/^\(rustc\|LLVM\)/  &/p'
  echo "  node $(node --version), pnpm $(pnpm --version), $(cc --version | sed -n 1p)"
  if [ "${renv[WALLET_ONLY]:-0}" = 1 ]; then
    build_wallet_only "$PWD" "$cdir" "$cdir/dist" "${renv[EPOCH]}" "${renv[VERSION]}"
  else
    build_all "$PWD" "$cdir" "$cdir/dist" "${renv[REV]}" "${renv[EPOCH]}" "${renv[VERSION]}" "${renv[DESKTOP]}" "${renv[WINDOWS]}"
  fi
  echo "==> done: $cdir/dist"
  exit 0
fi

caller="$PWD"
cd "$(dirname "$0")/.."
ROOT="$PWD"
# shellcheck source=scripts/env.sh
. scripts/env.sh

usage() {
  echo "usage: scripts/release.sh [--in-image] [--no-desktop] [--no-windows] [--sign KEY --signer NAME] [--dist DIR] [--work DIR] [COMMIT]" >&2
  echo "       scripts/release.sh --wallet-only [--in-image] [--dist DIR] [--work DIR] [COMMIT]" >&2
  echo "       scripts/release.sh --verify DIR [--signers FILE] [--min-signers N]" >&2
  exit 2
}
abs() { case "$1" in /*) echo "$1" ;; *) echo "$caller/$1" ;; esac; }

key="" signer="" in_image=0 desktop=1 windows=1 wallet_only=0 dist="$ROOT/dist" work="$ROOT/target/release-build" commit=""
while [ $# -gt 0 ]; do
  case "$1" in
    --sign | --signer | --dist | --work)
      [ $# -ge 2 ] && [ -n "$2" ] || { echo "release.sh: $1 needs a value" >&2; usage; }
      case "$1" in
        --sign) key="$(abs "$2")" ;;
        --signer) signer="$2" ;;
        --dist) dist="$(abs "$2")" ;;
        --work) work="$(abs "$2")" ;;
      esac
      shift 2 ;;
    --in-image) in_image=1; shift ;;
    --no-desktop) desktop=0; shift ;;
    --no-windows) windows=0; shift ;;
    --wallet-only) wallet_only=1; shift ;;
    -*) echo "release.sh: unknown option $1" >&2; usage ;;
    *)
      [ -z "$commit" ] || { echo "release.sh: one commit at most" >&2; usage; }
      commit="$1"; shift ;;
  esac
done
[ -z "$key" ] || [ -n "$signer" ] || { echo "release.sh: --sign needs --signer NAME" >&2; exit 2; }
case "$signer" in *[!A-Za-z0-9._-]*) echo "release.sh: --signer may hold letters, digits, '.', '_' and '-' only" >&2; exit 2 ;; esac
# SHA256SUMS.macos.<name>.sig signs the macOS sums: a signer called macos would make SHA256SUMS.macos.sig
# names ambiguous; the same for SHA256SUMS.wallet (the browser wallet's sums).
[ "$signer" != macos ] || { echo "release.sh: a signer may not be called macos (SHA256SUMS.macos is the macOS sums file)" >&2; exit 2; }
[ "$signer" != wallet ] || { echo "release.sh: a signer may not be called wallet (SHA256SUMS.wallet is the browser wallet's sums file)" >&2; exit 2; }
[ -z "$key" ] || [ "$wallet_only" = 0 ] || { echo "release.sh: --wallet-only is not a release: nothing to sign" >&2; exit 2; }
for d in "$dist" "$work"; do
  case "$(realpath -m "$d")" in
    / | "$HOME" | "$ROOT" | "$(realpath -m "$HOME")") echo "release.sh: refusing to empty $d" >&2; exit 2 ;;
  esac
done
if [ "$wallet_only" = 1 ]; then desktop=0 windows=0; fi
if [ "$in_image" = 0 ] && { [ "$desktop" = 1 ] || [ "$windows" = 1 ]; }; then
  echo "release.sh: a build on this machine leaves out the desktop installers and the Windows files (they are built in the pinned image: --in-image)" >&2
  desktop=0 windows=0
fi

rev="$(git rev-parse "${commit:-HEAD}^{commit}")"
epoch="$(release_epoch "$rev")"
version="$(git show "$rev:Cargo.toml" | sed -n 's/^version = "\(.*\)"/\1/p' | head -1)"
[ -n "$version" ] || { echo "release.sh: no version in Cargo.toml of $rev" >&2; exit 2; }

containers=()
cleanup() {
  local c
  for c in "${containers[@]}"; do docker rm -f "$c" >/dev/null 2>&1 || true; done
}
trap cleanup EXIT

if [ "$in_image" = 1 ]; then
  cdir="${RELEASE_CONTAINER_DIR:-/work}"
  case "$cdir" in /*) ;; *) echo "release.sh: RELEASE_CONTAINER_DIR must be absolute" >&2; exit 2 ;; esac
  # The work directory is mounted at RELEASE_WINDOWS_DIR too, for the Windows files: the two may not overlap.
  case "${cdir%/}/" in "$RELEASE_WINDOWS_DIR/"*) cdir_overlap=1 ;; *) cdir_overlap=0 ;; esac
  case "$RELEASE_WINDOWS_DIR/" in "${cdir%/}/"*) cdir_overlap=1 ;; esac
  [ "$cdir_overlap" = 0 ] || {
    echo "release.sh: RELEASE_CONTAINER_DIR ($cdir) may not be $RELEASE_WINDOWS_DIR or hold it or lie in it (where the Windows files are built from)" >&2
    exit 2
  }
  command -v docker >/dev/null || { echo "release.sh --in-image: docker is needed" >&2; exit 2; }
  dockerfile=contrib/build-image/Dockerfile
  git cat-file -e "$rev:$dockerfile" 2>/dev/null || {
    echo "release.sh --in-image: ${rev:0:12} has no $dockerfile (the image is defined by the commit)" >&2
    exit 2
  }
  toolchain="$(git show "$rev:rust-toolchain.toml" | sed -n 's/^channel *= *"\(.*\)"/\1/p')"
  image_toolchain="$(git show "$rev:$dockerfile" | sed -n 's/^\(ENV\)\{0,1\} *LATARIS_RUST_TOOLCHAIN=\([^ ]*\).*/\2/p')"
  if [ -z "$toolchain" ] || [ "$image_toolchain" != "$toolchain" ]; then
    echo "release.sh --in-image: $dockerfile installs Rust '$image_toolchain' but rust-toolchain.toml says '$toolchain'" >&2
    exit 2
  fi
  cache="$(abs "${RELEASE_CACHE:-$ROOT/target/release-cache}")"
  jobs="${RELEASE_JOBS:-4}" memory="${RELEASE_MEMORY:-8g}" hostname="${RELEASE_HOSTNAME:-lataris-release}"
  release_remap_check "$cdir" "$cdir/cache/cargo" || exit 2
  tag="lataris-build-image:${rev:0:12}"
  rm -rf "$work"
  mkdir -p "$work/src" "$work/image" "$work/logs" "$work/home" "$work/cache" "$cache/cargo" "$cache/pnpm-store"
  git archive "$rev" | tar -x -C "$work/src"
  git show "$rev:$dockerfile" >"$work/image/Dockerfile"
  printf 'REV=%s\nEPOCH=%s\nVERSION=%s\nDESKTOP=%s\nWINDOWS=%s\nWALLET_ONLY=%s\n' "$rev" "$epoch" "$version" "$desktop" "$windows" "$wallet_only" >"$work/release.env"

  echo "==> image $tag (from $dockerfile of ${rev:0:12}); log: $work/logs/image.log"
  HEAVY_LABEL=release-image scripts/heavy.sh docker build -q -t "$tag" "$work/image" >"$work/logs/image.log" 2>&1 || {
    echo "release.sh --in-image: building the image failed: $work/logs/image.log" >&2
    tail -20 "$work/logs/image.log" >&2
    exit 1
  }
  # What two builders compare besides the release itself (contrib/build-image/README.md).
  { echo "image $tag, id $(docker image inspect -f '{{.Id}}' "$tag")"
    docker run --rm --network none "$tag" bash -c \
      'cd /usr/share/lataris-build-image && sha256sum packages.txt toolchain.txt tools.txt'
  } | tee "$work/logs/image.txt"
  # The build runs as the caller's user ID, which the image's /etc/passwd does not know; Node asks for it.
  printf 'root:x:0:0:root:/root:/bin/bash\nbuilder:x:%s:%s:builder:%s:/bin/bash\n' \
    "$(id -u)" "$(id -g)" "$cdir/home" >"$work/passwd"
  printf 'root:x:0:\nbuilder:x:%s:\n' "$(id -g)" >"$work/group"
  opts=(--rm --init --user "$(id -u):$(id -g)" --hostname "$hostname"
        -e HOME="$cdir/home" -e CARGO_HOME="$cdir/cache/cargo" -e RELEASE_PNPM_STORE="$cdir/cache/pnpm-store"
        -e XDG_CACHE_HOME="$cdir/xdg-cache" -v "$work:$cdir" -v "$cache:$cdir/cache"
        -v "$work:$RELEASE_WINDOWS_DIR" -v "$cache:$RELEASE_WINDOWS_DIR/cache"
        -v "$work/passwd:/etc/passwd:ro" -v "$work/group:/etc/group:ro")
  echo "==> fetch (network): cargo fetch --locked (workspace, desktop app), pnpm fetch --frozen-lockfile; log: $work/logs/fetch.log"
  containers+=("lataris-release-$$-fetch")
  HEAVY_LABEL=release-fetch scripts/heavy.sh docker run "${opts[@]}" --name "lataris-release-$$-fetch" \
    -e CARGO_NET_OFFLINE=false "$tag" bash -c 'set -euo pipefail; cd "$1/src"
      cargo fetch --locked
      cargo fetch --locked --manifest-path apps/desktop/src-tauri/Cargo.toml
      pnpm fetch --frozen-lockfile --store-dir "$RELEASE_PNPM_STORE"' bash "$cdir" >"$work/logs/fetch.log" 2>&1 || {
    echo "release.sh --in-image: fetching the dependencies failed: $work/logs/fetch.log" >&2
    tail -20 "$work/logs/fetch.log" >&2
    exit 1
  }
  echo "==> build (no network, $jobs jobs, $memory) in $tag; log: $work/logs/build.log"
  containers+=("lataris-release-$$-build")
  status=0
  HEAVY_LABEL=release-build scripts/heavy.sh docker run "${opts[@]}" --name "lataris-release-$$-build" \
    --network none --memory "$memory" -e CARGO_BUILD_JOBS="$jobs" "$tag" \
    bash "$cdir/src/scripts/release.sh" --in-container "$cdir" >"$work/logs/build.log" 2>&1 || status=$?
  if [ "$status" != 0 ]; then
    echo "release.sh --in-image: the build failed (exit $status): $work/logs/build.log" >&2
    tail -30 "$work/logs/build.log" >&2
    exit 1
  fi
  rm -rf "$dist"
  mkdir -p "$dist"
  cp -R "$work/dist/." "$dist/"
else
  src="$work/src"
  rm -rf "$work" "$dist"
  mkdir -p "$src" "$dist"
  git archive "$rev" | tar -x -C "$src"
  if [ "$wallet_only" = 1 ]; then
    RELEASE_HEAVY="$ROOT/scripts/heavy.sh" build_wallet_only "$src" "$work" "$dist" "$epoch" "$version"
  else
    RELEASE_HEAVY="$ROOT/scripts/heavy.sh" build_all "$src" "$work" "$dist" "$rev" "$epoch" "$version" 0 0
  fi
fi

if [ -n "$key" ]; then
  ssh-keygen -Y sign -q -f "$key" -n lataris-release "$dist/SHA256SUMS"
  mv "$dist/SHA256SUMS.sig" "$dist/SHA256SUMS.$signer.sig"
  if [ -e "$dist/SHA256SUMS.wallet" ]; then
    ssh-keygen -Y sign -q -f "$key" -n lataris-release "$dist/SHA256SUMS.wallet"
    mv "$dist/SHA256SUMS.wallet.sig" "$dist/SHA256SUMS.wallet.$signer.sig"
  fi
  ssh-keygen -Y sign -q -f "$key" -n lataris-update "$dist/latest.json"
  mv "$dist/latest.json.sig" "$dist/latest.json.$signer.sig"
fi
echo "==> $dist"
if [ "$wallet_only" = 1 ]; then (cd "$dist" && cat SHA256SUMS.wallet && ls -la); else (cd "$dist" && cat SHA256SUMS && ls -la); fi
