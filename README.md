# Lataris

Lataris is a proof-of-work cryptocurrency whose signatures are post-quantum from the first block. Every spend
is signed with ML-DSA-65 (NIST FIPS 204), a lattice-based signature scheme designed to stay secure against
quantum computers, and connections between nodes are encrypted with a hybrid ML-KEM-768 and X25519 key
exchange. Coins are unspent transaction outputs, blocks are secured by SHA-256 proof of work with per-block
ASERT difficulty, and nodes follow the chain with the most work. The supply is fixed at just under 21 million
LTR, every coin is mined (no premine, no founder reward), and the rules are written down in a numbered
specification with test vectors and an independent second implementation.

This repository holds the reference implementation: the full node `latarisd`, the wallet service, the block
explorer, the testnet faucet, the mining pool and miner, the web and desktop apps, and SDKs.

> **Pre-launch software.** The main network has not launched and the code has not had an independent audit.
> Do not use it to secure real value. Known limitations are listed in [docs/KNOWN_ISSUES.md](docs/KNOWN_ISSUES.md).

## Networks

| Network | Status | Addresses | Ports (P2P / RPC) |
|---|---|---|---|
| **main** | Not launched. It launches after an independent security audit and a public genesis ceremony ([docs/LAUNCH.md](docs/LAUNCH.md), [docs/GENESIS.md](docs/GENESIS.md)) | `lt1…` | 47333 / 47332 |
| **Testnet** (network id `devnet`) | Public test network with 30-second blocks. Its coins have no value and it may be reset | `tlt1…` | 47433 / 47432 |
| **regtest** | Local testing: blocks on demand, no peers needed | `rlt1…` | 47533 / 47532 |

To join the testnet, build the node and start it with one command; [docs/TESTNET.md](docs/TESTNET.md) covers
peers, test coins from the faucet, the public explorer and running services of your own:

```sh
scripts/join-testnet.sh --build                           # finds peers through the testnet's DNS seeds
scripts/join-testnet.sh --build --addnode <host>:47433    # or start from a peer you know
```

## Download

