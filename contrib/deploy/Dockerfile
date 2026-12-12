# syntax=docker/dockerfile:1
# The Lataris testnet images, built from source (docs/TESTNET.md, contrib/deploy/README.md):
#   runtime (the default, last stage): latarisd, lataris-cli, ltr-walletd, ltr-wallet-cli, ltr-explorer,
#            ltr-faucet, ltr-pool and ltr-miner, with the explorer's, the faucet's and the wallet's web apps;
#            they run as the user ltr, 10001:10001 (docker-secrets.sh gives that group its secrets)
#   caddy:   Caddy with the website in /srv/website
#   pos:     the point-of-sale server (Node) with its page
#
#   docker build -f contrib/deploy/Dockerfile -t lataris-testnet:local .                (from the repository root)
#   docker build -f contrib/deploy/Dockerfile --target caddy -t lataris-caddy:local \
#     --build-arg WEBSITE_URL=https://lataris.com/ --build-arg EXPLORER_URL=https://explorer.lataris.com/ ... .
#
# Reproducible as far as practical: the toolchain is the one rust-toolchain.toml pins, Cargo.lock and
# pnpm-lock.yaml are used as they are (--locked, --frozen-lockfile), paths are remapped as in
# scripts/release-env.sh, and the base images are pinned by digest (IMAGE:tag@sha256:…; arguments, so a
# release can move them on purpose). Nothing secret is copied in: wallets, passwords and cookies live in
# volumes.
# contrib/deploy/Dockerfile.dockerignore keeps the context to the sources this file copies.
ARG RUST_IMAGE=rust:1.100.1-slim-trixie@sha256:391b75c3f92c9be38199a8c5b93a4e05394f1b33e288aac99f327706f918a578
ARG NODE_IMAGE=node:26-trixie-slim@sha256:d1bc497dd8ceb2b022365a924f667bca16d1cfe64079911ede70f426a8346818
ARG BASE_IMAGE=debian:trixie-slim@sha256:8aa5a7bf5a1955bddbe7d74fcdd0b91ab30e74362a8b73af672b0481b35b44a0
ARG CADDY_IMAGE=caddy:2.11-alpine@sha256:003a97808e781aa9f7e75cc2f43d34d461099031faf5e20faefb9f61126836f0

