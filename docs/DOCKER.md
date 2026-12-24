# Running a node in Docker

A full node of the Lataris main network in one container, from the image `ghcr.io/lataris-network/lataris`. The image is
made from the files of the published, signed release (the Linux tarball), not from source, and each image carries a
signed build provenance that anyone can check. The commands work in bash and zsh. The image is built for **x86-64
(amd64) only**; it does not run on a Raspberry Pi or another 64-bit ARM machine.

The deployment kit for public services (`contrib/deploy/`, with its own Docker variant) is a different thing: it builds
from a checked-out commit and runs many roles. This page is for one node, for someone who wants to run it and does not
want to build anything.

## Run it in three commands
Docker Engine with the compose plugin must be installed (https://docs.docker.com/engine/install/).

```sh
curl -fsSLO https://raw.githubusercontent.com/lataris-network/lataris/main/contrib/docker/docker-compose.yml
docker compose up -d
docker compose exec node lataris-cli getblockchaininfo
```

The first answer shows `"chain": "main"` and a `blocks` count that rises while the node downloads and checks the chain
from its peers. `docker compose exec node lataris-cli gethealth` says in one answer whether the node is in sync, how many
peers it has, and how much disk it has left. `docker compose logs -f node` follows the log.

`docker compose down` stops the node and keeps its data; `docker compose down -v` also deletes the data.

## What it does
- Runs `latarisd`, the node, as the user and group `10001:10001`, with a read-only root file system and no Linux capability.
- Keeps everything it writes in one volume, mounted at `/data` (below).
- Listens for peers on TCP 47333 and publishes that port, so other nodes can connect to yours. The node works without
  inbound connections too: it makes outgoing ones to the nodes it finds. A router in front of the machine needs a forward
  of 47333 for the inbound ones to arrive.
- Keeps the RPC on the container's loopback (127.0.0.1:47332 inside the container) and publishes nothing else. You reach
  it with `docker compose exec node lataris-cli …`.
- Stops cleanly: `docker stop` sends SIGTERM, the node saves its state and exits with status 0. The compose file allows two
  minutes before Docker kills it.
- Reports its health to Docker (`docker ps` shows `healthy` once the node answers).
- Starts no miner. The image holds no miner, and the node does not mine.

## Verifying the image
The image is built by the workflow `.github/workflows/image.yml` of this repository, which downloads the release's files,
checks their signatures (two keys of `contrib/release-signers`, as `scripts/release.sh --verify` does), builds the image
from the signed tarball and tests it (`contrib/docker/test.sh`). It then signs a build provenance for the image's digest.

Check that provenance with the GitHub CLI (`gh auth login` first; `docker login ghcr.io` too if the package is not public):

```sh
gh attestation verify oci://ghcr.io/lataris-network/lataris:0.1.1 --repo lataris-network/lataris
```

It passes only for an image that the workflow of `lataris-network/lataris` built. To check one particular build, use its
digest (`ghcr.io/lataris-network/lataris@sha256:…`, which the workflow prints) in place of the tag. To keep a node on that
build, put the same digest in the compose file's `image:`.

The image also holds what you need to compare its programs with the release, without trusting the registry:

```sh
docker run --rm --entrypoint cat ghcr.io/lataris-network/lataris:0.1.1 /usr/share/lataris/PROGRAMS.sha256
docker run --rm --entrypoint cat ghcr.io/lataris-network/lataris:0.1.1 /usr/share/lataris/release/RELEASE.txt
```

`PROGRAMS.sha256` lists the SHA-256 of each program in the image. Download the Linux tarball of the same release from the
release page, check it against the signed `SHA256SUMS` as `docs/RELEASE.md` ("Checking one") describes, unpack it, and run
`sha256sum bin/latarisd bin/lataris-cli bin/ltr-explorer bin/ltr-walletd bin/ltr-wallet-cli`: the hashes are the image's.
`RELEASE.txt` names the version, the commit and the patch of the release the image was made from; the same three values
are in the image's labels (`docker image inspect`: `org.opencontainers.image.version`, `.revision`, and
`network.lataris.release.patch`).

## Where the data lives
In the Docker volume `lataris_node-data` (the compose project is `lataris`), at `/data` inside the container, which is
the node's data directory (`LTR_DATADIR`). The node writes under `/data/main/`: the chain database and blocks, the indexes,
the peer data and the node's identity. `docker volume inspect lataris_node-data` shows where Docker keeps it on the host.

A `lataris.toml` in the data directory (`/data/lataris.toml`) is read at the next start, with the settings of `docs/NODE.md`.
To put one there:

```sh
docker run --rm --user 0:0 -v lataris_node-data:/data --entrypoint sh ghcr.io/lataris-network/lataris:0.1.1 \
  -c 'printf "%s\n" "maxconnections = 40" > /data/lataris.toml && chown 10001:10001 /data/lataris.toml && chmod 600 /data/lataris.toml'
docker compose restart node
```

To keep the data in a folder of the host instead of a volume, replace `node-data:/data` in the compose file with
`/srv/lataris:/data`, and make that folder yours to give: `sudo install -d -o 10001 -g 10001 -m 700 /srv/lataris`. The
image works as any user id: with `user: "1000:1000"` on the service, the folder must belong to 1000.

## Updating
Lataris publishes a patch of a release by replacing the release's files, and the workflow then publishes the image again.
The tag `0.1.1` moves with each patch, so:

