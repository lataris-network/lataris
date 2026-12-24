# Building on Linux

These steps are for Debian 12 or newer and Ubuntu 22.04 or newer on x86-64; other distributions need the
equivalent packages. Linux is the primary platform: every program, the web apps and the desktop app build
here, and the release is built on Linux in a pinned image (`contrib/build-image`, `docs/RELEASE.md`).

Run every command from the root of the repository. `scripts/heavy.sh` in front of a build or a test suite runs
it after any other heavy job started the same way has finished, so parallel builds do not compete for memory;
it needs `flock` (package `util-linux`, installed everywhere).

## 1. System packages

```sh
sudo apt-get update
sudo apt-get install -y build-essential git curl ca-certificates python3 python3-venv
```

The Rust programs need a C and C++ compiler and the C library headers (`build-essential`): `ring` compiles a
little C and assembly, and `ltr-randomx` compiles the vendored RandomX (C++, ADR 0022). Python 3 runs the
test-vector checks, traceability and the tooling tests; Go runs the second RandomX check
(`scripts/randomx_cross.sh`). Optional: `shellcheck` (the devnet scripts check), `docker` with the compose plugin
(the Docker devnet, the reproducible-build checks), `g++-mingw-w64-x86-64-win32` (Windows builds).

## 2. Rust

The toolchain is pinned in `rust-toolchain.toml` (currently 1.100.1, with rustfmt and clippy). Install
[rustup](https://rustup.rs) and let it install that toolchain:

```sh
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain none
. "$HOME/.cargo/env"
rustup toolchain install          # reads rust-toolchain.toml in this directory
rustc --version                   # rustc 1.100.1
```

Do not use the distribution's `rustc` package: it is older than the pinned toolchain. The project scripts put
`~/.cargo/bin` first on `PATH` (`scripts/env.sh`).

## 3. Node.js and pnpm (web apps, desktop app, TypeScript SDK)

The web apps need Node.js 22 or newer (`engines` in `package.json`); CI and the release image use Node.js
26.13.0. pnpm's version is pinned by `packageManager` in `package.json` (12.21.0). Install Node.js from
[nodejs.org](https://nodejs.org) or a version manager such as `nvm`, then:

```sh
npm install -g pnpm@12.21.0
pnpm install --frozen-lockfile    # every app and package of the workspace
```

## 4. Building the programs

```sh
scripts/heavy.sh cargo build --release --locked
```

writes every program to `target/release`:

| Program | Package (`-p`) | What it is |
|---|---|---|
| `latarisd`, `lataris-cli` | `latarisd` | the full node and its RPC client |
| `ltr-walletd`, `ltr-wallet-cli` | `ltr-walletd` | the wallet service and its CLI |
| `ltr-miner` | `ltr-miner` | the miner (RandomX-LTR on the CPU; fast mode needs about 2.1 GB of memory) |
| `ltr-explorer` | `ltr-explorer` | the block explorer server |
| `ltr-faucet` | `ltr-faucet` | the testnet faucet server |
| `ltr-pool` | `ltr-pool` | the reference mining pool |

To build one program, name its package: `scripts/heavy.sh cargo build --release --locked -p latarisd`. A debug
build (without `--release`) compiles faster and is what the end-to-end tests use; dependencies are optimised
even in debug builds, because the cryptography is far too slow without it.

## 5. Building the web apps

```sh
pnpm build                                     # every app and package, in dependency order
pnpm --filter @ltr/wallet-web build            # or one app: apps/wallet-web/dist
```

| App | Package | Served by |
|---|---|---|
| Web wallet | `@ltr/wallet-web` | `ltr-walletd --web-dir apps/wallet-web/dist` |
| Explorer | `@ltr/explorer-web` | `ltr-explorer --web-dir apps/explorer-web/dist` |
| Faucet | `@ltr/faucet-web` | `ltr-faucet --web-dir apps/faucet-web/dist` |
| Point of sale | `@ltr/pos` | its own server, `node apps/pos/server/dist/main.js` (`docs/POS.md`) |
| Pay page | `@ltr/pay-page` | compiled into `ltr-walletd` (`docs/PAY.md`): build it before the Rust build, or the program refuses `--pay-bind` |
| Website | `@ltr/website` | any static file server (`apps/website/dist`) |

The apps import the TypeScript SDK (`packages/sdk`) from its build output; `pnpm build` builds it first. When
building one app on its own after changing the SDK, run `pnpm --filter @ltr/sdk build` first.

## 6. The desktop app

The desktop app (`apps/desktop`) is a Tauri 2 app and a Cargo workspace of its own. It needs WebKitGTK 4.1 and
GTK 3 development packages:

```sh
sudo apt-get install -y libwebkit2gtk-4.1-dev libgtk-3-dev libsoup-3.0-dev librsvg2-dev \
  libayatana-appindicator3-dev libxdo-dev pkg-config
```

Then build the programs it runs, the web wallet it shows, and the app:

```sh
scripts/heavy.sh cargo build --locked -p latarisd -p ltr-walletd
pnpm --filter @ltr/wallet-web build
scripts/heavy.sh pnpm --filter @ltr/desktop run desktop:build    # apps/desktop/src-tauri/target/debug/lataris-desktop
```

The `.deb` and AppImage of a release are built only in the pinned image, by `scripts/release.sh --in-image`, so
they are reproducible (`docs/DESKTOP.md`, "Installers").

## 7. Running the tests

```sh
scripts/check.sh --quick                         # rustfmt and clippy -D warnings
scripts/heavy.sh cargo test --workspace --locked # every Rust test
pnpm -r run typecheck && pnpm -r run test        # the web apps and the TypeScript SDK
scripts/check.sh                                 # the full gate
```

The full gate also needs:
- Playwright's Chromium for the end-to-end tests, once:
  `pnpm --filter @ltr/wallet-web exec playwright install --with-deps chromium`;
- the pinned nightly toolchain of `fuzz/rust-toolchain.toml` and cargo-fuzz for the fuzz corpus replay:
  `rustup toolchain install "$(sed -n 's/^channel *= *"\(.*\)"/\1/p' fuzz/rust-toolchain.toml)"` and
  `scripts/heavy.sh cargo install --locked cargo-fuzz` (or `LTR_SKIP_FUZZ=1` to skip the replay, which the
  gate then reports);
- cargo-deny and cargo-audit, at the versions CI uses:
  `scripts/heavy.sh cargo install --locked cargo-deny --version 0.22.3` and
  `scripts/heavy.sh cargo install --locked cargo-audit --version 0.23.0`;
- the desktop app's packages of section 6.

What each check does: `docs/TESTING.md`.

## Memory and the heavy-job lock

A release build of the workspace peaks at a few GB of memory; the full gate builds several times and starts
local networks. On a machine with little memory, keep the default of one heavy job at a time, and lower
parallelism with `CARGO_BUILD_JOBS=2` if a build is killed. A machine can also run every heavy job under a
memory watchdog: create `.heavy.local` at the repository root (git ignores it) with

```sh
LTR_MEMGUARD=/path/to/a/watchdog          # run as: <watchdog> $LTR_MEMGUARD_ARGS --label <name> -- <command>
LTR_MEMGUARD_ARGS="--min-mb 1500"
LTR_HEAVY_LOCK=/tmp/my-heavy.lock         # optional; default ${XDG_RUNTIME_DIR:-/tmp}/lataris-heavy.lock
```

`HEAVY_NO_MEMGUARD=1` skips the watchdog for one command.