Releases are published on [GitHub Releases](https://github.com/lataris-network/lataris/releases):

- **Desktop app for Linux** (x86-64): `Lataris_<version>_amd64.deb` for Debian 12, Ubuntu and derivatives, and
  `Lataris_<version>_amd64.AppImage` for other distributions with glibc 2.35 or newer. It runs a node and the
  wallet service and opens the wallet ([docs/DESKTOP.md](docs/DESKTOP.md)). macOS and Windows builds will follow.
- **Server programs** (x86-64 Linux): `lataris-<version>-x86_64-unknown-linux-gnu.tar.gz` with `latarisd`,
  `lataris-cli`, `ltr-walletd`, `ltr-wallet-cli`, `ltr-miner`, `ltr-explorer`, `ltr-faucet`, `ltr-pool` and the
  web apps they serve.

Every release is built reproducibly in a pinned build image. Its `SHA256SUMS` lists every file and is signed with
the maintainers' SSH keys listed in `contrib/release-signers`. How to verify a download, or rebuild it and compare:
[docs/RELEASE.md](docs/RELEASE.md).

## Build from source

You need Rust (the toolchain pinned in `rust-toolchain.toml`, installed by rustup), a C compiler, and for the
web apps Node.js 22 or newer with pnpm. Step-by-step guides:
[Linux](docs/build-linux.md) · [macOS](docs/build-macos.md) · [Windows](docs/build-windows.md).

```sh
git clone https://github.com/lataris-network/lataris.git && cd lataris
scripts/heavy.sh cargo build --release --locked      # every program, in target/release
pnpm install --frozen-lockfile && pnpm build          # the web apps, each in apps/<app>/dist
```

`scripts/heavy.sh` runs heavy jobs one at a time, so parallel builds and test suites do not compete for memory.

## Run a node

```sh
target/release/latarisd --network devnet                       # the testnet; data in ~/.lataris/devnet
target/release/lataris-cli --network devnet getblockchaininfo
target/release/lataris-cli --network devnet gethealth          # chain, peers, disk, clock, warnings
target/release/lataris-cli --network devnet stop
```

[docs/NODE.md](docs/NODE.md) goes further: a local network on regtest, peers and pinned peers, pruning and
indexes, UTXO snapshots, Tor and I2P, the low-memory profile for small machines, the configuration file, and
quick starts for the wallet, the web wallet, the explorer and the devnet. The API is in [docs/RPC.md](docs/RPC.md).
Operators of public services use the deployment kit in [contrib/deploy](contrib/deploy/README.md) (Docker
Compose or hardened systemd units).

## Wallets

- **Desktop app**: the simplest way to start; it runs everything locally ([docs/DESKTOP.md](docs/DESKTOP.md)).
- **Wallet service and CLI**: `ltr-walletd` keeps an encrypted wallet from 24 recovery words and serves a
  JSON-RPC API and the web wallet; `ltr-wallet-cli` talks to it ([docs/WALLET.md](docs/WALLET.md)):

```sh
target/release/ltr-walletd --network devnet --web-dir apps/wallet-web/dist &
target/release/ltr-wallet-cli --network devnet call createwallet -    # type a password, Enter, Ctrl-D
target/release/ltr-wallet-cli --network devnet call getnewaddress
target/release/ltr-wallet-cli --network devnet weburl                 # a sign-in link to the web wallet
```

Watch-only wallets, an offline signer, multisig custody and PSLT (partially signed transactions) are covered in
[docs/WALLET.md](docs/WALLET.md), [docs/CUSTODY.md](docs/CUSTODY.md) and [docs/SIGNER.md](docs/SIGNER.md).

## Mining

Lataris uses RandomX-LTR proof of work, which runs best on general-purpose CPUs; fast mining needs about 2 GB
of memory (`--mode light` mines in 256 MB, more slowly). `ltr-miner` mines solo against your node or in a pool
speaking the Lataris pool protocol ([docs/MINING.md](docs/MINING.md), [docs/POOL.md](docs/POOL.md)):

```sh
target/release/ltr-miner --bench 20                                               # hash rate, no node needed
target/release/ltr-miner --network devnet --threads 4 --address <a tlt1… address>  # solo, against your node
```

## Development process

- `main` is the development branch and is always expected to pass CI. Work happens on branches and reaches
  `main` through pull requests.
- Every pull request is reviewed and approved by a maintainer before it is merged; changes to consensus,
  cryptography or the P2P protocol need two approving reviews.
- Changes to consensus rules, the P2P protocol or wallet formats start as a Lataris Improvement Proposal
  ([docs/LIP.md](docs/LIP.md)); the specification changes first, then the code.
- GitHub Actions runs the checks below on every push and pull request, all but the chaos test and the fuzz
  corpus replay, which run on contributors' machines and, for fuzzing, every night.

How to contribute, commit style and review expectations: [CONTRIBUTING.md](CONTRIBUTING.md). Coding rules and
conventions: [docs/developer-notes.md](docs/developer-notes.md). Decision making: [GOVERNANCE.md](GOVERNANCE.md).

## Testing

```sh
scripts/check.sh --quick     # rustfmt and clippy -D warnings
scripts/check.sh             # the full gate
```

The full gate runs the unit and integration tests; the consensus test vectors against an independent Python
implementation written from the specification; rule traceability (every SPEC rule has a test); a differential
walk over random chains; a chaos test of a local network under faults; the web apps' unit and Playwright tests;
the desktop app's tests; the fuzz corpus replay; and cargo-deny, cargo-audit and pnpm audit. Fuzzing, formal
methods, mutation testing, coverage and reproducible builds have scripts of their own. What each check covers
and how to run it: [docs/TESTING.md](docs/TESTING.md).

## Documentation

**Specification**
- [SPEC.md](docs/SPEC.md): the protocol specification (normative), with [TRACEABILITY.md](docs/TRACEABILITY.md)
- [LIP.md](docs/LIP.md) and [lips/](docs/lips/): how rules change, and the proposals
- [ECONOMICS.md](docs/ECONOMICS.md): issuance, fees, capacity and confirmation security, computed
- [THREAT_MODEL.md](docs/THREAT_MODEL.md): what is defended, how, and the known gaps

**Design decisions**
- [adr/](docs/adr/): architecture decision records, from the signature scheme to block time
- [ARCHITECTURE.md](docs/ARCHITECTURE.md): how the code is organised
- [LAUNCH.md](docs/LAUNCH.md) and [GENESIS.md](docs/GENESIS.md): launch principles and the genesis ceremony

**Operating**
- [NODE.md](docs/NODE.md): running a node, from regtest to Tor-only, and quick starts for every program
- [TESTNET.md](docs/TESTNET.md), [DEVNET.md](docs/DEVNET.md): the public testnet and a local multi-node network
- [RPC.md](docs/RPC.md): the node's JSON-RPC, REST and event API
- [WALLET.md](docs/WALLET.md), [DESKTOP.md](docs/DESKTOP.md): the wallet service, the web wallet and the desktop app
- [EXPLORER.md](docs/EXPLORER.md), [POS.md](docs/POS.md), [STATUS.md](docs/STATUS.md): explorer, point of sale, service status
- [MINING.md](docs/MINING.md), [POOL.md](docs/POOL.md): mining and the pool protocol
- [EXCHANGES.md](docs/EXCHANGES.md), [CUSTODY.md](docs/CUSTODY.md), [SIGNER.md](docs/SIGNER.md): integration and custody
- [contrib/deploy](contrib/deploy/README.md): the deployment kit for public services
- [INCIDENT_RESPONSE.md](docs/INCIDENT_RESPONSE.md), [KNOWN_ISSUES.md](docs/KNOWN_ISSUES.md), [RELEASE.md](docs/RELEASE.md)

**Developing**
- [CONTRIBUTING.md](CONTRIBUTING.md), [developer-notes.md](docs/developer-notes.md), [STABILITY.md](docs/STABILITY.md)
- Build guides: [Linux](docs/build-linux.md), [macOS](docs/build-macos.md), [Windows](docs/build-windows.md)
- [TESTING.md](docs/TESTING.md), [FUZZING.md](docs/FUZZING.md), [FORMAL.md](docs/FORMAL.md),
  [BENCHMARKS.md](docs/BENCHMARKS.md), [SIDE_CHANNELS.md](docs/SIDE_CHANNELS.md)
- [SDK.md](docs/SDK.md): the TypeScript SDK; the [Python](packages/sdk-python/README.md) and
  [Rust](packages/sdk-rust/README.md) SDKs
- [AUDIT.md](docs/AUDIT.md): the package for independent auditors
- [Release notes](docs/release-notes/)

## Security

Report vulnerabilities privately, never in a public issue: through
[GitHub private vulnerability reporting](https://github.com/lataris-network/lataris/security/advisories/new).
See [SECURITY.md](SECURITY.md).

## Licence

Lataris is released under the MIT License: see [LICENSE](LICENSE). The bundled fonts keep their own SIL Open
Font License files.
