# Releases

A release is a commit, built so that anyone can build it again and get the same bytes, then signed by
maintainers who did so. Nothing in a release depends on the machine that built it or on where its work
directory is: the Linux and Windows files are built in one pinned image (`contrib/build-image`), from
`git archive` of the commit, with no network, and the Windows files from one fixed directory in it (below,
"What makes the bytes repeatable"). The macOS installers are built on GitHub's macOS runners and carry their own signed sums file
(below, "macOS").

## Making one
```sh
scripts/release.sh --in-image [COMMIT]                       # the release, in the pinned image (default HEAD)
scripts/release.sh --in-image --sign ~/.ssh/id_ed25519 --signer <name> [COMMIT]
scripts/repro_release.sh [COMMIT]                            # the whole release twice, compared byte for byte
scripts/release.sh --wallet-only [--in-image] [COMMIT]       # the browser wallet alone (below, "The browser wallet")
scripts/publish_release.sh [--create] [VERSION]              # a draft GitHub Release of dist/ (below, "Publishing")
```
`--no-desktop` leaves out the desktop installers and `--no-windows` the Windows files.
`--in-image` builds the image of the commit's `contrib/build-image/Dockerfile` (docker's cache makes that
quick after the first time), fetches the commit's dependencies with network (`cargo fetch --locked` for the
workspace and for the desktop app, `pnpm fetch --frozen-lockfile`), and then runs the commit's own
`scripts/release.sh` in one container with `--network none`. The image builds the release as the caller's
user ID. Downloads are kept in `target/release-cache` between runs (crates and npm packages, each checked
against `Cargo.lock` or `pnpm-lock.yaml`; no build output). Logs: `target/release-build/logs/` (`image.txt`
records the image ID and the SHA-256 of its package, toolchain and tool lists). `RELEASE_JOBS` (default 4)
and `RELEASE_MEMORY` (default 8g) size the build. Each heavy step runs under `scripts/heavy.sh` (one heavy
job at a time, under a lock; a machine can add a memory watchdog in `.heavy.local`); do not wrap
`release.sh` itself in it.

Without `--in-image` the same steps run on the host (each under `scripts/heavy.sh`), with the host's
compilers and without the desktop installers. That is a quick local build, not a release: its bytes depend
on the machine.

