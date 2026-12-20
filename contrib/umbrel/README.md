# Lataris node for Umbrel

An app for umbrelOS that runs a full node of the Lataris main network, with its block explorer as the app's page. It
runs the project's node image (`ghcr.io/lataris-network/lataris`, [docs/DOCKER.md](../../docs/DOCKER.md)), built from the
signed release. The image is built for x86-64 only, so the app is for Umbrel on x86-64 hardware, not on a Raspberry Pi.

## What it is

This folder is the root of an Umbrel community app store:

```
umbrel-app-store.yml          the store: id "lataris", name "Lataris"
lataris-node/
  umbrel-app.yml              the app's listing (id lataris-node, port 47335, category crypto)
  docker-compose.yml          app_proxy and the node
  icon.png                    the icon the listing points to
  data/node/.gitkeep          the folder the node's data is kept in (see below)
```

The official Umbrel App Store takes only images for both x86-64 and 64-bit ARM, so this app is for a community store, and
nothing here is submitted to Umbrel's own store.

Umbrel reads a community store from the root of a GitHub repository. The files above must be the root of one, so to
publish it, copy the contents of this folder into a repository of its own (a new one, for example
`lataris-network/umbrel-app-store`; this repository is not one, and `contrib/umbrel/` inside it is not found by Umbrel).
Users add that repository's URL to umbrelOS as a community app store (the template's README links a short video that shows
where) and install **Lataris Node**. Do this only after the image is published and pinned (below).

## What the app shows

The app opens **the block explorer of the user's own node** (`ltr-explorer`, which the image runs beside the node when
`LTR_EXPLORER=1`). It is the natural page for a node: the chain, the mempool, the network and a search box, from the
user's own node, with no third party asked. The node has no web page of its own, and the explorer's page is a useful one for
someone who has just started a node, since it fills in as the node syncs.

The page is behind Umbrel's own login (`app_proxy`). The explorer's port is never published: only `app_proxy` reaches it.
The only published port is the peer-to-peer port 47333/tcp, which lets other nodes connect to the user's node (the user
forwards it on the router; the app works without it, with outgoing connections only). The node's RPC listens on the
container's loopback only.

## Decisions

- **The image runs as `1000:1000`**, the owner of `${APP_DATA_DIR}/data` in umbrelOS. The image works as any user id (tested:
  `contrib/docker/test.sh`, the section on another user id on a folder of the host).
- **Data** is the bind mount `${APP_DATA_DIR}/data/node:/data`. The folder is committed (`data/node/.gitkeep`), because Docker
  would create a missing one as root and the node could not write to it.
- **The image is pinned by tag and digest** (`ghcr.io/lataris-network/lataris:0.1.1-p5@sha256:…`). The digest in the file is a
  placeholder of zeros until the image is published: `contrib/docker/pin-image.sh <tag> <digest>` sets it, and
  `contrib/docker/pin-image.sh --check` fails while it is not set.
- **No `latest`, no `build:`**, `init: true`, `restart: on-failure`, `stop_grace_period: 2m` (the node saves its state on
  SIGTERM), a read-only root file system with a tmpfs `/tmp`, all capabilities dropped, `no-new-privileges`.
- **Backups**: `backupIgnore` leaves the chain (blocks, indexes, the databases, the explorer's index) out of Umbrel's backups,
  as they are downloaded again; the node's peer data and identity stay in. The node holds no wallet and no coin key.
- **No login of its own, no password** (`defaultUsername` and `defaultPassword` are empty): Umbrel's login is the only one.
- **No dependencies, and no mining**: the image holds no miner.

## Open question for whoever publishes it

`version` in `umbrel-app.yml` is the Lataris release version (`0.1.1`), which is what Umbrel's guide asks for. Lataris
publishes a patch of a release in place, with the same version and a new image digest. Umbrel offers an update when
`version` changes, so a patch reaches existing installs only if the version is raised (for example to `0.1.2`, or by the
publisher's own scheme), together with the new digest in `pin-image.sh`. This is for the publisher to decide.

## Documentation relied on

- Umbrel app packaging guide: `.agents/skills/umbrel-package-app/SKILL.md`, in https://github.com/getumbrel/umbrel-apps
  (read through `AGENTS.md` of that repository): manifest fields and their order, `app_proxy`, `APP_HOST`, `APP_PORT`,
  `${APP_DATA_DIR}`, ownership `1000:1000`, image pinning, `data/.../.gitkeep`.
- Umbrel app testing guide: `.agents/skills/umbrel-test-app/SKILL.md` in the same repository.
- Community app stores: https://github.com/getumbrel/umbrel-community-app-store (the template and its README: the store
  `id`, the app id prefixed by it, `icon` as a full URL).

## Tested, and not tested

Tested, on a machine without Umbrel (`contrib/docker/test.sh`, on regtest, against the image built from the published
release's files): the image works as `1000:1000` on a host folder that user owns (the test ran as that user), with a
read-only root file system, all capabilities dropped and `LTR_EXPLORER=1`; the explorer answers `/api/health` and serves its
page, the node answers `lataris-cli`, and both stop on SIGTERM in well under a second, with status 0. If either
program ends, the container ends. The explorer's port on regtest is 47535; 47335 is the main network's, which the app sets
(`LTR_EXPLORER_PORT`) and which was not started on that machine: no main-network node was run while this was made.

**Not tested, because there is no Umbrel device or umbrelOS test environment here:**

- Installing the app from a community store, and that umbrelOS accepts `umbrel-app.yml` and the compose file as written
  (neither was checked with Umbrel's own linter, `npm run lint:apps`, which belongs to the official repository).
- That `app_proxy` reaches the explorer (`APP_HOST: lataris-node_node_1`, `APP_PORT: 47335`), and the page behind Umbrel's login.
- That umbrelOS leaves `read_only`, `cap_drop` and `tmpfs` in the compose file as they are, and that the bind mount's folder
  is owned by `1000:1000` at the first start.
- The 47333 port mapping on a real Umbrel, and updating the app from one version to the next.
- That the icon URL resolves (it points to this repository's `main` branch).

The `gallery` of the listing is empty: no screenshots of the app on umbrelOS exist yet.
