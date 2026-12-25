# The desktop app (`apps/desktop`)

A Tauri 2 app that runs a Lataris node (`latarisd`) and wallet service (`ltr-walletd`) as child
processes on this computer and shows the web wallet that `ltr-walletd` serves. It is a launcher and a
window. It holds no keys and has no wallet logic of its own.

**Networks.** The app offers main, Testnet and, for developers, regtest. A new install starts on main, whose
coins have value; Testnet's and regtest's have none. An install that already chose Testnet stays there (the
saved choice wins), and Settings switches between them: the app stops its node and wallet service and starts
them on the other network's folder (`<dir>/<network>/`, each with its own wallets).

**Network names.** The public test network is called Testnet everywhere the app shows a network: the
first-run screen, the network tag in the header, the status and the log. Its identifier is `devnet`, which
stays in what the app passes to the programs (`--network devnet`), in the data folder
(`<dir>/devnet/`), in the ports and in `settings.json` (which also reads `"network": "testnet"` as
devnet).

```
Lataris (Tauri)
 ├─ window "main"    the app's own screen (apps/desktop/src): first run, status, log, errors,
 │                    watch-only setup, the offline signer, the backup reminder
 │                    └─ IPC: status, logs, configure, restart, open_wallet (sign_in), quit,
 │                       create_watch_only, import_watch_keys, cold_import, cold_sign, cold_frames,
 │                       cold_save, dismiss_backup_reminder, log_history, set_preferences,
 │                       set_native_text, set_mining, open_link, save_diagnostics,
 │                       check_updates_now, dismiss_link_notice
 ├─ window "wallet"  http://127.0.0.1:<wallet port>/  (the web wallet, served by ltr-walletd)
 │                    no IPC, no other origin, no new windows, nothing kept on disk; saves only
 │                    files it made itself, where you choose (see "Files the wallet window saves")
 └─ supervisor thread (what it runs depends on the mode, see "Modes")
      ├─ latarisd     --network <n> --datadir <d> --rpcport <p> --p2pport <p+1> [--prune <MiB>] [--addnode <peer>…]
      └─ ltr-walletd  --network <n> --datadir <d> [--walletdir <d>/<n>/watch-only] --rpcport <p+2>
                      --node-url http://127.0.0.1:<p>/ --web-dir <dist>
      (with "Use Tor": latarisd --proxy <address>, ltr-walletd --swap-proxy <address>)
```

The app has three **modes** (chosen on the first-run screen and in Settings): its own node and wallet
service (the default, above); the wallet service alone against a node on another computer; and an
offline signer that runs neither and listens on nothing. Each mode can use a watch-only wallet
instead of the spending one, except the offline signer. See "Modes" below.

## Build
The app is its **own Cargo workspace** (`apps/desktop/src-tauri`, with its own `Cargo.lock` and
`target/`). The main workspace never compiles Tauri; `scripts/check.sh` runs the desktop crate's
`cargo clippy -- -D warnings` and `cargo test` in a step of their own, after the web apps (which build
`apps/desktop/dist`), and so does a job of `.github/workflows/check.yml`. Linux needs WebKitGTK 4.1,
libsoup 3, GTK 3, librsvg and ayatana-appindicator (the `-dev` packages).

Builds are heavy, so run them through `scripts/heavy.sh`, which runs one heavy job at a time under a lock
(a machine can add a memory watchdog in an untracked `.heavy.local`); `scripts/env.sh` puts the rustup
toolchain in `~/.cargo/bin` first on `PATH`:

```sh
. scripts/env.sh
# The programs the app runs, and the web wallet it shows:
HEAVY_LABEL=ltr-bins scripts/heavy.sh cargo build --locked -p latarisd -p ltr-walletd
HEAVY_LABEL=wallet-web scripts/heavy.sh pnpm --filter @ltr/wallet-web build
# The app (debug build, no installer): apps/desktop/src-tauri/target/debug/lataris-desktop
HEAVY_LABEL=desktop CARGO_BUILD_JOBS=4 scripts/heavy.sh pnpm --filter @ltr/desktop run desktop:build
```

| Script (`pnpm --filter @ltr/desktop run …`) | What it does |
|---|---|
| `build` | the app's own screen only (`vite build` into `apps/desktop/dist`); the root `pnpm build` runs it |
| `typecheck`, `test` | `tsc --noEmit`, Vitest (quick; the root scripts run them) |
| `desktop:build` | `tauri build --debug --no-bundle`: a debug binary with the screen embedded |
| `desktop:release` | `tauri build --no-bundle`: an optimised binary. It is a packaged-mode binary (see "Where the app finds the programs"): it runs only the `bin/latarisd`, `bin/ltr-walletd` and `wallet-web/` next to it in `target/release`, which only `desktop:bundle` puts there (and does not refresh) |
| `desktop:stage` | `scripts/stage.mjs` alone: check and copy the programs and the web wallet for bundling |
| `desktop:bundle` | `scripts/bundle-linux.sh --from-release <tarball> --out <dir>`: the `.deb` and the AppImage from a release tarball, reproducibly; it needs the pinned image's tools, and `scripts/release.sh --in-image` runs it there (see "Installers") |
| `desktop:verify` | `scripts/verify-bundle.mjs [--deb F] [--appimage F] [--epoch N] [--glibc-max V]`: checks the installers (see "Installers") |
| `desktop:dev` | `tauri dev`: the app with the screen served by Vite on 127.0.0.1:1420 |

There is no `e2e` script: the app needs a display, so it has no headless end-to-end test yet.

### Installers (Linux: `.deb` and AppImage)
The installers are part of every release: `scripts/release.sh --in-image` builds them in the pinned image
(`contrib/build-image`, Debian 12), from the release's own program tarball, and lists them in the
release's `SHA256SUMS` (docs/RELEASE.md). That is the only supported way to build them:

```sh
scripts/release.sh --in-image                   # dist/Lataris_<version>_amd64.deb and .AppImage, among the rest
scripts/repro_release.sh                        # the same twice, compared byte for byte
```

