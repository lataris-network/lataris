# The pinned build image for Lataris releases (linux/amd64): the release binaries, the web apps, the
# website, the point-of-sale server and the Linux desktop installers (.deb and AppImage). Two builders who
# build one commit in this image should get the same bytes; see README.md in this folder, docs/RELEASE.md
# and docs/TESTING.md ("One pinned image", "The whole release in the pinned image").
#
#   docker build -t lataris-build-image contrib/build-image        (the context is this folder only)
#   scripts/release.sh --in-image                                    (builds this image, then the release in it)
#
# Why: the release build links the C start-up objects of GCC and glibc, compiles ring's C and RandomX's C++ with the
# system's cc, so the same commit built on Debian 12 and on Ubuntu 24.04 gave different bytes for every
# binary. The desktop app links WebKitGTK and GTK, and its AppImage carries them, so they come from here
# too. Debian 12 (glibc 2.36) is also the oldest glibc the artifacts are built against, so they start on
# Debian 12 and newer systems. Everything the build takes from the system is fixed here:
#   - the base image, by the digest of its linux/amd64 manifest (as
#     `docker buildx imagetools inspect debian:bookworm` shows it: index sha256:1d04200c2ece1d4d…, the image
#     the two-distribution comparison used, created 2026-11-23);
#   - the Debian packages, from snapshot.debian.org at one fixed time (the date of that image), the ones
#     named here at exact versions; apt still checks the archive's signatures (debian-archive-keyring of
#     the base image), so plain http is enough. The snapshot also fixes the version of every dependency.
#     Every installed package and version is written to /usr/share/lataris-build-image/packages.txt;
#   - rustup-init, by version and SHA-256 (as static.rust-lang.org publishes it); rustup then checks
#     every toolchain component against the SHA-256 of the channel manifest it fetches over https (it does
#     not check a signature);
#   - the Rust toolchain of rust-toolchain.toml (scripts/repro_containers.sh --pinned and
#     scripts/release.sh --in-image refuse to run when the two differ);
#   - Node.js, pnpm, cargo-cyclonedx and the AppImage tools, each by version and SHA-256 (below; no
#     `continuous` or `latest` download anywhere);
#   - SOURCE_DATE_EPOCH, locale and time zone.
# The values are ENV, not ARG, so `--build-arg` cannot change them silently; changing one is a commit.
# No network when the release is built: the dependencies are fetched first (`cargo fetch --locked`,
# `pnpm fetch --frozen-lockfile`), then the build runs with `docker run --network none`;
# CARGO_NET_OFFLINE is true unless a run sets it.
# Not pinned: the image's own bytes (layer dates, apt's logs); the image ID is not expected to be the same
# for two builders. What must match is packages.txt, toolchain.txt, tools.txt and the release's files.
FROM --platform=linux/amd64 debian:bookworm@sha256:bcaa875e17c4f1b71b5713e1ae5ae9ae71d1c4613ddd356fce7a6f5c27b6a82e

ENV LATARIS_DEBIAN_SNAPSHOT=20261123T000000Z \
    LATARIS_RUSTUP_VERSION=1.29.3 \
    LATARIS_RUSTUP_SHA256=b1c8cb14e30889e7e2999e6b69e62d9e9b9ffc0f4df8180564d306d9680e6c55 \
    LATARIS_RUST_TOOLCHAIN=1.100.1 \
    SOURCE_DATE_EPOCH=1795392000 \
    LANG=C.UTF-8 \
    LC_ALL=C.UTF-8 \
    TZ=UTC \
    DEBIAN_FRONTEND=noninteractive

SHELL ["/bin/bash", "-o", "pipefail", "-c"]

