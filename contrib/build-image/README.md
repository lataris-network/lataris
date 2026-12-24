# The pinned build image

`Dockerfile` here defines the one system in which Lataris releases are built: the release binaries for
Linux (x86-64) and Windows (x86-64, cross-built), the web apps, the website, the point-of-sale server, and
the desktop app's Linux installers and Windows installer. Two
people who build the same commit in it independently should get the same bytes, and can say so by
comparing `SHA256SUMS`.

```sh
scripts/release.sh --in-image [COMMIT]       # builds this image, then the whole release in it (docs/RELEASE.md)
scripts/repro_release.sh [COMMIT]            # that, twice, compared byte for byte
```

**Status.** The whole release (server tarball, point of sale, `.deb`, AppImage, SBOM) has been built twice
in this image on one machine, from empty work directories at different paths, and every file came out
identical (`scripts/repro_release.sh`; docs/TESTING.md, "The whole release in the pinned image"). The
release binaries alone, built twice in containers that also differ in user ID
(`scripts/repro_containers.sh --pinned`), were identical too, with the same hashes. Two builders on two
machines have not compared yet.

## Why
The release build depends on the build system's C toolchain: it links GCC's and glibc's start-up objects,
and `ring`'s C and assembly are compiled with the system's `cc`. The same commit built on Debian 12 and
on Ubuntu 24.04 gave different bytes for every binary (`docs/TESTING.md`, "Two distributions"). The
Rust toolchain alone is not enough; the whole build system has to be the same.

## What is pinned
| What | How |
|---|---|
| Base image | `debian:bookworm`, by the digest of its linux/amd64 manifest (`sha256:bcaa875e…`, index `sha256:1d04200c…`, created 2026-11-23), as `docker buildx imagetools inspect debian:bookworm` shows it. Debian 12's glibc (2.36) is what the artifacts are built against, so none needs a newer one. Measured: the release programs and the `.deb`'s files need glibc 2.34; the AppImage needs 2.35 (WebKitGTK and cairo; it leaves libcups to the system), so it starts on Ubuntu 22.04 and newer (docs/DESKTOP.md, "Installers") |
| Debian packages | `snapshot.debian.org` at `20261123T000000Z` (bookworm, bookworm-updates, bookworm-security); the C toolchain by exact version (GCC 12.2.0-14+deb12u1, binutils 2.40-2, glibc 2.36-9+deb12u14, linux-libc-dev 6.1.192-2), and, for the desktop app, WebKitGTK 4.1 2.50.6-1~deb12u2, GTK 3.24.38-2~deb12u3, libsoup 3.2.3-0+deb12u2, dpkg-dev 1.21.23, squashfs-tools 4.5.1-1 and the rest named in the Dockerfile. The snapshot fixes every dependency's version too. apt checks the archive signatures with the base image's keyring. The image lists every installed package in `/usr/share/lataris-build-image/packages.txt` |
| rustup | `rustup-init` 1.29.3, checked against its SHA-256 written in the Dockerfile; rustup then checks each toolchain component against the SHA-256 in the channel manifest it fetches over https (no signature check) |
| Rust | the toolchain of `rust-toolchain.toml` (1.100.1, with rustfmt and clippy, and the `x86_64-pc-windows-gnu` target, which rustup checks against the channel manifest); `repro_containers.sh --pinned` and `release.sh --in-image` refuse a commit where the two differ |
| The browser wallet | the `wasm32-unknown-unknown` target of the same toolchain, and `wasm-bindgen-cli` 0.2.130 (the `wasm-bindgen` of `Cargo.lock`; `scripts/release_test.sh` holds the two together), built `--locked` from its crate, checked by the SHA-256 the crates.io index lists |
| Windows | MinGW-w64 from the same snapshot (`gcc-mingw-w64-x86-64-win32` 12.2.0-14+deb12u1+25.2+b1, win32 threads only, `binutils-mingw-w64-x86-64` 2.40-2+10.4, `mingw-w64-x86-64-dev` 10.0.0-3), NSIS 3.08 (`nsis` 3.08-3+deb12u1, whose stubs and plugins are in `/usr/share/nsis`) and 7-Zip (`p7zip-full`), and tauri's NSIS plugin `nsis_tauri_utils` 0.6.1, its zip and its three DLLs each by the SHA-256 the Tauri CLI's bundler (tauri-bundler 2.11.0) checks, unpacked where the bundler finds it, so it downloads nothing. `scripts/release_test.sh` holds those values against the bundler's |
| Node.js, pnpm | node v26.13.0 (nodejs.org tarball) and pnpm 12.21.0 (the `pnpm` package and its native program `@pnpm/exe.linux-x64`), each by SHA-256 |
| cargo-cyclonedx | 0.5.10, `cargo install --locked` (crates checked against its own `Cargo.lock`) |
| AppImage tools | linuxdeploy (tauri-apps/binary-releases tag `linuxdeploy-07333c6`, the build the Tauri CLI 2.13.0 uses), its GTK plugin (the script the Tauri CLI embeds, from the tauri-bundler 2.11.0 crate), Tauri's AppRun (tag `apprun-old`), the AppImage runtime (AppImage/type2-runtime tag `20251108`), and Tauri's GStreamer plugin (tag `gst-plugin-tauri-v0.0.2`), each by SHA-256 (GitHub's published digests; the crates.io index checksum for the crate). No `continuous` or `latest` download. `/usr/share/lataris-build-image/tools.txt` lists the versions and the files' SHA-256 |
| Environment | `SOURCE_DATE_EPOCH=1795392000` (2026-11-23 00:00 UTC; `release.sh` sets the commit time instead), `LANG=LC_ALL=C.UTF-8`, `TZ=UTC` |
| Network | none while anything is built: dependencies are fetched first (`cargo fetch --locked`, `pnpm fetch --frozen-lockfile`), the build runs with `--network none` (`CARGO_NET_OFFLINE=true` is the image's default) |

The values are `ENV` lines, not build arguments, so `--build-arg` cannot change them. Changing one is a
commit, and it changes the binaries. `scripts/release_test.sh` checks that every download in the
Dockerfile has its SHA-256 beside it, that none comes from a `continuous`, `latest` or `nightly` tag, and
that every Debian package is named at a version.

Not pinned: the image's own bytes (layer dates, apt's logs). Two builders' image IDs are not expected to
match; what has to match is `packages.txt`, `toolchain.txt` and `tools.txt` (in the same folder of the
image; `release.sh --in-image` writes their SHA-256 to `target/release-build/logs/image.txt`) and the
release's files. The image is linux/amd64 only; it builds the Windows files by cross-compiling. Building it needs network (Docker Hub, snapshot.debian.org,
static.rust-lang.org, nodejs.org, registry.npmjs.org, crates.io, github.com); it is about 3 GB; snapshot.debian.org is slow and sometimes refuses busy clients, so a failed
`apt-get` is worth one retry before anything else. If Docker Hub ever stops serving that digest, the
Dockerfile has to move to a new one, in a commit, and the comparison has to be run again.

