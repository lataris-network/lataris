#!/usr/bin/env bash
# The quality gate: a change is merged with this green (docs/TESTING.md, CONTRIBUTING.md).
#   scripts/check.sh            fmt, clippy -D warnings, tests, web apps (incl. Playwright), cargo-deny, cargo-audit, pnpm audit
#   scripts/check.sh --quick    fmt + clippy only
set -euo pipefail
# shellcheck source=scripts/env.sh
. "$(dirname "$0")/env.sh"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
HEAVY="$ROOT/scripts/heavy.sh"
step() { printf '\n==> %s\n' "$*"; }

step "rustfmt"
cargo fmt --all -- --check

step "clippy (-D warnings)"
HEAVY_LABEL=ltr-clippy "$HEAVY" cargo clippy --workspace --all-targets --locked -- -D warnings

[ "${1:-}" = "--quick" ] && { echo; echo "check.sh --quick: OK"; exit 0; }

step "tests"
HEAVY_LABEL=ltr-test "$HEAVY" cargo test --workspace --locked
# The browser wallet's core built for wasm32, its dependency tree, and ltr-p2p without the node
# (ADR 0021). Needs the wasm32-unknown-unknown target of the pinned toolchain.
scripts/wasm_check.sh

step "consensus vectors: the independent Python check of testdata/consensus/rules.json (with ML-DSA)"
python3 -I scripts/vectors/rules_check.py
python3 -I scripts/vectors/ptree_ref.py --check  # [PT-*] reference vectors
python3 -I scripts/vectors/rescue_ref.py --check  # ADR 0015 draft vectors (xi -> pk -> program)
python3 -I scripts/vectors/message_ref.py --check  # [WAL-11] message-signature vector
python3 -I scripts/vectors/stamp_ref.py --check  # file-stamp format vectors (docs/WALLET.md, "File stamps")
python3 -I scripts/vectors/slh_wallet_ref.py --check  # [WAL-12] SLH-DSA wallet keys
python3 -I scripts/vectors/p2pool_ref.py --check  # the pool design's share chain (docs/design/p2pool.md, §18.10)
python3 -I scripts/vectors/split_ref.py --check  # [WAL-16] split recovery words (SLIP-39), official vectors too

step "traceability: every SPEC rule against its Rust tests, Python checks and vectors"
python3 -I scripts/trace.py

step "differential walk: random chains, every verdict checked by the Python reference (3 seeds)"
scripts/diff.sh 1 3 300

step "chaos devnet: 4 nodes for 3 minutes (longer if needed), every fault at least once"
HEAVY_LABEL=ltr-chaos-bins "$HEAVY" cargo build --locked -q -p latarisd -p ltr-walletd
# Base port below the ephemeral range (32768–60999), so no outgoing connection holds one. Corruption hits block
# and undo files only; a run without --corrupt-files flat also damages chain.redb (docs/TESTING.md, "Chaos
# devnet"; docs/KNOWN_ISSUES.md). --each-fault-once: the first rounds inject every fault (isolate, kill,
# restart, churn, diskfull, corrupt, tornwrite, byzantine) once, in an order fixed by the seed, and the run
# goes past 3 minutes until they all ran, so no seed can leave a fault out.
python3 -I scripts/chaos.py --minutes 3 --nodes 4 --seed 1 --dir target/chaos-check --base-port 28600 --corrupt-files flat \
  --each-fault-once

step "web apps: typecheck, unit tests, build, end-to-end (Playwright)"
if ! command -v pnpm >/dev/null; then
  echo "pnpm is not installed (see docs/build-linux.md)" >&2
  exit 1
fi
HEAVY_LABEL=ltr-pnpm "$HEAVY" pnpm install --frozen-lockfile
# The TypeScript SDK first: the apps import its dist, so it is built from the current source before any
# app is typechecked, tested or built; then its own typecheck and tests.
HEAVY_LABEL=ltr-sdk-build "$HEAVY" pnpm -r --filter "./packages/*" --if-present run build
HEAVY_LABEL=ltr-web-typecheck "$HEAVY" pnpm -r --filter "./packages/*" --filter "./apps/*" run typecheck
HEAVY_LABEL=ltr-web-test "$HEAVY" pnpm -r --filter "./packages/*" --filter "./apps/*" run test
# The Python SDK (standard library only).
(cd packages/sdk-python && python3 -I -m unittest discover -s tests -t . -q)
HEAVY_LABEL=ltr-web-build "$HEAVY" pnpm -r --filter "./apps/*" --if-present run build
HEAVY_LABEL=ltr-e2e-bins "$HEAVY" cargo build --locked -p latarisd -p ltr-walletd -p ltr-explorer
HEAVY_LABEL=ltr-e2e "$HEAVY" pnpm -r --workspace-concurrency=1 --filter "./apps/*" --if-present run e2e

