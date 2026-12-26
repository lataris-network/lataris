<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/banner-dark.svg">
    <img src="docs/assets/banner.svg" alt="Lataris. Money that outlasts the machine." width="100%">
  </picture>
</p>

<p align="center">
  <a href="https://github.com/lataris-network/lataris/actions/workflows/check.yml"><img src="https://img.shields.io/github/actions/workflow/status/lataris-network/lataris/check.yml?branch=main&amp;label=CI&amp;style=flat-square&amp;labelColor=41454A" alt="CI status"></a>
  <a href="LICENSE"><img src="https://img.shields.io/github/license/lataris-network/lataris?style=flat-square&amp;labelColor=41454A&amp;color=111315" alt="MIT license"></a>
  <a href="docs/TRANSLATING.md"><img src="https://img.shields.io/badge/languages-13-111315?style=flat-square&amp;labelColor=41454A" alt="13 languages"></a>
</p>

<p align="center">
  <a href="#-download"><b>Download</b></a> &nbsp;·&nbsp;
  <a href="https://wallet.lataris.com">Web wallet</a> &nbsp;·&nbsp;
  <a href="https://explorer.lataris.com">Explorer</a> &nbsp;·&nbsp;
  <a href="#documentation">Documentation</a> &nbsp;·&nbsp;
  <a href="docs/CRYPTOGRAPHY.md">Cryptography</a> &nbsp;·&nbsp;
  <a href="https://lataris.com">lataris.com</a>
</p>

**Lataris** (ticker **LTR**) is a proof-of-work currency built to last. Every spend is signed with a
post-quantum signature from the first block, blocks come every minute and are mined on ordinary processors, and
the supply is fixed at just under 21 million coins, every one of them mined: no premine, no founder reward, no
token sale. The rules are written down in a numbered specification with test vectors and an independent second
implementation.

This repository is the reference implementation: the full node, the wallets for desktop, browser and Android, the
block explorer, the miner and pool, the SDKs and the specification.

<p align="center">
  <a href="docs/assets/screens/wallet-light.png">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="docs/assets/screens/wallet-dark.png">
      <img src="docs/assets/screens/wallet-light.png" alt="The Lataris wallet: balance, send and receive, recent activity" width="100%">
    </picture>
  </a>
</p>

## ✨ Features

<table>
  <tr>
    <td width="50%" valign="top"><b>Post-quantum from block one</b><br>ML-DSA-65 (NIST FIPS 204) signs every spend. Connections between nodes are encrypted with a hybrid ML-KEM-768 and X25519 key exchange.</td>
    <td width="50%" valign="top"><b>Mined on ordinary processors</b><br>RandomX proof of work runs best on general-purpose CPUs: about 2 GB of memory for fast mining, 256 MB in light mode. Difficulty adjusts every block (ASERT).</td>
  </tr>
  <tr>
    <td width="50%" valign="top"><b>One-minute blocks</b><br>A 60-second target, with compact block relay keeping propagation fast. The block with the most work wins.</td>
    <td width="50%" valign="top"><b>A fixed supply</b><br>Just under 21 million LTR in total. The coinbase rule allows only the subsidy and the fees: nothing is held back for anyone.</td>
  </tr>
  <tr>
    <td width="50%" valign="top"><b>Wallets on every device</b><br>A desktop app for Windows, macOS and Linux, a wallet in the browser, and an Android app. Keys are made and kept on your device and restored from 24 recovery words.</td>
    <td width="50%" valign="top"><b>Swaps without a middleman</b><br>Trade LTR for Bitcoin directly from the desktop and Android apps, on Testnet: swaps are closed on the main network, where LTR comes from mining. Both sides are locked to one hash; if anything stops, each side gets its own coins back after a timeout.</td>
  </tr>
  <tr>
    <td width="50%" valign="top"><b>Custody that fits</b><br>Watch-only wallets, an offline signer, multisignature custody and partially signed transactions (PSLT) for people who keep larger balances apart.</td>
    <td width="50%" valign="top"><b>Private networking</b><br>Run a node over Tor or I2P, prune old blocks, or use the low-memory profile on a small machine. No account, no sign-up.</td>
  </tr>
  <tr>
    <td width="50%" valign="top"><b>Specified in the open</b><br>One specification, numbered rules, a test vector for every rule, and a second implementation written from the text alone. Changes go through public proposals (LIPs).</td>
    <td width="50%" valign="top"><b>Everything in one repository</b><br>The node <code>latarisd</code>, the wallet service, the explorer, the faucet, the pool and miner, and SDKs for TypeScript, Python and Rust.</td>
  </tr>
</table>

### A look

