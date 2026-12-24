#!/usr/bin/env bash
# Reproducible builds across distributions: build the release binaries of one commit in two
# containers with DIFFERENT base images (default debian:bookworm and ubuntu:24.04), each with the
# same pinned Rust toolchain (rust-toolchain.toml, installed by rustup), and compare their SHA-256.
# scripts/repro.sh checks one machine and two paths; this checks two systems. docs/TESTING.md,
# "Reproducible builds".
#
#   scripts/repro_containers.sh [COMMIT]                (default HEAD; uncommitted changes are not built)
#   REPRO_IMAGES="debian:bookworm ubuntu:24.04"         the two base images
#   REPRO_DIR=target/repro-containers                   work directory (sources, cargo homes, targets, report)
#   REPRO_JOBS=4  REPRO_MEMORY=8g                       cargo jobs and memory cap per container
#
# Each container installs libc6-dev and binutils from its distribution (the C runtime and linker the build
# uses), the same pinned GCC 12.2 in both (below: RandomX's C++ is compiled by it, so a distribution's own
# g++ does not decide the bytes), and rustup with the toolchain pinned in rust-toolchain.toml; it then runs the same
# release_build as release.sh and repro.sh (scripts/release-env.sh), as the calling user, with the
# commit's `git archive` mounted read-only at /src. The pay page that ltr-walletd embeds is built once, on this machine
# (Node.js and pnpm are needed), and is the same for both: this check compares the compiled programs of two
# distributions, not two builds of the page. When a binary differs, the report lists which
# ELF sections differ, each side's .comment (compiler and linker identification), the newest glibc
# symbol version each needs, and diffoscope's verdict if diffoscope is installed.
#
#   scripts/repro_containers.sh --pinned [COMMIT]       one pinned image, two builds (below)
#   REPRO_UID2=4242:4242                                --pinned: the second build's user and group ID
#
# --pinned builds the image of the commit's contrib/build-image/Dockerfile (base image by digest, Debian
# packages from one snapshot.debian.org date at exact versions, rustup-init by SHA-256; see the README
# there) once, and builds the commit twice in it, in two separate containers that differ in user ID
# (yours, then REPRO_UID2), source and work paths inside and outside the container, and host name. Each
# side runs `cargo fetch --locked` and `pnpm fetch --frozen-lockfile` with network, then builds the pay page and the
# programs with `docker run --network none`,
# and writes its SHA256SUMS. Here the binaries are expected to be identical: a difference is a finding.
# It refuses a commit without the Dockerfile, or whose rust-toolchain.toml names another toolchain than
# the Dockerfile installs. Default REPRO_DIR is target/repro-pinned.
#
# Exit status: 0 if every binary is identical, 1 if any differs, 2 on a build failure.
# The report is REPRO_DIR/report.txt. Each build runs under scripts/heavy.sh.
set -euo pipefail
cd "$(dirname "$0")/.."
ROOT="$PWD"
# shellcheck source=scripts/env.sh
. scripts/env.sh
# shellcheck source=scripts/release-env.sh
. scripts/release-env.sh

# --pinned may come before or after the commit; anything else that starts with '-', or a second commit,
# is refused rather than ignored (a misplaced --pinned must never fall back to the unpinned images).
pinned=0 commit=
for arg in "$@"; do
  case "$arg" in
    --pinned) pinned=1 ;;
    -*) echo "repro_containers.sh: unknown option '$arg' (usage: [--pinned] [COMMIT])" >&2; exit 2 ;;
    *)
      [ -z "$commit" ] || { echo "repro_containers.sh: one commit at most (usage: [--pinned] [COMMIT])" >&2; exit 2; }
      commit="$arg" ;;
  esac
done
command -v docker >/dev/null || { echo "repro_containers.sh: docker is needed" >&2; exit 2; }
rev="$(git rev-parse "${commit:-HEAD}^{commit}")"
toolchain="$(git show "$rev:rust-toolchain.toml" | sed -n 's/^channel *= *"\(.*\)"/\1/p')"
if [ "$pinned" = 1 ]; then
  work="${REPRO_DIR:-$ROOT/target/repro-pinned}"