# Debian bookworm at the snapshot time, nothing else. Valid-Until has passed for an old snapshot, so it is
# not checked; the signatures are. The versions are those of the snapshot (Packages of bookworm,
# bookworm-updates and bookworm-security at that time): a different version fails the
# build instead of changing the toolchain.
RUN set -eu; \
    rm -f /etc/apt/sources.list /etc/apt/sources.list.d/*; \
    printf '%s\n' \
      'Types: deb' \
      "URIs: http://snapshot.debian.org/archive/debian/${LATARIS_DEBIAN_SNAPSHOT}" \
      'Suites: bookworm bookworm-updates' \
      'Components: main' \
      'Signed-By: /usr/share/keyrings/debian-archive-keyring.gpg' \
      '' \
      'Types: deb' \
      "URIs: http://snapshot.debian.org/archive/debian-security/${LATARIS_DEBIAN_SNAPSHOT}" \
      'Suites: bookworm-security' \
      'Components: main' \
      'Signed-By: /usr/share/keyrings/debian-archive-keyring.gpg' \
      >/etc/apt/sources.list.d/snapshot.sources; \
    printf '%s\n' 'Acquire::Check-Valid-Until "false";' 'Acquire::Retries "5";' \
      'APT::Install-Recommends "false";' >/etc/apt/apt.conf.d/10lataris-snapshot; \
    apt-get update; \
    apt-get install -y --no-install-recommends \
      ca-certificates=20250419~deb12u2 \
      curl=7.88.1-10+deb12u15 \
      gcc=4:12.2.0-3 \
      gcc-12=12.2.0-14+deb12u1 \
      cpp-12=12.2.0-14+deb12u1 \
      g++=4:12.2.0-3 \
      g++-12=12.2.0-14+deb12u1 \
      libstdc++-12-dev=12.2.0-14+deb12u1 \
      libgcc-12-dev=12.2.0-14+deb12u1 \
      libgcc-s1=12.2.0-14+deb12u1 \
      binutils=2.40-2 \
      binutils-x86-64-linux-gnu=2.40-2 \
      libbinutils=2.40-2 \
      libc6=2.36-9+deb12u14 \
      libc6-dev=2.36-9+deb12u14 \
      libc-dev-bin=2.36-9+deb12u14 \
      linux-libc-dev=6.1.192-2 \
      libcrypt-dev=1:4.4.33-2; \
    rm -rf /var/lib/apt/lists/* /var/cache/apt/*.bin; \
    mkdir -p /usr/share/lataris-build-image; \
    dpkg-query -W -f '${Package}=${Version}\n' | LC_ALL=C sort >/usr/share/lataris-build-image/packages.txt

# rustup and the toolchain, readable by any user (builds run as the builder's own user ID).
ENV RUSTUP_HOME=/opt/rustup \
    CARGO_HOME=/opt/cargo \
    PATH=/opt/cargo/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
RUN set -eu; \
    curl --proto '=https' --tlsv1.2 -sSf -o /tmp/rustup-init \
      "https://static.rust-lang.org/rustup/archive/${LATARIS_RUSTUP_VERSION}/x86_64-unknown-linux-gnu/rustup-init"; \
    echo "${LATARIS_RUSTUP_SHA256}  /tmp/rustup-init" | sha256sum -c -; \
    chmod +x /tmp/rustup-init; \
    /tmp/rustup-init -y --no-modify-path --profile minimal \
      --default-toolchain "${LATARIS_RUST_TOOLCHAIN}" -c rustfmt -c clippy; \
    rm /tmp/rustup-init; \
    chmod -R a+rX /opt/rustup /opt/cargo; \
    { rustc -vV; cc --version | sed -n 1p; ld --version | sed -n 1p; ldd --version | sed -n 1p; } \
      >/usr/share/lataris-build-image/toolchain.txt
# `sed -n 1p`, not `head -1`: head closes the pipe after one line, glibc's ldd (a bash script) then dies of
# SIGPIPE on its next printf, and with pipefail (SHELL above) that fails the whole step.

# The desktop app and its installers. WebKitGTK 4.1, GTK 3, libsoup 3 and D-Bus are what
# the Tauri app links; librsvg, appindicator and libxdo are the rest of Tauri's Linux prerequisites. The
# appindicator headers are needed by every desktop build, the Windows installer's included: the Tauri CLI looks
# for the library with pkg-config on the build system whenever the app has a tray icon, and stops without it
# ("Can't detect any appindicator library"); the app loads it at run time, so the .deb names it. Then the
# tools that pack the installers: dpkg-deb and dpkg-shlibdeps (.deb), mksquashfs (AppImage), and the GTK
# helper programs linuxdeploy's GTK plugin runs (gdk-pixbuf-query-loaders, gtk-query-immodules-3.0,
# glib-compile-schemas); and Python 3 for the SBOM merge. Same snapshot as above, versions as its Packages
# files give them; the snapshot fixes the versions of their dependencies as well.
# packages.txt is written again, now with everything.
RUN set -eu; \
    apt-get update; \
    apt-get install -y --no-install-recommends \
      libwebkit2gtk-4.1-dev=2.50.6-1~deb12u2 \
      libjavascriptcoregtk-4.1-dev=2.50.6-1~deb12u2 \
      libgtk-3-dev=3.24.38-2~deb12u3 \
      libsoup-3.0-dev=3.2.3-0+deb12u2 \
      libdbus-1-dev=1.14.10-1~deb12u1 \
      librsvg2-dev=2.54.7+dfsg-1~deb12u1 \
      libayatana-appindicator3-dev=0.5.92-1 \
      libxdo-dev=1:3.20160805.1-5 \
      pkg-config=1.8.1-1 \
      file=1:5.44-3 \
      dpkg-dev=1.21.23 \
      squashfs-tools=1:4.5.1-1 \
      xz-utils=5.4.1-1+deb12u2 \
      libgtk-3-bin=3.24.38-2~deb12u3 \
      libglib2.0-bin=2.74.6-2+deb12u9 \
      libgdk-pixbuf2.0-bin=2.42.10+dfsg-1+deb12u4 \
      python3=3.11.2-1+b1; \
    rm -rf /var/lib/apt/lists/* /var/cache/apt/*.bin; \
    dpkg-query -W -f '${Package}=${Version}\n' | LC_ALL=C sort >/usr/share/lataris-build-image/packages.txt

# Node.js and pnpm for the web apps (the versions the repository's own checks use: node v26.13.0,
# packageManager pnpm@12.21.0), cargo-cyclonedx for the SBOM, and the AppImage tools. Each file is
# fetched over https from a fixed release (no `continuous` or `latest` tag) and checked against the
# SHA-256 written here (from nodejs.org SHASUMS256.txt; the npm registry's sha512 for the two
# pnpm packages, then sha256 of the same files; the digests GitHub lists for the release assets; the
# crates.io index checksum for the tauri-bundler crate):
#   - pnpm 12 is a native program in @pnpm/exe.linux-x64, put where the `pnpm` package's own installer
#     puts it (over its placeholder, beside the dist/ it reads);
#   - linuxdeploy at tauri-apps/binary-releases tag linuxdeploy-07333c6, the build the Tauri CLI 2.13.0
#     (tauri-bundler 2.11.0) uses;
#   - its GTK plugin, the script the Tauri CLI embeds, taken from the tauri-bundler 2.11.0 crate;
#   - the AppRun Tauri puts in its AppImages (tag apprun-old);
#   - the AppImage runtime, AppImage/type2-runtime tag 20251108 (static; needs no libfuse2 on the user's
#     system). The AppImage is assembled with mksquashfs from the snapshot and this runtime, not with
#     linuxdeploy's AppImage output plugin, whose appimagetool fetches a `continuous` runtime and stamps the
#     image with the build time (docs/DESKTOP.md, "Installers");
#   - Tauri's GStreamer plugin for asset:// media, which the .deb carries; the Tauri CLI checks the same
#     SHA-256 and would download it otherwise.
ENV LATARIS_NODE_VERSION=26.13.0 \
    LATARIS_NODE_SHA256=d28a96af6c38596f6d9d97c0ee531c13d238d757742387d1928de822d959e997 \
    LATARIS_PNPM_VERSION=12.21.0 \
    LATARIS_PNPM_SHA256=0791469382b579869c51827759876616bc3eae5296d8fa880bbc3c9c1e8cf6f7 \
    LATARIS_PNPM_EXE_SHA256=5e853227a4fa387a95cf6f61400a83d1fc7e3164943c00e275f8756b75939de2 \
    LATARIS_CYCLONEDX_VERSION=0.5.10 \
    LATARIS_LINUXDEPLOY_URL=https://github.com/tauri-apps/binary-releases/releases/download/linuxdeploy-07333c6/linuxdeploy-x86_64.AppImage \
    LATARIS_LINUXDEPLOY_SHA256=36a2d7e274d12e1050d0e9ecfe11d339ed54720b2bec464c286d53f8b07f5c62 \
    LATARIS_APPRUN_URL=https://github.com/tauri-apps/binary-releases/releases/download/apprun-old/AppRun-x86_64 \
    LATARIS_APPRUN_SHA256=f30140a43a0a59e46db21bdefdf749b9e9f2c6946e92afabbacf98b8ae73fb4f \
    LATARIS_APPIMAGE_RUNTIME_URL=https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-x86_64 \
    LATARIS_APPIMAGE_RUNTIME_SHA256=2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d \
    LATARIS_TAURI_BUNDLER_URL=https://static.crates.io/crates/tauri-bundler/tauri-bundler-2.11.0.crate \
    LATARIS_TAURI_BUNDLER_SHA256=b1bc7341f90f70d045380cc3ed6c4169f67402c9105cea24ed2c373b826f3373 \
    LATARIS_GST_PLUGIN_URL=https://github.com/tauri-apps/tauri-gstreamer-plugin/releases/download/gst-plugin-tauri-v0.0.2/libgsttauriasset-x86_64.so \
    LATARIS_GST_PLUGIN_SHA256=7e94585bd146e20022df4fee574f10967840bae9ded3b5099a13b182cdb0d2f8
RUN set -eu; \
    fetch() { curl --proto '=https' --tlsv1.2 -sSfL --retry 3 -o "$2" "$1"; echo "$3  $2" | sha256sum -c -; }; \
    tools=/opt/lataris-tools; mkdir -p "$tools/tauri-cache/tauri/gstreamer-1.0/x86_64" /opt/node /opt/pnpm; \
    fetch "https://nodejs.org/dist/v${LATARIS_NODE_VERSION}/node-v${LATARIS_NODE_VERSION}-linux-x64.tar.xz" \
      /tmp/node.tar.xz "${LATARIS_NODE_SHA256}"; \
    tar -xJf /tmp/node.tar.xz -C /opt/node --strip-components=1 --no-same-owner; \
    fetch "https://registry.npmjs.org/pnpm/-/pnpm-${LATARIS_PNPM_VERSION}.tgz" /tmp/pnpm.tgz "${LATARIS_PNPM_SHA256}"; \
    tar -xzf /tmp/pnpm.tgz -C /opt/pnpm --strip-components=1 --no-same-owner; \
    fetch "https://registry.npmjs.org/@pnpm/exe.linux-x64/-/exe.linux-x64-${LATARIS_PNPM_VERSION}.tgz" \
      /tmp/pnpm-exe.tgz "${LATARIS_PNPM_EXE_SHA256}"; \
    tar -xzOf /tmp/pnpm-exe.tgz package/pnpm >/opt/pnpm/pnpm; \
    chmod 0755 /opt/pnpm/pnpm; \
    ln -s /opt/pnpm/pnpm /usr/local/bin/pnpm; \
    fetch "${LATARIS_LINUXDEPLOY_URL}" "$tools/linuxdeploy-x86_64.AppImage" "${LATARIS_LINUXDEPLOY_SHA256}"; \
    fetch "${LATARIS_APPRUN_URL}" "$tools/AppRun-x86_64" "${LATARIS_APPRUN_SHA256}"; \
    fetch "${LATARIS_APPIMAGE_RUNTIME_URL}" "$tools/runtime-x86_64" "${LATARIS_APPIMAGE_RUNTIME_SHA256}"; \
    fetch "${LATARIS_TAURI_BUNDLER_URL}" /tmp/tauri-bundler.crate "${LATARIS_TAURI_BUNDLER_SHA256}"; \
    tar -xzOf /tmp/tauri-bundler.crate tauri-bundler-2.11.0/src/bundle/linux/appimage/linuxdeploy-plugin-gtk.sh \
      >"$tools/linuxdeploy-plugin-gtk.sh"; \
    fetch "${LATARIS_GST_PLUGIN_URL}" "$tools/tauri-cache/tauri/gstreamer-1.0/x86_64/libgsttauriasset.so" \
      "${LATARIS_GST_PLUGIN_SHA256}"; \
    chmod 0755 "$tools/linuxdeploy-x86_64.AppImage" "$tools/AppRun-x86_64" "$tools/runtime-x86_64" \
      "$tools/linuxdeploy-plugin-gtk.sh"; \
    rm -f /tmp/node.tar.xz /tmp/pnpm.tgz /tmp/pnpm-exe.tgz /tmp/tauri-bundler.crate; \
    CARGO_BUILD_JOBS=4 cargo install --locked --quiet cargo-cyclonedx --version "${LATARIS_CYCLONEDX_VERSION}"; \
    rm -rf /opt/cargo/registry /opt/cargo/git; \
    chmod -R a+rX /opt/node /opt/pnpm /opt/cargo "$tools"; \
    node_v="$(/opt/node/bin/node --version)"; pnpm_v="$(pnpm --version)"; cdx_v="$(cargo cyclonedx --version)"; \
    [ "$node_v" = "v${LATARIS_NODE_VERSION}" ] && [ "$pnpm_v" = "${LATARIS_PNPM_VERSION}" ]; \
    { echo "node $node_v"; echo "pnpm $pnpm_v"; echo "$cdx_v"; \
      mksquashfs -version | sed -n 1p; dpkg-deb --version | sed -n 1p; \
      (cd "$tools" && find . -type f | LC_ALL=C sort | xargs sha256sum); } \
      >/usr/share/lataris-build-image/tools.txt

# The AppImage tools, for apps/desktop/scripts/bundle-linux.sh. LTR_TAURI_TOOLS_CACHE is copied into the
# build's XDG_CACHE_HOME, where the Tauri CLI looks for the GStreamer plugin before it downloads one.
ENV PATH=/opt/node/bin:/opt/cargo/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin \
    LTR_LINUXDEPLOY=/opt/lataris-tools/linuxdeploy-x86_64.AppImage \
    LTR_LINUXDEPLOY_GTK_PLUGIN=/opt/lataris-tools/linuxdeploy-plugin-gtk.sh \
    LTR_APPRUN=/opt/lataris-tools/AppRun-x86_64 \
    LTR_APPIMAGE_RUNTIME=/opt/lataris-tools/runtime-x86_64 \
    LTR_TAURI_TOOLS_CACHE=/opt/lataris-tools/tauri-cache

# The Windows release, cross-built here (scripts/release.sh; apps/desktop/scripts/bundle-windows.sh): the
# x86_64-pc-windows-gnu target of the same toolchain (rustup checks it against the channel manifest), MinGW-w64
# (the C and C++ compilers and the linker, the win32-threads variant only, so nothing can link
# libwinpthread-1.dll; the C++ compiler builds the vendored RandomX, crates/ltr-randomx, whose C++ runtime is
# linked statically, so no libstdc++-6.dll ships),
# Debian's NSIS (makensis with its 32-bit stubs, plugins and headers in /usr/share/nsis, where the Tauri
# CLI looks for them on Linux) and 7-Zip, which lists the installer's files for the release's own check.
# Then tauri's NSIS plugin, nsis_tauri_utils, at the version and SHA-256 the Tauri CLI's bundler checks
# (tauri-bundler 2.11.0, NSIS_PLUGINS): the zip and each of its three DLLs. It is unpacked into
# LTR_TAURI_TOOLS_CACHE as tauri/NSIS-plugins/nsis_tauri_utils-VERSION/Plugins/<target>/, where the bundler
# finds it valid and downloads nothing.
ENV LATARIS_NSIS_TAURI_UTILS_VERSION=0.6.1 \
    LATARIS_NSIS_TAURI_UTILS_SHA256=83aede92017ac290a7f2bd606b01950cab2c0e88093d5f2dc9d2ae83bd94db96 \
    LATARIS_NSIS_TAURI_UTILS_X86_UNICODE_SHA256=fc918620b9b0cf5166bf2d341e961c60a10b27161f668225e6bff41e5371a8b9 \
    LATARIS_NSIS_TAURI_UTILS_X86_ANSI_SHA256=f4987cf181a1b52dcdce0fc0ce5e1674bee9b6d10bda9bfd69e136b36d517014 \
    LATARIS_NSIS_TAURI_UTILS_AMD64_UNICODE_SHA256=5dc24f5ceb783d7e90bfbe62548cfbb059b1cb9ad7618cbdbfa28fa5d3b992d6
RUN set -eu; \
    apt-get update; \
    apt-get install -y --no-install-recommends \
      gcc-mingw-w64-x86-64-win32=12.2.0-14+deb12u1+25.2+b1 \
      gcc-mingw-w64-x86-64-win32-runtime=12.2.0-14+deb12u1+25.2+b1 \
      g++-mingw-w64-x86-64-win32=12.2.0-14+deb12u1+25.2+b1 \
      gcc-mingw-w64-base=12.2.0-14+deb12u1+25.2+b1 \
      binutils-mingw-w64-x86-64=2.40-2+10.4 \
      mingw-w64-x86-64-dev=10.0.0-3 \
      mingw-w64-common=10.0.0-3 \
      nsis=3.08-3+deb12u1 \
      nsis-common=3.08-3+deb12u1 \
      p7zip-full=16.02+really26.02+dfsg-0+deb12u1 \
      p7zip=16.02+really26.02+dfsg-0+deb12u1; \
    rm -rf /var/lib/apt/lists/* /var/cache/apt/*.bin; \
    dpkg-query -W -f '${Package}=${Version}\n' | LC_ALL=C sort >/usr/share/lataris-build-image/packages.txt; \
    rustup target add x86_64-pc-windows-gnu; \
    chmod -R a+rX /opt/rustup; \
    fetch() { curl --proto '=https' --tlsv1.2 -sSfL --retry 3 -o "$2" "$1"; echo "$3  $2" | sha256sum -c -; }; \
    fetch "https://github.com/tauri-apps/nsis-tauri-utils/releases/download/nsis_tauri_utils-v${LATARIS_NSIS_TAURI_UTILS_VERSION}/nsis_tauri_utils.zip" \
      /tmp/nsis-tauri-utils.zip "${LATARIS_NSIS_TAURI_UTILS_SHA256}"; \
    plugin=/opt/lataris-tools/tauri-cache/tauri/NSIS-plugins/nsis_tauri_utils-${LATARIS_NSIS_TAURI_UTILS_VERSION}; \
    mkdir -p "$plugin"; \
    python3 -I -c 'import sys, zipfile; zipfile.ZipFile(sys.argv[1]).extractall(sys.argv[2])' /tmp/nsis-tauri-utils.zip "$plugin"; \
    printf '%s  %s\n' \
      "${LATARIS_NSIS_TAURI_UTILS_X86_UNICODE_SHA256}" "$plugin/Plugins/x86-unicode/nsis_tauri_utils.dll" \
      "${LATARIS_NSIS_TAURI_UTILS_X86_ANSI_SHA256}" "$plugin/Plugins/x86-ansi/nsis_tauri_utils.dll" \
      "${LATARIS_NSIS_TAURI_UTILS_AMD64_UNICODE_SHA256}" "$plugin/Plugins/amd64-unicode/nsis_tauri_utils.dll" | sha256sum -c -; \
    rm -f /tmp/nsis-tauri-utils.zip; \
    chmod -R a+rX /opt/lataris-tools; \
    { rustup target list --installed | sed 's/^/rust target /'; x86_64-w64-mingw32-gcc --version | sed -n 1p; \
      x86_64-w64-mingw32-ld --version | sed -n 1p; echo "makensis $(makensis -VERSION)"; } \
      >>/usr/share/lataris-build-image/toolchain.txt; \
    { 7z i | sed -n '/^7-Zip/p'; \
      (cd /opt/lataris-tools && find tauri-cache/tauri/NSIS-plugins -type f | LC_ALL=C sort | xargs sha256sum); } \
      >>/usr/share/lataris-build-image/tools.txt

# The web wallet's browser build (its wallet core compiled to wasm32, ADR 0021): the wasm32-unknown-unknown
# target of the same toolchain (rustup checks it against the channel manifest), and wasm-bindgen-cli at the
# version of the wasm-bindgen crate in Cargo.lock (the two must match; scripts/release_test.sh holds them
# together), built --locked from its crate, fetched from crates.io and checked against the SHA-256 the
# crates.io index lists for it.
ENV LATARIS_WASM_BINDGEN_VERSION=0.2.130 \
    LATARIS_WASM_BINDGEN_SHA256=c37f6904387d19a319525c74af274c73912f3871c35555aa49f3ea64ebb2fc7a
RUN set -eu; \
    rustup target add wasm32-unknown-unknown; \
    chmod -R a+rX /opt/rustup; \
    fetch() { curl --proto '=https' --tlsv1.2 -sSfL --retry 3 -o "$2" "$1"; echo "$3  $2" | sha256sum -c -; }; \
    fetch "https://static.crates.io/crates/wasm-bindgen-cli/wasm-bindgen-cli-${LATARIS_WASM_BINDGEN_VERSION}.crate" \
      /tmp/wasm-bindgen-cli.crate "${LATARIS_WASM_BINDGEN_SHA256}"; \
    tar -xzf /tmp/wasm-bindgen-cli.crate -C /tmp; \
    CARGO_BUILD_JOBS=2 cargo install --locked --quiet --path "/tmp/wasm-bindgen-cli-${LATARIS_WASM_BINDGEN_VERSION}"; \
    rm -rf /tmp/wasm-bindgen-cli.crate "/tmp/wasm-bindgen-cli-${LATARIS_WASM_BINDGEN_VERSION}" /opt/cargo/registry /opt/cargo/git; \
    chmod -R a+rX /opt/cargo; \
    [ "$(wasm-bindgen --version)" = "wasm-bindgen ${LATARIS_WASM_BINDGEN_VERSION}" ]; \
    echo "rust target wasm32-unknown-unknown" >>/usr/share/lataris-build-image/toolchain.txt; \
    wasm-bindgen --version >>/usr/share/lataris-build-image/tools.txt

# Builds take their dependencies from a cargo home and a pnpm store fetched beforehand, never from the
# network.
ENV CARGO_NET_OFFLINE=true \
    CARGO_TERM_COLOR=never