<table>
  <tr>
    <td width="50%" valign="top">
      <a href="docs/assets/screens/desktop-light.png"><picture>
        <source media="(prefers-color-scheme: dark)" srcset="docs/assets/screens/desktop-dark.png">
        <img src="docs/assets/screens/desktop-light.png" alt="The desktop app: node and wallet status, payments, mining and peers">
      </picture></a>
      <br><b>Desktop app</b><br>A node and a wallet in one window, for Windows, macOS and Linux.
    </td>
    <td width="50%" valign="top">
      <a href="docs/assets/screens/swap-light.png"><picture>
        <source media="(prefers-color-scheme: dark)" srcset="docs/assets/screens/swap-dark.png">
        <img src="docs/assets/screens/swap-light.png" alt="The swap screen: a quote with fees and the three steps of the swap">
      </picture></a>
      <br><b>Swaps</b><br>Every fee in the quote before you start, and the three steps in plain words.
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <a href="docs/assets/screens/explorer-light.png"><picture>
        <source media="(prefers-color-scheme: dark)" srcset="docs/assets/screens/explorer-dark.png">
        <img src="docs/assets/screens/explorer-light.png" alt="The block explorer: tip height, network figures and the latest blocks">
      </picture></a>
      <br><b>Explorer</b><br>Blocks, transactions, supply and mining, readable at a glance.
    </td>
    <td width="50%" valign="top" align="center">
      <a href="docs/assets/screens/android-light.png"><img src="docs/assets/screens/android-light.png" alt="The Android app: balance with send and receive" width="230"></a>
      <br><b>Android</b><br>The wallet follows the chain itself and runs no server.
    </td>
  </tr>
</table>

One design runs through every app, in light and dark to match your system.

## 📥 Download