In the image, `release.sh` runs `apps/desktop/scripts/bundle-linux.sh --from-release
dist/lataris-<version>-x86_64-unknown-linux-gnu.tar.gz --out dist` (`desktop:bundle`). It needs the image's
tools (linuxdeploy, the AppImage runtime, dpkg-shlibdeps, mksquashfs, Tauri's GStreamer plugin) and
`SOURCE_DATE_EPOCH`, and stops at once without them. Its steps:

1. **Stage** (`scripts/stage.mjs --from-release`): `latarisd`, `ltr-walletd`, `ltr-wallet-cli` and the web
   wallet come out of the release tarball unchanged, after its SHA-256 is checked against the
   `SHA256SUMS` beside it, so the installers carry byte for byte the programs of the tarball.
   `BUILD-INFO.txt` records the tarball, its hash and every staged file's hash.
2. **Build the app** (`tauri build --bundles deb`, with `src-tauri/tauri.bundle.conf.json`), with the source
   directory and cargo home remapped as for the release binaries. Tauri's own `.deb` is an intermediate.
3. **Pack the `.deb` again.** Every file dated `SOURCE_DATE_EPOCH` (the commit time) and owned by root,
   modes 0755 or 0644. `Depends` is worked out by `dpkg-shlibdeps` from every ELF file in the package (the
   app, the three programs, Tauri's GStreamer plugin), so it names each library package at the version
   Debian 12's symbol files require, `libc6` included. `libayatana-appindicator3-1`, which the tray icon
   loads at run time (no ELF file names it), is added by name. `Installed-Size` is counted from the files (dpkg's
   rule), `md5sums` is in name order, and `dpkg-deb --root-owner-group` packs it with xz on one thread.
4. **Assemble the AppImage** the way the Tauri CLI does: the `.deb`'s files in an AppDir, WebKitGTK's helper
   programs (`WebKitNetworkProcess`, `WebKitWebProcess`, `WebKitGPUProcess`, the injected bundle), Tauri's
   AppRun, the largest icon, and linuxdeploy with the GTK plugin Tauri embeds (which bundles GTK, WebKitGTK
   and their libraries, gdk-pixbuf loaders, GLib schemas and input modules, and rewrites WebKit's helper
   path). Two differences from the Tauri CLI: the programs, the web wallet and `BUILD-INFO.txt` are added
   after linuxdeploy, so they stay byte for byte the tarball's (linuxdeploy would set a `RUNPATH` in them;
   they need nothing but glibc); and the file system image is made by `mksquashfs` (names sorted, owner root,
   no extended attributes, every date and the image's own time `SOURCE_DATE_EPOCH`, zstd) and written after
   the pinned type2 runtime, instead of by linuxdeploy's AppImage plugin, whose `continuous` download and
   build-time stamps made the earlier AppImages differ on every build. Tauri's GStreamer plugin is left out
   of the AppImage, as the Tauri CLI leaves it out unless the media framework is bundled. The tray icon's
   libraries are carried (`libayatana-appindicator3.so.1`, `libayatana-indicator3.so.7`,
   `libayatana-ido3-0.4.so.0`, `libdbusmenu-gtk3.so.4`, `libdbusmenu-glib.so.4`, passed to linuxdeploy one by
   one with `--library`): the app does not link them, `tray-icon` loads the first with `dlopen`, so linuxdeploy
   would never deploy them, and the system's copy is built against the system's GLib, which the bundled
   (Debian 12's) GLib cannot serve. AppRun puts the image's `usr/lib` first on `LD_LIBRARY_PATH`, so the
   `dlopen` finds the bundled copy before the system's.
5. **Verify** both (`scripts/verify-bundle.mjs`, below).

| Installed from | `.deb` | AppImage |
|---|---|---|
| the app | `/usr/bin/lataris-desktop` | `usr/bin/lataris-desktop` in the image |
| `latarisd`, `ltr-walletd`, `ltr-wallet-cli` | `/usr/lib/Lataris/bin/` | `usr/lib/Lataris/bin/` |
| the web wallet | `/usr/lib/Lataris/wallet-web/` | `usr/lib/Lataris/wallet-web/` |
| `BUILD-INFO.txt` | `/usr/lib/Lataris/BUILD-INFO.txt` | `usr/lib/Lataris/BUILD-INFO.txt` |
| Tauri's GStreamer plugin (asset:// media; unused by this app) | `/usr/lib/Lataris/gstreamer-1.0/` | not carried |
| GTK, WebKitGTK, the tray icon's libraries and their libraries | the distribution's (`Depends`) | bundled, from Debian 12 |
| glibc | the distribution's (`libc6 (>= …)` in `Depends`) | the user's system's: never bundled |

The two programs are Tauri `resources`, not `externalBin` sidecars. Sidecars are installed next to
the app, which for the .deb is `/usr/bin`: every user's `PATH`. A package that put them on the `PATH`
would start a node of whatever network `latarisd` defaults to for anyone who types `latarisd`, outside the
app's settings and ports. In `/usr/lib/Lataris/bin` they are
run only by the app (or by someone who types the full path). The base `tauri.conf.json` names no
resources and keeps `bundle.active` false, so `cargo test`, `cargo clippy`, `desktop:build` and
`desktop:release` need nothing staged.

**`verify-bundle.mjs`** (`desktop:verify`; the last step of `bundle-linux.sh` passes `--deb`,
`--appimage`, `--epoch <commit time>` and `--glibc-max 2.35`) fails when:
- the `.deb`'s `Depends` has no `libc6 (>= X)` with X at least the newest glibc symbol version (`objdump -T`)
  any ELF file in it needs, or does not name `libwebkit2gtk-4.1-0`, `libgtk-3-0` and `libayatana-appindicator3-1`;
- `/usr/bin` holds anything but `lataris-desktop`;
- in either installer, `latarisd`, `ltr-walletd` or `ltr-wallet-cli` is missing from `lib/Lataris/bin` or not
  executable, `BUILD-INFO.txt` or `wallet-web/index.html` is missing, or a staged file (`staged.sha256`) is
  missing or differs;
- with `--epoch`: an entry of the `.deb`'s two archives, or of the AppImage's image, is not owned by 0/0 or
  not dated that time, or the AppImage's image was made at another time;
- the AppImage lacks `AppRun`, its `.desktop` file, its icon, the app or WebKit's helper programs, or carries
  glibc itself (`libc.so.6`, `ld-linux-x86-64.so.2` and the like);
- a library that an ELF file in the AppImage asks for (`NEEDED`, `objdump -p`) is neither a file in the image
  nor one it leaves to the system (`APPIMAGE_HOST_LIBRARIES` in `scripts/stage-lib.mjs`: glibc, the
  compiler's runtime, OpenGL/EGL/GBM/DRM, X11/xcb/Wayland's client libraries, the font stack, com_err,
  gpg-error and GMP, the names in linuxdeploy's excludelist that every desktop with GTK has). The one
  exception is `libcups.so.2` for GTK's CUPS print backend, loaded only for a print dialog. Such a library
  stops the AppImage at start on a system without it;
- the tray icon's five libraries (`APPIMAGE_TRAY_LIBRARIES` in `scripts/stage-lib.mjs`) are not files in the
  image, or are in a directory AppRun does not put on `LD_LIBRARY_PATH` (it puts `usr/lib` first, and the check
  reads that from AppRun itself), so that the app's `dlopen` of the tray library would find the system's copy.
  The libraries they ask for in turn are covered by the check before it;
- with `--glibc-max`: an ELF file in either installer needs a newer glibc than that.

It reads the AppImage's image with `unsquashfs` at the runtime's end (computed from its ELF header); it
never runs the AppImage.

**What the installers are and need.** Measured on a release built in the pinned image (docs/TESTING.md,
"The whole release in the pinned image"): built twice, byte for byte the same both times, and
`verify-bundle.mjs` passed on both. Every ELF file in them was built against Debian 12's glibc 2.36, so none
can need a newer one.

| | `Lataris_0.1.1_amd64.deb` | `Lataris_0.1.1_amd64.AppImage` |
|---|---|---|
| Size | 22,486,768 bytes | 115,395,064 bytes (runtime 944,632; squashfs, zstd, 1 MiB blocks, 613 entries) |
| SHA-256 | `111bcba324bd684b36818b3bea72ffd7e6575be8f7a98052d54988894029bfa2` | `9a29fd84af8f89f32c7f7040f77e5355c27dfb6e65bcc4877db9d5c0a9ad6b8d` |
| Newest glibc needed | 2.34 (the app and the three programs; the GStreamer plugin 2.17) | 2.35 (WebKitGTK and cairo; the app and programs 2.34). The AppImage leaves out libcups and uses the system's, which GTK needs only for printing. It carries `libasound.so.2` (Debian 12's, glibc 2.34), which WebKitGTK's speech library `libflite` needs and linuxdeploy's excludelist leaves out: `bundle-linux.sh` passes it with `--library`. The build measured here did not carry it and did not start where the system has no ALSA library (Debian 12, Ubuntu 22.04 and 24.04 with GTK installed: "libasound.so.2: cannot open shared object file"); its size and hash are those of that build. It also carries `libharfbuzz.so.0` (Debian 12's 6.0, glibc 2.33), which the excludelist leaves out too: the bundled pango needs HarfBuzz 3.3 and 4.0 functions, and with Ubuntu 22.04's 2.7.4 the AppImage stopped at start ("libpango-1.0.so.0: undefined symbol: hb_ot_layout_get_horizontal_baseline_tag_for_script", exit 127) |
| Dependencies | `Depends: libc6 (>= 2.34), libcairo2 (>= 1.10.0), libdbus-1-3 (>= 1.9.14), libgcc-s1 (>= 4.2), libgdk-pixbuf-2.0-0 (>= 2.36.9), libglib2.0-0 (>= 2.65.1), libgstreamer1.0-0 (>= 1.14.0), libgtk-3-0 (>= 3.21.5), libjavascriptcoregtk-4.1-0, libsoup-3.0-0 (>= 3.0.3), libwebkit2gtk-4.1-0 (>= 2.41.90)` (dpkg-shlibdeps) | none declared; it carries GTK, WebKitGTK 2.50.6, the tray icon's libraries and their libraries from Debian 12 (209 ELF files, before the tray icon's libraries were added) |
| Where it should run | Debian 12 and newer; Ubuntu releases whose packages meet `Depends` (apt refuses it, with the reason, where they do not) | systems with glibc 2.35 or newer: Ubuntu 22.04 and newer, Debian 12 and newer |

Installing and starting them is `scripts/desktop_smoke.sh` (below). It found the two libraries the
AppImage now carries: without `libasound.so.2` the AppImage stopped at start (exit 127) on Debian 12,
Ubuntu 22.04 and 24.04, and without `libharfbuzz.so.0` on Ubuntu 22.04. The AppImage with `libharfbuzz.so.0`
carried, built by `bundle-linux.sh` in the pinned image from a release tarball (the `.deb` came out byte for
byte the release's; `verify-bundle.mjs` passed), passed all five checks on Ubuntu 22.04
(`SMOKE_IMAGES=ubuntu:22.04 SMOKE_KINDS=appimage scripts/desktop_smoke.sh`). Before that, `ldd -r` over its
208 ELF files in `ubuntu:22.04`, with the library path its AppRun sets, found no undefined symbol and no
missing version; the AppImage without it had 36 files reaching pango's three HarfBuzz symbols, and nothing
else. The same run found the tray icon's libraries: the AppImage that carried none of them stopped at start
(exit 101, `Failed to load ayatana-appindicator3 or appindicator3 dynamic library`) on Ubuntu 24.04, whose
GLib is 2.80, with and without the distribution's `libayatana-appindicator3-1` (installed, its
`libayatana-ido3-0.4.so.0` needs `g_once_init_leave_pointer`, which GLib 2.80 added and the bundled GLib lacks; not installed, there is nothing to
load), and the `.deb` stopped the same way on a system that had lost that package. With the tray icon's five
libraries carried (214 ELF files, glibc 2.35 still the newest needed) the AppImage and the `.deb`, built twice
in the pinned image from one release tarball with the work directory mounted at two paths and under two host
names, came out byte for byte the same and passed `verify-bundle.mjs`; the whole default set of the smoke test
(the four kinds on Debian 12, Ubuntu 22.04 and Ubuntu 24.04: GLib 2.74, 2.72 and 2.80) passed, and so did the
four on Debian 13 (GLib 2.84, `SMOKE_IMAGES=debian:13`). The AppImage also needs from the system what every Linux desktop has and an AppImage leaves to it (X11 or Wayland, OpenGL, fontconfig,
D-Bus); the type2 runtime needs no `libfuse2`. Nothing checks those on the user's system beforehand: an
AppImage has no dependency list. At build time `verify-bundle.mjs` checks that the image asks the system
for nothing beyond that list (above). A release of another commit gives other hashes; its `SHA256SUMS` lists them.
- **Signatures.** Neither file is signed on its own (no Debian repository signature, no AppImage
  signature). Both are listed in the release's `SHA256SUMS`, which maintainers sign with SSH keys
  (`release.sh --sign`; check with `release.sh --verify`, docs/RELEASE.md). A release counts as signed
  once two maintainers have signed it with the keys `contrib/release-signers` lists.
- **Linux x86-64 only** in this pipeline. macOS and Windows installers are built by the release workflow
  (`.github/workflows/release-desktop.yml`) on those systems' runners, outside this pipeline and its reproducibility check (see "Building on macOS
  and Windows").

### Smoke test of the installers
`scripts/desktop_smoke.sh [DIST]` installs each installer in a clean container and runs it: for each of
`debian:12`, `ubuntu:24.04` and `ubuntu:22.04` (`SMOKE_IMAGES`; `debian:13` has GLib 2.80 or newer too), four
kinds (`SMOKE_KINDS`):
- `deb`: the `.deb` through `apt-get install`, which must resolve its `Depends` from the distribution
  (`libayatana-appindicator3-1` among them);
- `appimage`: the AppImage (run extracted, `APPIMAGE_EXTRACT_AND_RUN=1`) on top of `libgtk-3-0`, `libgl1`,
  `libegl1`, `libgbm1`, `libgpg-error0`, `libgmp10` and `libcom-err2`, which stand for what a desktop system
  has and an AppImage leaves to it, and no appindicator library: the tray icon must come from the libraries
  the AppImage carries;
- `appimage-host-tray`: the same, on a system that also has the distribution's `libayatana-appindicator3-1`.
  Where the distribution's GLib is 2.80 or newer (Ubuntu 24.04) that library needs `g_once_init_leave_pointer`
  (added in GLib 2.80), which the GLib the AppImage carries does not have, so the tray icon must come from the AppImage's libraries and not
  the system's;
- `deb-no-tray`: the `.deb`, then `libayatana-appindicator3-1` removed again: the app must start without a
  tray icon and say so in its log (`no tray icon`).

As an unprivileged user, in a D-Bus session under `xvfb-run`, with a regtest `settings.json` so the first-run
screen is skipped, it checks that `latarisd` and `ltr-walletd` start as the app's children, that the wallet
service serves the web wallet on `127.0.0.1:47574`, that the "Lataris Wallet" window opens, that the tray icon
was made from the library the kind expects (the app's memory map names it: the AppImage's own, or the
system's) or, for `deb-no-tray`, that the app went without one; then it closes the main window with
`WM_DELETE_WINDOW` (what a window manager sends for the close button, which the app treats as Quit) and checks
that within two minutes no app, `latarisd`, `ltr-walletd` or WebKit process is left, the app exited 0, and its
log has no panic.

```sh
scripts/release.sh --in-image                   # or any DIST holding Lataris_*_amd64.deb and .AppImage
scripts/desktop_smoke.sh                        # DIST defaults to dist/
SMOKE_IMAGES="ubuntu:24.04" SMOKE_KINDS="appimage appimage-host-tray" scripts/desktop_smoke.sh dist   # some combinations
```

It needs docker and network (apt in the containers) and runs each container under `scripts/heavy.sh`. The
report is `target/desktop-smoke/report.txt`, with one log per combination (the app's last 40 log lines
included). In these containers only, WebKit's sandbox is off (`WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS=1`:
bubblewrap cannot make namespaces in an unprivileged container) and rendering is in software; an installed
app on a desktop runs with neither. Its findings and results are under "What the installers are and
need" above.

### Building on macOS and Windows
The app and the programs it runs are ported to macOS and Windows (behind `cfg`, Linux unchanged). In CI,
`check.yml`'s `macos` job builds and tests the Rust workspace on macOS 15, and `release-desktop.yml` builds
the desktop app on macOS and Windows runners. No macOS or Windows installer has been installed and tried
yet, and the desktop app has not been run on either system.

- **What compiles.** macOS: CI builds the Rust workspace and runs its tests there; cross-compiled from Linux,
  everything passes `cargo check` for `aarch64-apple-darwin` except `ltr-walletd`, whose `ring` dependency
  needs the macOS SDK. Windows: the node, the wallet service, the wallet CLI and the desktop app build for
  the MinGW target (`x86_64-pc-windows-gnu`); `ltr-explorer`, `ltr-faucet` and `ltr-pool` stay
  Unix-only (they use Unix signals); `ltr-miner` builds for it too and is released as a file of its own.
- **Installers** come from `.github/workflows/release-desktop.yml`, on macOS and Windows runners (on `v*`
  tags and by hand). The Windows installer is an NSIS one (installing for the current user, no
  administrator rights, no MSI); the macOS files are `Lataris_<version>_aarch64.dmg` and `.app.zip`
  and `Lataris_<version>_x64.dmg` and `.app.zip`. They are unsigned unless the signing secrets are set
  (Apple Developer ID and notarisation, a Windows code-signing certificate). They are built outside `scripts/release.sh`, so they
  are not in the release's `SHA256SUMS` and not covered by its reproducibility check (docs/RELEASE.md).
- **By hand**, on the target system: build `latarisd` and `ltr-walletd` for it (`cargo build --release
  --locked --target <triple> -p latarisd -p ltr-walletd`), build the web wallet, stage them with
  `node scripts/stage.mjs --target <triple>` (programs from `target/<triple>/release`, checked as Mach-O or
  PE, `.exe` names on Windows, never stripped), then
  `pnpm exec tauri build --target <triple> --config src-tauri/tauri.bundle.macos.conf.json` (or
  `tauri.bundle.windows.conf.json`).
- **Where things go.** On a Mac the programs live in `Lataris.app/Contents/Resources/bin`; on Windows, where
  the installer puts the app for the current user only, in `%LOCALAPPDATA%\Programs\Lataris\bin`. The app's
  data is in `%LOCALAPPDATA%\Lataris Desktop` on Windows, `~/Library/Application Support/Lataris Desktop`
  on a Mac and `~/.lataris-desktop` on Linux (see "Data folder"). When `HOME` is not set on Windows, the
  node and the wallet service default to `%LOCALAPPDATA%\Lataris`.
- **Windows specifics.** An offline signer on Windows 10 needs WebView2 installed first, from Microsoft's
  offline installer (it cannot be downloaded on a machine kept off the network). The children run in a job
  object: if the app is killed, the job object ends the node at once, without the clean stop (and flush)
  that Quit gives.

Rust checks, in `apps/desktop/src-tauri`:

```sh
HEAVY_LABEL=desktop-clippy CARGO_BUILD_JOBS=4 scripts/heavy.sh \
  sh -c 'cd apps/desktop/src-tauri && cargo clippy --locked --all-targets -- -D warnings'
HEAVY_LABEL=desktop-test CARGO_BUILD_JOBS=4 scripts/heavy.sh \
  sh -c 'cd apps/desktop/src-tauri && cargo test --locked'
```

`apps/desktop/dist` must exist before the Rust crate compiles (Tauri embeds it), so run `build` first.

## Run
```sh
apps/desktop/src-tauri/target/debug/lataris-desktop
```

### First run
The first screen asks for four things. They are saved in `~/.config/org.lataris.desktop/settings.json`
(mode 0600). After that, the app starts with them straight away. **Settings** changes them, which
restarts both programs.

| Choice | Default | |
|---|---|---|
| How the app runs | node and wallet on this computer | or wallet here with the node on another computer (`"mode": "remote"`, with `"remote"`), or offline signer (`"mode": "cold"`); see "Modes". A `settings.json` from before the modes is read as the default |
| Watch-only wallet | off | `"watch_only": true`: the wallet lives in `<dir>/<network>/watch-only/` (see "Modes"); not with the offline signer |
| Network | main | main is the first choice, Testnet the second; regtest is under **Developer**, a disclosure below them (open when regtest is the saved choice). A saved choice wins, so a Testnet install stays on Testnet |
| Data directory | `%LOCALAPPDATA%\Lataris Desktop` (Windows), `~/Library/Application Support/Lataris Desktop` (macOS), `~/.lataris-desktop` (Linux) | the node uses `<dir>/<network>/`, the wallet `<dir>/<network>/wallet/`; created with mode 0700 when new (on Windows, an owner-only ACL). An existing directory must be private (see "Another local user" below). The screen shows it as a plain line ("The app keeps its data in …") with the real node and wallet folders under it, a **Change…** button (the system's folder dialog) and, once changed, **Use the default folder**; a path can also be typed behind **Type a path instead**. See "Data folder and logs" |
| Peers | none | up to 8 addresses, `ip` or `ip:port`, each passed as `--addnode` |
| Storage | full node | or pruned: `--prune <MiB>`, at least 3,072 MiB on Testnet (1 on regtest); the newest 2,880 blocks are always kept |

**Testnet joins the public seeds.** The app starts the node with latarisd's own seed settings, so a Testnet
node finds its first peers through the network's DNS seeds (`crates/ltr-p2p/src/seeds.rs`, docs/TESTNET.md)
and needs no peer typed in. Until one answers, the status says "No peers yet. Looking for other testnet
nodes". Peers added in the form are connected to as well: to join the test network that `devnet/up.sh`
starts on this computer (docs/DEVNET.md), add `127.0.0.1:47433` (its node 1). The app's own ports differ
from that network's, so both run side by side. Testnet coins come from the faucet ("Get test coins" on the
dashboard), from mining or from another wallet.

**Pruning and restoring a wallet.** A wallet restored from its 24 words reads every block from height 0
(`getblock`), to find its coins. A pruned node no longer has the old blocks, so once it has pruned, a
restore fails on the first missing block, and the restored wallet does not show its coins (`docs/NODE.md`,
"Indexes, pruning and repair"). Restore on a full node, or before the node has pruned. A wallet created new starts at the
current height and is not affected.

If the `latarisd` found has no `--prune` option (an older build), the screen says so and offers a full
node only. The app checks `latarisd --help` once, and only when the settings run the app's own node
(with the `LTR_*` variables removed from its environment): a remote-node app and the offline signer
never run `latarisd` at all.

### Where the app finds the programs
**A packaged app (every release build)** runs only what it was installed with, from its resource
directory `<app dir>/../lib/Lataris` (`<app dir>` is the directory of its executable, as
`/proc/self/exe` gives it: the .deb's `/usr/lib/Lataris`, the AppImage's `usr/lib/Lataris`):
- `latarisd`, `ltr-walletd` and (offline signer) `ltr-wallet-cli` from `<resources>/bin`;
- the web wallet from `<resources>/wallet-web`.

Only when that `lib/Lataris` directory does not exist, which is the case for a release binary run from
`src-tauri/target/release` after `desktop:bundle` (Tauri's build step copies the resources there), the
resource directory is `<app dir>` itself (`target/release/bin/`, `target/release/wallet-web/`).
Programs of the same names next to the app's executable are not used.

It reads no environment variable for them (not `LTR_DESKTOP_BIN_DIR`, `LTR_DESKTOP_WEB_DIR` or
`$APPDIR`), searches no `PATH` and no repository, and refuses to start when `settings.json` names a
`bin_dir` or `web_dir`. That is reported as a settings problem ("Change the settings and start
again"), not a missing program: reinstalling would not touch `settings.json`. A debug build reads the
same file (both use `org.lataris.desktop`), so a `bin_dir` set for development reaches an installed
app. Opening **Settings** and saving removes both keys in a packaged app; a debug build keeps them
when it saves. If a program really is missing, the screen says to reinstall the app. There is no
developer override in a release build: to run other programs, use a debug build.

**A development build (debug)** looks for `latarisd` and `ltr-walletd` (and, for the offline signer,
`ltr-wallet-cli`) in these places, in order:
1. `bin_dir` in `settings.json` (edit the file to set it);
2. `$LTR_DESKTOP_BIN_DIR`;
3. the app's own directory;
4. the repository it was built in (`target/debug`, then `target/release`).

and for the built web wallet (a directory with `index.html`) in `web_dir`, then
`$LTR_DESKTOP_WEB_DIR`, then `<app dir>/wallet-web`, then Tauri's resource directory, then the
repository's `apps/wallet-web/dist`.

## What it does
1. **Checks before starting:** the settings (main refused, absolute paths, prune minimum), that both
   programs and the web wallet exist, that the data directory is private, and that the app's three
   ports for the network are free on 127.0.0.1 (node RPC, P2P, wallet: Testnet 47472–47474, regtest
   47572–47574). These are the networks' default ports plus 40, so the app runs beside a node or wallet
   service on the defaults, such as `devnet/up.sh`'s node 1 and alice. If another program holds a port,
   the app says so and starts nothing. It does not attach to a node it did not start, and could not anyway,
   because it authenticates with the cookie in its own data directory.
2. **Starts `latarisd`**, checks that the program answering on its RPC port is that node (see "Another
   program on the app's ports"), and waits until it answers `getblockchaininfo`, using the cookie in
   `<datadir>/<network>/.cookie`.
3. **Starts `ltr-walletd`**, checks its port the same way, and waits until it answers `getwalletinfo`,
   using the cookie in `<datadir>/<network>/wallet/.cookie`.
4. **Opens the wallet window, signed in** (see the security model). With no wallet yet, the web wallet
   offers to create or restore one.
5. **Watches:** every 2 seconds it asks the node for `getblockchaininfo` and `getpeerinfo` (blocks,
   best header, pruned, peers, and the highest chain a peer past its handshake has shown: its
   `startingheight` or `synced_headers`). The node counts as up to date only when it has such a peer
   and no peer shows a longer chain. Right after a peer connects, the node's best header is still its
   own tip, so the best header alone would call it up to date. The screen shows the result and a log of both programs'
   output (the last 5,000 lines, in memory only).
6. **If a child exits on its own**, the screen shows which one, its exit status and its last 40 lines,
   with advice and a **Restart** button. If the node exits, the app stops the wallet service too and
   closes the wallet window. If the wallet service exits, the node keeps running.
7. **On quit** (the Quit button, or closing the main window): it closes the wallet window, stops
   `ltr-walletd`, then `latarisd`. For each, it sends the RPC `stop`, waits (wallet 20 s, node 60 s),
   then SIGTERM, waits (10 s, 20 s), then SIGKILL to that PID's process group. Then it exits. On Windows
   the signal is Ctrl-Break, which cannot reach a child without a console the app can attach to; a child
   that took the RPC stop still gets the signal's wait (it is writing its state), so the node always has
   its 80 s before the kill. A child that took no RPC stop and gets no signal is killed at once.

**Restart** goes through the same stop sequence, then starts both programs again.

### When the app does not open, or antivirus software removes a program

**An error before the window.** The installed app has no console, so an error before its window exists used to end
it without a word. The reason is now written to `lataris-desktop-startup.log` in the log folder (on Windows
`%LOCALAPPDATA%\Lataris Desktop\logs`), with the time, the version and the system, and Windows shows it in a message
box, in the display language of Windows when the app has it (`startup.rs`). A panic of the app's main thread later on
is reported the same way. A `WebView2` that cannot use its folder never answers and gives no error: after 60 s
without a window the box says so, and the app ends when it is closed. When the `WebView2` runtime is missing, Tauri's own box says so and links to Microsoft's
download; the log has an entry too.

**Antivirus software.** The node holds the RandomX code that checks proof of work, the same code miners use, and
antivirus programs may take it for a miner. On Windows, a program of the installed app that is gone, that the system
refuses to start (`ERROR_VIRUS_INFECTED`, `ERROR_VIRUS_DELETED`, `ERROR_ACCESS_DISABLED_BY_POLICY`, access denied),
or that ended and is gone, is the problem kind `blocked`: the screen says how to allow it in Windows Security
(Virus & threat protection, Protection history), then to press Restart, and only then to install the app again.
`windows-live` (docs/RELEASE.md) runs the published files with Microsoft Defender on.

### Another program on the app's ports
The port check before starting cannot stop a program that takes a port later: between the check and the
child's start, or after a child exits. Such a program could pretend to be the node or the wallet service,
and serve its own page in the wallet window. So the app trusts a port only once the program answering
there shows that it knows the child's cookie, which only your user can read. The check
(`Client::check_identity` in `src-tauri/src/rpc.rs`) needs no change to the children:

- It sends the same harmless call (`getblockchaininfo` to the node, `getwalletinfo` to the wallet
  service) four times at once: once with the cookie and three times with made-up passwords of the same
  form (the cookie's user, 64 random hex digits), the cookie at a random place.
- The child refuses the made-up passwords (HTTP 401) and answers the cookie. Another program cannot tell
  the four apart: one that accepts them all, or refuses them all, is caught. To pass it would have to
  guess which request carries the cookie (one chance in four), and it is caught if it guesses wrong.
- It runs when each child becomes ready (so again after every restart), and before every load of the
  wallet page: opening the wallet window, and **Sign the wallet in again**.
- Until a port passes, no call with the cookie goes to it, not even the RPC `stop`: a child whose port
  is not confirmed is stopped with SIGTERM.
- Another program found: the app closes the wallet window, stops its children and shows "Another
  program answers on port N, not this app's node (or wallet service): it accepted a made-up password"
  (or "it refused the cookie in …"). Stop that program, then press **Restart**.
- A check that settles nothing (nothing listens yet, no cookie yet, no answer in time) is repeated
  every 250 ms; after 20 seconds the log says why.
- Each check makes the child log three warnings about "bad or missing credentials": those are the
  made-up passwords, as the app's next log line says.

### When the wallet window asks you to sign in
The wallet page's session ends when you press **Sign out** in it, after 8 hours without use, or when
walletd restarts. The page then shows its sign-in screen. That screen suggests
`ltr-wallet-cli --network <network> weburl`, which looks in `~/.lataris`, not in the app's data
directory, so it does not reach the app's wallet service. Instead, press **Sign the wallet in again** on
the app's screen. The app asks walletd for a new one-time token and loads `/#token=…` in the same
window. **Show the wallet** only brings the window forward, so it does not end a session that is still
signed in, or the 5-minute browser unlock. (From a terminal, `ltr-wallet-cli --network <network>
--datadir <data directory> weburl --rpcport <wallet port>` also works.)

### Files the wallet window saves
The wallet page saves a few files of its own: a cosigner's key file, a shared wallet's setup file, a
payment waiting for signatures (`.pslt`), the history as CSV, the labels (`.jsonl`) and a vault's
recovery sheet. In the app, **Save** opens the system's own "Save as" dialog over the wallet window, in
Downloads (or Documents) with the page's file name; nothing is written where you did not choose, and
closing the dialog saves nothing. Each screen also offers the file as text to copy.

The window takes only these files, one at a time:
- only a download the page made from its own data: a `blob:` address of the wallet's own origin
  (`blob:http://127.0.0.1:<wallet port>/<id>`), from the wallet window. Any other download (`http:`, `https:`,
  `file:`, `data:`, a file the page links to, anything from the app's own window) is refused;
- only a plain file name: ASCII letters, digits, `-`, `_`, spaces and parentheses, one dot, and one of the
  extensions the wallet saves (`.json`, `.jsonl`, `.csv`, `.pslt`), at most 128 characters, never a leading
  dot, a path, a control or text-direction character, a second extension or a Windows device name such as
  `CON`. The name you choose in the dialog always ends in the file's own extension: one is added when it is
  missing, and a name changed that way never replaces an existing file;
- at most 64 MiB (a setup file of three 1,000-key bundles is about 24 MB; the wallet page makes none larger than this);
- while one file is being saved or its dialog is open, the page's next save is refused, so a page cannot
  stack dialogs.

The webview decides where a download goes before the data arrives, on the window's own thread, where no
dialog can wait for an answer. So the data is first written to a private folder of the app's own (the
system's cache folder for the app, `wallet-saves`, readable only by you), and the dialog opens once it is
complete; the file is then moved where you chose, or removed if you close the dialog or it is too large.
On Linux and macOS only you can read the saved file (mode 0600).
That folder is emptied before each save, when the wallet window closes during a download, when the app exits
and when it starts, the webview's own partial files included. When a file could not be written where you chose,
the app says so and writes no partial file, and a file that was there before stays whole. The page is told only what
became of its own file, saved, not saved or closed (the event `lataris-save`), and never where it is: a setup file can be
ticked as saved only after it was. Opening a file (**Open a file**, "Import labels", a key file or a
payment) uses the system's own file picker, which the page cannot open by itself or point at a file.

### Orphans
The app makes sure no child outlives it:
- Each child is started with `PR_SET_PDEATHSIG = SIGTERM` (Linux). If the app is killed, even by
  SIGKILL, the kernel sends SIGTERM to the children, which then shut down cleanly.
- The supervisor thread that starts the children lives as long as the app, because the signal fires
  when that thread ends.
- Each child has its own process group, so a Ctrl-C in the app's terminal reaches only the app.
- A child handle that is dropped while the child still runs kills it.
- The children get none of the app's `LTR_*` environment variables. A stray `LTR_RPCUSER`,
  `LTR_TXINDEX` or `LTR_WALLETDIR` in your shell therefore cannot change how the app reaches its own
  node.

Only one copy of the app runs at a time (`tauri-plugin-single-instance`). Starting a second copy brings
the first one's window to the front. The node's and the wallet's own lock files also refuse a second
process on the same data directory.

## Modes

### Node on another computer (`"mode": "remote"`)
Only `ltr-walletd` runs here. It asks a node you name for the chain, with the flags it already has
(`ltr-walletd` was not changed for this):

```
ltr-walletd --network <n> --datadir <d> [--walletdir …] --rpcport <p+2>
            --node-url http://<host>:<rpc port>/ (--node-cookie <file> | --node-rpcuser <user>) --web-dir <dist>
            environment: LTR_NODE_RPCPASSWORD=<password>   (with --node-rpcuser only)
```

- **What you give:** the node's host (an IP address or host name; nothing that could add a scheme,
  user, path or port), its RPC port, and either a copy of its cookie file (an absolute path) or its RPC
  user and password. `ltr-walletd` refuses to start when that node is on another network.
- **The cookie file** gives full RPC access to that node, so before every start the app refuses one
  that another local user could read or replace: it must be a file that belongs to you (or root) and
  that no one else may read or write (`chmod 600`; group read is allowed only for your own group),
  every link in the path must belong to you or root, and every directory above it must belong to you
  or root, without write access for others unless it has the sticky bit. A copy made with the default
  umask (0644) is refused with the reason.
- **Where the credentials are kept:** in `settings.json` (mode 0600, written atomically to a new file,
  as before). The password goes to `ltr-walletd` in its environment (`LTR_NODE_RPCPASSWORD`), never on
  its command line, which any local user can read with `ps`; `/proc/<pid>/environ` is readable only by
  your user. It is never logged and never sent to the screen: the screen receives the settings
  without it, plus whether one is saved. Saving with the password field empty keeps the saved one, but
  only for the same host, port and user, so a password is never sent to a node it was not given for.
  Choosing another mode drops the credentials from `settings.json`.
- **The warning.** The screen shows it before you can save (a box to tick), and on the status screen
  while the mode is in use. The tick is for one node: changing the host or port away from the saved
  node unticks it, so another node is never saved on the old acknowledgement. The acknowledgement is
  not stored in `settings.json`: a file written by hand with a remote node starts without the screen
  having asked, though the status screen still shows the warning:
  - that node learns your wallet's addresses, so it can work out your balances, and sees what you send
    first;
  - it could lie about the chain: hide payments to you, show payments that are not in the chain, or
    report fewer confirmations. The wallet checks what it can: at start, that the node is on the
    network you chose; for each block, that it has the hash the node named (`getblock` result
    re-hashed) and that it follows on from the last block the wallet read. It does **not** check proof
    of work or ask a second node;
  - the connection is **plain HTTP**: `ltr-walletd`'s node client speaks nothing else, so the password
    and every request cross the network unencrypted. Use a trusted network, or an SSH tunnel (host
    `127.0.0.1`);
  - keys stay on this computer, and payments are signed here.
- **Plain HTTP across the network.** When the node is not on this computer (its host is anything but
  `localhost`, `127.0.0.0/8` or `::1`), the form and the status screen show a second warning of their
  own, "The connection to <host> is not encrypted": the node's RPC password or cookie and the wallet's
  addresses cross the network as plain text, and another computer on the way could read them or pretend
  to be the node. The mode stays allowed, for a node on your own network, but the safe choices are an
  SSH tunnel (for example `ssh -N -L 47432:127.0.0.1:47432 you@node-host`, then host `127.0.0.1`, port
  47432) or a node on this computer (`plainHttpOverNetwork` in `src/model.ts`).
- **Ports:** only the wallet service's port (`p+2`) must be free; the node's two are not used.
- **Status:** the app does not talk to the remote node itself. The screen shows the wallet's synced
  height and the node's height as the node reports it (`getwalletinfo`). If `ltr-walletd` exits (it
  does when it cannot reach the node at start), the problem says to check the address, port and
  credentials.

### Watch-only wallet (`"watch_only": true`)
For a wallet whose keys are on an offline signer. The watch-only wallet lives in
`<dir>/<network>/watch-only/` (`ltr-walletd --walletdir`), apart from a spending wallet in `wallet/`, so
switching the setting never mixes the two. It works with the app's own node or a remote one.

- **Creating it:** on the app's screen, choose the watch-key bundle that `ltr-wallet-cli export-watch`
  wrote on the signer (a file chooser in the window; the app has no file-system plugin) and, if you
  like, a birth height. The app sends it to `createwatchonly` over the wallet service's
  cookie-authenticated API. A newer bundle (`export-watch --start <keypool>`) adds keys with
  `importwatchkeys`. A bundle must be a JSON object, at most 64 MiB; `ltr-walletd` checks the rest
  (format, network).
- **From a phone** (not in the released apps: [KNOWN_ISSUES.md](KNOWN_ISSUES.md), "Wallet")**:** a Lataris phone that is an offline signer shows its public keys as an animated QR code
  ([SIGNER.md](SIGNER.md) section 11). The app cannot use a camera: read the code with another device and
  paste its frames (the lines starting with `LTRW/`) into the card, or choose a text file of them. Text made
  only of such lines goes to `createwatchonly` (or `importwatchkeys`, for a later export) as the list of
  frames; `ltr-walletd` checks them (checksum, network, paths).
- **Until it exists** the wallet window is not opened, not even by the button, because the web wallet
  would offer to create or restore a spending wallet in that directory.
- **It cannot spend**, and the screen says so: a "Watch-only" badge in the top bar and a card that
  says the wallet holds public keys only and makes PSLTs for the signer.
- **Only a watch-only wallet opens.** A wallet is not watch-only because of the folder it is in: a
  spending wallet restored or copied into `watch-only/` would hold keys. Before opening the wallet
  window, the app asks `ltr-walletd` (`getwalletinfo`) and opens it only when the kind is `watchonly`
  (a window already open is closed). For any other kind the card says "This is not a watch-only wallet"
  with the kind reported, instead of "This wallet cannot spend", and the button stays off.

### Offline signer (`"mode": "cold"`)
No node, no wallet service, no network. `ltr-walletd` cannot run without a node (it asks the node for
its network before it starts), so the app uses `ltr-wallet-cli`, from the same place as the other
programs (packaged: `lib/Lataris/bin`; see "Where the app finds the programs"). Each step is one run
of it, with the PSLT on standard input:

| Step | Command (after `--network <n> --walletdir <d>/<n>/wallet`) |
|---|---|
| frames of an animated QR code → PSLT | `frames decode` |
| review | `decode -`: each output judged by this wallet's own keys (`mine`: `receive`, `change`, or none: it pays out), and the reasons the wallet would refuse to sign |
| sign | `sign - --yes`, password in `LTR_WALLET_PASSWORD` (never on the command line, never kept); `ltr-wallet-cli` reviews again and refuses an output called change that does not pay this wallet, or a fee above the limits |
| PSLT → animated QR code | `frames encode -` |

- **Bringing the PSLT:** paste it (base64) or the frames of its animated QR code (lines starting
  `LTRP/`), or choose its file. **The app cannot scan a QR code with a camera**: scan the online
  computer's animated QR code with another device and bring the frames as text.
- **Review:** a table of the outputs with this wallet's judgement ("Back to this wallet (change)",
  "Pays out of this wallet", "Called change, but does NOT pay this wallet"), the amount leaving the
  wallet, the fee and fee rate, and a "Do not sign" box with the refusals. With such a refusal, or a
  PSLT for another network, the screen offers no Sign button.
- **Export:** copy the signed PSLT, save it as `<dir>/<n>/signed/signed-<unix time>.pslt` (directory
  0700, file 0600, never over an existing file), or show it as an animated QR code (the web wallet's
  own component).
- **No socket is opened.** The supervisor starts no child and checks no port (the mode starts even
  with every one of the network's ports taken); the only program run is `ltr-wallet-cli` (not even
  `latarisd --help`: a test checks that neither `latarisd` nor `ltr-walletd` is run), with only
  the four commands above, none of which takes an address or port (`call`, `send`, `health`,
  `events` and `weburl`, the commands that reach a wallet service, are never used). A test checks
  the exact arguments. The app does not switch off the computer's network: keep an offline signer
  off every network.
- **No wallet yet:** the screen shows the command to create one in a terminal (zsh-safe quoting),
  `ltr-wallet-cli --network <n> --walletdir <dir> create` (or `restore`), and notices the new wallet
  without a restart.

### Sync time estimate
While the node (or, with a remote node, the wallet) is behind, the status card shows the progress
(blocks over the highest height known: the best header or a peer's chain; never "100 %" early) and,
once at least 30 seconds of progress are seen, an estimate: "Estimate: 8 to 13 minutes left at the
recent rate (100 blocks a minute). Not a promise: …". The range comes from the rates over the last
10 minutes, as a whole and in its older and newer halves: the fastest made 25 % faster, the slowest
25 % slower. If a recent stretch made no progress, the range has no upper end ("at least …"). The
samples are kept on the screen only and start again when the height goes down (a restart). The node's
`getblockchaininfo` has no `verificationprogress`, so progress is by block count, which treats a
full block and an empty one alike.

### Backup reminder
When the wallet service says a check of the recovery words is due (`getwallethealth`'s
`backup.check_due`: never checked, or more than 90 days ago, for a wallet that has words; a
watch-only wallet has none), the screen shows a reminder with **Open the wallet** (the check is in
the web wallet: Settings, "Check my paper copy") and **Remind me in a week**. Putting it off is saved
in `ui-state.json` next to `settings.json` (mode 0600); it shows again after 7 days. The app asks
`getwallethealth` once a minute while a wallet is loaded. With an `ltr-walletd` that has no
`getwallethealth` (an older build: "method not found"), no reminder is shown and the status card says
that the app cannot tell when the words were last checked.

## Around the node
Everything here is in `src-tauri/src` and is reached from the app's own window only. Its switches are in
`preferences.json` beside `settings.json` (mode 0600), so changing one restarts nothing; the two switches that
change the programs' command lines, "Accept incoming connections" and "Use Tor", are in `settings.json` and restart.

### Data folder and logs
A first run proposes `%LOCALAPPDATA%\Lataris Desktop` on Windows, `~/Library/Application Support/Lataris
Desktop` on macOS and `~/.lataris-desktop` on Linux (`config::default_datadir`), and most people never change it:
the setup screen shows it as a line, "The app keeps its data in <folder>", with the folders the node and the
wallet will really use under it (`<folder>\main` and `<folder>\main\wallet` on Windows). **Change…** opens the
system's folder dialog (whatever is picked goes into a folder named `Lataris` under it, unless it is already named
`Lataris`: `D:\` becomes `D:\Lataris`, `Documents` becomes `Documents\Lataris`); **Use the default folder** goes
back; **Type a path instead** opens the text field. A saved `settings.json` keeps the folder it names.

On Windows the app gives the data folder an owner-only ACL, which covers everything under it, so it takes over only a
folder that is its own: one it made (it writes `.lataris-datadir` in it), an empty one, or one that already holds
`lataris.toml`, a network's folder, or its own `logs` folder (only `lataris-desktop*.log` files in it; the app opens
its log there at every launch, so a fresh install's default folder holds nothing else before setup, and the app marks
it when it makes it). Everything else the app keeps before setup (settings, preferences, the update store) is in its
config folder, not in the data folder. A typed path, or `~`, that names a folder with other files in it (Documents, the
user profile) is refused with "<folder> already holds other files…" and nothing in it is changed; the person picks an
empty or new folder in Settings.

*What a typed folder may be* (the screen and the app check the same rules, `pathProblem` in `model.ts` and
`path_problem` in `config.rs`, so a hand-edited `settings.json` gets no further than the screen):
- Windows: a full path with a drive, `C:\Users\you\Lataris` or `C:/Users/you/Lataris`; a network path,
  `\\server\share\Lataris`; or the home folder, `~`, `~\...`, `~/...` (the user's profile folder).
  A bare drive (`C:\`) or share (`\\server\share`), a relative path (`Lataris`, `.\Lataris`, `C:Lataris`, `\Lataris`)
  and any `..` step, with either separator, are refused. The message gives an example: "Enter a full path, such
  as C:\Users\you\Lataris." Device paths (`\\?\...`, `\\.\...`) are refused with their own message, since they
  skip the system's name rules. So is a name Windows does not allow, naming it: one that ends with a dot or a space, a
  reserved name (`CON`, `PRN`, `AUX`, `NUL`, `COM1` to `COM9`, `LPT1` to `LPT9`, with or without an extension) or one
  with `:` (outside the drive letter), `<`, `>`, `"`, `|`, `?` or `*` in it. None of these is a rule on macOS or Linux.
- macOS and Linux: a path starting with `/`, or `~`, `~/...`; `/` itself, relative paths and `..` are refused. A
  backslash is an ordinary character in a file name there.

The log is also written to `<default data folder>/logs/`: `lataris-desktop.log`,
then `.1.log` to `.4.log`, newest first, each at most 2 MiB (`applog.rs`; at most about 10 MiB in all, mode
0600 on Unix). Every line of the in-memory log (the app's, the node's, the wallet service's, the miner's) goes
there as `2026-12-11T10:20:30.123Z node text`. The log view shows the lines of earlier runs from these files
first, then this run's.

*Programs run by hand on Windows* (the Windows program zip, `WINDOWS.txt` in it): `latarisd.exe`,
`lataris-cli.exe`, `ltr-walletd.exe`, `ltr-wallet-cli.exe` and `ltr-miner.exe` all default to
`%LOCALAPPDATA%\Lataris` (not the app's `Lataris Desktop`, so the two never share a node's files or ports), and find
the node's cookie in `<folder>\main\.cookie` by themselves; `--datadir` (or `LTR_DATADIR`) gives the same other
folder to all of them.

### Tray, background, start at login
A tray icon (Tauri's own, with the menu Show Lataris, Open the wallet, Quit) exists wherever the system has a
tray. On Linux it needs the system's appindicator library (`libayatana-appindicator3.so.1`, or
`libappindicator3.so.1`), which `tray-icon` loads when it builds the icon and stops the program without; the
app tries the same names first (`tray::create`) and, where none loads, or the icon cannot be made for another
reason, starts without a tray icon: it prints `no tray icon: <reason>` to its standard error and puts the line
in its own log. The AppImage carries the library and what it asks for, and the `.deb` depends on
`libayatana-appindicator3-1`, so this is a system that has removed them. **Keep running in the background**
(off by default) makes the close button hide the window instead of
quitting: the node and the wallet keep running and the tray icon brings the window back. It applies only if
the tray icon exists (`tray::close_action`), because a hidden app with nothing to bring it back would be lost;
the screen says so when there is no tray, and the close button then quits the app, as on every system without
a tray icon. A login start (`--background`) shows the window when there is no tray icon to open it from. **Start when I sign in** (off by default, `tauri-plugin-autostart`)
adds the system's login entry (a Windows registry entry, a macOS LaunchAgent, a Linux autostart file) that
starts the app with `--background`; with a tray icon the window then starts hidden. Starting the app again
brings the running one forward.

### Payment notifications
The supervisor reads the wallet's `listtransactions` on each poll. `payments::Watcher` raises "Payment
received" when a new incoming payment appears and "Payment confirmed" when one it saw reaches a block. It
says nothing about what was there when the app started, about payments found while the wallet or the node is
still catching up (a restore would otherwise notify once per old payment), about mining rewards or payments
out, and it folds more than three at once into one "N new payments". The system notification
(`tauri-plugin-notification`) is shown only while "Payment notifications" is on (the default). Its words, and
the tray menu's, come from the screen's catalogue (`native.*` keys) through `set_native_text`; the English
ones in `native.rs` stand until then.

### Payment links
`lataris:` links (`tauri-plugin-deep-link`, scheme from `plugins.deep-link.desktop.schemes` in
`tauri.conf.json`) open the wallet window at `/send?uri=<the link>#token=<one-time sign-in token>`. The app
checks the link first (`deeplink.rs`, the rules of `crates/ltr-wallet/src/payreq.rs`): scheme, an address of
the running network, a decimal amount of at most 8 places, texts without control or text-direction
characters, no repeated or `req-` parameter, at most 4,096 bytes. A link that fails is not opened; the screen
says why. The wallet page and the wallet service check it again, and nothing is paid without Send. A second
start with a link hands it to the running app (`tauri-plugin-single-instance`); a link that arrives before the
wallet service runs waits for it. A link never replaces a payment being written: while the wallet window shows
its Send page, the app asks first ("Open the link" or "Keep my payment", `native.link_*` texts) and opens the
link only on yes; any other page is replaced at once. The Linux `.deb` and AppImage get `MimeType=x-scheme-handler/lataris` in
their `.desktop` file from that configuration; the Windows and macOS installers register the scheme through
the bundle configuration (`tauri.windows.conf.json`, `tauri.macos.conf.json`).

### Updates
`update::check` asks whether a newer version exists. It never downloads or installs anything: its answer
is a version number, the notice's text is fixed and so is its link, `https://lataris.com/download`. No text
or address from the file reaches the screen or the log: a refusal is described in the app's own words. The
daily check runs when "Check for updates once a day" is on, which it is by default only in a build with
release keys (`build.rs` takes them from `contrib/release-signers`); a build without them cannot check, and
`check` returns `Ok(None)` without touching the network. A check is due a day after the last answer and an
hour after the last try. It runs on a thread of its own, a minute after the start at the earliest, so it
never holds up the app; a failed check goes to the app log, and About says that the last check failed.

With "Use Tor" on the check goes through Tor or not at all ("Through Tor").

**The fetch** (`update::fetch_verified`): `GET https://lataris.com/latest.json`, then
`latest.json.<name>.sig` for each release signer in turn until two keys have signed, over HTTPS only
(rustls with ring and the bundled Mozilla roots; no redirect is followed, no cookie or compression), with
the `User-Agent` `Lataris` and no other header that could tell users apart, at most 16 KiB per file, 10 s
per request and 30 s for the whole check.

**What is accepted.** SSH signatures (SSHSIG, made with `ssh-keygen -Y sign -n lataris-update`, checked
in Rust with the `ssh-key` crate) in the namespace `lataris-update` exactly, over the exact bytes fetched,
by **at least two distinct ed25519 keys** the app trusts. A key of `contrib/release-signers` counts when its
line has no `namespaces=` or lists `lataris-update` (exactly; patterns are not expanded); a line with
another key type, `cert-authority`, `valid-after`, `valid-before` or any other option is not used, and a
unit test fails on such a line in the file. One key listed under two names, or signing two files, counts
once. Only then is the file read, strictly: `{"date": "YYYY-MM-DD", "version": "1.2.3"[, "signers_next":
[{"key": "ssh-ed25519 AAAA…", "name": "…"}]]}`, no other or repeated field; the date is a real day at
most one day ahead of the clock; the version is three plain numbers, and a notice appears only when it is
newer than the app's own.

**Replays.** `update-seen.json` (beside `update-signers.json`, owner-only) keeps the highest version and the
latest date of the files accepted. A file with both a lower version and an earlier date, an old signed file
served again to hide a newer release, is refused, and the notice already shown stays; a later file that names
a lower version (a release withdrawn) is taken.

**Key rotation.** When an accepted file names `signers_next` (1 to 16 ed25519 keys, each name and key
once), the app keeps them in `update-signers.json` in its own directory (beside `ui-state.json`, owner-only,
written atomically) and from then on trusts them besides the built-in keys. A file still needs two distinct
keys, so no single key, old or new, can add a key. The keys are taken only from a file whose version is at
least the app's own, and they replace an earlier set only from a strictly newer version, so an old signed
file served again cannot bring back keys that were replaced. The file records the fingerprints of the
built-in keys that vouched for the set; an app built with other keys ignores it.

About shows the version, the programs' versions, the log folder and a "Check now" button.

### Help, diagnostics, bug reports
The Help menu opens the FAQ (`https://lataris.com/faq`), the discussions
(`https://github.com/lataris-network/lataris/discussions`) and a new bug report whose text holds the app's
version, the system and the network, and nothing else. The screen never gives the app an address: it names a
link (`open_link`) and `links.rs` makes the address from fixed parts and checked values; only five fixed
sites are opened (`links::allowed`), through `xdg-open`, `open` or `rundll32 url.dll,FileProtocolHandler`,
never a shell. **Save diagnostics** asks where to save (`tauri-plugin-dialog`, called by the app; the window
has no dialog permission) and writes a text file made from a short list of facts (versions, system, the
choices that matter, peer count, height, the newest 200 log lines). It opens no file of the data directory.
The log lines pass through a scrubber, as one text, that removes addresses, runs of 12 or more possible
recovery words (also numbered, or one per line), values after `password`, `cookie`, `token`, `seed` and the
like, hexadecimal strings of 32 digits or more and other runs of 50 letters and digits or more (extended keys),
peers' IP addresses, `.onion` names and the host names of peers and remote nodes (`name:port`, after `://`;
the project's own `lataris.com` stays), and the user's name in a path, on any drive. `diagnostics.rs` tests that wallet files, cookies, passwords, recovery words and
addresses never appear.

### Peers and incoming connections
The peer list is `getpeerinfo` reduced to the kind of address (IPv4, IPv6, Tor, I2P), the direction, the
encryption (v2 or v1) and the ping; peers' addresses never reach the screen. **Accept incoming connections**
(Settings, off by default, own node only) starts the node with `--listen --p2pbind 0.0.0.0`, so other nodes
can connect to the P2P port (Testnet 47473, regtest 47573); the screen lists the router steps (forward that
TCP port to this computer). Without it the node only connects out. With "Use Tor" on it has no effect, and the
screen says so in place of the router steps: nobody can connect in, or, with `tor.control` in `settings.json`, only
through the node's onion service.

### Through Tor
"Use Tor" (Settings and the first-run screen, in every mode, off by default) sends what the app and its programs ask
of other computers through a Tor that already runs. The app does not bring, install or start Tor. The person gives the
address and port of Tor's SOCKS5 proxy, as an IP address: `127.0.0.1:9050` is proposed, where Tor usually listens; the
Tor of Tor Browser listens on `127.0.0.1:9150` while the browser is open. Tor may also run on another computer; the way
to it is then not encrypted by Tor, so it should be in a network the person trusts.

*What goes through it*
- **The node** the app runs: `latarisd --proxy <address>` ([P2P-21]): every peer and seed through Tor, clearnet ones through exits,
  each on a circuit of its own; no name is looked up; no listener is opened. Peers may then also be given as onion
  names.
- **Swaps**: `ltr-walletd --swap-proxy <address>`: the Bitcoin and Ethereum servers and the makers by name, one circuit
  per server. A server on this computer is asked directly.
- **The update check**, with fresh credentials, so on a circuit of its own, each time. Nothing is asked, by the button in
  About either, before the first-run screen has been saved or while `settings.json` cannot be read, since the app then
  cannot know whether Tor is on. The settings are read again right before each request.

No program takes a proxy from the environment (`ALL_PROXY` and the like), with Tor on or off: a node's password goes to
that node directly, and the swaps and the update check follow this setting alone.

*A node on another computer* is not changed by the setting: it goes on connecting directly and sends the wallet's
transactions from its own address, unless Tor is set up there too (docs/NODE.md, "Tor and I2P"). The app's screens say
so when the wallet uses such a node. The app itself reaches it directly, over plain HTTP with a password, which a Tor exit could read. So
with Tor on it must be on this computer or in a private network, given by its IP address (`localhost`, `10.…`,
`172.16.…` to `172.31.…`, `192.168.…`, link-local or the IPv6 kinds); any other is refused, on the screen and by the
app. An SSH tunnel makes a node elsewhere one on this computer.

*A `lataris.toml` in the data directory* is read by the node for what the app does not say. With Tor on the app does not
start the node when that file sets `listen`, `p2pbind`, `onion`, `i2pproxy`, `i2p-only` or `externalip` for the network in
use, or an `rpcbind` (which is the metrics' address too) or `onionbind` that other computers reach, and names the
setting: each would lead past Tor, by a listener beyond this computer or another proxy.

*When Tor does not answer*, nothing falls back to a direct connection: the node has no peers, swaps wait (their claims
and refunds too: with Tor off past a swap's timeout its money can be lost, which the notice says), and the update check
fails. The dashboard says so, with
the address, and its "Tor" line has one of four states: **Looking for Tor** (not asked yet), **Tor not found**
(nothing answers there, or something that is no such proxy), **Tor found** (it answers; the node has no peer yet, or
the app runs no node) and **Connected through Tor** (it answers, and the node runs, answered when it was last asked and
has a peer). The app asks the proxy for
nothing to learn this; it only exchanges the SOCKS5 greeting. The offline signer's screen, which connects to nothing,
shows no line.

*In `settings.json`* the entry is `"tor": {"socks": "127.0.0.1:9050"}`. Two more keys are set in the file only and
kept while Tor stays on: `"only": true` reaches onion peers alone (`--tor-only`; it needs an onion peer in `peers`,
since no onion seed is listed, and a clearnet peer is then refused), and `"control": "127.0.0.1:9051"` lets the node
set up its onion service (docs/NODE.md, "Tor and I2P"), through which other nodes then connect in. When `settings.json`
cannot be read, the form says that Tor may have been on; saving it with Tor on keeps `only` and `control` as long as the
file is still JSON, and otherwise they have to be written again.

*What Tor does not hide*
- **What is sent.** Peers still see the transactions the node sends first, the times it is online and its version; swap
  servers see the swap addresses they are asked about, and makers the amounts.
- **Who is behind an exit.** A clearnet peer reached through an exit can be the exit itself. The node checks every
  block all the same.
- **Links.** The FAQ, the explorer, the faucet, the download page and every other link open in the system's browser,
  outside Tor.
- **The window itself.** The app's windows are drawn by the system's own web engine. The app lets its pages reach
  nothing but the app and its wallet service, but what the engine or the system does by itself is not under the app's
  control: on Windows, WebView2 is kept up to date by a service that connects to Microsoft.
- **That Tor is used.** The network this computer is on sees connections to Tor, unless Tor is set up with bridges.
- **Which proxy it is.** The app cannot tell Tor from another SOCKS5 proxy that takes a username and password. Whoever
  runs that program sees every address the app asks for.
- **The past.** Peers, servers and `lataris.com` saw this computer's IP address while Tor was off.

### Mining
On main and on Testnet, when `ltr-miner` is in the app's `bin` directory, the dashboard offers a card that runs it
against the app's own node, paying a receive address of this wallet: CPU only, 25 % of the cores by default (a
preference: 25, 50, 75 or 100 %, at least one thread), paused while the computer runs on battery (Linux
`/sys/class/power_supply`, macOS `pmset`, Windows `GetSystemPowerStatus`). It starts only when the person presses Start,
and then goes on until they press Stop (below). It is never offered on regtest (which mines on demand). The same rules
hold on both networks.

**Mining goes on by itself.** "Keep mining after a restart" (`keep_mining` in `preferences.json`, on by default, a switch
on the card) means that Start is remembered, with its network (`mining_on`), until Stop:
- Start also turns on "Start when I sign in" and "Keep running in the background", without which mining would end with
  the session or the window. Stop turns them off again, unless they were on before or the person has changed them since.
- At sign-in the app starts in the tray, starts the node and the wallet service, and mines once the wallet is loaded
  (it need not be unlocked). The wallet window does not open by itself then. Without a tray the app's window opens.
- Quit in the tray menu ends everything until the app is next started or the person signs in again.
- Mining started on one network never goes on on another: choosing another network in Settings ends it.
- A miner that stops by itself is started again after 10 s, then 20, 40 and so on up to 5 minutes; the card says
  "Waiting to start again", and Stop ends it. The card says the same, with Stop, whenever mining is wanted and cannot run
  (the programs are starting, or a problem stopped them). One that antivirus software took waits for the person.
- A node or wallet service that stops by itself while the app runs is started again, mining or not, at most 3 times in
  10 minutes; then the problem is shown as before. One that never came up, whose port is taken, or that was blocked is
  shown at once, and so is one that ended in good order: somebody asked it to (`lataris-cli stop`, the system shutting down).
- On Linux the app hides in the tray only while the desktop shows tray icons (it asks the session bus); on one that does
  not, such as GNOME without its AppIndicator extension, the window opens at sign-in and closing it quits.
- On Windows an app installed over an older one expects its own `ltr-miner.exe`: after an update the card asks for the
  new file once, and mining waits for it.

**What the card shows** while it mines:
- the state and the thread count, and the chain height of the node;
- *Your hash rate*, read from the miner's own report (`progress hashrate=...`, every 30 seconds);
- *Network hash rate*, by the explorer's formula over the node's recent headers (the work between the tip and the
  header 120 blocks below it, never below block 1, divided by the time between them); it is left out until the node
  has caught up with a peer, and while the headers are not known;
- *Expected time to a block*: the work one block takes on average at the network's hash rate, divided by your hash
  rate, as "about N minutes/hours/days". It is an average: a block can come much sooner or much later;
- *Blocks you found in this session* (the last 20, from the miner's `block accepted height=N hash=H` lines), each
  with a link to `/block/<hash>` of the network's explorer (`https://explorer.lataris.com`, on Testnet
  `https://testnet-explorer.lataris.com`). A `block not accepted` line is not listed;
- the launch period: while the next block's height is at most the last free height, "Blocks up to 4,320 pay no
  reward. Rewards start at block 4,321, in about <time>.", the time from the blocks left and the network's block
  time (Main only: Testnet has no launch period; the numbers come from the consensus parameters of the network);
- always, that a block's reward can be spent 1,000 blocks after the block (100 on Testnet).

Whatever is not known is not shown. The figures are the node's and the miner's own; nothing is sent anywhere.

**Windows.** The installer carries no miner: antivirus programs may flag any CPU miner, and a miner of a program
that is not code-signed is quarantined often enough to break an installation. The miner is a release file of its own,
`lataris-miner-<version>-x86_64-pc-windows-gnu.zip` (`ltr-miner.exe` and a README; `docs/RELEASE.md`, "Windows").
The app is built (`apps/desktop/scripts/bundle-windows.sh --miner-zip`, `windows-miner` Cargo feature) with the
SHA-256 of that `ltr-miner.exe` (`LATARIS_WINDOWS_MINER_SHA256`, read when the app is compiled). When mining is
asked and `bin\ltr-miner.exe` is not there, the card says so and offers **Choose ltr-miner.exe** (a file dialog)
and a link to the release's download. The app reads the chosen file once, takes it only if its SHA-256 is the built-in
one (any other file is refused, with a note, and nothing is copied), writes it next to the other programs
(`bin\ltr-miner.exe`, as a temporary file first and then renamed, so a half-copied file never sits there) and then
mines as on the other systems. Before every start the copy is hashed again; a copy that is not the accepted file is not
started. If Windows has removed the copy or refuses to start it (error 225 "virus", 226, or 1260 "blocked by
policy"), the card says that antivirus software removed or blocked the miner, how to allow it (Windows Security,
Virus & threat protection, Protection history, allow `ltr-miner.exe`), and offers to choose the file again. A build
made without the SHA-256 (not by the release scripts) says the miner is not available in it. The Windows smoke test
(`apps/desktop/scripts/smoke.mjs --miner-zip`, CI's `windows-smoke`) gives the installed app the miner of the zip
through this path, checks that a wrong file is refused, and mines a regtest block with the accepted copy.

### Faucet and explorer
On Testnet only, "Get test coins" opens `https://faucet.lataris.com/?address=<a receive address of this
wallet>`, and the payments list and the address link open `https://explorer.lataris.com/tx/<id>` and
`/address/<address>`.

### Swaps
New swaps are closed on the main network (docs/SWAPS.md): the Swap tab says so, and the swaps
already started finish, refund and can be swept. On Testnet they run as described below.

The wallet window's Swap tab (docs/SWAPS.md) needs a way to read Bitcoin: two to eight Esplora servers of
independent operators. On main the app starts with three Bitcoin main-network servers, `https://mempool.space/api`,
`https://blockstream.info/api` and Emzy's `https://mempool.emzy.de/api`; on Testnet with two signet servers of the
first two companies, `https://mempool.space/signet/api` and `https://blockstream.info/signet/api` (no third
independent signet server answers every request: Emzy's has no address index). All five were checked with real
read-only requests for every kind of request the swap client reads. With three the fee median is a real middle;
with two, a claim or a refund takes the higher estimate, so one operator answering low cannot set its rate (review
F, L3). Regtest starts with none, so a regtest swap needs servers of the developer's own.

The user can change them: Settings has a "Bitcoin servers for swaps" field (addresses separated by spaces; two to
eight distinct `https://` addresses, plain `http://` only on this computer; empty turns swaps off) and a "Restore
defaults" button. The offline signer does not show it. The app passes each address to `ltr-walletd` as
`--swap-esplora`, and the wallet service still needs a quorum of at least two.

The Ethereum pairs (ETH and USDC) read Ethereum from two to eight JSON-RPC servers of independent operators, set the
same way: Settings has an "Ethereum servers for swaps" field with its own "Restore defaults", passed to `ltr-walletd` as
`--swap-eth-rpc`, and `"swap_eth_rpc"` in `settings.json` (absent: the network's defaults; `[]` turns them off). On
main the app starts with three Ethereum main-network servers, `https://ethereum-rpc.publicnode.com` (Allnodes),
`https://mainnet.gateway.tenderly.co` (Tenderly) and `https://eth.drpc.org` (dRPC); on Testnet with three Sepolia
servers, `https://ethereum-sepolia-rpc.publicnode.com` (Allnodes), `https://sepolia.gateway.tenderly.co` (Tenderly) and
`https://1rpc.io/sepolia` (Automata). All were checked with real read-only requests (chain id, the finalized block,
Circle's USDC contract, logs over a range, fee history): with three, fees and gas estimates are a real median and one
operator failing leaves two (review E, M1); regtest starts with none. The pairs also need the pinned `SwapLock`
deployment: the release's own for the network (`crates/ltr-swap/src/eth/release.rs`; none deployed yet on Sepolia,
and main has no pin until the owner deploys there), or `"swap_eth_deployment"`, a JSON file of the values
`contracts/evm/script/DeploySwapLock.s.sol` prints, which must run the code the release pins (review E, L5); on a
public network with no pin (main today) no file is taken (review F, M3). Until there is one the Swap tab shows ETH and USDC as not open on this network.

In `settings.json`, `"swap_esplora"` is the user's own list and always wins: `["https://…", "https://…"]`, or `[]`
for none. When the key is absent the network's defaults apply (and follow a later version's defaults); "Restore
defaults" removes the key. Changing the network in the screen starts again from the new network's defaults, as another
network's servers serve another chain. These servers see the swap addresses the wallet asks about, so a user who minds can name their own. They are asked nothing until the Swap screen is used, a swap is open, or "Look for swaps in the recovery words" is pressed; a wallet restored from its words looks once by itself (docs/SWAPS.md).
Wherever the network has not activated the swap outputs, the tab does not show.

## Translations
The app speaks the thirteen languages of docs/TRANSLATING.md (English, Spanish, Brazilian Portuguese, French, German,
Simplified Chinese, Japanese, Italian, Turkish, Korean, Russian, Arabic, Albanian). Its screens keep their text in one
catalogue per language, `src/i18n/<code>.ts`, English (`en.ts`, keys `<file>.<words>`) being the source, read through
`tr("key")` / `t("key", { name: value })` (`src/i18n/t.ts`: the kit's translator, `{name}` for a placeholder,
`key.one` / `key.other` … for plurals chosen from `count`). A sentence that holds a path, a command or a bold word
is one text (`rich("key", { path: <Path …/> })`, `src/i18n/rich.tsx`), so a language puts the parts where its own
word order wants them.

- **Which language.** The menu in Settings (the kit's `LanguageMenu`, also on the first-run screen) lists the languages
  by their own names and remembers the choice. Without a choice the system's language is used (`detectLocale`: the
  webview's language list). `main.tsx` sets `<html lang dir>` (Arabic is right to left), the language of `t` before the
  first render, and again on every change. Lists that hold text (networks, modes, phases, warnings) are functions
  (`networks()`, `modes()` …), never constants made when the file loads.
- **Numbers, dates, sizes.** Counts and percentages come from `Intl` through the kit (`num`, `decimal`); times in words
  ("about 8–13 minutes", "3 days ago") from `Intl` too; amounts keep the kit's thin-space groups with the language's decimal mark.
  Paths, commands, hashes and the log stay left to right (`<code>`, `dir="ltr"`) inside Arabic text.
- **Native texts.** The tray menu, the payment notifications, the title of the wallet window and of the "Save
  diagnostics" dialog are shown by the system, so Rust holds them (`src-tauri/src/native.rs`): the screen sends its
  texts and the decimal mark with `set_native_text` when it starts and on every language change. Until then (the first
  moments, or a start in the tray) Rust uses the system's language (`LC_ALL`, `LC_MESSAGES`, `LANGUAGE`, `LANG`) from
  `src-tauri/native-texts.json`, which is made from the catalogues' `native.` keys (`WRITE_NATIVE_TEXTS=1 pnpm --filter
  @ltr/desktop test native-texts` rewrites it; the test fails when it is out of date). On macOS and Windows, where an app
  has no such variables, the first moments are English.
- **Tests.** `pnpm --filter @ltr/desktop test` runs `src/i18n/catalogue.test.ts` (no text in the markup, every key used,
  placeholders passed; the kit's `checkCatalogues` for all thirteen), `render.test.tsx` (every screen in every language:
  no raw key, no unfilled placeholder, no English left, `lang` and `dir`), `native-texts.test.ts`, and the Rust tests of
  `native.rs`. `scripts/shots.mjs` makes screenshots of the real screens in chosen languages in a browser.
- **Not covered.** Error messages that come from Rust, latarisd, ltr-walletd or `ltr-wallet-cli` (shown after a translated
  title as technical detail), and the wallet window, which is the web wallet with its own catalogue (docs/WALLET.md).

## What it does not do
- It does not mine on regtest, run the explorer, or expose anything
  beyond 127.0.0.1 unless "Accept incoming connections" is on (then only the node's P2P port, on every
  address). The node's P2P listener is on loopback otherwise (latarisd's default). It connects out to the peers the Testnet
  seeds name and to those you added (see "First run"). With a remote node, `ltr-walletd` connects out to
  that node only, over plain HTTP (no TLS: `ltr-walletd`'s node client has none).
- It does not scan QR codes with a camera (the offline signer takes the frames as text or a file),
  and does not switch the computer's network off for the offline signer.
- It does not install, start or configure Tor (it uses one that runs, see "Through Tor"), and does not manage
  `--connect`, `--txindex` or other node flags. A `lataris.toml` you place in the data directory still applies,
  because latarisd reads it (with Tor on, some of its settings stop the start: see "Through Tor").
- It does not update itself: the update notice only says that a newer version exists (see "Updates"). Its installers carry no signature of their own; the
  release's signed `SHA256SUMS` covers them (see "Installers").
- It has not been run on macOS or Windows: those ports are built in CI and by cross-compiling, and their
  installers, built by the release workflow, have not been tried (see "Building on macOS and Windows"). The orphan protection
  above is described for Linux (`prctl`); on Windows a job object ends the children when the app dies,
  without a clean stop.
- It does not handle the app itself receiving SIGTERM or SIGINT gracefully: the app dies, and the
  children get SIGTERM from the kernel and shut down on their own, both at once rather than wallet first.

## Security model
| Threat | Defence |
|---|---|
| The wallet page (or script injected into it) calling the app | The wallet window is a remote origin (`http://127.0.0.1:<port>`) with **no capability**: Tauri refuses any IPC call from it. The app's commands have an ACL manifest (`build.rs`), and `capabilities/main.json` grants them only to the `main` window with local content. Each command also checks that the calling webview is `main`. No window is given a shell, file-system, dialog or opener permission: only the app's own Rust code shows a dialog |
| The API cookie reaching the page | The app reads walletd's cookie (mode 0600) itself and uses it only for `websignin`, `getwalletinfo`, `getwallethealth`, `stop`, and, when you set up a watch-only wallet on the app's screen, `createwatchonly` and `importwatchkeys` (refused unless the settings say watch-only). It never copies the cookie into the page. The page signs in exactly as `ltr-wallet-cli weburl` does: the app asks for a one-time token (random, good for one sign-in within 10 minutes) and opens `http://127.0.0.1:<port>/#token=<token>`. The page sends the token once to `POST /api/session`, receives an `HttpOnly; SameSite=Strict` session cookie, and removes the token from the address. Walletd's own checks (CSRF token, `Origin`, `Host`, method allowlist, 5-minute browser unlock) apply unchanged. Before using a token, the app checks that it is 64 hex digits |
| The wallet window being led elsewhere | Navigation is allowed only to `http://127.0.0.1:<wallet port>` (no other host, port or scheme, no credentials in the URL). `window.open` and new windows are refused. Every download is refused except a file the page made itself (next row) |
| The wallet page writing files | It downloads only its own data (a `blob:` address of the wallet's origin, from the wallet window), under a plain name with one of the wallet's extensions (`.json`, `.jsonl`, `.csv`, `.pslt`), at most 64 MiB, one at a time. It never chooses where a file goes: the system's "Save as" dialog does, and a name without the extension gets it without replacing anything. Until then the data waits in a private folder of the app's own, which is emptied when the dialog is closed, when the save fails and when the app exits. The page cannot make the app fetch anything, and the app's own window still downloads nothing (see "Files the wallet window saves") |
| Data left behind by the wallet page | The wallet window is incognito: its session cookie and storage are never written to disk. Sessions also end when walletd restarts |
| Script injection into the app's screen | The CSP is `default-src 'self'`, `script-src 'self'`, `style-src 'self'`, `connect-src ipc: http://ipc.localhost`, `object-src 'none'`, `base-uri 'none'`, `form-action 'none'`, `frame-ancestors 'none'`. React escapes all text, including log lines. The screen's window may navigate only within the app (`tauri://localhost`, or the Vite server in `tauri dev`) and opens no windows. Tauri's `freezePrototype` is on |
| Talking to someone else's node or wallet | The ports are checked before starting, and both RPC clients authenticate with the cookies in the app's own data directory. A program that takes a port later (before a child binds it, or after a child exits) is caught before the app trusts that port: as each child becomes ready and before each load of the wallet page, the program on the port must refuse three made-up passwords and accept the cookie, sent at once in a random order (see "Another program on the app's ports"). Until then no call with the cookie, RPC `stop` included, goes to that port; another program there stops everything, and the problem names the port |
| A remote node's password leaking | Kept only in `settings.json` (0600). Given to `ltr-walletd` in its environment (`LTR_NODE_RPCPASSWORD`), not on its command line (`ps`), and the app's other `LTR_*` variables are removed first. Never logged (the logged command line has only `--node-rpcuser`), never sent to the screen (which gets the settings without it, and `Debug` prints `<hidden>`). An empty field keeps it only for the same host, port and user. The host is a plain host name or IP address, and user and password may hold no control characters. On the network it travels in plain HTTP: when the node is not on this computer, the form and the status screen say so and recommend an SSH tunnel or a node on this computer |
| A remote node lying | It can: see "Node on another computer". The wallet checks the network, each block's hash and that it extends the last one; not proof of work. The screen says so before the mode is saved and while it runs. Keys never leave this computer |
| The offline signer reaching the network | It starts no child, checks and binds no port, and runs only `ltr-wallet-cli` with `decode`, `sign`, `frames encode` and `frames decode` on standard input (a test checks the arguments). Its wallet password goes in `LTR_WALLET_PASSWORD`, for the `sign` run only, and is not kept. Inputs are capped at 2 MiB and must be base64 or `LTRP/` frames; each run is stopped after 120 s |
| Another local user | Cookies are 0600, `settings.json` is 0600, and a new data directory is created 0700. An existing data directory is used only if no other user could have prepared it or could change it. The node reads `<dir>/lataris.toml`, which can set the RPC bind address, `connect` or `rpcuser`, and the wallet lives in `<dir>/<network>/wallet/`. Before every start the app checks four things. Every link in the path as typed must belong to you or root. The directory itself must belong to you, and no one else may write to it. Every directory above it must belong to you or root, and one that others may write to needs the sticky bit, as `/tmp` has. `lataris.toml`, `<dir>/<network>/`, and its `wallet/`, `watch-only/` and `signed/`, where they exist, must belong to you, and no one else may write to them. A remote node's cookie file must belong to you or root, no one else may read or write it, and no one else may replace it (links and directories above it checked as for the data directory). Otherwise it starts nothing and says why. On Windows the same things are checked through their owners and ACLs, with links followed: the data directory, `lataris.toml`, `<dir>/<network>/` and its `wallet/`, `watch-only/` and `signed/` must belong to you, to the Administrators (what a program run as administrator makes) or to `SYSTEM`; anything another account owns stops the start, with the reason and how to move a wallet out of that folder (copy only its `<network>\wallet` folder into a new folder of your own), because an owner can change who may open it at any time; so does a junction or symbolic link that another account owns (OneDrive's placeholders are not links). An owner that no account of this computer is (a folder from an earlier Windows installation) is accepted when no live account may change it, and the folder becomes yours. On a network drive the owner is not judged, since the server decides who may open it: the log says so. What is yours but open to other accounts (a folder you made on `C:\` inherits write access for every signed-in user) is given an owner-only ACL before the start, and the log says so; the data directory and the wallet's directory always get it. On a drive that keeps no permissions (FAT, exFAT) the app starts and the log says that every account can open the files there. If anything cannot be made private, the app starts nothing and says why. The directories above the data directory are not checked on Windows. Anyone who runs as your user can do what you can |
| A stale or malicious `settings.json` | Unknown keys are refused, paths must be absolute without `..`, and peers must be plain IP addresses, or onion names with Tor on (so none can pass as another flag). Tor's own address must be an IP address with a port, and with Tor on nothing that leads around it is accepted ("Through Tor"). A file that cannot be read sends you back to the first-run screen with the reason. The `--prune` check at start-up (`latarisd --help`) searches the saved `bin_dir` only if the saved settings are valid, so a relative `bin_dir` never runs a program found relative to the app's working directory |

The app's own RPC client (`src-tauri/src/rpc.rs`) speaks plain HTTP/1.1 to 127.0.0.1 only, with a 3-second
timeout and a 4 MiB response limit.

## Tests
- **Rust** (`cargo test` in `src-tauri`):
  - packaged lookup: a release build's search reads no environment variable and no repository; with
    the programs and web wallet present both in a fake installed layout (`usr/bin`, `usr/lib/Lataris`)
    and outside it (in directories the environment, the repository and `settings.json` name), only
    the bundle is found (programs only in `lib/Lataris/bin`, never the copies next to the executable);
    a program or `index.html` removed from the bundle is reported missing ("reinstall") rather than
    found outside; `bin_dir` or `web_dir` in `settings.json` is refused with advice to save the
    settings again, not to reinstall; saving from the screen drops both keys in a packaged app and
    keeps them in a debug build; with no
    `lib/Lataris` the executable's own directory is used; with no executable path nothing is searched;
    the same directories in development mode do fall back;
  - configuration: defaults, the app's ports apart from the networks' defaults, main refused, `"testnet"` read as devnet and written back as devnet, prune minimums, path checks, peer addresses, `~` expansion, saved with mode 0600, unknown keys refused, finding the programs in order, a data directory that others can write to (itself, its `lataris.toml`, its wallet directory, a directory above it without the sticky bit) or that belongs to another user refused; a remote node's cookie file that others can read or write, that belongs to another user, that sits in a directory others can write to without the sticky bit, that is missing or is not a file, refused;
  - arguments: the exact command lines, with and without `--prune`, with `--addnode`, and `--prune` detection from `--help`;
  - port checks: a held port (and a wildcard listener) is reported;
  - the RPC client against a fake HTTP server: cookie auth, `Content-Type: application/json` (which latarisd and ltr-walletd require), chunked bodies, every error kind, token shape;
  - the port's identity check against fake servers: one that checks the cookie is confirmed (the same call four times, the cookie once, three made-up passwords of its form, all different); one that accepts any password and one that refuses every password are refused; no cookie or nothing listening settles nothing; the cookie's place is random (all four places seen); only an answer the cookie's owner never gives names another program (a made-up password answered, or with another status than 401; the cookie refused while unchanged), while a timeout, an error status for the cookie or a cookie that changed during the check settle nothing;
  - the stop sequence with fake child processes: RPC stop, then SIGTERM, then SIGKILL for a child that ignores both, an already-exited child, drop-kills, death of the starting thread (`PR_SET_PDEATHSIG`), `LTR_*` filtering, the wallet service stopped before the node is asked;
  - the supervisor end to end with a fake `latarisd` and `ltr-walletd` (a Python script that writes cookies and answers JSON-RPC on test-chosen ports, never the networks' real ones): start, sign-in URL, chain status with the peers' heights, a second "open" that focuses instead of spending a token, "sign in again" loading a new token in the same window, quit in order with no orphans; a node that exits with its last lines shown; a wallet service killed, then restart; a busy port, a missing program, main refused, a data directory others can write to and (packaged) a `bin_dir` in the settings, filed as a settings problem, each before anything starts; each port checked (the fake records the made-up passwords it refused) when its child becomes ready, again after a restart and before "sign in again"; another program on the wallet port that takes any password refused (no wallet page, no RPC `stop` to it, the confirmed node stopped over RPC), and one on the node port that refuses the cookie refused before the wallet service starts. These tests need `python3` and fail without it (they do not skip);
  - Windows only (`cfg(windows)`, not run on Linux; the CI's Windows job runs them as an administrator, with a second local account made by `net user` for the test and deleted after it): a data directory and wallet directory made with an inherited ACL are given the owner-only ACL, with a line for the log each, then left alone; one that cannot be checked stops the start with the reason; a folder another account made, with its own `lataris.toml`, gets no marker and is refused, as is a `lataris.toml`, network folder, `wallet/`, `watch-only/` or `signed/` that another account owns; a `lataris.toml` others may change is made private; the app's own folder is accepted and belongs to you;
  - the `--prune` probe's settings, and the peers' heights from `getpeerinfo`;
  - the navigation rules of both windows;
  - the wallet window's saves (`saves.rs`): only a `blob:` address of the wallet's origin is taken (another port,
    `localhost`, `https:`, a user in the address, `blob:null`, a query, a fragment, a plain `http:` file, `file:` and
    `data:` are refused), and only from the wallet window; the file-name rule against hostile names
    (`../../.bashrc`, `setup.json.exe`, `x.desktop`, a 5,000-character name, control characters, `CON.json`,
    right-to-left override and other invisible characters, non-ASCII look-alikes); the chosen name always ends in
    the file's extension and never replaces a file when one was added; the file goes only where the dialog says,
    closing the dialog leaves nothing behind, a person's confirmed choice replaces the old file, one save at a time
    (no second dialog while one is open), a refused second click on the same data does not end the first, the
    64 MiB cap (one byte more is removed without a dialog), a download that never ends stops blocking after ten
    minutes, the staging folder is private (0700), emptied at start, at exit and when the wallet window closes during
    a download (the webview's partial files too), and neither used nor emptied when it is a link to another folder; an
    answer that comes after the exit began writes nothing; a save that fails leaves no partial file and the old file
    whole, and the next save waits until its message is closed. The dialog itself is replaced by a stand-in in these
    tests;
  - modes, configuration: a remote node needs a plain host, a port and one kind of credentials (cookie file, or user and password without control characters); its URL (IPv6 in brackets); the password saved 0600, absent from what the screen gets and from `Debug`; an empty password kept only for the same host, port and user; a `settings.json` from before the modes read as the local mode; the watch-only wallet's own directory; a watch-only offline signer refused; each mode looks only for the programs it runs (`ltr-wallet-cli` for the offline signer, from the bundle); `ui-state.json` written 0600, a damaged one read as empty; `watch-only/` and `signed/` that others can write to refused;
  - modes, arguments: a remote node's exact `ltr-walletd` command line (`--node-url`, `--node-rpcuser` or `--node-cookie`) with the password only in `LTR_NODE_RPCPASSWORD`; `--walletdir` for a watch-only wallet; the offline signer's `ltr-wallet-cli` arguments for each step, with no command or option that reaches a service, an address or a port; a password reaching a child in its environment only; the ports each mode needs (offline signer: none);
  - modes, the supervisor end to end: a remote node runs `ltr-walletd` alone (with the node's two ports held by someone else), the password in its environment and never in its arguments or the log, and quit stops only it; a watch-only wallet runs from its directory, the wallet window stays shut (even when asked) until `createwatchonly` has made the wallet, stays shut while `getwalletinfo` reports a kind other than `watchonly` (a spending wallet in `watch-only/`), then opens; `createwatchonly` and `importwatchkeys` errors come back as the service's message; after quit, nothing answers; the backup state comes from `getwallethealth`, and an `ltr-walletd` without it gives no reminder and a note saying why; a remote-node app never runs `latarisd`, not even `latarisd --help`; the app's own node is asked `--help` once; the offline signer starts with every port of the network held, runs neither `latarisd` (not even `--help`) nor `ltr-walletd` (each fake records every run before reading its arguments), starts and logs no command line, notices a wallet created in a terminal, refuses wallet calls and opens no window;
  - the offline signer with a fake `ltr-wallet-cli`: the PSLT goes in on standard input, `decode`'s review comes back, animated-QR frames are joined first, the password reaches `sign` in its environment only and the next run gets none, a run that hangs is stopped, a signed PSLT is saved 0600 in a 0700 directory and never over another file;
  - the screen's choice turned into settings (the password kept only for its node, dropped for another mode, `~` in a cookie path), and a bundle that is not a JSON object refused;
  - the update check, with throwaway ed25519 keys made in the test and the website in memory (no network): two signatures give the newer version (and a third signer is not asked); one is not enough; a signature in the `lataris-release` namespace, a key whose line leaves out `lataris-update`, a key not built in, one key signing twice or listed under two names, and changed bytes (another version, a byte less, a byte more) are refused; a signed file with another field (a notice with a link), a repeated `version`, a `null` or empty `signers_next`, an array where an object belongs (the file, or a `signers_next` entry), trailing text, a non-numeric or pre-release version is refused, and the refusal quotes nothing from the file; dates (leap days, a day that does not exist, more than a day ahead); an older or equal version gives no notice; the same version with a later date is a corrected build for a build of an earlier commit day only (not for the build the file was made for, not for a development build), and the older file of that version served again is refused; 16 KiB passes and a byte more is refused, for the file and for a signature; two signatures made by OpenSSH's `ssh-keygen -Y sign` are accepted; the allowed-signers lines as `ssh-keygen` reads them (options, quotes, names, key types); every line of `contrib/release-signers` is usable; rotation: `signers_next` signed by one key is refused and its keys stay untrusted, signed by two it is kept (mode 0600) and the next release signed by the new keys alone is accepted, an older file cannot replace the kept keys, a newer one does, a file older than the app is not taken, a build with other built-in keys or a damaged file ignores them; the real fetcher refuses a plain `http://` address before connecting (one ignored test, run by hand, fetches over HTTPS).
- **Vitest** (`src/model.test.ts`): the first-run form checks (peers included), the network choice (main first and a new install's, Testnet second, a saved choice kept, regtest only under Developer, no "devnet" in any name or text a person sees), the Testnet wording, sync wording (not "up to date" before a peer's height is known, or when a peer is ahead), log merging, advice for every problem (a missing program: reinstall an installed app first). For the modes: the form for saved settings (no password), a remote node's host, port, credentials and the ticked warning (unticked again when the host or port no longer names the saved node), the saved password kept only for the same node and user, an offline signer saved even when watch-only was ticked in another mode (sent without watch-only), only a `watchonly` wallet called one that cannot spend, each mode's choice carrying only what it uses, and the warning's wording (addresses, balances, could lie, what is and is not checked, plain HTTP); the plain-HTTP warning shown for a node on another computer (IPv4, IPv6, a host name) and not for this computer (`localhost`, `127.0.0.0/8`, `::1` in any spelling) or an address not valid yet, and its wording (password or cookie, addresses, impersonation, SSH tunnel, a node on this computer). The sync estimate: the sample window and its restart, a steady rate giving "8 to 13 minutes", no estimate before 30 s or without progress, a stall giving no upper end, a changing rate widening the range, the wording of durations, no "100 %" early, and which height is followed in each mode. The backup reminder: shown when due (never checked, or 120 days), not for a watch-only wallet, an older `ltr-walletd` or a check that is not due; hidden for 7 days after "Remind me in a week", and shown again when the saved time is in the future. The offline signer's labels for each output and its reasons not to sign.
- **Vitest** (`scripts/stage.test.mjs`): the glibc floor from `objdump -T` output and the `libc6` check (the earlier `Depends: libwebkit2gtk-4.1-0, libgtk-3-0` with a `GLIBC_2.39` program fails it); the bundle config (the `.deb` only, no hand-written `Depends`, the programs as `resources/bin`); Cargo dep-info parsing; the installer checks' helpers (package names of a `Depends` field, where an AppImage's image starts from its runtime's ELF header, a squashfs superblock, `tar -tv` and `unsquashfs -lln` listings with entries of the wrong owner or date found); and `stage.mjs` run on scratch directories: a program older than its sources, a program with no dep-info and a web wallet older than its sources are refused (and staged with `--allow-stale`, recorded in `BUILD-INFO.txt`); a release tarball is refused when `SHA256SUMS` disagrees or it is for another target, and otherwise staged byte for byte.
- **`scripts/release_test.sh`** (repository root): `bundle-linux.sh` stops outside the pinned image (no `SOURCE_DATE_EPOCH`, no tools) instead of building.
- **`verify-bundle.mjs`** on the .deb built before these checks: it failed (no `libc6` in `Depends`; `latarisd` and `ltr-walletd` in `/usr/bin`). On the .deb above: it passes.

- **By hand** (Linux, X11, the repository's debug `latarisd` and `ltr-walletd`, the `desktop:build`
  binary). Results:
  - The first-run screen came up and was filled in on regtest. Both children started, and the wallet window opened signed in, on "Set up your wallet" with the REGTEST badge.
  - The status view showed blocks, header and peers from the node's RPC, and both PIDs.
  - **Quit** ended both children (by PID) and the app (exit 0) within a second. Both cookies were removed and the node wrote its `mempool.dat`, as it does on a clean stop.
  - Started again, the app used the saved settings and quit the same way.
  - On devnet, with another devnet already on ports 47432–47434, the app showed "port 47432 (the node's RPC) is in use by another program" and started nothing. (That was before the app moved to its own ports, 47472–47474 on devnet; the busy-port check is unchanged.)
  - Not yet tried by hand: joining a running `devnet/up.sh` devnet through the peers setting, and **Sign the wallet in again**. Both are covered only by the tests above.

- **An AppImage build, by hand** (twice, on a private Xvfb display `:97`; `XDG_CONFIG_HOME`,
  `XDG_DATA_HOME` and `XDG_CACHE_HOME` in a scratch directory with a regtest `settings.json`):
  - The app started `/tmp/.mount_Latari…/usr/lib/Lataris/bin/latarisd` and `…/bin/ltr-walletd` (`ps`:
    both children of the app's PID), with `--web-dir /tmp/.mount_Latari…/usr/lib/Lataris/wallet-web`,
    and showed "Running", blocks 0. **Quit** (clicked with `xdotool`) ended the app and both children
    (`ps -p` on the three PIDs), both cookies were removed, the node wrote `mempool.dat`, and the
    AppImage's mount went away.
  - With `"bin_dir": "/opt/dev/bin"` added to `settings.json`, the app started nothing and showed the
    problem "settings.json sets bin_dir, a setting for development builds only. … Open Settings and
    save (that removes bin_dir) …" with the advice "Change the settings and start again".
    **Settings**, then **Save and restart**, wrote `settings.json` without `bin_dir`, and both children
    started from `usr/lib/Lataris/bin`. **Quit** ended all three the same way.
  - The first run also had `LTR_DESKTOP_BIN_DIR` and `LTR_DESKTOP_WEB_DIR` set to paths that do not
    exist (ignored, as expected). The app's exit status was not recorded on these two runs. The
    scratch directories were removed afterwards. The new `.deb` was checked with `dpkg-deb -I`/`-c`
    and `verify-bundle.mjs`, not installed.
- **Earlier AppImage builds, by hand** (with the programs still in `usr/bin`; three runs on a private Xvfb
  display `:93`, apart from any desktop session; `XDG_CONFIG_HOME`, `XDG_DATA_HOME` and `XDG_CACHE_HOME` pointed at a
  scratch directory holding a `settings.json` for regtest; `LTR_DESKTOP_BIN_DIR` and `LTR_DESKTOP_WEB_DIR`
  set to paths that do not exist, to show they are ignored). Results, the same on all three runs:
  - The app started `latarisd` and `ltr-walletd` from the AppImage's own mount
    (`/tmp/.mount_Latari…/usr/bin/`), with `--web-dir /tmp/.mount_Latari…/usr/lib/Lataris/wallet-web`,
    and opened the wallet window signed in, on "Set up your wallet" with the REGTEST badge.
  - The status screen showed "Running", blocks 0, and the same two PIDs as `ps`, both children of the
    app's PID. Both cookies existed.
  - **Quit** (clicked with `xdotool`) ended the app and both children (checked with `ps -p` on the
    three PIDs: all gone 105 ms after the click on the last run), the app exited 0, the AppImage's mount went away, both cookies were removed, and the
    node had written `mempool.dat`: a clean stop.
  - The scratch data and settings directories were removed afterwards. The `.deb` was inspected
    (`dpkg-deb -I`, `-c`, `-x` into a scratch directory) but not installed.

The wallet page itself is tested by `apps/wallet-web`'s own Vitest and Playwright suites; the app shows
it unchanged.