```sh
docker compose pull
docker compose up -d
```

pulls the new image and recreates the container on the same data. The tags:

| Tag | Moves | Is |
|---|---|---|
| `0.1.1` | with each patch | the newest image of the release |
| `0.1.1-p6` | never | the image of patch 6 (`patch:` in `RELEASE.txt`) |
| `0.1.1-73312e0fce8b` | never | the image of that commit (its first 12 hex digits) |
| `latest` | with each publication | the newest image that was published |

To stay on one build, give the compose file a fixed tag (`0.1.1-p6`) or a digest. No update happens by itself: nothing in the
image or the compose file checks for one.

## Backing up
The node holds no wallet and no key to any coins. Everything under `/data/main` is the chain, which the network can give you again, so
a node needs no backup to be restored; a restored node downloads the chain again. If you wrote a `lataris.toml`, keep a copy.

To copy the whole volume anyway, stop the node first, so the files are at rest:

```sh
docker compose stop node
docker run --rm --user 0:0 -v lataris_node-data:/v:ro --entrypoint tar ghcr.io/lataris-network/lataris:0.1.1 -C /v -cf - . > lataris-node-data.tar
docker compose start node
```

To restore it into an empty volume (the node stopped):

```sh
docker run --rm -i --user 0:0 -v lataris_node-data:/v --entrypoint sh ghcr.io/lataris-network/lataris:0.1.1 \
  -c 'tar -C /v -xf - && chown -R 10001:10001 /v' < lataris-node-data.tar
```

## Options, off by default
The compose file has them as profiles and commented lines:

- **The block explorer of your node**: uncomment `LTR_EXPLORER: "1"` and the `127.0.0.1:47335:47335` line, then
  `docker compose up -d`. The page `http://127.0.0.1:47335/` shows the chain, the mempool and the network as your node sees
  them. The explorer runs beside the node in the same container and has no login: publish it on the machine's own address
  only, or put your own login in front of it.
- **The testnet**: `docker compose --profile testnet up -d` starts a second node, on the testnet, with its own volume and
  port 47433. The testnet's coins have no value (`docs/TESTNET.md`).
- **The wallet service**: `docker compose --profile wallet up -d` starts `ltr-walletd` for the node of the main network,
  with its own volume. It publishes nothing; you use it with `docker compose exec wallet ltr-wallet-cli …`
  (`docs/WALLET.md`). The recovery words it prints are the only copy of the coins in that wallet.
- **The RPC from the host**: the compose file shows the two lines (`command:` and a port on `127.0.0.1`). The RPC controls
  the node: its cookie, `/data/main/.cookie` in the volume, is the password, and a port that is open on a network is open to
  everyone on it. Use `lataris-cli rpcauth <name> <role>` for a user with a smaller role (`docs/RPC.md`).

## What the image does not do
- It does not run on 64-bit ARM (Raspberry Pi): the release has no such build. Only amd64.
- It does not mine, and holds no miner. Mining is a separate program (`docs/MINING.md`).
- It does not hold a wallet unless you start the wallet profile.
- It does not update itself, and the node does not check for a newer image.
- It adds no TLS. The peer connections are encrypted by the node's own v2 transport (`docs/NODE.md`); the explorer page
  and the RPC are plain HTTP.
- It does not open your router's port, and it does not close the host's firewall for you: **Docker's published ports pass
  around the host firewall's input rules** (they are forwarded, not input). To limit who may reach 47333, change the
  publishing (`127.0.0.1:47333:47333` publishes it to the machine only) or filter in Docker's own chain
  (https://docs.docker.com/engine/network/packet-filtering-firewalls/).
- It does not run a second program beside the node unless you ask (`LTR_EXPLORER=1`), and then only the explorer.
- The signed release is the one for Linux on x86-64: the node's behaviour on any other kind of machine, or under an
  emulator, is not tested.

## Building and testing it
For people who make the image (the workflow does the same). The release must be in a folder, as the release page has it:

```sh
gh release download v0.1.1 -R lataris-network/lataris --dir release
contrib/docker/build.sh --tag lataris-node:local release
contrib/docker/test.sh lataris-node:local
```

`build.sh` first runs `scripts/release.sh --verify` on the folder (every file against `SHA256SUMS`, two valid signatures by
distinct keys of `contrib/release-signers`), then builds the image from the Linux tarball. The `Dockerfile` checks again
that the tarball and `RELEASE.txt` are the ones `SHA256SUMS` lists, and that `RELEASE.txt` says what the build arguments
say. The base image is Debian `trixie-slim`, pinned by digest, as in `contrib/deploy/Dockerfile`.

`test.sh` runs the image on regtest with the options the compose file sets and checks: the labels, the user, one exposed
port, the health check, no miner; that it answers `lataris-cli getblockchaininfo`, runs as uid 10001, writes into the
volume, listens publicly on the peer port only and on loopback for the RPC; that a block made on request is still there
after a restart; that SIGTERM stops it in seconds with exit status 0; that it works as another user id on a folder of
the host; and that the explorer mode starts and stops with it. It needs the image in the local cache (it never pulls) and
about 1 GiB of memory a container.

The workflow `.github/workflows/image.yml` is started by hand. With its input `push` it publishes the image under the tags
above and attests it; without, it only builds and tests.

## Other packages
The same image runs the node in the Umbrel app (`contrib/umbrel/`) and the StartOS package (`contrib/start9/`).