## Building a release as an independent builder
From a checkout of the repository you trust, for the tag or commit `REV`:

```sh
scripts/release.sh --in-image --dist "$HOME/lataris-release-REV" REV
cat target/release-build/logs/image.txt            # the image's package, toolchain and tool lists
cat "$HOME/lataris-release-REV/SHA256SUMS"
```

`release.sh --in-image` does what the commands below spell out: it builds the image of the commit's own
Dockerfile (the context is that folder, the Dockerfile alone), fetches the dependencies with network, and
builds everything from `git archive` of the commit in one container with `--network none`, as your user
ID. The build needs about 8 GB of memory for the container and takes a while; `RELEASE_JOBS` and
`RELEASE_MEMORY` set the cargo jobs and the container's memory. The source and work paths do not matter:
the source directory and the cargo home are mapped to `/lataris` and `/cargo` for rustc (`RUSTFLAGS`)
and for the C compiler (`CFLAGS`), for the release binaries and the desktop app (`scripts/release-env.sh`).
Neither path may contain white space.

The same for the release binaries alone, by hand (bash or zsh):

```bash
rev=REV
out="$HOME/lataris-build-$rev"
mkdir -p "$out/image" "$out/src" "$out/work"
git archive "$rev" | tar -x -C "$out/src"          # exactly the commit, nothing uncommitted
git show "$rev:contrib/build-image/Dockerfile" > "$out/image/Dockerfile"
img="lataris-build-image:$rev"
docker build -t "$img" "$out/image"                # the context is that folder, the Dockerfile alone
docker run --rm "$img" cat /usr/share/lataris-build-image/packages.txt | sha256sum

opts=(--rm --init --user "$(id -u):$(id -g)" -e HOME=/work/home -e CARGO_HOME=/work/cargo
      -v "$out/src:/src:ro" -v "$out/work:/work")
# 1. The dependencies of Cargo.lock, and the pay page that ltr-walletd embeds (network; /src writable here only).
docker run "${opts[@]}" -e CARGO_NET_OFFLINE=false "$img" \
  bash -c 'mkdir -p "$HOME" && cd /src && cargo fetch --locked'
docker run --rm --init --user "$(id -u):$(id -g)" -e HOME=/work/home -v "$out/src:/src" -v "$out/work:/work" "$img" \
  bash -c 'cd /src && pnpm install --frozen-lockfile && pnpm -r --filter "@ltr/pay-page..." --if-present run build'
# 2. The release build (no network).
docker run "${opts[@]}" --network none "$img" bash -c '
  set -eu; . /src/scripts/release-env.sh; LTR_PAY_PAGE=required release_build /src /work/target
  cd /work/target/release && sha256sum "${RELEASE_BINS[@]}" > /work/SHA256SUMS'
cat "$out/work/SHA256SUMS"
```

## Comparing
Each builder publishes, or sends the other, three things: the commit ID, `image.txt` (or at least the
SHA-256 of `packages.txt`), and `SHA256SUMS`. Then:

```bash
diff their-SHA256SUMS my-SHA256SUMS && echo "same release"
```

- Same `packages.txt`, `toolchain.txt` and `tools.txt`, and same `SHA256SUMS`: both built the same bytes
  from that commit.
- Same lists, different `SHA256SUMS`: something outside the image reaches the release. That is a bug to
  report (with both files), not a reason to try again until it matches. `scripts/repro_release.sh` lists
  which members of an archive or installer differ.
- Different lists: the two images are not the same; compare the lists first.

## The checks in this repository
- `scripts/repro_release.sh [COMMIT]`: the whole release twice (`release.sh --in-image`, from empty work
  directories mounted at different paths in the container, with different host names; the Windows files
  are built from `/lataris-windows` in both), every file compared. The report is `target/repro-release/report.txt`. docs/TESTING.md, "The whole release in the
  pinned image", describes what it shows.
- `scripts/repro_containers.sh --pinned [COMMIT]`: the release binaries twice, in two containers that also
  differ in user ID; on a difference it lists which ELF sections differ. The report is
  `target/repro-pinned/report.txt`. It passed on a version of this image from before the desktop app's
  packages were added (the C toolchain is the same); docs/TESTING.md, "One pinned image".

Both are long jobs, run by hand or by `.github/workflows/repro.yml`.
