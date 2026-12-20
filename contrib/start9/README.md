<p align="center">
  <img src="icon.svg" alt="Lataris Logo" width="21%">
</p>

# Lataris on StartOS

> Everything not listed in this document should behave the same as upstream
> Lataris. If a feature, setting, or behavior is not mentioned here, the
> upstream documentation is accurate and fully applicable — see the
> Documentation section of `instructions.md` for links.

Lataris is a proof-of-work coin with its own full node, `latarisd`. This package runs that node on the main network, with
the block explorer of the node beside it, from the project's signed node image. Upstream: the `lataris-network/lataris`
repository on GitHub.

---

## Table of Contents

- [Image and Container Runtime](#image-and-container-runtime)
- [Volume and Data Layout](#volume-and-data-layout)
- [File Models](#file-models)
- [Dependencies](#dependencies)
- [Network Access and Interfaces](#network-access-and-interfaces)
- [Installation and First-Run Flow](#installation-and-first-run-flow)
- [Actions](#actions)
- [Tasks](#tasks)
- [Health Checks](#health-checks)
- [Backups and Restore](#backups-and-restore)
- [Limitations and Differences](#limitations-and-differences)
- [Quick Reference for AI Consumers](#quick-reference-for-ai-consumers)

---

## Image and Container Runtime

One image, `ghcr.io/lataris-network/lataris`, pinned by tag and digest in `startos/manifest/index.ts` and built by the
upstream project from the files of its signed release, not from source. It is built for x86-64 only, so the package is
too. The image holds the node (`latarisd`), its command-line client (`lataris-cli`), the wallet service and its client
(`ltr-walletd`, `ltr-wallet-cli`; not started by this package) and the block explorer (`ltr-explorer`). It holds no miner.

The package runs one subcontainer, `lataris`, and one daemon in it, `lataris`: the image's own entrypoint and command
(`lataris-entrypoint latarisd`). With `LTR_EXPLORER=1`, which the package sets, the entrypoint starts the explorer beside
the node and stops both on SIGTERM; if either ends, it stops the other. The programs run as the user and group
`10001:10001`, the image's `USER`. A oneshot, `own-data`, runs as root before the daemon at every start and makes that user
the owner of the volume.

## Volume and Data Layout

One volume, `main`, mounted at `/data`, which is the image's `LTR_DATADIR`. The node writes under `/data/main/`:
`chain.redb` and `blocks/` (the chain), `p2pidentity.key` (its peer-to-peer identity), `peers.dat`, `anchors.dat` and
`banlist.dat` (its peer data, written when it stops), `mempool.dat` and `fee_estimates.dat` (also written when it stops),
`indexes/` or further `.redb` files when an index is enabled, and the explorer's index in `explorer/explorer.redb`.
`.cookie` is the node's RPC cookie, made at every start and deleted on exit, and `.lock` guards the folder. A
`lataris.toml` the owner puts at `/data/lataris.toml` is read by the node at its next start. The package keeps no
`store.json`.

## File Models

None. The package writes no configuration file. The network, data directory and explorer settings reach the programs as
the environment variables `LTR_NETWORK`, `LTR_EXPLORER`, `LTR_EXPLORER_PORT`, which the package sets at every start: the
programs read them on every launch, and a value put in `lataris.toml` for the same setting does not replace a command-line
or environment value.

## Dependencies

None.

## Network Access and Interfaces

Two interfaces. Neither is the node's RPC port: the RPC listens on the container's loopback only and is not bound.

| Interface id | Type | Port | Protocol | Purpose |
|---|---|---|---|---|
| `ui` | ui | 47335 | HTTP | The block explorer of this node: the chain, the mempool and the network as the node sees them. It has no login of its own. |
| `peer` | p2p | 47333 | raw TCP | Other Lataris nodes connect here. |

## Installation and First-Run Flow

No setup differs from upstream. There is no wizard, no generated credential and no task. The node starts, opens its
database and begins downloading the chain from its peers (the DNS seeds the node knows). The first start takes longer than
later ones.

## Actions

None.

## Tasks

None. The service is never held on a prompt, and its ordinary controls are always available.

## Health Checks

Two checks.

- `lataris` (shown as Block Explorer): the explorer's port 47335 is listening. It has a grace period of 60 seconds. A failure
  after that means the explorer did not start; the node and the explorer share one entrypoint, so look at the service log
  for the first line of either program's error. The explorer starts at once, before the node answers, so the check
  passing does not mean the node is ready.
- `node` (shown as Node): `lataris-cli gethealth` answers. It reads *starting* while the node does not answer (opening its
  database takes a while), *loading* with the block it has reached while it is catching up (`initialblockdownload`), and
  *success* when it is in sync. It fails when the node reports a fatal error. A node with no peers and a stale tip
  still reads *success*: the check says whether the node is up and in sync with what it knows, and does not judge the
  network around it.

## Backups and Restore

The volume is copied wholesale (`Backups.ofVolumes('main')`), with the chain left out: `main/blocks/`, `main/indexes/`,
`main/explorer/`, `main/chain.redb`, `main/txindex.redb`, `main/blockfilter.redb`, `main/utxo.dat`, `main/mempool.dat`,
`main/fee_estimates.dat`, `main/.cookie` and `main/.lock` are excluded. They are rebuilt from the network (or, the cookie and
the lock, at every start). What is left is small: the node's peer data (`peers.dat`, `anchors.dat`, `banlist.dat`), its p2p
identity (`p2pidentity.key`), and a `lataris.toml` if the owner wrote one. The node holds no wallet and no coin key, so nothing in a backup is money.
A restored instance downloads the chain again before it is in sync.

## Limitations and Differences

1. x86-64 only. The release has no 64-bit ARM files, so the package does not run on a Raspberry Pi.
2. Main network only. The testnet and regtest are not offered.
3. No mining, and no wallet or faucet service: the image's other programs are not started. The wallet service of the image
   is for a wallet that runs elsewhere; this package does not start it.
4. The RPC is not reachable from other services or from outside the container. A service that needs the node's RPC
   needs a package that opens it with its own credential (`rpcauth`).
5. The package has not been run on a StartOS server. It was written from the StartOS packaging guide, and neither compiled
   (no `npm install` was possible) nor packed into an `.s9pk` where it was made. Treat the first build as a test: the
   `Dockerfile` of the image is tested (`contrib/docker/test.sh`), this packaging is not.

---

## Quick Reference for AI Consumers

```yaml
package_id: 'lataris'
image: ghcr.io/lataris-network/lataris
architectures: [x86_64]
subcontainers: [lataris]
volumes:
  main: /data
file_models: []
startos_managed_env_vars:
  - LTR_NETWORK
  - LTR_EXPLORER
  - LTR_EXPLORER_PORT
dependencies: none
interfaces:
  ui: { type: ui, port: 47335 }
  peer: { type: p2p, port: 47333 }
actions: []
tasks: []
health_checks:
  - lataris
  - node
```