Releases are on [GitHub Releases](https://github.com/lataris-network/lataris/releases) and on
[lataris.com/download](https://lataris.com/download).

| Platform | What you get |
|---|---|
| **Windows** | `Lataris_<version>_x64-setup.exe`, installed per user, no administrator needed |
| **macOS** | `Lataris_<version>_aarch64.dmg` (Apple silicon) and `Lataris_<version>_x64.dmg` (Intel) |
| **Linux** | `Lataris_<version>_amd64.deb`, `Lataris_<version>_amd64.AppImage`, and the server programs as `lataris-<version>-x86_64-unknown-linux-gnu.tar.gz` |
| **Android** | Android 8 and newer ([docs/ANDROID.md](docs/ANDROID.md)) |
| **Browser** | [wallet.lataris.com](https://wallet.lataris.com), with nothing to install |

The main network is live. It started on 2026-12-14 at 15:14:30 UTC from a genesis block fixed in the code, and
its blocks are in the [explorer](https://explorer.lataris.com); [docs/LAUNCH.md](docs/LAUNCH.md) and
[docs/GENESIS.md](docs/GENESIS.md) show how to check the genesis. A public Testnet runs beside it, with its own
[explorer](https://testnet-explorer.lataris.com) and [faucet](https://faucet.lataris.com); its coins have no value.

Every release is built reproducibly in a pinned image. Its `SHA256SUMS` lists every file and is signed with the
maintainers' SSH keys in [`contrib/release-signers`](contrib/release-signers). How to verify a download, or
rebuild it and compare: [docs/RELEASE.md](docs/RELEASE.md).

## 🔐 Security

- **Post-quantum signatures.** ML-DSA-65 (FIPS 204) authorises every spend. Node connections use a hybrid
  ML-KEM-768 and X25519 key exchange, then ChaCha20-Poly1305.
  [docs/CRYPTOGRAPHY.md](docs/CRYPTOGRAPHY.md) lists every primitive, its parameters and where it is used.
- **Your keys stay with you.** The wallet is encrypted with your password and restored from 24 words. The browser
  wallet runs as WebAssembly in your browser; no server ever sees a key.
- **Nobody can change the rules remotely.** There is no admin key, alert key or kill switch in the protocol.
  A node runs the rules its operator installed ([GOVERNANCE.md](GOVERNANCE.md)).
- **Reproducible, signed releases**, verifiable by anyone ([docs/RELEASE.md](docs/RELEASE.md)).
- **Report privately.** Use [GitHub's private vulnerability reporting](https://github.com/lataris-network/lataris/security/advisories/new)
  and read the [security policy](SECURITY.md). Please do not open a public issue for a vulnerability.

The threat model, in full: [docs/THREAT_MODEL.md](docs/THREAT_MODEL.md).

## 🌍 Languages

The website, the wallets, the explorer, the desktop app, the point of sale and the pay page speak thirteen languages, and
they always ship together:

English · Español · Português (Brasil) · Français · Deutsch · 简体中文 · 日本語 · Italiano · Türkçe · 한국어 · Русский · العربية · Shqip

Arabic is laid out right to left. Numbers, dates and amounts follow each language's own conventions. To improve
a translation, see [docs/TRANSLATING.md](docs/TRANSLATING.md).

## 🛠️ Build from source

You need Rust (the toolchain pinned in `rust-toolchain.toml`, installed by rustup), a C compiler, and for the web
apps Node.js 22 or newer with pnpm. Step by step:
[Linux](docs/build-linux.md) · [macOS](docs/build-macos.md) · [Windows](docs/build-windows.md).

```sh
git clone https://github.com/lataris-network/lataris.git && cd lataris
scripts/heavy.sh cargo build --release --locked      # every program, in target/release
pnpm install --frozen-lockfile && pnpm build          # the web apps, each in apps/<app>/dist
scripts/join-testnet.sh --build                       # run a node on the public Testnet
```

`scripts/heavy.sh` runs heavy jobs one at a time, so builds and test suites never compete for memory.
`scripts/check.sh` runs the full set of checks; what each one covers is in [docs/TESTING.md](docs/TESTING.md).
Running a node, mining, the wallet service and the RPC are in [docs/NODE.md](docs/NODE.md),
[docs/MINING.md](docs/MINING.md), [docs/WALLET.md](docs/WALLET.md) and [docs/RPC.md](docs/RPC.md).

## Documentation

**Specification**
- [SPEC.md](docs/SPEC.md): the protocol specification, with [TRACEABILITY.md](docs/TRACEABILITY.md) tying every rule to its tests
- [CRYPTOGRAPHY.md](docs/CRYPTOGRAPHY.md): every primitive, parameter and use
- [LIP.md](docs/LIP.md) and [lips/](docs/lips/): how rules change, and the proposals
- [ECONOMICS.md](docs/ECONOMICS.md): issuance, fees, capacity and confirmation security
- [THREAT_MODEL.md](docs/THREAT_MODEL.md) and [adr/](docs/adr/): what is defended, and the architecture decisions behind it

**Running it**
- [NODE.md](docs/NODE.md), [DOCKER.md](docs/DOCKER.md) (a node from a signed image), [TESTNET.md](docs/TESTNET.md), [DEVNET.md](docs/DEVNET.md), [RPC.md](docs/RPC.md)
- [WALLET.md](docs/WALLET.md), [DESKTOP.md](docs/DESKTOP.md), [ANDROID.md](docs/ANDROID.md), [SWAPS.md](docs/SWAPS.md), [CUSTODY.md](docs/CUSTODY.md), [SIGNER.md](docs/SIGNER.md)
- [MINING.md](docs/MINING.md), [POOL.md](docs/POOL.md), [P2POOL.md](docs/P2POOL.md) (test network), [EXPLORER.md](docs/EXPLORER.md), [POS.md](docs/POS.md), [PAY.md](docs/PAY.md), [WOOCOMMERCE.md](docs/WOOCOMMERCE.md), [EXCHANGES.md](docs/EXCHANGES.md)
- [contrib/deploy](contrib/deploy/README.md): the deployment kit for public services

**Developing**
- [CONTRIBUTING.md](CONTRIBUTING.md), [developer-notes.md](docs/developer-notes.md), [ARCHITECTURE.md](docs/ARCHITECTURE.md), [STABILITY.md](docs/STABILITY.md)
- Build guides: [Linux](docs/build-linux.md), [macOS](docs/build-macos.md), [Windows](docs/build-windows.md)
- [TESTING.md](docs/TESTING.md), [FUZZING.md](docs/FUZZING.md), [FORMAL.md](docs/FORMAL.md),
  [BENCHMARKS.md](docs/BENCHMARKS.md), [SIDE_CHANNELS.md](docs/SIDE_CHANNELS.md)
- [SDK.md](docs/SDK.md): the TypeScript SDK; the [Python](packages/sdk-python/README.md) and
  [Rust](packages/sdk-rust/README.md) SDKs
- [SECURITY_MAP.md](docs/SECURITY_MAP.md): where to look for security problems, and what untrusted input reaches
- [design/](docs/design/): designs not yet adopted, such as a mining pool with no operator ([p2pool.md](docs/design/p2pool.md))
- [CRYPTOGRAPHY.md](docs/CRYPTOGRAPHY.md): the cryptography Lataris uses, with the standards and the libraries
- [Release notes](docs/release-notes/)

## 🤝 Community

- **Ask and share** in [Discussions](https://github.com/lataris-network/lataris/discussions): questions about nodes, wallets, mining and the Testnet, and ideas that are not yet a proposal.
- **Report a bug or request a feature** in [Issues](https://github.com/lataris-network/lataris/issues/new/choose).
- **Contribute** with [CONTRIBUTING.md](CONTRIBUTING.md); changes to consensus, the network protocol or wallet formats start as a [LIP](docs/LIP.md).
- **Be kind.** Everyone here follows the [Code of Conduct](CODE_OF_CONDUCT.md).
- **Report a vulnerability** privately: see the [security policy](SECURITY.md).
- **How decisions are made:** [GOVERNANCE.md](GOVERNANCE.md).

## Licence

Lataris is released under the [MIT License](LICENSE). The bundled fonts keep their own SIL Open Font License files.
