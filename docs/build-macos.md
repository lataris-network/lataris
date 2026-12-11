# Building on macOS

The node, the wallet service and the other programs build on macOS, CI runs their tests there, and the
desktop app builds there. Linux remains the primary platform: releases are built on Linux, and the full quality gate
(`scripts/check.sh`) is maintained for Linux. What runs on macOS in CI:

- **`check.yml`, job `macos`** (every push and pull request, a macOS 15 runner): `cargo build --workspace
  --all-targets --locked` and `cargo test --workspace --locked`: every program of the workspace, and its
  tests; then the desktop app's build and clippy (`-D warnings`).
- **`check.yml`, job `macos-smoke`** (every push and pull request): the desktop app built as an `.app`,
  opened as a user opens it, on regtest; its node and wallet service checked, one payment made with the
  bundled `ltr-wallet-cli`, then the app quit (`apps/desktop/scripts/smoke.mjs`).
- **`release-desktop.yml`** (for a `v*` tag, pushed or chosen by hand): builds `latarisd`, `ltr-walletd` and
  `ltr-wallet-cli` for `aarch64-apple-darwin` and `x86_64-apple-darwin`, the web wallet, and the desktop app as
  an `.app` and a `.dmg` for each architecture, with `SHA256SUMS.macos` over the four files, which the
  maintainers sign like the release's `SHA256SUMS` (`docs/RELEASE.md`, "macOS"). They are signed and
  notarised only when the project's Apple secrets are configured; without them macOS asks once before the
  app opens.

The macOS files are built on GitHub's macOS runners, not in the pinned image, so they are not reproducible;
`SHA256SUMS.macos` and its signatures vouch for them.

## 1. Tools

```sh
xcode-select --install                 # the Command Line Tools: the C compiler and the macOS SDK
```

Rust, through [rustup](https://rustup.rs); the toolchain is pinned in `rust-toolchain.toml`:

```sh
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain none
. "$HOME/.cargo/env"
rustup toolchain install               # run in the repository: reads rust-toolchain.toml
```

Node.js 22 or newer (CI uses 26.13.0) from [nodejs.org](https://nodejs.org) or a version manager, and pnpm at
the version `package.json` names:

```sh
npm install -g pnpm@12.21.0
pnpm install --frozen-lockfile
```

Python 3 (`python3`, from the Command Line Tools or Homebrew) runs the vector checks and the Python SDK's
tests.

## 2. The programs

```sh
cargo build --release --locked         # every program, in target/release
cargo test --workspace --locked        # what CI runs on macOS
```

`scripts/heavy.sh` works on macOS too, but macOS has no `flock(1)`, so it runs each command directly and says
so; to have heavy jobs wait for each other, install a `flock` (for example `brew install flock`). The
programs and their flags are the same as on Linux (`docs/build-linux.md`, "Building the programs"); data
directories default to `~/.lataris`.

## 3. The web apps

```sh
pnpm build                             # every app, in apps/<app>/dist
pnpm -r run typecheck && pnpm -r run test
```

The Playwright end-to-end suites are run in CI on Linux; on macOS install Chromium with
`pnpm --filter @ltr/wallet-web exec playwright install chromium` and build the debug programs first
(`docs/TESTING.md`, "Web apps and SDKs").

## 4. The desktop app

The desktop app uses the system's WebKit on macOS, so it needs no extra libraries. Build the programs it runs
for your Mac's architecture, the web wallet, stage them, and build the app, as `release-desktop.yml` does:

```sh
T=aarch64-apple-darwin                 # or x86_64-apple-darwin on an Intel Mac
rustup target add "$T"
cargo build --release --locked --target "$T" -p latarisd -p ltr-walletd -p ltr-miner
pnpm --filter @ltr/wallet-web build
node apps/desktop/scripts/stage.mjs --target "$T"
(cd apps/desktop && pnpm exec tauri build --target "$T" --config src-tauri/tauri.bundle.macos.conf.json -- --locked)
```

The `.app` and `.dmg` are in `apps/desktop/src-tauri/target/<target>/release/bundle/`. They are not signed:
macOS asks for confirmation the first time an unsigned app is opened. Inside the app, the programs are in
`Lataris.app/Contents/Resources/bin`; its data is in `~/.lataris-desktop`. More on the app: `docs/DESKTOP.md`.