else
  work="${REPRO_DIR:-$ROOT/target/repro-containers}"
fi
jobs="${REPRO_JOBS:-4}" memory="${REPRO_MEMORY:-8g}"
report="$work/report.txt"
containers=()
pin_tag=
# --pinned: the second build's files belong to REPRO_UID2. Its container opens them to everyone in an EXIT
# trap, but `docker rm -f` (an interrupted run) kills it before that trap runs, and cargo unpacks crates
# with the modes of their archives (0755). So once the image exists, the files are opened here as root.
# shellcheck disable=SC2329  # run by the EXIT trap below
cleanup() {
  for c in "${containers[@]}"; do docker rm -f "$c" >/dev/null 2>&1 || true; done
  if [ -n "$pin_tag" ] && [ -d "$work" ]; then
    docker run --rm --network none --user 0:0 -v "$work:/w" "$pin_tag" chmod -R a+rwX /w >/dev/null 2>&1 || true
  fi
}
trap cleanup EXIT

# same_build A B: exit 0 when two binaries that differ in their bytes are still the same build laid out
# differently: the same sections; the compilers named in .comment, the symbol names (.strtab, .dynstr) and the
# interpreter byte for byte equal; and .text, .rodata, .data, .data.rel.ro, .gcc_except_table and .tdata of
# the same size. Two distributions with the same compiler still differ in the start-up objects of their glibc,
# which move everything after them: the tables of offsets in .rodata, the addresses in .text and .symtab, the
# build ID. A different compiler (or different flags) would change .comment or the sizes. That is what this
# check can say; it does not say the bytes of .text are the same (the pinned image's check does).
# Prints why not, otherwise nothing.
same_build() {
  python3 -I - "$1" "$2" 2>&1 <<'PY'
import struct, sys

SAME_BYTES = [".comment", ".strtab", ".dynstr", ".interp"]
SAME_SIZE = [".text", ".rodata", ".data", ".data.rel.ro", ".gcc_except_table", ".tdata"]

def sections(path):
    d = open(path, "rb").read()
    shoff, = struct.unpack_from("<Q", d, 0x28)
    shentsize, shnum, shstrndx = struct.unpack_from("<HHH", d, 0x3A)
    hdrs = [struct.unpack_from("<IIQQQQIIQQ", d, shoff + i * shentsize) for i in range(shnum)]
    strtab = hdrs[shstrndx]
    out = {}
    for h in hdrs:
        s = d[strtab[4] + h[0]:]
        out[s[:s.index(b"\0")].decode()] = (h[5], d[h[4]:h[4] + h[5]] if h[1] != 8 else b"")
    return out

sa, sz = sections(sys.argv[1]), sections(sys.argv[2])
if set(sa) != set(sz):
    sys.exit("the sections differ: %s" % sorted(set(sa) ^ set(sz)))
for n in SAME_BYTES:
    if n in sa and sa[n][1] != sz[n][1]:
        sys.exit("%s differs" % n)
for n in SAME_SIZE:
    if n in sa and sa[n][0] != sz[n][0]:
        sys.exit("%s is %d bytes against %d" % (n, sa[n][0], sz[n][0]))
PY
}

