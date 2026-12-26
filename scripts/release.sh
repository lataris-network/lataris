#!/usr/bin/env bash
# Release packaging: from one commit, build every file a release ships and write them to dist/:
#   lataris-VERSION-TARGET.tar.gz    bin/ (RELEASE_BINS of scripts/release-env.sh: latarisd, lataris-cli,
#                                    ltr-miner, ltr-walletd, ltr-wallet-cli, ltr-explorer, ltr-faucet, ltr-pool);
#                                    web/walletd, web/explorer, web/faucet (the pages those programs serve
#                                    with --web-dir); web/wallet and web/wallet-testnet (the web wallet's
#                                    browser builds, main's served as wallet.<domain> and the testnet's as
#                                    testnet-wallet.<domain>, once apps/wallet-web has them:
#                                    RELEASE_BROWSER_WALLETS);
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
#   lataris-miner-VERSION-x86_64-pc-windows-gnu.zip
#                                    the Windows miner as a file of its own (--in-image only): ltr-miner.exe,
#                                    README.txt (contrib/windows-miner/README.txt) and LICENSE*; built in the
#                                    same run as the zip above, and not in it or in the installer, which
#                                    knows only its SHA-256 (the person chooses the downloaded file)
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
#   SHA256SUMS.wallet                the main network's browser wallet's own sums: the SHA-256 of every file of
#                                    web/wallet in the Linux tarball (a copy of its release/SHA256SUMS, which,
#                                    with release/current.json, the wallet's service worker checks a new build
#                                    against; docs/RELEASE.md, "The browser wallet"). Left out while
#                                    apps/wallet-web has no browser build
#   SHA256SUMS.wallet-testnet        the same for the testnet's browser wallet, web/wallet-testnet
#   RELEASE.txt                      what this set of files is: version, commit, date (the commit's, UTC),
#                                    patch (a number that goes up each time the release's files are assembled
#                                    again: --assemble), desktop (the commit every desktop installer is built
#                                    from) and desktop-date (its UTC day, which latest.json's date must be)
#   SHA256SUMS                       the SHA-256 of every file above, and of SHA256SUMS.macos and
#                                    SHA256SUMS.android once they are added (--assemble)
#   SHA256SUMS.<name>.sig            with --sign KEY: an SSH signature of SHA256SUMS (namespace lataris-release)
#   SHA256SUMS.wallet.<name>.sig     with --sign KEY: the same of SHA256SUMS.wallet (namespace lataris-release)
#   SHA256SUMS.wallet-testnet.<name>.sig  and of SHA256SUMS.wallet-testnet
#   latest.json.<name>.sig           with --sign KEY: an SSH signature of latest.json (namespace lataris-update)
# The macOS installers come from .github/workflows/release-desktop.yml with their own SHA256SUMS.macos
# (signed as SHA256SUMS.macos.<name>.sig); --verify checks them when they are in the directory. The Android
# APKs come from .github/workflows/release-android.yml the same way, with SHA256SUMS.android
# (SHA256SUMS.android.<name>.sig). Both come after the build: --assemble names them in SHA256SUMS, so an older
# list, validly signed on its own, cannot be put beside a newer SHA256SUMS (finding R-1).
#
# Usage: scripts/release.sh [--in-image] [--no-desktop] [--no-windows] [--sign KEY --signer NAME]
#                           [--dist DIR] [--work DIR] [COMMIT]
#        scripts/release.sh --wallet-only [--in-image] [--dist DIR] [--work DIR] [COMMIT]
#        scripts/release.sh --verify DIR [--signers FILE] [--min-signers N] [--legacy]
#        scripts/release.sh --assemble DIR [--previous FILE] [--desktop COMMIT] [COMMIT]
#        scripts/release.sh --check-windows-pair DIR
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
# --wallet-only builds the browser wallets and nothing else: dist/ gets wallet/ and wallet-testnet/ (what the
# tarball carries as web/wallet and web/wallet-testnet, release/ included), SHA256SUMS.wallet and
# SHA256SUMS.wallet-testnet. It is the quick way to compare that part of a release
# built twice (docs/RELEASE.md, "Same bytes"); it is not a release.
#
# --assemble rewrites DIR/SHA256SUMS after files were added or replaced (the macOS and Android lists come after
# the build): it names SHA256SUMS.macos and SHA256SUMS.android, when they are there, with their hashes, and
# writes RELEASE.txt (the version and date of COMMIT, default HEAD; the patch number of FILE, default
# DIR/RELEASE.txt, plus one, or 1) and names it too. The other lines stay. Signatures of the old SHA256SUMS are
# removed: it must be signed again. A build runs it on its own dist/ (patch 1) before --sign. RELEASE.txt's
# desktop is --desktop COMMIT (every desktop installer, Linux, Windows and macOS, rebuilt from it), else the
# previous one's, else COMMIT; latest.json's date must be that commit's UTC day: the desktop app announces a later
# date of its version as a corrected build, so a date no installer of every platform has would be announced for
# ever.
#
# --verify checks a downloaded release directory: every file of SHA256SUMS (and of SHA256SUMS.macos and
# SHA256SUMS.android, when there are any) is present with its hash, no other file is there (besides the sums files and the .sig
# files), and SHA256SUMS carries valid signatures (ssh-keygen -Y verify, namespace lataris-release) from at
# least N DISTINCT keys of the allowed-signers file (default contrib/release-signers, N = 2), as does
# SHA256SUMS.macos (SHA256SUMS.macos.*.sig) and SHA256SUMS.android (SHA256SUMS.android.*.sig) when present, and as
# SHA256SUMS.wallet (SHA256SUMS.wallet.*.sig) and SHA256SUMS.wallet-testnet (SHA256SUMS.wallet-testnet.*.sig), each of
# which must also be the release/SHA256SUMS of the tarball's web/wallet or web/wallet-testnet, whose files must match it.
# SHA256SUMS must name SHA256SUMS.macos and SHA256SUMS.android when they are there, and RELEASE.txt, which it
# prints; --legacy accepts, with a warning, a release assembled before these were named (0.1.1 as first published).
# latest.json's date must be RELEASE.txt's desktop-date.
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