Before a release, `scripts/repro_release.sh` builds it twice and compares every file (below, "Same
bytes"). `release.sh --sign` signs `SHA256SUMS` and `latest.json` on the host after the build; the key never
enters the container. A maintainer whose key lives on an offline machine signs there instead (below,
"Signing").

## What a release holds
`release.sh` writes to `dist/` (`--dist DIR` for another place):

| File | What |
|---|---|
| `lataris-VERSION-x86_64-unknown-linux-gnu.tar.gz` | The server release, which `contrib/deploy/provision.sh` installs. `bin/`: latarisd, lataris-cli, ltr-miner, ltr-walletd, ltr-wallet-cli, ltr-explorer, ltr-faucet, ltr-pool (`RELEASE_BINS`, every binary of the workspace; `release_test.sh` checks that). `web/walletd`, `web/explorer`, `web/faucet`: the pages `ltr-walletd`, `ltr-explorer` and `ltr-faucet` serve with `--web-dir` (`web/walletd` is also what the desktop installers carry). `web/wallet`: the web wallet's browser build (`apps/wallet-web` built with `VITE_WALLET_BACKEND=browser` into `dist-browser/`, from the wallet core `scripts/build-wallet-wasm.sh` builds in the same run), with `release/current.json` and `release/SHA256SUMS` added (below, "The browser wallet"); `provision.sh` serves it as `wallet.<domain>`; once `apps/wallet-web` reads that variable the build fails without it, and until then the release leaves it out and its log says so. `web/website`: the website's static build (`apps/website`, served at `/`, one HTML file per page), its addresses from `contrib/deploy/site.env` (below, "The addresses"); its documentation links point into the public repository. README.md, SECURITY.md, and LICENSE files when the commit has them |
| `lataris-VERSION-x86_64-pc-windows-gnu.zip` | The Windows programs: `bin/` latarisd.exe, lataris-cli.exe, ltr-walletd.exe, ltr-wallet-cli.exe (`RELEASE_WINDOWS_BINS`); `web/walletd` (served by `ltr-walletd --web-dir`); README.md, SECURITY.md and LICENSE files. No miner (below, "Windows") |
| `lataris-pos-VERSION.tar.gz` | The point-of-sale server and its page: `server/dist/` (the server), `dist/` (the page it serves), `node_modules/@ltr/sdk/` (its one run-time dependency, dependency-free itself), a `package.json` with `"start": "node server/dist/main.js"`, and `POS.md`. Node.js 22 or newer runs it: `node server/dist/main.js --network …` (docs/POS.md). The build fails if the server imports any other package |
| `Lataris_DVERSION_amd64.deb` | The desktop app for Debian and Ubuntu (DVERSION: the desktop app's own version, `apps/desktop/src-tauri/tauri.conf.json`), with latarisd, ltr-walletd, ltr-wallet-cli and the CPU miner ltr-miner; it registers `lataris:` links (the `.desktop` file's `MimeType`). docs/DESKTOP.md, "Installers" |
| `Lataris_DVERSION_amd64.AppImage` | The desktop app as one file for other Linux systems, with the same programs and `.desktop` file |
| `Lataris_DVERSION_x64-setup.exe` | The desktop app's Windows installer: per user, no administrator, no miner; it registers `lataris:` links for the user (below, "Windows") |
| `lataris-VERSION.cdx.json` | Software bill of materials (CycloneDX 1.5): every Rust crate of the workspace and of the desktop app, and the JS apps with their npm packages (below) |
| `latest.json` | The desktop app's update notice: the version and the date (below, "The update notice") |
| `SHA256SUMS.wallet` | The browser wallet's own sums: the SHA-256 of every file of the tarball's `web/wallet`, `sw.js` among them, byte for byte the tarball's `web/wallet/release/SHA256SUMS` (below, "The browser wallet"). Present whenever the release has `web/wallet` |
| `SHA256SUMS` | SHA-256 of every file above |
| `SHA256SUMS.<name>.sig` | One SSH signature of `SHA256SUMS` per maintainer, namespace `lataris-release` |
| `SHA256SUMS.wallet.<name>.sig` | One SSH signature of `SHA256SUMS.wallet` per maintainer, namespace `lataris-release` |
| `latest.json.<name>.sig` | One SSH signature of `latest.json` per maintainer, namespace `lataris-update` |

The build stops if `dist/` does not end up holding exactly these files. Added from the macOS build
(release-desktop.yml) before publishing:

| File | What |
|---|---|
| `Lataris_DVERSION_aarch64.dmg`, `Lataris_DVERSION_aarch64.app.zip` | The desktop app for Apple silicon Macs, as a disk image and as the zipped app, with the CPU miner; its `Info.plist` declares `lataris:` links |
| `Lataris_DVERSION_x64.dmg`, `Lataris_DVERSION_x64.app.zip` | The same for Intel Macs |
| `SHA256SUMS.macos` | SHA-256 of the four macOS files |
| `SHA256SUMS.macos.<name>.sig` | One SSH signature of `SHA256SUMS.macos` per maintainer, namespace `lataris-release` |

**The addresses.** The website is built with `LTR_SITE_BASE=/`, `VITE_LTR_SOURCE_BASE` (where its
documentation links point: the public repository's files, `https://github.com/lataris-network/lataris/blob/main/`),
`VITE_LTR_EXPLORER_URL`, `VITE_LTR_STATUS_URL` (the status probe's `status.json`, which its status page
reads) and `LTR_WEBSITE_URL` (the website's own canonical address, from `WEBSITE_HOST`: each page's
canonical link and link-preview card, `sitemap.xml` and `robots.txt`, `apps/website/src/seo.ts`).
They come from `contrib/deploy/site.env` of the commit, the deploy kit's one settings file
(contrib/deploy/README.md): `https://<EXPLORER_HOST>/`, `https://<STATUS_HOST>/status.json` and
`https://<WEBSITE_HOST>/`, or the four variables themselves (`VITE_LTR_SOURCE_BASE`, `VITE_LTR_EXPLORER_URL`,
`VITE_LTR_STATUS_URL`, `LTR_WEBSITE_URL`) if the file sets them. Without the file:
`https://github.com/lataris-network/lataris/blob/main/`, `https://explorer.lataris.com/`,
`https://status.lataris.com/status.json` and `https://lataris.com/` (`RELEASE_SITE_DEFAULTS` in
`scripts/release-env.sh`). The file is read, never run: only `NAME=VALUE` or `export NAME=VALUE` lines for
those seven names count, quotes around the value are allowed, and a host name or URL with anything else in
it (a path in a host name, a space, a quote) stops the build. The build log says which addresses it used. A
release is built for one set of addresses: to deploy under other names, change `site.env` in a commit and
build again. A release builds no documentation site: the documentation is the repository itself.

## The browser wallet
`wallet.<domain>` runs a service worker that pins the build it installed (docs/WALLET.md, "Pinned builds"). It
offers a newer build only when the release files of the site vouch for it, so a release ships them:

| URL | What | Where it comes from |
|---|---|---|
| `/release/current.json` | `{"build": 1795392000, "version": "0.1.0"}`: the build's number (the commit's time in seconds, which the build embeds in its worker: `SOURCE_DATE_EPOCH`, `build.json`'s `number`) and the version the page shows. It is listed in `SHA256SUMS`, so both are signed | `release.sh` (`release_wallet_files`), from the build's own number and the workspace version |
| `/release/SHA256SUMS` | `sha256sum` lines (`<hex>  <name>`, sorted) for every file of the site except itself and the signatures: `wallet/index.html`, `wallet/sw.js`, `wallet/release/current.json`, `wallet/assets/…`, `wallet/vault/…`, `wallet/build.json`; each name is the file's path in the release's `web/` folder. The worker accepts exactly `wallet/sw.js` (the SHA-256 of the `/sw.js` the site serves now: not a `sw.js` of another folder, site or older release) and `wallet/release/current.json` (the SHA-256 of the notice served now), and a notice whose `build` is below the worker's own number is refused: a signed older release is not an update. The worker holds the SHA-384 of every other file of its build, so the signature over these lines covers the build | `release.sh` (`release_wallet_files` in `scripts/release-env.sh`), written into `web/wallet/release/` of the tarball; also a file of the release, `SHA256SUMS.wallet` (identical bytes), so `SHA256SUMS` carries its hash and the maintainers have one file to sign |
| `/release/SHA256SUMS.<name>.sig` | One SSH signature of `/release/SHA256SUMS` per maintainer, namespace `lataris-release`; `<name>` is the name in `contrib/release-signers`, which the build embeds with the keys (`vite/pinned-sw.ts`). The worker needs valid ones from two distinct embedded keys | the maintainers, offline (below, "Signing"): `SHA256SUMS.wallet.<name>.sig` in the release, which `provision.sh` installs as `release/SHA256SUMS.<name>.sig` beside the sums |

The wallet's sums are not the release's `SHA256SUMS` (which lists the tarballs): the worker is given no way to
take a signed release of anything else for its own. The build refuses the regtest core, whose export
`ltr_test_net_build` the end-to-end tests' build has (`vite/vault-integrity.ts` stops unless
`LTR_WALLET_TEST_CORE=1`, which only those tests set; `release.sh` unsets it, and `release_wallet_files` and
`--verify` look for the export in every file of `web/wallet`).

Everything but the signatures is a function of the commit: the wallet core is built in the same pinned image
with the source and cargo paths remapped (`release_build_wasm`, as the binaries), `apps/wallet-web` is built
from it with `LTR_WALLET_WASM_DIR`, and the sums depend on the files' contents only. `--verify` checks the
wallet like the macOS files: `SHA256SUMS.wallet` needs two valid signatures (`SHA256SUMS.wallet.<name>.sig`;
no signer may be called `wallet`), must be the tarball's `web/wallet/release/SHA256SUMS`, and every file of
the tarball's `web/wallet` must match it, with no other file there, a `current.json` whose build is the
worker's own number, and no regtest core. The build runs the same check on what it
stages (`release_wallet_check`).

Until the release keys exist the build embeds none, and the worker answers "no keys" to every check: every new
build counts as unsigned, as designed, and `--verify` fails for want of keys. The site serves `/release/*`
from the wallet's root with `Cache-Control: no-cache`; a file that is not there is a 404, never the page
(`templates/caddy/sites/wallet.caddy`). `scripts/release.sh --wallet-only [--in-image]` builds only this part
(`dist/wallet/` and `dist/SHA256SUMS.wallet`), which is the quick way to build it twice and compare.

## Windows
The Windows files are cross-built on Linux in the pinned image, which carries the `x86_64-pc-windows-gnu`
target of the pinned toolchain, MinGW-w64 (GCC 12, win32 threads only, so nothing can link
`libwinpthread-1.dll`), Debian's NSIS 3.08 and 7-Zip, and tauri's NSIS plugin `nsis_tauri_utils` 0.6.1 at
the SHA-256 the Tauri CLI's bundler checks, so the build downloads nothing.

- **The programs** (`release_build_windows`, `scripts/release-env.sh`): `cargo build --release --target
  x86_64-pc-windows-gnu` with the source directory and cargo home remapped as for Linux, and linked with
  `-C link-arg=-Wl,--no-insert-timestamp`, so the PE header carries no build time. Their import libraries
  for `raw-dylib` crates come from `scripts/release-dlltool.sh`, and they are built from
  `/lataris-windows` (below, "What makes the bytes repeatable"). `release_zip` packs them: names sorted,
  every date the commit time, fixed modes, deflate, no extra fields.
- **The miner** is not in the Windows release: an unsigned miner is quarantined by antivirus software. It
  joins once the Windows files are code-signed.
- **The DLL gate** (`release_pe_check`): every program, and the desktop app, may import only Windows' own
  DLLs (`RELEASE_PE_SYSTEM_DLLS`, and the API sets `api-ms-win-*`), the app `WebView2Loader.dll` besides,
  and none may carry a link time stamp. A MinGW runtime DLL (`libgcc_s_seh-1.dll`, `libwinpthread-1.dll`)
  stops the build, named. The programs import kernel32, ntdll, advapi32, bcrypt, bcryptprimitives, ws2_32,
  msvcrt and the synchronisation API set; the app adds the windowing, COM and shell DLLs.
- **The installer** (`apps/desktop/scripts/bundle-windows.sh`): the three programs and the web wallet are
  staged byte for byte from the zip, and the Tauri CLI builds the app for `x86_64-pc-windows-gnu` and the
  NSIS installer from the repository's template, `apps/desktop/src-tauri/windows/installer.nsi`
  (tauri-bundler 2.11.0's, with four marked changes: `SetDateSave off`, so it stores no file dates; a
  per-user installation in `%LOCALAPPDATA%\Programs\Lataris`; the Restart Manager macros from
  `windows/RestartManager.nsh`, which NSIS 3.08 lacks; and the install folders created in a sorted order,
  where the bundler's own list comes from a hash set in a different order each run). It installs per user (`installMode: currentUser`),
  so no administrator is asked, in English, with `WebView2Loader.dll` beside `lataris-desktop.exe` (a
  windows-gnu program loads WebView2 through it). WebView2 is part of Windows 10 and 11; where it is
  missing the installer downloads Microsoft's bootstrapper (`downloadBootstrapper`). There is no MSI. It
  registers `lataris:` links for the user (`HKCU\Software\Classes\lataris`, opening the app with the link),
  from `plugins.deep-link` in `tauri.conf.json`, and the uninstaller removes them; the build checks both in
  the script it compiles.
- **The installer's contents** are checked in the build: 7-Zip unpacks it, and every file it installs must
  be an expected one with the expected SHA-256 (the app, the loader, the programs, the web wallet,
  `BUILD-INFO.txt`), with nothing else besides NSIS's own plugins and uninstaller.
- **Unsigned.** Windows SmartScreen asks once before an unsigned installer runs ("More info", then "Run
  anyway"). Authenticode signing is a later, separate step (osslsigncode, or jsign with Azure Trusted
  Signing) on the reproducible files; a signed file is compared with the release's after its signature is
  removed.

## macOS
`.github/workflows/release-desktop.yml` builds the desktop app on GitHub's macOS runners for Apple silicon
(`aarch64-apple-darwin`) and Intel (`x86_64-apple-darwin`): the `.app` (zipped) and the `.dmg` of each, and
`SHA256SUMS.macos` over the four, in one artifact, `lataris-desktop-macos`. It runs for a pushed `v*` tag,
or by hand on a `v*` tag (Actions, release-desktop, "Run workflow", the tag under "Use workflow from").
These files are not reproducible: they are built by GitHub's runner, not in the pinned image. They are
signed and notarised only when the Apple secrets are set (below, "The desktop installers' signing
secrets"); unsigned, macOS asks once before the app opens (Control-click the app, Open, or System Settings,
Privacy & Security, "Open Anyway"). Put the artifact's files into the release directory beside what
`release.sh` wrote, before signing.

## The update notice: latest.json
The desktop app checks once a day whether a newer release exists: it reads `latest.json` from the website
and shows a notice when the version there is newer than its own. It installs nothing and can be switched
off. `latest.json` holds the release's version (the workspace's, `Cargo.toml`) and the commit's date (UTC),
and nothing else, so a stolen key can neither send text nor a link to the app:
```json
{
  "date": "2026-11-23",
  "version": "0.1.0"
}
```
When `contrib/release-signers-next` lists keys (allowed-signers format, as `contrib/release-signers`),
`latest.json` also names them, `"signers_next": [{"key": "ssh-ed25519 AAAA…", "name": "…"}]`: the current
keys vouch for the next ones by signing the file, which is how the app learns new keys. Each maintainer
signs `latest.json` in its own namespace, `lataris-update` (`latest.json.<name>.sig`), so a signature of
`SHA256SUMS` can never pass for one of `latest.json`. The website serves `latest.json` and its `.sig` files
side by side; the app accepts the file only with valid signatures by two distinct keys built into it from
`contrib/release-signers`. Until those keys exist the app has none built in, its check stays off, and
releases stay drafts.

## What makes the bytes repeatable
- **The build system** is one image, `contrib/build-image/Dockerfile`, pinned by digest, Debian snapshot
  date, exact package versions and SHA-256 of every downloaded tool (its README lists them). The release
  binaries link that image's C start-up objects, so they are the same only when built in it ("Two
  distributions" in docs/TESTING.md).
- **The sources**: `git archive` of the commit, never the working tree; `Cargo.lock` and `pnpm-lock.yaml`
  with `--locked` and `--frozen-lockfile`; the toolchain of `rust-toolchain.toml` (1.100.1), which
  `--in-image` checks against the image's.
- **Paths**: the source directory and the cargo home are remapped to `/lataris` and `/cargo` for rustc
  (`RUSTFLAGS`) and for the C that build scripts compile (`CFLAGS`, `-ffile-prefix-map`), for the release
  binaries, the browser wallet's wasm core and the desktop app, Linux and Windows. Neither path may contain
  white space.
- **Windows**: no link time stamp in any PE header (`--no-insert-timestamp`), no file dates in the
  installer (`SetDateSave off`); the zip is packed by `release_zip`. For a crate that links a DLL with
  `kind = "raw-dylib"` (windows-sys and windows through windows-link, getrandom) rustc makes an import
  library with MinGW-w64's dlltool, whose symbols, copied into the program, are named after the path it
  writes that library to: the build directory and a directory with a random name. `-C
  dlltool=scripts/release-dlltool.sh` names each one after its package and cargo's unit hash instead. And
  the programs and the desktop app for Windows are built from one fixed directory, `/lataris-windows`
  (`RELEASE_WINDOWS_DIR`: the work directory and the cache mounted there as well), because a Windows
  program depends on the paths it was linked from, which no remapping reaches: GNU ld orders the import
  table by the path of each library it links (the crates' rlibs among MinGW-w64's and the toolchain's),
  and cargo hashes the absolute path of a path dependency outside the workspace (the desktop app's
  `ltr-windows`) into its symbols. `release.sh` refuses a `RELEASE_CONTAINER_DIR` that overlaps it.
- **Dates**: `SOURCE_DATE_EPOCH` is the commit time. Every tar.gz has sorted names, that date on every
  entry, owner 0, modes 0755 or 0644, and gzip with no name or time. The .deb and the AppImage are dated,
  owned and ordered the same way (docs/DESKTOP.md, "Installers"). The SBOM's timestamp is the commit time
  and its serial number is derived from the commit.
- **No network** during the build: what it could fetch would make it depend on the day.

## Same bytes
`scripts/repro_release.sh [COMMIT]` runs `release.sh --in-image` twice, each from an empty work directory,
mounted at a different path in the container (`/work`, then `/build/second/w`; the Windows files are built
from `/lataris-windows` in both, above) and with a different host
name, and compares every file; for a file that differs it lists which members differ (inside a tar.gz or
the zip, the .deb, the AppImage, or the Windows installer, which 7-Zip unpacks). The report is `target/repro-release/report.txt`. docs/TESTING.md, "The whole
release in the pinned image", describes the check and what it shows. It checks one machine. Independent
builders check each other by comparing `SHA256SUMS` (below).

`scripts/release.sh --wallet-only --in-image` does the same for the browser wallet alone (the wasm core, the
page, its worker and `release/`): run it from two work directories mounted at different paths
(`RELEASE_CONTAINER_DIR`) and compare `dist/wallet/` and `dist/SHA256SUMS.wallet`.

The older checks still run on their own: `scripts/repro.sh` (the release binaries, two directories, the
host's compiler), `scripts/repro_containers.sh` (two distributions with one pinned GCC: the same build, but not byte for byte the same; docs/TESTING.md, "Two distributions") and
`scripts/repro_containers.sh --pinned` (the binaries twice in the pinned image).

## Checking one
```sh
scripts/release.sh --verify <dir>                  # [--signers FILE] [--min-signers N]
```
`--verify` passes only if every file named in `SHA256SUMS` (and in `SHA256SUMS.macos`, when it is there) is
in `<dir>` with that hash, `<dir>` holds no other file (besides the sums files and the `.sig` files: an
unnamed file is covered by no signature), **and** the `SHA256SUMS.<name>.sig` files hold valid signatures
(`ssh-keygen -Y verify`, namespace `lataris-release`) from **at least two distinct keys** listed in
`contrib/release-signers`, as do the `SHA256SUMS.macos.<name>.sig` files for `SHA256SUMS.macos`. `SHA256SUMS.wallet`, when
there (every release with a browser wallet), needs two such signatures too (`SHA256SUMS.wallet.<name>.sig`), is
compared with the tarball's `web/wallet/release/SHA256SUMS`, and the tarball's `web/wallet` must match it
(above, "The browser wallet"). When
`latest.json.<name>.sig` files are there, they must hold two such signatures of `latest.json`, namespace
`lataris-update`. No signer may be called `macos` or `wallet`. Each signature is checked against each
listed key on its own, so a key listed under two names, or one key signing twice under two file names,
counts once; a key whose line allows another namespace only does not count. It fails, saying why, while
`contrib/release-signers` lists no key, which is the case today: no release can be verified yet, and none
has been published. `scripts/release_test.sh` tests these cases with throwaway keys made in a temporary
directory (`check.sh` runs it), together with what a release holds (below). By hand, one signature at a time:
```sh
sha256sum -c SHA256SUMS
ssh-keygen -Y verify -f contrib/release-signers -I <name> -n lataris-release \
  -s SHA256SUMS.<name>.sig < SHA256SUMS
sha256sum -c SHA256SUMS.macos                    # macOS: shasum -a 256 -c SHA256SUMS.macos
ssh-keygen -Y verify -f contrib/release-signers -I <name> -n lataris-release \
  -s SHA256SUMS.macos.<name>.sig < SHA256SUMS.macos
ssh-keygen -Y verify -f contrib/release-signers -I <name> -n lataris-release \
  -s SHA256SUMS.wallet.<name>.sig < SHA256SUMS.wallet
```
On Windows, without these tools, compare the SHA-256 that PowerShell prints with the line in the signed
`SHA256SUMS`: `Get-FileHash .\Lataris_<version>_x64-setup.exe` (SHA256 is its default).
Use `contrib/release-signers` from a copy of the repository you already trust, not from the release.
Better still, build the same commit with `scripts/release.sh --in-image` and compare `SHA256SUMS`: every
file must match byte for byte. Only the signatures differ between builders. Compare the image too:
`target/release-build/logs/image.txt` holds the SHA-256 of the image's `packages.txt`, `toolchain.txt` and
`tools.txt`, which must match (the image ID need not; contrib/build-image/README.md).

`scripts/release_test.sh` also checks, without building anything: the browser wallet's release files (the
sums list every served file once with its hash and `sw.js` with the SHA-256 of the served script; the same
from another directory; refused for a build without `sw.js`, a link, a changed or unlisted file; the
signatures made with throwaway keys verify against the served `release/SHA256SUMS`, and `--verify` refuses
one signature, the signatures of `SHA256SUMS`, a `SHA256SUMS.wallet` that is not the tarball's and a tarball
with a file the sums do not list); that `RELEASE_BINS` is every binary of
the workspace (`cargo metadata`); the website's link settings (defaults, values from a `site.env`, and
host names and values that are refused and never run); that no documentation site is built; the file list a build is held to; that
`release_tar` gives the same bytes for files with other dates, modes and umask; that `release.sh` refuses
bad arguments before it builds; that every download in the Dockerfile has a SHA-256, none comes from a
`continuous`, `latest` or `nightly` tag, and every Debian package is named at a version; and that
`bundle-linux.sh` stops outside the image.

## The SBOM
`scripts/sbom_merge.py` writes one CycloneDX 1.5 file from three sources:
- **Rust, the workspace**: the per-package BOMs of `cargo cyclonedx`, every crate once (by purl), for
  Linux and, with `--target x86_64-pc-windows-gnu --target-in-filename`, for Windows, so the crates only
  Windows builds use (`windows-sys`, `webview2-com`, …) are listed too; each package once.
- **Rust, the desktop app** (`apps/desktop/src-tauri`, a Cargo workspace of its own): its BOM from
  `cargo cyclonedx` run there, so Tauri, the WebKitGTK and GTK bindings and the rest of what the installers
  carry are listed too, for Linux and Windows. The system libraries the AppImage bundles (WebKitGTK, GTK and
  their dependencies, from Debian 12) are not in it: `contrib/build-image`'s `packages.txt` names their
  exact versions. The Windows installer's two parts that are not crates are: NSIS's stub and plugins
  (Debian's `nsis-common`, by version) and tauri's NSIS plugin `nsis_tauri_utils` (by version and the
  SHA-256 of the DLL the installer carries).
- **JS**: the apps that ship (the website, the web wallet, the explorer, the faucet page, the point-of-sale
  app and the desktop app's UI) are components of type `application`. Their npm packages come from
  `pnpm-lock.yaml`: each app's `dependencies` (never `devDependencies`), followed through the lockfile's
  snapshots (`dependencies` and `optionalDependencies`) and through workspace packages the app links
  (`apps/ui-kit`, `packages/sdk`). Each package is a `library` with its purl, the SHA-512 of the lockfile's
  `integrity`, scope `optional` when only optional dependencies reach it, and a `lataris:apps` property
  naming the apps that ship it. The `dependencies` section holds the graph. With the current lockfile that is
  16 npm packages: react, react-dom, scheduler; react-router, @remix-run/route-pattern, cookie-es;
  @tanstack/react-query, @tanstack/query-core; @zxing/library, ts-custom-error, @zxing/text-encoding
  (optional); uqr; @tauri-apps/api; and, optional, @types/react, csstype and @types/react-dom (react-router
  and TanStack Query declare the type packages as optional peers). Plus the two workspace packages.
  This is what the lockfile allows into the bundles, not what the bundler kept: type packages, for one, never
  reach a browser. The list errs towards more.

`scripts/assurance_test.py` checks it against the real lockfile (production dependencies in, development
ones out, transitive ones and hashes present, workspace links followed) and that the merge is a function of
its inputs.

## Keys
`contrib/release-signers` lists the keys allowed to sign. A maintainer adds their key in a commit that an
existing maintainer reviews. More signers make a release harder to fake: a
user can require that two or more independent builders signed the same `SHA256SUMS`. Until two keys are
listed, `--verify` cannot pass with its default of two signers, and no release is published.

Making a key (once per maintainer, free, on the machine that will sign: ideally one that stays offline):
```sh
ssh-keygen -t ed25519 -C "lataris-release <name>" -f ~/.ssh/lataris-release   # asks for a passphrase: set one
cat ~/.ssh/lataris-release.pub
```
The line for `contrib/release-signers` is `<name> namespaces="lataris-release,lataris-update"` followed by
the first two fields of the `.pub` file. Keep a copy of the private key and its passphrase on paper or on a
second offline medium: a lost key cannot be recovered, only replaced (`contrib/release-signers-next`, above).

## Signing
The keys never meet the build machine. After `release.sh --in-image` (and the macOS artifact added), copy
four files to the signing machine, on a USB stick for an offline one: `SHA256SUMS`, `SHA256SUMS.macos`,
`SHA256SUMS.wallet` and `latest.json`. There, check that `SHA256SUMS` is the one you built or compared (its
SHA-256, read aloud or side by side; `SHA256SUMS.wallet` is named in it, so `sha256sum -c` of the two together
with the others settles it), then sign each (bash or zsh):
```sh
name=<name>; key=~/.ssh/lataris-release
ssh-keygen -Y sign -f "$key" -n lataris-release SHA256SUMS       && mv SHA256SUMS.sig "SHA256SUMS.$name.sig"
ssh-keygen -Y sign -f "$key" -n lataris-release SHA256SUMS.macos && mv SHA256SUMS.macos.sig "SHA256SUMS.macos.$name.sig"
ssh-keygen -Y sign -f "$key" -n lataris-release SHA256SUMS.wallet && mv SHA256SUMS.wallet.sig "SHA256SUMS.wallet.$name.sig"
ssh-keygen -Y sign -f "$key" -n lataris-update latest.json      && mv latest.json.sig "latest.json.$name.sig"
```
Copy the four `.sig` files back into the release directory; once two maintainers have,
`scripts/release.sh --verify dist` passes. `provision.sh --release dist` then serves the wallet's
signatures as `https://wallet.<domain>/release/SHA256SUMS.<name>.sig` (it takes them from the release
directory, beside the installed `release/SHA256SUMS`). The website gets `latest.json` and its two `latest.json.<name>.sig`
files at its root, published with the release (the desktop app reads `https://lataris.com/latest.json`).

## Publishing
`scripts/publish_release.sh` puts the release directory on GitHub as a **draft** release of the tag
`v<version>` on `lataris-network/lataris`, with the notes in `docs/release-notes/<version>.md`:
```sh
scripts/publish_release.sh                 # dry run: checks dist/, lists every file and the gh command
scripts/publish_release.sh --create        # gh release create v<version> --draft --verify-tag …
```
It checks before anything: the notes exist; the directory is a release of that version; every file matches
`SHA256SUMS` and `SHA256SUMS.macos`; nothing else is there besides them and their signatures; and
`release.sh --verify` passes (two valid signatures by distinct keys of `contrib/release-signers`, or of the
file `--signers` names). A release nobody signed, or one key alone, is refused, dry run or not: nothing
reaches GitHub, not even a draft. It uploads every file, the `.sig` files included. `--verify-tag`: the tag
must already be on GitHub (the public sync pushes it); `--create` stops if the tag has a release already.
A maintainer reads the draft on GitHub and publishes it.

## The desktop installers' signing secrets
`.github/workflows/release-desktop.yml` builds the macOS installers for a pushed `v*` tag (or by hand on
one), and its build jobs run in the GitHub Environment `release`; the signing secrets live in that
Environment and nowhere else. The
repository's owner sets it up once, under Settings → Environments → New environment, named `release`:

1. **Required reviewers**: at least one maintainer other than the one who pushes release tags, and
   "Prevent self-review" on. A run waits for that approval before any job sees a secret.
2. **Allow administrators to bypass configured protection rules**: off.
3. **Deployment branches and tags**: "Selected branches and tags", with one rule of type *Tag*, pattern
   `v*`, and no branch rule. A run from any branch, or from a tag not matching `v*`, cannot enter the
   Environment.
4. **Environment secrets** (each optional; without them the macOS installers are unsigned):
   `APPLE_CERTIFICATE`, `APPLE_CERTIFICATE_PASSWORD`, `APPLE_ID`, `APPLE_PASSWORD`, `APPLE_TEAM_ID`,
   `APPLE_API_ISSUER`, `APPLE_API_KEY`, `APPLE_API_PRIVATE_KEY` (what each is: the workflow's header). The
   Windows files are built by `release.sh`, not by a workflow, and are signed, when a certificate exists, in
   a separate step (above, "Windows").
5. **Repository secrets**: none of the names above. Delete any that were set at repository level, so that
   no other workflow, branch or pull request can read them.

Also, under Settings → Rules → Rulesets, a tag ruleset for `v*` that only maintainers may create, update or
delete keeps anyone else from pushing a tag that would start the workflow. The workflow itself stops unless
the tagged commit is on `main`.

The build runs third-party code (npm packages, crates' build scripts, Tauri), so the Developer ID key is
kept from it: the certificate is imported before any of that runs, with its private key non-extractable
(`security import -x`), into a keychain of its own that is locked at once. Everything is compiled while it is
locked (`tauri build --no-bundle`); it is unlocked only for signing and Tauri's bundling, then locked and
deleted, also when a step fails. Code that ran earlier in the job could still ask for a signature while it is
unlocked, but cannot take the key.

## Not yet
- **Release keys.** `contrib/release-signers` is empty; the first two maintainers' keys are added before
  the first release. Until then `publish_release.sh` puts no release on GitHub and the desktop app's update
  check stays off.
- **Code signing.** The Windows files carry no Authenticode signature and the macOS app is not notarised
  until the project has a Windows code-signing certificate and an Apple Developer ID.
- **A second machine.** Two builds on one machine have been compared (docs/TESTING.md, "The whole release
  in the pinned image"); two builders on different machines have not.
