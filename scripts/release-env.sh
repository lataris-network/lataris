# Sourced by scripts/repro.sh, scripts/repro_containers.sh, scripts/release.sh and
# apps/desktop/scripts/bundle-linux.sh: one definition of what a release holds and how it is built.
#
# A release binary must not depend on where it was built. The only path-dependent bytes are the
# file names in panic messages and debug information, so the source directory and the cargo home are
# remapped to fixed names: for rustc through RUSTFLAGS, and for the C compiler through CFLAGS, because
# build scripts compile C (ring compiles its C and assembly with -g3, and the cc crate does not pass
# RUSTFLAGS' --remap-path-prefix on to the C compiler). Everything else (toolchain 1.100.1 from
# rust-toolchain.toml, Cargo.lock, the release profile) is already pinned.

# The programs a release ships (bin/ of lataris-VERSION-TARGET.tar.gz): every binary of the workspace
# (scripts/release_test.sh checks that against `cargo metadata`).
RELEASE_BINS=(latarisd lataris-cli ltr-miner ltr-walletd ltr-wallet-cli ltr-explorer ltr-faucet ltr-pool)

# The web pages built by pnpm, in web/ of the same tarball (NAME:APP_DIR): the ones ltr-walletd,
# ltr-explorer and ltr-faucet serve with --web-dir, and the website (a static file server's).
# contrib/deploy/provision.sh installs them from there.
RELEASE_WEB=(wallet:apps/wallet-web explorer:apps/explorer-web faucet:apps/faucet-web website:apps/website)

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

# release_artifacts SRC VERSION TRIPLE DESKTOP: the names of the files a release of the tree SRC holds,
# besides SHA256SUMS, sorted.
release_artifacts() {
  local src="$1" version="$2" triple="$3" desktop="$4" conf
  {
    echo "lataris-$version-$triple.tar.gz"
    echo "lataris-pos-$version.tar.gz"
    echo "lataris-$version.cdx.json"
    if [ "$desktop" = 1 ]; then
      conf="$src/apps/desktop/src-tauri/tauri.conf.json"
      echo "$(json_field "$conf" productName)_$(json_field "$conf" version)_amd64.deb"
      echo "$(json_field "$conf" productName)_$(json_field "$conf" version)_amd64.AppImage"
    fi
  } | LC_ALL=C sort
}
