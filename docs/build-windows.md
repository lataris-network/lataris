# Building on Windows

On Windows the whole workspace builds: the node (`latarisd`, `lataris-cli`), the wallet service
(`ltr-walletd`, `ltr-wallet-cli`), the explorer, the faucet, the pool, the miner (CPU; the optional `gpu`
feature is not built here). The desktop app builds on its own (section 4). Linux remains the primary platform: releases are built on
Linux, and the quality gate (`scripts/check.sh`) and the test suites are maintained for Linux and macOS.

What runs on Windows in CI: **`release-desktop.yml`** (on `v*` tags and by hand, a Windows runner) builds
`latarisd`, `ltr-walletd` and `ltr-wallet-cli` for `x86_64-pc-windows-msvc`, the web wallet, and the desktop
app's NSIS and MSI installers. They are code-signed only when the project's signing secrets are configured;
otherwise the files are named `unsigned-…`. No workflow runs the test suites on Windows, the Windows
installers have not yet been tested on Windows machines, and they are built outside the reproducible Linux
release pipeline, so they are not in a release's `SHA256SUMS` (`docs/RELEASE.md`,
[docs/KNOWN_ISSUES.md](KNOWN_ISSUES.md)).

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

Build the programs and the web wallet as above, stage them, and build the installers, as `release-desktop.yml`
does:

```sh
T=x86_64-pc-windows-msvc
cargo build --release --locked --target "$T" -p latarisd -p ltr-walletd
pnpm --filter @ltr/wallet-web build
node apps/desktop/scripts/stage.mjs --target "$T"
(cd apps/desktop && pnpm exec tauri build --target "$T" --config src-tauri/tauri.bundle.windows.conf.json -- --locked)
```

Tauri downloads the NSIS and WiX tools it needs on the first build. The installers are in
`apps/desktop/src-tauri/target/<target>/release/bundle/nsis` and `…/msi`. An installed app keeps its programs in
`C:\Program Files\Lataris\bin` and its data in `~/.lataris-desktop`. The app runs the node and the wallet
service in a Windows job object, so if the app is killed, the node stops at once without its clean shutdown;
quit the app normally instead. More on the app: `docs/DESKTOP.md`.
