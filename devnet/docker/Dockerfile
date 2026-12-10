# The devnet image: binaries and web apps built on the host (devnet/up.sh --build), copied in.
# Rust never compiles inside Docker. Build context: the repository root (see devnet/docker-compose.yml);
# .dockerignore lets in only what is copied below.
FROM debian:trixie-slim
RUN useradd --system --uid 10001 --home-dir /data --create-home ltr \
 && mkdir /node1 /node2 /node3 /alice && chown ltr:ltr /node1 /node2 /node3 /alice
COPY target/release/latarisd target/release/lataris-cli target/release/ltr-miner \
     target/release/ltr-walletd target/release/ltr-wallet-cli target/release/ltr-explorer /usr/local/bin/
COPY apps/wallet-web/dist /srv/wallet-web
COPY apps/explorer-web/dist /srv/explorer-web
COPY devnet/docker/miner.sh /usr/local/bin/devnet-miner
USER ltr
WORKDIR /data