# release_wallet_check TREE [VERSION] [NAME]: TREE is a browser wallet's web/NAME (NAME wallet, the default, or
# wallet-testnet). Its release/SHA256SUMS lists every file of TREE but itself and the signatures, each as
# NAME/<path> with its hash, NAME/sw.js, NAME/index.html and NAME/release/current.json among them (the service
# worker accepts exactly the first and the last), and no file it does not list is in TREE; release/current.json names the build's own number
# (build.json) and, as VERSION when given, the version; the regtest core is not there; release/ holds only
# SHA256SUMS, current.json and signatures. Prints the first thing wrong, and returns 1.
release_wallet_check() {
  local tree="$1" version="${2:-}" name="${3:-wallet}" listed have f number sums
  [ -s "$tree/release/SHA256SUMS" ] || { echo "the browser wallet has no release/SHA256SUMS" >&2; return 1; }
  listed="$(sed -E 's/^[0-9a-fA-F]{64} [ *]//' "$tree/release/SHA256SUMS" | LC_ALL=C sort)"
  if grep -qv "^$name/" <<<"$listed"; then
    echo "the browser wallet's release/SHA256SUMS names a file outside $name/: the service worker takes $name/sw.js only" >&2
    return 1
  fi
  listed="$(sed "s#^$name/##" <<<"$listed")"
  sums="$(mktemp)"
  sed -E "s#^([0-9a-fA-F]{64} [ *])$name/#\\1#" "$tree/release/SHA256SUMS" >"$sums"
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
    grep -qxF -- "$f" <<<"$listed" || { echo "the browser wallet's release/SHA256SUMS does not list $name/$f" >&2; return 1; }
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
  local dir="$1" signers="$2" min="$3" legacy="${4:-0}" tmp name sig keys=() signed_by=() sums=(SHA256SUMS) s
  local sigs_main=() sigs_mac=() sigs_android=() sigs_wallet=() sigs_wallet_testnet=() sigs_latest=() listed="" extra=() report="" wname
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
  # SHA256SUMS.android when the Android APKs are here (built by release-android.yml).
  [ ! -e "$dir/SHA256SUMS.android" ] || sums+=(SHA256SUMS.android)
  # The lists added after the build, and RELEASE.txt, are named in SHA256SUMS (release_assemble): a list signed
  # on its own but not named, or named with another hash, may be an older one put beside this SHA256SUMS.
  local named warned=()
  for s in SHA256SUMS.macos SHA256SUMS.android RELEASE.txt; do
    named="$(sed -nE "s#^([0-9a-fA-F]{64}) [ *](\./)?${s//./\\.}\$#\1#p" "$dir/SHA256SUMS" | tr 'A-F' 'a-f')"
    if [ ! -e "$dir/$s" ]; then
      [ -z "$named" ] || { echo "release.sh --verify: FAILED: SHA256SUMS names $s, which is not there" >&2; return 1; }
      [ "$s" != RELEASE.txt ] || warned+=("there is no RELEASE.txt")
    elif [ -z "$named" ]; then
      warned+=("SHA256SUMS does not name $s")
    elif [ "$named" != "$(sha256sum <"$dir/$s" | cut -d' ' -f1)" ]; then
      echo "release.sh --verify: FAILED: $s is not the one SHA256SUMS names: a list of another build (signed on its own) beside this SHA256SUMS" >&2
      return 1
    fi
  done
  if [ ${#warned[@]} -gt 0 ] && [ "$legacy" != 1 ]; then
    echo "release.sh --verify: FAILED: $(IFS=';'; echo "${warned[*]}" | sed 's/;/; /g'). Since R-1 (docs/RELEASE.md, \"Assembling\") SHA256SUMS names the macOS and Android lists and RELEASE.txt, so an older list cannot be mixed in." >&2
    echo "  A release assembled before that (0.1.1 as first published) passes with --legacy, with a warning; a newer one is assembled with release.sh --assemble and signed again" >&2
    return 1
  fi
  # latest.json's date is the day of the commit every desktop installer here is built from (RELEASE.txt).
  local ddate ldate
  ddate="$( [ -f "$dir/RELEASE.txt" ] && sed -n 's/^desktop-date: //p' "$dir/RELEASE.txt" || true)"
  ldate="$( [ -f "$dir/latest.json" ] && python3 -I -c 'import json,sys; print(json.load(open(sys.argv[1]))["date"])' "$dir/latest.json" 2>/dev/null || true)"
  if [ -n "$ddate" ] && [ -n "$ldate" ] && [ "$ddate" != "$ldate" ]; then
    echo "release.sh --verify: FAILED: latest.json's date is $ldate, but RELEASE.txt says the desktop installers are of a commit of $ddate: the apps would announce a corrected build that does not exist for every platform" >&2
    return 1
  fi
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
      SHA256SUMS | SHA256SUMS.macos | SHA256SUMS.android | SHA256SUMS.*.sig | latest.json.*.sig) continue ;;
    esac
    grep -qxF -- "$name" <<<"$listed" || extra+=("$name")
  done < <(cd "$dir" && find . -mindepth 1 ! -type d -printf '%P\n' | LC_ALL=C sort)
  if [ ${#extra[@]} -gt 0 ]; then
    echo "release.sh --verify: FAILED: files that SHA256SUMS (or SHA256SUMS.macos, SHA256SUMS.android) does not name (not covered by any signature):" >&2
    printf '  %s\n' "${extra[@]}" >&2
    echo "  (remove them, or verify a directory holding only the release's files)" >&2
    return 1
  fi
  # SHA256SUMS.<name>.sig signs SHA256SUMS, SHA256SUMS.macos.<name>.sig signs SHA256SUMS.macos (no signer is
  # called macos), SHA256SUMS.android.<name>.sig signs SHA256SUMS.android (no signer is called android),
  # latest.json.<name>.sig signs latest.json for the update notice (namespace lataris-update).
  for sig in "$dir"/SHA256SUMS.*.sig; do
    [ -e "$sig" ] || continue
    case "$(basename "$sig")" in
      SHA256SUMS.macos.*.sig) sigs_mac+=("$sig") ;;
      SHA256SUMS.android.*.sig) sigs_android+=("$sig") ;;
      SHA256SUMS.wallet.*.sig) sigs_wallet+=("$sig") ;;
      SHA256SUMS.wallet-testnet.*.sig) sigs_wallet_testnet+=("$sig") ;;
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
  if [ -e "$dir/SHA256SUMS.android" ]; then
    release_signatures "$dir/SHA256SUMS.android" lataris-release "$tmp" ${sigs_android[@]+"${sigs_android[@]}"}
    if [ ${#signed_by[@]} -lt "$min" ]; then
      echo "release.sh --verify: FAILED: SHA256SUMS.android: valid signatures from ${#signed_by[@]} distinct key(s); $min required" >&2
      return 1
    fi
    report+="; files match SHA256SUMS.android, signed by ${#signed_by[@]} distinct keys (${signed_by[*]})"
  elif [ ${#sigs_android[@]} -gt 0 ]; then
    echo "release.sh --verify: FAILED: SHA256SUMS.android signatures without a SHA256SUMS.android" >&2
    return 1
  fi
  # SHA256SUMS.wallet and SHA256SUMS.wallet-testnet (files of the release, so SHA256SUMS holds their hashes) are
  # signed on their own: each is the release/SHA256SUMS a browser wallet's service worker reads (main's, the
  # testnet's), and each must be the tarball's.
  for wname in wallet wallet-testnet; do
    local wsigs=()
    if [ "$wname" = wallet ]; then wsigs=(${sigs_wallet[@]+"${sigs_wallet[@]}"}); else wsigs=(${sigs_wallet_testnet[@]+"${sigs_wallet_testnet[@]}"}); fi
    if [ -e "$dir/SHA256SUMS.$wname" ]; then
      release_signatures "$dir/SHA256SUMS.$wname" lataris-release "$tmp" ${wsigs[@]+"${wsigs[@]}"}
      if [ ${#signed_by[@]} -lt "$min" ]; then
        echo "release.sh --verify: FAILED: SHA256SUMS.$wname: valid signatures from ${#signed_by[@]} distinct key(s); $min required" >&2
        return 1
      fi
      report+="; SHA256SUMS.$wname (the browser wallet's files): signed by ${#signed_by[@]} distinct keys (${signed_by[*]})"
      local tars=() top
      mapfile -t tars < <(cd "$dir" && ls -1 lataris-*-unknown-linux-gnu.tar.gz 2>/dev/null || true)
      if [ ${#tars[@]} -ne 1 ]; then
        echo "release.sh --verify: FAILED: SHA256SUMS.$wname without exactly one lataris-*-unknown-linux-gnu.tar.gz to hold it (found ${#tars[@]})" >&2
        return 1
      fi
      top="${tars[0]%.tar.gz}"
      mkdir "$tmp/$wname"
      tar -xzf "$dir/${tars[0]}" -C "$tmp/$wname" --strip-components=3 --wildcards "$top/web/$wname/*" 2>/dev/null || true
      [ -f "$tmp/$wname/release/SHA256SUMS" ] || { echo "release.sh --verify: FAILED: ${tars[0]} has no web/$wname/release/SHA256SUMS" >&2; return 1; }
      cmp -s "$tmp/$wname/release/SHA256SUMS" "$dir/SHA256SUMS.$wname" || {
        echo "release.sh --verify: FAILED: SHA256SUMS.$wname is not the tarball's web/$wname/release/SHA256SUMS" >&2
        return 1
      }
      release_wallet_check "$tmp/$wname" "$(sed -E 's/^lataris-(.*)-[^-]+-unknown-linux-gnu\.tar\.gz$/\1/' <<<"${tars[0]}")" "$wname" ||
        { echo "release.sh --verify: FAILED: ${tars[0]}'s web/$wname" >&2; return 1; }
      report+="; its tarball's web/$wname matches it"
    elif [ ${#wsigs[@]} -gt 0 ]; then
      echo "release.sh --verify: FAILED: SHA256SUMS.$wname signatures without a SHA256SUMS.$wname" >&2
      return 1
    fi
  done
  if [ ${#sigs_latest[@]} -gt 0 ]; then
    [ -f "$dir/latest.json" ] || { echo "release.sh --verify: FAILED: latest.json signatures without a latest.json" >&2; return 1; }
    release_signatures "$dir/latest.json" lataris-update "$tmp" "${sigs_latest[@]}"
    if [ ${#signed_by[@]} -lt "$min" ]; then
      echo "release.sh --verify: FAILED: latest.json: valid signatures from ${#signed_by[@]} distinct key(s); $min required" >&2
      return 1
    fi
    report+="; latest.json: signed by ${#signed_by[@]} distinct keys for the update notice"
  fi
  # The Windows installer and the miner's zip are a pair (release_windows_pair_check).
  shopt -s nullglob
  local setups=("$dir"/Lataris_*_x64-setup.exe) minerzips=("$dir"/lataris-miner-*-"$RELEASE_WINDOWS_TRIPLE".zip)
  shopt -u nullglob
  # A release with an installer and no miner zip (0.1.0, before the miner became a file of its own) has no
  # pair to check; a miner zip without its installer, or more than one of either, is a mistake.
  if [ ${#setups[@]} -gt 1 ] || [ ${#minerzips[@]} -gt 1 ] || { [ ${#minerzips[@]} -eq 1 ] && [ ${#setups[@]} -eq 0 ]; }; then
    echo "release.sh --verify: FAILED: the Windows installer and the miner's zip go together: found ${#setups[@]} installer(s) and ${#minerzips[@]} miner zip(s)" >&2
    return 1
  fi
  if [ ${#setups[@]} -eq 1 ] && [ ${#minerzips[@]} -eq 1 ]; then
    release_windows_pair_check "${setups[0]}" "${minerzips[0]}" >&2 || return 1
    report+="; the Windows installer accepts the miner's zip"
  fi
  if [ ${#warned[@]} -gt 0 ]; then
    report+="; WARNING (--legacy): $(IFS=';'; echo "${warned[*]}" | sed 's/;/; /g'), so an older list signed on its own could be mixed in"
  fi
  if [ -f "$dir/RELEASE.txt" ]; then
    echo "==> RELEASE.txt (named in SHA256SUMS):"
    sed 's/^/    /' "$dir/RELEASE.txt"
  fi
  echo "release.sh --verify: OK: $report"
}

# release_assemble DIR REV PREVIOUS: name the lists added after the build (SHA256SUMS.macos, SHA256SUMS.android)
# in DIR/SHA256SUMS, write DIR/RELEASE.txt (version and commit time of REV, patch number of PREVIOUS, default
# DIR/RELEASE.txt, plus one) and name it too; the other lines stay. When SHA256SUMS changed, its signatures
# (SHA256SUMS.<name>.sig) are removed: it must be signed again.
release_assemble() {
  local dir="$1" rev="$2" previous="${3:-}" desktop="${4:-}" patch=0 said version date f sig before="" dday ldate missing=()
  [ -f "$dir/SHA256SUMS" ] || { echo "release.sh --assemble: no SHA256SUMS in $dir" >&2; return 1; }
  [ -n "$previous" ] || previous="$dir/RELEASE.txt"
  if [ -e "$previous" ]; then
    patch="$(sed -n 's/^patch: \([0-9]\{1,9\}\)$/\1/p' "$previous")"
    [ -n "$patch" ] || { echo "release.sh --assemble: $previous holds no patch number" >&2; return 1; }
    before="$(sed -n 's/^desktop: \([0-9a-f]\{40\}\)$/\1/p' "$previous")"
  fi
  # With PREVIOUS given, all files are of REV: its latarisd says which patch it is, and it must be this one.
  if [ -n "${3:-}" ]; then
    said="$(git show "$rev:bins/latarisd/src/main.rs" | sed -n 's/^const PATCH: u32 = \([0-9]\{1,9\}\);$/\1/p')"
    if [ "$said" != "$((patch + 1))" ]; then
      echo "release.sh --assemble: latarisd of ${rev:0:12} says patch ${said:-(none)}, but this release is patch $((patch + 1))." >&2
      echo "  Set PATCH in bins/latarisd/src/main.rs and build again (docs/RELEASE.md, \"Assembling\")." >&2
      return 1
    fi
  fi
  # The commit of the desktop installers: rebuilt now for every platform (--desktop), else as before.
  if [ -n "$desktop" ] && [ "$desktop" != "$before" ]; then
    [ -n "$(cd "$dir" && ls -1 Lataris_*_amd64.deb 2>/dev/null)" ] || missing+=("the Linux .deb")
    [ -n "$(cd "$dir" && ls -1 Lataris_*_amd64.AppImage 2>/dev/null)" ] || missing+=("the AppImage")
    [ -n "$(cd "$dir" && ls -1 Lataris_*_x64-setup.exe 2>/dev/null)" ] || missing+=("the Windows installer")
    [ -e "$dir/SHA256SUMS.macos" ] || missing+=("the macOS installers (SHA256SUMS.macos)")
    if [ ${#missing[@]} -gt 0 ]; then
      echo "release.sh --assemble: --desktop says every desktop installer is rebuilt, but $dir lacks $(IFS=,; echo "${missing[*]}" | sed 's/,/, /g')" >&2
      return 1
    fi
  fi
  desktop="${desktop:-${before:-$rev}}"
  dday="$(TZ=UTC0 git log -1 --format=%cd --date=format-local:%Y-%m-%d "$desktop")"
  if [ -f "$dir/latest.json" ]; then
    ldate="$(python3 -I -c 'import json,sys; print(json.load(open(sys.argv[1]))["date"])' "$dir/latest.json")"
    if [ "$ldate" != "$dday" ]; then
      echo "release.sh --assemble: latest.json's date is $ldate, but the desktop installers here are of ${desktop:0:12}, of $dday." >&2
      echo "  Every installed app of this version announces a later date as a corrected build for its own platform, so a" >&2
      echo "  latest.json of a later day goes out only with the Linux, Windows and macOS installers of that commit" >&2
      echo "  (--desktop COMMIT). Otherwise keep the published latest.json and its signatures (docs/RELEASE.md, \"Assembling\")." >&2
      return 1
    fi
  fi
  version="$(git show "$rev:Cargo.toml" | sed -n 's/^version = "\(.*\)"/\1/p' | head -1)"
  [ -n "$version" ] || { echo "release.sh --assemble: no version in Cargo.toml of $rev" >&2; return 1; }
  date="$(TZ=UTC0 git log -1 --format=%cd --date=format-local:%Y-%m-%dT%H:%M:%SZ "$rev")"
  printf 'version: %s\ncommit: %s\ndate: %s\npatch: %s\ndesktop: %s\ndesktop-date: %s\n' \
    "$version" "$rev" "$date" "$((patch + 1))" "$(git rev-parse "$desktop^{commit}")" "$dday" >"$dir/RELEASE.txt.new"
  mv "$dir/RELEASE.txt.new" "$dir/RELEASE.txt"
  { grep -vE '^[0-9a-fA-F]{64} [ *](\./)?(SHA256SUMS\.macos|SHA256SUMS\.android|RELEASE\.txt)$' "$dir/SHA256SUMS" || true
    for f in SHA256SUMS.macos SHA256SUMS.android RELEASE.txt; do
      [ ! -e "$dir/$f" ] || (cd "$dir" && sha256sum -- "$f")
    done; } >"$dir/SHA256SUMS.new"
  if ! cmp -s "$dir/SHA256SUMS.new" "$dir/SHA256SUMS"; then
    for sig in "$dir"/SHA256SUMS.*.sig; do
      [ -e "$sig" ] || continue
      case "$(basename "$sig")" in
        SHA256SUMS.macos.*.sig | SHA256SUMS.android.*.sig | SHA256SUMS.wallet.*.sig | SHA256SUMS.wallet-testnet.*.sig) ;;
        *) rm "$sig"; echo "release.sh: removed $(basename "$sig"): SHA256SUMS changed, sign it again" ;;
      esac
    done
  fi
  mv "$dir/SHA256SUMS.new" "$dir/SHA256SUMS"
  echo "==> RELEASE.txt, named in SHA256SUMS with$( [ -e "$dir/SHA256SUMS.macos" ] || echo "out") SHA256SUMS.macos and with$( [ -e "$dir/SHA256SUMS.android" ] || echo "out") SHA256SUMS.android:"
  sed 's/^/    /' "$dir/RELEASE.txt"
}

if [ "${1:-}" = "--check-windows-pair" ]; then
  [ -n "${2:-}" ] || { echo "usage: scripts/release.sh --check-windows-pair DIR" >&2; exit 2; }
  shopt -s nullglob
  cw=("$2"/Lataris_*_x64-setup.exe) cz=("$2"/lataris-miner-*-"$RELEASE_WINDOWS_TRIPLE".zip)
  shopt -u nullglob
  [ ${#cw[@]} -eq 1 ] && [ ${#cz[@]} -eq 1 ] || { echo "release.sh --check-windows-pair: $2 needs exactly one Lataris_*_x64-setup.exe and one lataris-miner-*-$RELEASE_WINDOWS_TRIPLE.zip (found ${#cw[@]} and ${#cz[@]})" >&2; exit 1; }
  release_windows_pair_check "${cw[0]}" "${cz[0]}"
  exit $?
fi

if [ "${1:-}" = "--verify" ]; then
  [ -n "${2:-}" ] || { echo "usage: scripts/release.sh --verify DIR [--signers FILE] [--min-signers N] [--legacy]" >&2; exit 2; }
  vdir="$(cd "$2" && pwd)"
  shift 2
  vsigners="$(cd "$(dirname "$0")/.." && pwd)/contrib/release-signers" vmin=2 vlegacy=0
  while [ $# -gt 0 ]; do
    case "$1" in
      --signers) vsigners="$(cd "$(dirname "$2")" && pwd)/$(basename "$2")"; shift 2 ;;
      --min-signers) vmin="$2"; shift 2 ;;
      --legacy) vlegacy=1; shift ;;
      *) echo "release.sh --verify: unknown argument $1" >&2; exit 2 ;;
    esac
  done
  case "$vmin" in ''|*[!0-9]*|0) echo "release.sh --verify: --min-signers needs a number of at least 1" >&2; exit 2 ;; esac
  echo "==> verifying $vdir against $vsigners (at least $vmin distinct keys)"
  release_verify "$vdir" "$vsigners" "$vmin" "$vlegacy"
  exit $?
fi

if [ "${1:-}" = "--assemble" ]; then
  [ -n "${2:-}" ] && [ -d "$2" ] || { echo "usage: scripts/release.sh --assemble DIR [--previous FILE] [--desktop COMMIT] [COMMIT]" >&2; exit 2; }
  adir="$(cd "$2" && pwd)"
  shift 2
  aprev="" arev="" adesk=""
  while [ $# -gt 0 ]; do
    case "$1" in
      --previous) [ -n "${2:-}" ] || { echo "release.sh --assemble: --previous needs a file" >&2; exit 2; }; aprev="$2"; shift 2 ;;
      --desktop) [ -n "${2:-}" ] || { echo "release.sh --assemble: --desktop needs a commit" >&2; exit 2; }; adesk="$(git rev-parse "$2^{commit}")" || exit 2; shift 2 ;;
      -*) echo "release.sh --assemble: unknown argument $1" >&2; exit 2 ;;
      *) [ -z "$arev" ] || { echo "release.sh --assemble: one commit at most" >&2; exit 2; }; arev="$1"; shift ;;
    esac
  done
  arev="$(git rev-parse "${arev:-HEAD}^{commit}")" || exit 2
  release_assemble "$adir" "$arev" "$aprev" "$adesk"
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

# wallet_stage DIR VERSION SUMS NAME: write the release files of the browser build staged in DIR as web/NAME
# (release_wallet_files), check them (release_wallet_check), and copy its release/SHA256SUMS to SUMS.
wallet_stage() {
  release_wallet_files "$1" "$2" "$4"
  release_wallet_check "$1" "$2" "$4"
  cp "$1/release/SHA256SUMS" "$3"
  sed 's/^/    /' "$1/release/SHA256SUMS" | grep -E " $4/(sw\.js|index\.html|release/current\.json)\$" || true
}

# build_browser_wallets SRC WORK: the browser wallets of the tree SRC, one per RELEASE_BROWSER_WALLETS entry: that
# network's wallet core (release_build_wasm, its own target and output directories), then apps/wallet-web built
# with VITE_WALLET_BACKEND=browser and VITE_WALLET_NETWORK into its own dist folder. The workspace's packages must be
# installed and built first.
build_browser_wallets() {
  local src="$1" work="$2" entry wnet
  for entry in "${RELEASE_BROWSER_WALLETS[@]}"; do
    wnet="$(cut -d: -f2 <<<"$entry")"
    echo "==> the browser wallet's core for $wnet (wasm32): scripts/build-wallet-wasm.sh --network $wnet"
    run_heavy release-wasm bash -c "$(declare -f release_remap_check release_build_wasm); release_build_wasm '$src' '$work/target-wasm-$wnet' '$work/wallet-wasm-$wnet/pkg' '$wnet'"
    echo "==> the browser wallet for $wnet (VITE_WALLET_BACKEND=browser VITE_WALLET_NETWORK=$wnet)"
    run_heavy release-web bash -c "set -euo pipefail; cd '$src/apps/wallet-web'
      env -u LTR_WALLET_TEST_CORE VITE_WALLET_BACKEND=browser VITE_WALLET_NETWORK='$wnet' LTR_WALLET_WASM_DIR='$work/wallet-wasm-$wnet/pkg' pnpm run build"
  done
}

# stage_browser_wallets SRC DEST VERSION SUMS_DIR: copy each browser build into DEST/NAME and stage its release
# files, with SUMS_DIR/SHA256SUMS.NAME.
stage_browser_wallets() {
  local src="$1" dest="$2" version="$3" sums="$4" entry wname wdir
  for entry in "${RELEASE_BROWSER_WALLETS[@]}"; do
    wname="$(cut -d: -f1 <<<"$entry")"
    wdir="$(cut -d: -f3 <<<"$entry")"
    [ -f "$src/$wdir/index.html" ] || {
      echo "release.sh: the web wallet's browser build is missing: apps/wallet-web reads VITE_WALLET_BACKEND, but" >&2
      echo "  its build wrote no $wdir/index.html (web/$wname, which contrib/deploy/provision.sh serves)" >&2
      return 1
    }
    cp -R "$src/$wdir" "$dest/$wname"
    echo "==> SHA256SUMS.$wname: web/$wname/release/ (current.json, SHA256SUMS)"
    wallet_stage "$dest/$wname" "$version" "$sums/SHA256SUMS.$wname" "$wname"
  done
}

# build_wallet_only SRC WORK DIST EPOCH VERSION: --wallet-only: the browser wallets of the tree SRC, built as
# build_all builds them, into DIST/wallet and DIST/wallet-testnet (with their release/) and DIST/SHA256SUMS.wallet
# and DIST/SHA256SUMS.wallet-testnet.
build_wallet_only() {
  local src="$1" work="$2" dist="$3" epoch="$4" version="$5"
  local pnpm_opts=(--frozen-lockfile --offline)
  export SOURCE_DATE_EPOCH="$epoch"
  [ -z "${RELEASE_PNPM_STORE:-}" ] || pnpm_opts+=(--store-dir "$RELEASE_PNPM_STORE")
  release_browser_wallet_wanted "$src" || { echo "release.sh --wallet-only: apps/wallet-web has no browser build in this commit" >&2; return 1; }
  mkdir -p "$dist"
  run_heavy release-web bash -c "set -euo pipefail; cd '$src'
    pnpm install ${pnpm_opts[*]}
    pnpm -r --filter '@ltr/wallet-web^...' --if-present run build"
  build_browser_wallets "$src" "$work"
  stage_browser_wallets "$src" "$dist" "$version" "$dist"
}

# build_all SRC WORK DIST REV EPOCH VERSION DESKTOP WINDOWS: build every file of a release of the tree SRC
# (the `git archive` of REV) into DIST, with WORK for the build; DESKTOP=1 adds the desktop installers,
# WINDOWS=1 the Windows files (the program zip, and with DESKTOP=1 the installer).
build_all() {
  local src="$1" work="$2" dist="$3" rev="$4" epoch="$5" version="$6" desktop="$7" windows="$8"
  local triple name stage site_env site_args w f imports want have line wname="" mname="" sbom_windows=()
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

  # The pay page first: ltr-walletd embeds apps/pay-page/dist (bins/ltr-walletd/build.rs), and its build fails
  # without it.
  export LTR_PAY_PAGE=required
  echo "==> the pay page, which ltr-walletd embeds"
  run_heavy release-paypage bash -c "set -euo pipefail; cd '$src'
    pnpm install ${pnpm_opts[*]}
    pnpm -r --filter '@ltr/pay-page...' --if-present run build"

  echo "==> binaries: ${RELEASE_BINS[*]}"
  run_heavy release-bins bash -c "$(declare -f release_remap_check release_build); release_build '$src' '$work/target'"
  release_pay_page_check "$src" "$work/target/release/ltr-walletd"

  local browser=0
  if release_browser_wallet_wanted "$src"; then browser=1; fi
  echo "==> web apps, website, point of sale"
  # The SDK first: the point-of-sale server and the apps import its dist. The website on its own, with
  # its base and links. The web wallet's browser builds after its ltr-walletd build, one per network, each
  # with its own wallet core (build_browser_wallets).
  run_heavy release-web bash -c "set -euo pipefail; cd '$src'
    pnpm install ${pnpm_opts[*]}
    pnpm -r --filter './packages/*' --if-present run build
    pnpm -r --filter './apps/*' --filter '!./apps/website' --if-present run build
    (cd apps/website && env $site_args pnpm run build)"
  if [ "$browser" = 1 ]; then build_browser_wallets "$src" "$work"; fi

  echo "==> $name.tar.gz"
  mkdir -p "$stage/$name/bin" "$stage/$name/web"
  for f in "${RELEASE_BINS[@]}"; do install -m 0755 "$work/target/release/$f" "$stage/$name/bin/$f"; done
  for w in "${RELEASE_WEB[@]}"; do
    [ -f "$src/${w#*:}/dist/index.html" ] || { echo "release.sh: ${w#*:}/dist/index.html was not built" >&2; return 1; }
    cp -R "$src/${w#*:}/dist" "$stage/$name/web/${w%%:*}"
  done
  if [ "$browser" = 1 ]; then
    stage_browser_wallets "$src" "$stage/$name/web" "$version" "$dist"
  else
    echo "release.sh: warning: apps/wallet-web has no browser build yet (nothing in it reads VITE_WALLET_BACKEND):" \
      "$name.tar.gz is released without web/wallet and web/wallet-testnet" >&2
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
    run_heavy release-windows env CARGO_HOME="$wdir/cache/cargo" bash -c "$(declare -p RELEASE_WINDOWS_TRIPLE RELEASE_WINDOWS_BINS RELEASE_WINDOWS_MINER_BIN)
      $(declare -f release_remap_check release_build_windows); release_build_windows '$wdir/src' '$wdir/target-windows'"
    release_pay_page_check "$src" "$work/target-windows/$RELEASE_WINDOWS_TRIPLE/release/ltr-walletd.exe"
    release_windows_zip "$src" "$work/target-windows" "$stage" "$dist" "$version" "$epoch"
    mname="lataris-miner-$version-$RELEASE_WINDOWS_TRIPLE"
    echo "==> $mname.zip: $RELEASE_WINDOWS_MINER_BIN.exe, README.txt"
    release_windows_miner_zip "$src" "$work/target-windows" "$stage" "$dist" "$version" "$epoch"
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
        bash "$wdir/src/apps/desktop/scripts/bundle-windows.sh" --from-release "$dist/$wname.zip" \
        --miner-zip "$dist/$mname.zip" --out "$dist"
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
  echo "       scripts/release.sh --verify DIR [--signers FILE] [--min-signers N] [--legacy]" >&2
  echo "       scripts/release.sh --assemble DIR [--previous FILE] [--desktop COMMIT] [COMMIT]" >&2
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
# names ambiguous; the same for SHA256SUMS.wallet and SHA256SUMS.wallet-testnet (the browser wallets' sums).
[ "$signer" != macos ] || { echo "release.sh: a signer may not be called macos (SHA256SUMS.macos is the macOS sums file)" >&2; exit 2; }
case "$signer" in
  android) echo "release.sh: a signer may not be called android (SHA256SUMS.android is the Android APKs' sums file)" >&2; exit 2 ;;
  wallet | wallet-testnet) echo "release.sh: a signer may not be called $signer (SHA256SUMS.$signer is a browser wallet's sums file)" >&2; exit 2 ;;
esac
[ -z "$key" ] || [ "$wallet_only" = 0 ] || { echo "release.sh: --wallet-only is not a release: nothing to sign" >&2; exit 2; }
# A release key lies encrypted: a copy of its file alone signs nothing. (A .pub file names a key held by the
# SSH agent, or on a device.)
if [ -n "$key" ] && [[ "$key" != *.pub ]] && ssh-keygen -y -P "" -f "$key" >/dev/null 2>&1; then
  echo "release.sh: the signing key $key has no passphrase: set one first (ssh-keygen -p -f '$key'; docs/RELEASE.md)" >&2
  exit 2
fi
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

# RELEASE.txt, patch 1, named in SHA256SUMS (the macOS and Android lists come later: --assemble again then).
[ "$wallet_only" = 1 ] || release_assemble "$dist" "$rev" "" ""
if [ -n "$key" ]; then
  ssh-keygen -Y sign -q -f "$key" -n lataris-release "$dist/SHA256SUMS"
  mv "$dist/SHA256SUMS.sig" "$dist/SHA256SUMS.$signer.sig"
  for wsums in SHA256SUMS.wallet SHA256SUMS.wallet-testnet; do
    if [ -e "$dist/$wsums" ]; then
      ssh-keygen -Y sign -q -f "$key" -n lataris-release "$dist/$wsums"
      mv "$dist/$wsums.sig" "$dist/$wsums.$signer.sig"
    fi
  done
  ssh-keygen -Y sign -q -f "$key" -n lataris-update "$dist/latest.json"
  mv "$dist/latest.json.sig" "$dist/latest.json.$signer.sig"
fi
echo "==> $dist"
if [ "$wallet_only" = 1 ]; then (cd "$dist" && cat SHA256SUMS.wallet SHA256SUMS.wallet-testnet && ls -la); else (cd "$dist" && cat SHA256SUMS && ls -la); fi
