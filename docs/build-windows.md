# Building on Windows

On Windows the whole workspace builds: the node (`latarisd`, `lataris-cli`), the wallet service
(`ltr-walletd`, `ltr-wallet-cli`), the explorer, the faucet, the pool, the miner (RandomX-LTR, built
from the vendored C++ with MSVC here and MinGW-w64 in releases; the JIT runs on Windows). The desktop app builds on its own (section 4). Linux remains the primary platform: releases are built on
Linux, and the quality gate (`scripts/check.sh`) and the test suites are maintained for Linux and macOS.

What runs on Windows in CI (`check.yml`, every push and pull request):

- **`windows`** (Windows Server 2025 runners, MSVC): `cargo build --locked --all-targets` and
  `cargo test --locked` of every workspace member, in four jobs side by side, each with its own packages
  (`-p`); every member is in exactly one of them.
- **`windows-desktop`** (a Windows Server 2025 runner): the desktop app's clippy (`-D warnings`) and tests.
- **`windows-package`** (Linux): the Windows program zip and the desktop app's installer, cross-built with
  MinGW-w64 and NSIS by the release's own scripts (section 5), with the DLL gate and the installer's
  contents check.
- **`windows-smoke`** (a Windows Server 2025 runner): that installer, installed silently (`/S`) per user;
  the app started on regtest, its node and wallet service checked, one payment made with the installed
  `ltr-wallet-cli`, the wallet window driven by Playwright over WebView2's debugging port; then the app is
  closed and uninstalled (`apps/desktop/scripts/smoke.mjs`).

A release's Windows files are built on Linux, reproducibly, in the pinned image (section 5), and are in
its `SHA256SUMS` like the Linux ones.

## 1. Tools

- **Visual Studio Build Tools** with the "Desktop development with C++" workload (the MSVC compiler and linker
  and the Windows SDK), from Microsoft.
- **Rust**, through [rustup](https://rustup.rs) (`rustup-init.exe`), with the default MSVC host. The toolchain
  is pinned in `rust-toolchain.toml`; in the repository run `rustup toolchain install`.
- **Git for Windows**, whose Git Bash runs the commands below and the repository's shell scripts.
- **Node.js** 22 or newer (CI uses 26.13.0) and **pnpm** at the version `package.json` names:
  `npm install -g pnpm@12.21.0`, then `pnpm install --frozen-lockfile`.
- **WebView2**: the desktop app's window. It is part of Windows 11 and of current Windows 10; on an offline
  Windows 10 machine (an offline signer), install Microsoft's offline WebView2 installer first.

## 2. The programs

In Git Bash, from the repository:

```sh
cargo build --release --locked
```

This writes `latarisd.exe`, `lataris-cli.exe`, `ltr-walletd.exe`, `ltr-wallet-cli.exe`, `ltr-explorer.exe`,
`ltr-faucet.exe`, `ltr-pool.exe` and `ltr-miner.exe` to `target/release`. Their flags are the same as on Linux.
Without `--datadir` (or `LTR_DATADIR`) they keep their data, and look for the node's cookie, in
`%LOCALAPPDATA%\Lataris`. Windows has no `HOME`: the programs do not read it, in Git Bash either. Where a
program says "default: `~/.lataris`" on Linux, `--help` on Windows says `%LOCALAPPDATA%\Lataris`.

`scripts/heavy.sh` runs under Git Bash; without `flock(1)` it runs each command directly and says so.

## 3. The web wallet

```sh
pnpm --filter @ltr/wallet-web build    # apps/wallet-web/dist, served by ltr-walletd --web-dir
```

## 4. The desktop app

Build the programs and the web wallet as above, stage them, and build the installer:

```sh
T=x86_64-pc-windows-msvc
cargo build --release --locked --target "$T" -p latarisd -p ltr-walletd
pnpm --filter @ltr/wallet-web build
node apps/desktop/scripts/stage.mjs --target "$T"
(cd apps/desktop && pnpm exec tauri build --target "$T" --config src-tauri/tauri.bundle.windows.conf.json -- --locked)
```

Tauri downloads the NSIS tools it needs on the first build. The installer, `Lataris_<version>_x64-setup.exe`, is in
`apps/desktop/src-tauri/target/<target>/release/bundle/nsis` (NSIS only: `src-tauri/tauri.windows.conf.json`;
the template is `src-tauri/windows/installer.nsi`). It installs per user, without asking for an administrator,
into `%LOCALAPPDATA%\Programs\Lataris` (the programs in its `bin` folder), with an entry under "Installed
apps" to uninstall it; `Lataris_<version>_x64-setup.exe /S` installs silently. The app keeps its data in
`~/.lataris-desktop`. The app runs the node and the wallet
service in a Windows job object, so if the app is killed, the node stops at once without its clean shutdown;
quit the app normally instead. More on the app: `docs/DESKTOP.md`.

## 5. The Windows release, cross-built on Linux

Releases are not built on Windows. `scripts/release.sh --in-image` builds the Windows files on Linux, in
the pinned image, beside the Linux ones (`docs/RELEASE.md`, "Windows"):

- `lataris-<version>-x86_64-pc-windows-gnu.zip`: `latarisd.exe`, `lataris-cli.exe`, `ltr-walletd.exe`,
  `ltr-wallet-cli.exe` and the web wallet, built for `x86_64-pc-windows-gnu` with MinGW-w64;
- `lataris-miner-<version>-x86_64-pc-windows-gnu.zip`: `ltr-miner.exe`, a README and the licences, built in the
  same run; the person chooses its `ltr-miner.exe` in the desktop app's mining card (it is not in the zip above or
  in the installer, because antivirus programs may flag any CPU miner). Opened from File Explorer (no arguments,
  a console window of its own), `ltr-miner.exe` starts a guided session instead of stopping at the missing
  `--address`: it finds the desktop app's node (from the app's `settings.json`) or latarisd's in
  `%LOCALAPPDATA%\Lataris`, asks for the address, mines, and keeps the window open (`bins/ltr-miner/src/guided.rs`);