FROM ${RUST_IMAGE} AS rustsrc
WORKDIR /lataris
# A C++ compiler for RandomX, which crates/ltr-randomx builds from its vendored sources: the packages are pinned to
# the versions the base image's Debian carries (security review D, L6), as contrib/build-image/Dockerfile pins its own;
# a release that moves RUST_IMAGE re-reads them with `apt-get install -s --no-install-recommends g++` in that image.
RUN apt-get update \
 && apt-get install -y --no-install-recommends \
      g++=4:14.2.0-1 \
      g++-x86-64-linux-gnu=4:14.2.0-1 \
      g++-14=14.2.0-19 \
      g++-14-x86-64-linux-gnu=14.2.0-19 \
      libstdc++-14-dev=14.2.0-19 \
 && rm -rf /var/lib/apt/lists/*
ENV CARGO_TERM_COLOR=never \
    RUSTFLAGS="--remap-path-prefix=/lataris=/lataris --remap-path-prefix=/usr/local/cargo=/cargo"
COPY rust-toolchain.toml Cargo.toml Cargo.lock ./
COPY .cargo .cargo
# Every workspace member the root Cargo.toml lists (cargo reads each one's manifest, so a missing one stops
# the build; tests/ is copied whole so a new member under it is found), and the data files the build
# compiles in: ltr-wallet's rescue vectors (include_str!, checked before every rescue drill) and ltr-swap's
# built-in maker lists (include_bytes!). contrib/deploy/check.sh checks that each member, each such file and each
# file a web build's vite config reads is among the sources contrib/deploy/Dockerfile.dockerignore lets in.
COPY crates crates
COPY bins bins
COPY tests tests
COPY benches benches
COPY packages/sdk-rust packages/sdk-rust
COPY testdata/wallet/rescue.json testdata/wallet/rescue.json
COPY contrib/makers contrib/makers
FROM rustsrc AS rust
RUN cargo build --release --locked \
      -p latarisd -p ltr-walletd -p ltr-explorer -p ltr-faucet -p ltr-miner -p ltr-pool \
 && mkdir /out \
 && cp target/release/latarisd target/release/lataris-cli target/release/ltr-walletd \
       target/release/ltr-wallet-cli target/release/ltr-explorer target/release/ltr-faucet \
       target/release/ltr-miner target/release/ltr-pool /out/

# The browser wallet's core (crates/ltr-wallet-web for wasm32, with its wasm-bindgen glue, as
# scripts/build-wallet-wasm.sh makes it): the web wallet's browser build (below) embeds it, and fails without it.
# wasm-bindgen-cli is the version Cargo.lock names, built with --locked.
FROM rustsrc AS wasm
RUN rustup target add wasm32-unknown-unknown \
 && cargo install wasm-bindgen-cli --locked --version "$(grep -A1 '^name = "wasm-bindgen"$' Cargo.lock | sed -n 's/^version = "\(.*\)"/\1/p')" \
 && cargo build --locked -q -p ltr-wallet-web --target wasm32-unknown-unknown --release \
 && ! grep -q ltr_test_net_build target/wasm32-unknown-unknown/release/ltr_wallet_web.wasm \
 && mkdir -p /out/pkg \
 && wasm-bindgen --target web --no-typescript --out-dir /out/pkg target/wasm32-unknown-unknown/release/ltr_wallet_web.wasm

FROM ${NODE_IMAGE} AS web
WORKDIR /lataris
# The public addresses the website links to (set from site.env by contrib/deploy/roles.compose.yml; the
# defaults are the public testnet's). Its documentation links go to the public repository (SOURCE_BASE,
# the same as scripts/release-env.sh's VITE_LTR_SOURCE_BASE).
ARG WEBSITE_URL=https://lataris.com/
ARG SOURCE_BASE=https://github.com/lataris-network/lataris/blob/main/
ARG EXPLORER_URL=https://explorer.lataris.com/
ARG STATUS_URL=https://status.lataris.com/status.json
# The pnpm version package.json names (packageManager).
RUN npm install --global pnpm@12.21.0
COPY package.json pnpm-lock.yaml pnpm-workspace.yaml ./
COPY apps apps
COPY packages/sdk packages/sdk
# The website reads docs/lips and brand/ at build time.
COPY docs docs
COPY brand brand
# The web wallet's build pins the release signers into its service worker (apps/wallet-web/vite.config.ts).
COPY contrib/release-signers contrib/release-signers
# The wallet core the browser build embeds (vite/vault-integrity.ts reads it from here by default).
COPY --from=wasm /out/pkg target/wallet-wasm/pkg
RUN pnpm install --frozen-lockfile \
      --filter "@ltr/explorer-web..." --filter "@ltr/faucet-web..." --filter "@ltr/wallet-web..." \
      --filter "@ltr/website..." --filter "@ltr/pos..." \
 && pnpm --filter "@ltr/explorer-web..." --filter "@ltr/faucet-web..." --filter "@ltr/wallet-web..." \
      --filter "@ltr/pos..." build \
 && VITE_LTR_SOURCE_BASE="$SOURCE_BASE" VITE_LTR_STATUS_URL="$STATUS_URL" VITE_LTR_EXPLORER_URL="$EXPLORER_URL" \
      LTR_WEBSITE_URL="$WEBSITE_URL" pnpm --filter @ltr/website build \
 && mkdir -p /out/web-wallet /out/pos/server /out/pos/node_modules/@ltr/sdk \
 && VITE_WALLET_BACKEND=browser pnpm --filter "@ltr/wallet-web" build \
 && cp -R "$( [ -d apps/wallet-web/dist-browser ] && echo apps/wallet-web/dist-browser || echo apps/wallet-web/dist )/." /out/web-wallet/ \
 && cp -R apps/pos/server/dist /out/pos/server/dist \
 && cp -R apps/pos/dist /out/pos/dist \
 && cp -R packages/sdk/package.json packages/sdk/dist /out/pos/node_modules/@ltr/sdk/ \
 && printf '{"type":"module","private":true}\n' > /out/pos/package.json

# Caddy with the website (its /.well-known/security.txt included); its Caddyfile is rendered from site.env
# (contrib/deploy/render.sh) and mounted at run time.
FROM ${CADDY_IMAGE} AS caddy
COPY --from=web /lataris/apps/website/dist /srv/website
# The web wallet's browser build (wallet.<domain>): the wallet-web app built with VITE_WALLET_BACKEND=browser
# (its dist-browser/ output), served by Caddy beside the wallet service's proxy.
COPY --from=web /out/web-wallet /srv/wallet

# The point-of-sale server: it holds the shop wallet's credentials and passes on only createinvoice and
# getinvoice (docs/POS.md).
FROM ${NODE_IMAGE} AS pos
COPY --from=web /out/pos /app/pos
USER node
WORKDIR /app/pos
ENTRYPOINT ["node", "/app/pos/server/dist/main.js", "--static-dir", "/app/pos/dist"]

FROM ${BASE_IMAGE} AS runtime
RUN groupadd --system --gid 10001 ltr \
 && useradd --system --uid 10001 --gid 10001 --home-dir /data --create-home ltr \
 && install -d -o ltr -g ltr -m 0700 /secrets /recovery /rpc /rpc/explorer /rpc/walletd /rpc/miner /rpc-auth /nodeconf
COPY --from=rust /out/ /usr/local/bin/
COPY --from=web /lataris/apps/explorer-web/dist /srv/explorer-web
COPY --from=web /lataris/apps/faucet-web/dist /srv/faucet-web
COPY --from=web /lataris/apps/wallet-web/dist /srv/wallet-web
# --chmod: the programs are executable whatever mode the checkout gave the files.
COPY --chmod=0755 contrib/deploy/faucet-init.sh /usr/local/bin/faucet-init
COPY --chmod=0755 contrib/deploy/miner.sh /usr/local/bin/testnet-miner
COPY --chmod=0755 contrib/deploy/rpc-init.sh /usr/local/bin/rpc-init
USER ltr
WORKDIR /data