# compare_sides SAME DIFFER: compare work/side1/out with work/side2/out, write the report, exit 0 or 1.
compare_sides() {
echo >>"$report"
status=0 laid_out=0
for b in "${RELEASE_BINS[@]}"; do
  one="$(sha256sum <"$work/side1/out/$b" | cut -d' ' -f1)"
  two="$(sha256sum <"$work/side2/out/$b" | cut -d' ' -f1)"
  why=
  if [ "$one" = "$two" ]; then
    echo "same      $one  $b" | tee -a "$report"
  elif [ "${layout_ok:-0}" = 1 ] && why="$(same_build "$work/side1/out/$b" "$work/side2/out/$b")"; then
    echo "layout    $one $two  $b (the same build, laid out differently)" | tee -a "$report"
    laid_out=$((laid_out + 1))
  else
    echo "DIFFERENT $one $two  $b${why:+ ($why)}" | tee -a "$report"
    status=1
  fi
done

if [ "$status" = 1 ]; then
  echo >>"$report"
  echo "Why they differ (ELF sections whose bytes differ; .comment; newest GLIBC symbol version):" >>"$report"
  for b in "${RELEASE_BINS[@]}"; do
    a="$work/side1/out/$b" z="$work/side2/out/$b"
    cmp -s "$a" "$z" && continue
    python3 -I - "$a" "$z" "$b" >>"$report" <<'EOF'
import hashlib, struct, sys

def sections(path):
    d = open(path, "rb").read()
    if d[:4] != b"\x7fELF" or d[4] != 2:
        return {}, d
    shoff, = struct.unpack_from("<Q", d, 0x28)
    shentsize, shnum, shstrndx = struct.unpack_from("<HHH", d, 0x3A)
    hdrs = [struct.unpack_from("<IIQQQQIIQQ", d, shoff + i * shentsize) for i in range(shnum)]
    strtab = hdrs[shstrndx]
    def name(off):
        s = d[strtab[4] + off:]
        return s[:s.index(b"\0")].decode()
    out = {}
    for h in hdrs:
        nm, typ, size, off = name(h[0]), h[1], h[5], h[4]
        body = b"" if typ == 8 else d[off:off + size]   # SHT_NOBITS has no bytes
        out[nm] = (size, hashlib.sha256(body).hexdigest(), body)
    return out, d

a, z, b = sys.argv[1:4]
sa, da = sections(a)
sz, dz = sections(z)
print(f"\n{b}: {len(da)} vs {len(dz)} bytes")
names = sorted(set(sa) | set(sz))
diff = [n for n in names if sa.get(n, (None, None))[:2] != sz.get(n, (None, None))[:2]]
same = [n for n in names if n not in diff]
print(f"  identical sections ({len(same)}): {' '.join(n or '(null)' for n in same)}")
for n in diff:
    x, y = sa.get(n), sz.get(n)
    print(f"  differs: {n or '(null)'}: size {x[0] if x else '-'} vs {y[0] if y else '-'}")
for label, s in (("side 1", sa), ("side 2", sz)):
    c = s.get(".comment")
    if c:
        print(f"  .comment {label}: " + "; ".join(x.decode(errors='replace') for x in c[2].split(b"\0") if x))
for label, s in (("side 1", sa), ("side 2", sz)):
    vers = set()
    for sec in (".gnu.version_r", ".dynstr"):
        if sec in s:
            for tok in s[sec][2].split(b"\0"):
                if tok.startswith(b"GLIBC_"):
                    vers.add(tok.decode())
    def key(v):
        return tuple(int(p) if p.isdigit() else 0 for p in v[6:].split("."))
    print(f"  newest glibc symbol version {label}: {max(vers, key=key) if vers else 'none'}")
EOF
    if command -v diffoscope >/dev/null; then
      echo "  diffoscope:" >>"$report"
      timeout 1800 diffoscope --text - --max-report-size 200000 "$a" "$z" 2>&1 | head -200 | sed 's/^/    /' >>"$report" || true
    else
      echo "  (diffoscope is not installed: the section comparison above is the diagnosis)" >>"$report"
    fi
  done
fi
echo "finished: $(date -u +%FT%TZ)" >>"$report"
if [ "$status" = 0 ] && [ "$laid_out" != 0 ]; then
  echo "repro_containers.sh: every release binary of ${rev:0:12} is the same build in $images_text (same compilers, symbols and section sizes), $laid_out of them not byte for byte: the start-up objects of each distribution's glibc move everything after them. Byte for byte is the pinned image's check (--pinned)" | tee -a "$report"
elif [ "$status" = 0 ]; then
  echo "repro_containers.sh: every release binary of ${rev:0:12} is $1" | tee -a "$report"
else
  echo "repro_containers.sh: binaries $2; see $report" | tee -a "$report"
fi
exit "$status"
}