- `Lataris_<version>_x64-setup.exe`: the desktop app's installer, made from the first zip by
  `apps/desktop/scripts/bundle-windows.sh` with Debian's NSIS, with `--miner-zip` the app is built to accept
  exactly the miner of the second zip (its SHA-256).

Every program imports only Windows' own DLLs (the app also `WebView2Loader.dll`, which the installer puts
beside it) and carries no link time stamp; the build checks both, and checks every file the installer
installs. Two builds of one commit give the same bytes (`scripts/repro_release.sh`). The miner is a file of its
own, not in the program zip or the installer, until the Windows files are code-signed.

On another Linux system with MinGW-w64 (`gcc-mingw-w64-x86-64-win32`, `g++-mingw-w64-x86-64-win32` for
RandomX, `binutils-mingw-w64-x86-64`), NSIS,
7-Zip and the `x86_64-pc-windows-gnu` target, the same scripts build working files whose bytes differ from
the release's, as CI's `windows-package` job does:

```sh
rustup target add x86_64-pc-windows-gnu
pnpm install --frozen-lockfile && pnpm -r --filter "./packages/*" --if-present run build && pnpm --filter @ltr/wallet-web build
. scripts/release-env.sh
export SOURCE_DATE_EPOCH="$(git log -1 --format=%ct)"
release_build_windows "$PWD" target
release_windows_zip "$PWD" target target/win-stage target/win-out 0.1.0 "$SOURCE_DATE_EPOCH"
release_windows_miner_zip "$PWD" target target/win-stage target/win-out 0.1.0 "$SOURCE_DATE_EPOCH"
bash apps/desktop/scripts/bundle-windows.sh --from-release target/win-out/lataris-0.1.0-x86_64-pc-windows-gnu.zip \
  --miner-zip target/win-out/lataris-miner-0.1.0-x86_64-pc-windows-gnu.zip --out target/win-out
```