step "desktop app (apps/desktop/src-tauri, a Cargo workspace of its own): rustfmt, clippy (-D warnings), tests"
# Tauri embeds apps/desktop/dist, which the web apps step above built. Needs WebKitGTK 4.1, GTK 3 and
# libsoup 3 with their -dev packages (docs/build-linux.md); its supervisor tests need python3.
(cd apps/desktop/src-tauri && cargo fmt -- --check)
HEAVY_LABEL=desktop-clippy "$HEAVY" bash -c 'cd apps/desktop/src-tauri && cargo clippy --locked --all-targets -- -D warnings'
HEAVY_LABEL=desktop-test "$HEAVY" bash -c 'cd apps/desktop/src-tauri && cargo test --locked'

step "devnet scripts: syntax, compose file"
bash -n devnet/up.sh devnet/down.sh devnet/ports.sh devnet/docker/miner.sh
python3 -I -c 'import ast, sys; ast.parse(open(sys.argv[1]).read(), sys.argv[1])' devnet/devnet.py
if command -v shellcheck >/dev/null; then shellcheck -x devnet/*.sh devnet/docker/miner.sh; fi
if docker compose version >/dev/null 2>&1; then
  docker compose -f devnet/docker-compose.yml config -q
else
  echo "docker compose is not installed: skipping the compose file check" >&2
fi

step "fuzz targets: build, then every input of every corpus once"
# A missing pinned nightly or cargo-fuzz fails here. LTR_SKIP_FUZZ=1 skips it on purpose, loudly,
# and the last line of this script says so. fuzz.sh checks each run's exit status itself (no pipe).
scripts/fuzz.sh --replay

step "assurance tooling: the harnesses' own tests (fuzz, release verification, SBOM, chaos, propagation, pool simulator)"
scripts/fuzz_test.sh
scripts/release_test.sh
python3 -I scripts/assurance_test.py
python3 -I scripts/p2pool_sim/sim_test.py

step "site data and addresses: the LIP index is current; LIP index and status probe tests; the genesis ceremony's checks; address vectors against the bech32m reference"
python3 -I scripts/lips_index.py --check
python3 -I scripts/lips_index_test.py
python3 -I scripts/status_probe_test.py
scripts/genesis_ceremony.sh --self-test
scripts/genesis_ceremony.sh --verify-current
python3 -I scripts/genesis_ceremony_test.py
python3 -I scripts/vectors/bech32m_ref.py --check

step "cargo-deny (advisories, licenses, bans, sources): the workspace and the desktop app's own Cargo.lock"
if command -v cargo-deny >/dev/null; then
  cargo deny --workspace check
  # apps/desktop/src-tauri is a Cargo workspace of its own (Tauri); the same deny.toml (from this directory).
  cargo deny --manifest-path apps/desktop/src-tauri/Cargo.toml check
else
  echo "cargo-deny is not installed: install with scripts/heavy.sh cargo install --locked cargo-deny" >&2
  exit 1
fi

step "cargo-audit (RustSec advisories in Cargo.lock, fuzz/Cargo.lock and apps/desktop/src-tauri/Cargo.lock)"
if command -v cargo-audit >/dev/null; then
  cargo audit
  (cd fuzz && cargo audit)
  (cd apps/desktop/src-tauri && cargo audit)
else
  echo "cargo-audit is not installed: install with scripts/heavy.sh cargo install --locked cargo-audit" >&2
  exit 1
fi

step "pnpm audit (advisories of high or critical severity in the web apps' and SDK's production dependencies)"
pnpm audit --prod --audit-level high

if [ "${LTR_SKIP_FUZZ:-}" = 1 ]; then
  echo; echo "check.sh: ALL GREEN, EXCEPT THE FUZZ REGRESSION, WHICH WAS SKIPPED (LTR_SKIP_FUZZ=1)"
else
  echo; echo "check.sh: ALL GREEN"
fi