# --pinned: one image (contrib/build-image/Dockerfile of the commit), two builds in separate containers.
if [ "$pinned" = 1 ]; then
  dockerfile=contrib/build-image/Dockerfile
  git cat-file -e "$rev:$dockerfile" 2>/dev/null || {
    echo "repro_containers.sh: ${rev:0:12} has no $dockerfile (the pinned image is defined by the commit)" >&2
    exit 2
  }
  image_toolchain="$(git show "$rev:$dockerfile" | sed -n 's/^\(ENV\)\{0,1\} *LATARIS_RUST_TOOLCHAIN=\([^ ]*\).*/\2/p')"
  if [ -z "$toolchain" ] || [ "$image_toolchain" != "$toolchain" ]; then
    echo "repro_containers.sh: $dockerfile installs Rust '$image_toolchain' but rust-toolchain.toml says '$toolchain'" >&2
    exit 2
  fi
  # The two builds differ in everything a builder may choose: user ID, source and work paths (inside and
  # outside the container), host name. The second user ID must not be the caller's.
  uid1="$(id -u):$(id -g)"
  uid2="${REPRO_UID2:-4242:4242}"
  [ "${uid2%%:*}" != "$(id -u)" ] || { echo "repro_containers.sh: REPRO_UID2 must differ from your user ID" >&2; exit 2; }
  pin_user=("$uid1" "$uid2")
  pin_src=(/src /build/second/lataris-src)
  pin_work=(/work /home/builder-2/w)

  tag="lataris-build-image:${rev:0:12}"
  if ! rm -rf "$work" 2>/dev/null; then
    # Files of REPRO_UID2 left by a run killed before its cleanup: open them as root with an image at hand.
    for t in "$tag" $(docker image ls -q lataris-build-image 2>/dev/null | head -1); do
      docker run --rm --network none --user 0:0 -v "$work:/w" "$t" chmod -R a+rwX /w >/dev/null 2>&1 && break
    done
    rm -rf "$work" 2>/dev/null || {
      echo "repro_containers.sh: cannot remove $work (files of user $uid2 left by an interrupted run?)." >&2
      echo "  Remove it as root, e.g.: sudo rm -rf '$work'" >&2
      echo "  or: docker run --rm --user 0:0 -v '$work:/w' <any image with chmod> chmod -R a+rwX /w" >&2
      exit 2
    }
  fi
  mkdir -p "$work/image" "$work/logs"
  git show "$rev:$dockerfile" >"$work/image/Dockerfile"
  echo "==> image $tag (from $dockerfile of ${rev:0:12})"
  HEAVY_LABEL=repro-pinned-image scripts/heavy.sh docker build -q -t "$tag" "$work/image" \
    >"$work/logs/image.log" 2>&1 || {
    echo "repro_containers.sh: building the pinned image failed: $work/logs/image.log" >&2
    tail -20 "$work/logs/image.log" >&2
    exit 2
  }
  pin_tag="$tag"
  {
    echo "repro_containers.sh --pinned: commit $rev, toolchain $toolchain"
    echo "image: $tag, id $(docker image inspect -f '{{.Id}}' "$tag")"
    echo "  $(grep -m1 '^FROM ' "$work/image/Dockerfile")"
    docker run --rm --network none "$tag" bash -c \
      'cat /usr/share/lataris-build-image/toolchain.txt;
       echo "packages.txt sha256 $(sha256sum </usr/share/lataris-build-image/packages.txt | cut -d" " -f1)"' |
      sed 's/^/  /'
    echo "started: $(date -u +%FT%TZ)"
  } >"$report"

  # In the container: files stay removable by the caller whatever user built them.
  # shellcheck disable=SC2016  # expanded in the container, not here
  keep_open='set -eu; umask 0000; trap '\''chmod -R a+rwX "$REPRO_WORK" 2>/dev/null || true'\'' EXIT; mkdir -p "$HOME"'
  for side in 1 2; do
    i=$((side - 1))
    src="$work/src$side" w="$work/side$side"
    s="${pin_src[$i]}" wd="${pin_work[$i]}"
    # The source is read-only in the container but for the built page's place, a directory of the work directory.
    mkdir -p "$src/apps/pay-page/dist" "$w/pay-page"
    git archive "$rev" | tar -x -C "$src"
    chmod -R a+rX "$src"
    chmod 0777 "$w" "$w/pay-page"
    # Node.js asks who the user is, and the image's /etc/passwd knows neither of the two.
    printf 'root:x:0:0:root:/root:/bin/bash\nbuilder:x:%s:builder:%s:/bin/bash\n' "${pin_user[$i]}" "$wd/home" >"$work/passwd$side"
    opts=(--rm --init --memory "$memory" --user "${pin_user[$i]}" --hostname "lataris-build-$side"
          -e HOME="$wd/home" -e CARGO_HOME="$wd/cargo" -e CARGO_BUILD_JOBS="$jobs"
          -e REPRO_SRC="$s" -e REPRO_WORK="$wd" -e LTR_PAY_PAGE=required -v "$src:$s:ro"
          -v "$w/pay-page:$s/apps/pay-page/dist" -v "$w:$wd" -v "$work/passwd$side:/etc/passwd:ro")
    name="lataris-repro-$$-pinned-$side"
    containers+=("$name-fetch" "$name-build")

    # 1. The dependencies of Cargo.lock and pnpm-lock.yaml, with network. pnpm works in a copy of the source: it writes
    # node_modules beside the packages.
    echo "==> fetch $side of ${rev:0:12} (user ${pin_user[$i]}, $s)"
    HEAVY_LABEL="repro-pinned-fetch-$side" scripts/heavy.sh docker run "${opts[@]}" --name "$name-fetch" \
      -e CARGO_NET_OFFLINE=false "$tag" \
      bash -c "$keep_open"'; cd "$REPRO_SRC"; cargo fetch --locked;
               cp -R "$REPRO_SRC" "$REPRO_WORK/page-src"; cd "$REPRO_WORK/page-src";
               pnpm fetch --frozen-lockfile --store-dir "$REPRO_WORK/pnpm-store"' \
      >"$work/logs/side$side-fetch.log" 2>&1 || {
      echo "repro_containers.sh: fetching the dependencies of build $side failed: $work/logs/side$side-fetch.log" | tee -a "$report" >&2
      tail -20 "$work/logs/side$side-fetch.log" >&2
      exit 2
    }

    # 2. The pay page, then the release build, without network.
    echo "==> build $side of ${rev:0:12} in $tag, no network"
    status=0
    HEAVY_LABEL="repro-pinned-build-$side" scripts/heavy.sh docker run "${opts[@]}" --name "$name-build" \
      --network none "$tag" \
      bash -c "$keep_open"'; . "$REPRO_SRC/scripts/release-env.sh"; rustc -vV; cc --version | sed -n 1p;
               ld --version | sed -n 1p; ldd --version | sed -n 1p;
               release_pay_page_build "$REPRO_WORK/page-src" --offline --store-dir "$REPRO_WORK/pnpm-store";
               cp -R "$REPRO_WORK/page-src/apps/pay-page/dist/." "$REPRO_SRC/apps/pay-page/dist/";
               release_build "$REPRO_SRC" "$REPRO_WORK/target";
               release_pay_page_check "$REPRO_SRC" "$REPRO_WORK/target/release/ltr-walletd";
               mkdir -p "$REPRO_WORK/out";
               for b in "${RELEASE_BINS[@]}"; do cp "$REPRO_WORK/target/release/$b" "$REPRO_WORK/out/"; done;
               cd "$REPRO_WORK/out"; sha256sum "${RELEASE_BINS[@]}" >"$REPRO_WORK/SHA256SUMS"' \
      >"$work/logs/side$side-build.log" 2>&1 || status=$?
    if [ "$status" != 0 ]; then
      echo "repro_containers.sh: build $side failed (exit $status): $work/logs/side$side-build.log" | tee -a "$report" >&2
      tail -20 "$work/logs/side$side-build.log" >&2
      exit 2
    fi
    {
      echo
      echo "side $side: user ${pin_user[$i]}, source $s, work $wd, host name lataris-build-$side, --network none"
      sed -n '1,/^LLVM version/p' "$work/logs/side$side-build.log" | grep -E '^(rustc|host|LLVM)' | sed 's/^/  /'
      grep -E '^(cc|gcc|GNU ld|ldd)' "$work/logs/side$side-build.log" | sed 's/^/  /'
    } >>"$report"
  done
  compare_sides "identical in two builds in $tag" "DIFFER between two builds in $tag"
