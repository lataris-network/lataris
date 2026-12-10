# Building on Windows

On Windows the node (`latarisd`, `lataris-cli`), the wallet service (`ltr-walletd`, `ltr-wallet-cli`) and the
desktop app build. The explorer, the faucet, the pool and the miner are Unix programs (they rely on Unix
signals) and do not build for Windows. Linux remains the primary platform: releases are built on Linux, and
the quality gate (`scripts/check.sh`) and the test suites are maintained for Linux and macOS.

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

## 2. The node and the wallet service

In Git Bash, from the repository:

```sh
cargo build --release --locked -p latarisd -p ltr-walletd
```

This writes `latarisd.exe`, `lataris-cli.exe`, `ltr-walletd.exe` and `ltr-wallet-cli.exe` to `target/release`.
Their flags are the same as on Linux. When `HOME` is not set, as in a normal Windows session outside Git Bash,
the node and the wallet service keep their data in `%LOCALAPPDATA%\Lataris`. Do not build the whole workspace
(`cargo build` without `-p`): the Unix-only programs fail to compile.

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