fi

read -r -a images <<<"${REPRO_IMAGES:-debian:bookworm ubuntu:24.04}"
[ ${#images[@]} -eq 2 ] || { echo "repro_containers.sh: REPRO_IMAGES must name two images" >&2; exit 2; }
[ "${images[0]}" != "${images[1]}" ] || { echo "repro_containers.sh: the two images must differ" >&2; exit 2; }
command -v pnpm >/dev/null || { echo "repro_containers.sh: pnpm is needed for the pay page that ltr-walletd embeds" >&2; exit 2; }
rm -rf "$work"
mkdir -p "$work/src" "$work/page-src"
git archive "$rev" | tar -x -C "$work/src"
git archive "$rev" | tar -x -C "$work/page-src"
echo "==> the pay page of ${rev:0:12}, for both"
HEAVY_LABEL=repro-paypage scripts/heavy.sh bash -c "$(declare -f release_pay_page_build)
  release_pay_page_build '$work/page-src'" >"$work/page.log" 2>&1 || {
  echo "repro_containers.sh: building the pay page failed: $work/page.log" >&2
  tail -20 "$work/page.log" >&2
  exit 2
}
cp -R "$work/page-src/apps/pay-page/dist" "$work/src/apps/pay-page/dist"
chmod -R a+rX "$work/src"

{
  echo "repro_containers.sh: commit $rev, toolchain $toolchain"
  echo "images: ${images[*]}"
  echo "started: $(date -u +%FT%TZ)"
} >"$report"

side=0
for image in "${images[@]}"; do
  side=$((side + 1))
  tag="lataris-repro:$(echo "$image" | tr -c 'a-zA-Z0-9.\n' '-')-$toolchain"
  echo "==> image $tag (from $image)"
  # rustup-init is checked against its published SHA-256; rustup then checks every toolchain component.
  # The Dockerfile is a file, not stdin: heavy.sh runs the command in the background, without stdin.
  ctx="$work/image$side"
  mkdir -p "$ctx"
  cat >"$ctx/Dockerfile" <<EOF
FROM $image
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \\
      ca-certificates curl binutils libc6-dev libisl23 libmpc3 libmpfr6 && rm -rf /var/lib/apt/lists/*
# One C and C++ compiler for both distributions, so that only the distribution differs: Debian 12's GCC
# 12.2.0-14+deb12u1 (the compiler of contrib/build-image), unpacked from its packages (snapshot.debian.org,
# each by SHA-256) into /opt/gcc12, where GCC finds its own parts relative to itself. It compiles RandomX's
# C++ and ring's C and links the programs (cc, c++); the distribution's own gcc is not installed. What stays
# the distribution's: glibc and its headers and start-up objects, binutils, the base system.
RUN set -eu; mkdir -p /opt/gcc12 /tmp/gcc12; cd /tmp/gcc12; \\
    base=http://snapshot.debian.org/archive/debian/20261123T000000Z/pool/main/g/gcc-12; \\
    for e in \\
      cpp-12_12.2.0-14+deb12u1_amd64.deb=fedbb98e877adde83c983c6071537ea25ac52b277ac6e4637d85025949ca1454 \\
      g++-12_12.2.0-14+deb12u1_amd64.deb=68b182badae4ace7d472f1393c559d3532a95a2d70817498b10bb481d2627251 \\
      gcc-12_12.2.0-14+deb12u1_amd64.deb=b46f33cc2ec245e435e043807038cecf4b201ef004800e9dfc1455240360e49d \\
      libgcc-12-dev_12.2.0-14+deb12u1_amd64.deb=d720259380a84f2ffc6fe516eff5cbe9c8a005138e8d6a5748747ba4b3404a82 \\
      libstdc++-12-dev_12.2.0-14+deb12u1_amd64.deb=d28def6c23630432b57cb38a4c2fd67a79d4e0484027386ca6e8d6005c3d7a73; do \\
      name="\${e%%=*}"; sum="\${e##*=}"; \\
      curl --proto '=http,https' -sSfL -o "\$name" "\$base/\$name"; \\
      echo "\$sum  \$name" | sha256sum -c -; dpkg-deb -x "\$name" /opt/gcc12; \\
    done; \\
    for t in gcc cc; do ln -s /opt/gcc12/usr/bin/x86_64-linux-gnu-gcc-12 /usr/local/bin/\$t; done; \\
    for t in g++ c++; do ln -s /opt/gcc12/usr/bin/x86_64-linux-gnu-g++-12 /usr/local/bin/\$t; done; \\
    cd /; rm -rf /tmp/gcc12; cc --version | head -1; c++ --version | head -1
ENV RUSTUP_HOME=/opt/rustup CARGO_HOME=/opt/cargo PATH=/opt/cargo/bin:\$PATH
RUN set -eu; base=https://static.rust-lang.org/rustup/dist/x86_64-unknown-linux-gnu; \\
    curl --proto '=https' --tlsv1.2 -sSfO "\$base/rustup-init"; \\
    curl --proto '=https' --tlsv1.2 -sSf "\$base/rustup-init.sha256" | sed 's# .*#  rustup-init#' > rustup-init.sha256; \\
    sha256sum -c rustup-init.sha256; chmod +x rustup-init; \\
    ./rustup-init -y --no-modify-path --profile minimal --default-toolchain $toolchain -c rustfmt -c clippy; \\
    rm rustup-init rustup-init.sha256; chmod -R a+rX /opt/rustup /opt/cargo
EOF
  HEAVY_LABEL="repro-image-$side" scripts/heavy.sh docker build -q -t "$tag" "$ctx" >"$ctx/build.log" 2>&1 || {
    echo "repro_containers.sh: building the image from $image failed: $ctx/build.log" | tee -a "$report" >&2
    tail -20 "$ctx/build.log" >&2
    exit 2
  }
  w="$work/side$side"
  mkdir -p "$w/home" "$w/cargo" "$w/target" "$w/out"
  name="lataris-repro-$$-$side"
  containers+=("$name")
  echo "==> build $side of ${rev:0:12} in $image"
  status=0
  HEAVY_LABEL="repro-container-$side" scripts/heavy.sh docker run --rm --init --name "$name" \
    --memory "$memory" --user "$(id -u):$(id -g)" \
    -e HOME=/work/home -e CARGO_HOME=/work/cargo -e CARGO_BUILD_JOBS="$jobs" -e LTR_PAY_PAGE=required \
    -v "$work/src:/src:ro" -v "$w:/work" "$tag" \
    bash -c 'set -eu; . /src/scripts/release-env.sh; rustc -vV; cc --version | sed -n 1p; ld --version | sed -n 1p;
             ldd --version | sed -n 1p; release_build /src /work/target;
             release_pay_page_check /src /work/target/release/ltr-walletd;
             for b in "${RELEASE_BINS[@]}"; do cp /work/target/release/$b /work/out/; done' \
    >"$w/build.log" 2>&1 || status=$?
  if [ "$status" != 0 ]; then
    echo "repro_containers.sh: the build in $image failed (exit $status): $w/build.log" | tee -a "$report" >&2
    tail -20 "$w/build.log" >&2
    exit 2
  fi
  {
    echo
    echo "side $side: $image"
    sed -n '1,/^LLVM version/p' "$w/build.log" | grep -E '^(rustc|host|LLVM)' | sed 's/^/  /'
    grep -E '^(cc|gcc|GNU ld|ldd)' "$w/build.log" | sed 's/^/  /'
  } >>"$report"
done

layout_ok=1
images_text="${images[*]}"
compare_sides "identical in ${images[*]}" "DIFFER between ${images[*]}"
