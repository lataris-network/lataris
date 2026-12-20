# The Lataris node image, built from a RELEASE's files, not from source (docs/DOCKER.md):
#   latarisd, lataris-cli, ltr-walletd, ltr-wallet-cli and ltr-explorer (with its web app), byte for byte the
#   programs of the signed Linux tarball of a release (docs/RELEASE.md). amd64 only: the release has no arm64
#   Linux programs.
#
# Not built by hand: contrib/docker/build.sh checks the release first (`scripts/release.sh --verify`: every
# file against SHA256SUMS, two valid signatures by distinct keys of contrib/release-signers), stages the few
# files this Dockerfile copies (the Linux tarball, RELEASE.txt, SHA256SUMS and its signatures; nothing else of
# the release, and no secret) in a context of its own, and passes the release's version, commit, date and patch
# as build arguments, which the unpack stage checks against RELEASE.txt. The image's programs therefore come
# from files the signatures vouch for. The signature check needs ssh-keygen and the release keys, which this
# base image has not and which a build stage must not fetch, so it runs in build.sh.
#
# The base image is the one contrib/deploy/Dockerfile pins, by digest (IMAGE:tag@sha256:...); moving it is a
# reviewed change of that digest in both files. The image runs as the user ltr, 10001:10001, with its data in
# one volume, /data; the node's RPC listens on loopback inside the container (docs/DOCKER.md).
ARG BASE_IMAGE=debian:trixie-slim@sha256:8aa5a7bf5a1955bddbe7d74fcdd0b91ab30e74362a8b73af672b0481b35b44a0

FROM ${BASE_IMAGE} AS unpack
ARG RELEASE_VERSION
ARG RELEASE_COMMIT
ARG RELEASE_DATE
ARG RELEASE_PATCH
COPY release/ /release/
COPY unpack.sh /usr/local/bin/unpack.sh
RUN RELEASE_VERSION="${RELEASE_VERSION}" RELEASE_COMMIT="${RELEASE_COMMIT}" \
    RELEASE_DATE="${RELEASE_DATE}" RELEASE_PATCH="${RELEASE_PATCH}" \
    bash /usr/local/bin/unpack.sh /release /out

FROM ${BASE_IMAGE} AS runtime
ARG RELEASE_VERSION
ARG RELEASE_COMMIT
ARG RELEASE_DATE
ARG RELEASE_PATCH
LABEL org.opencontainers.image.title="Lataris node" \
      org.opencontainers.image.description="A Lataris full node (latarisd) with its command-line client, the wallet service and the block explorer, from the signed release" \
      org.opencontainers.image.source="https://github.com/lataris-network/lataris" \
      org.opencontainers.image.url="https://lataris.com/" \
      org.opencontainers.image.documentation="https://github.com/lataris-network/lataris/blob/main/docs/DOCKER.md" \
      org.opencontainers.image.licenses="MIT" \
      org.opencontainers.image.version="${RELEASE_VERSION}" \
      org.opencontainers.image.revision="${RELEASE_COMMIT}" \
      org.opencontainers.image.created="${RELEASE_DATE}" \
      network.lataris.release.patch="${RELEASE_PATCH}"
# The same user as contrib/deploy/Dockerfile; /data is its home and the one volume.
RUN groupadd --system --gid 10001 ltr \
 && useradd --system --uid 10001 --gid 10001 --home-dir /data --no-create-home --shell /usr/sbin/nologin ltr \
 && install -d -o ltr -g ltr -m 0700 /data
# --chmod: the programs are executable whatever mode the staged files carry.
COPY --from=unpack --chmod=0755 /out/bin/ /usr/local/bin/
COPY --from=unpack /out/web/explorer/ /usr/share/lataris/explorer/
COPY --from=unpack /out/release/ /usr/share/lataris/release/
COPY --from=unpack /out/PROGRAMS.sha256 /out/LICENSE /usr/share/lataris/
COPY --chmod=0755 entrypoint.sh /usr/local/bin/lataris-entrypoint
# The node's settings are its own environment variables (latarisd --help): the network, the data folder, the
# address the peer-to-peer port binds to (all addresses: the container's own; publish it only on purpose). RPC
# stays on loopback (its default); opening it is an opt-in (docs/DOCKER.md). HOME is /data for any user id.
ENV LTR_NETWORK=main \
    LTR_DATADIR=/data \
    LTR_P2PBIND=0.0.0.0 \
    LTR_EXPLORER_WEB_DIR=/usr/share/lataris/explorer \
    HOME=/data
USER 10001:10001
WORKDIR /data
VOLUME ["/data"]
# Main's peer-to-peer port. Nothing else is published: not the RPC (47332), the wallet service (47334) or the
# explorer (47335).
EXPOSE 47333
STOPSIGNAL SIGTERM
# Answers while the node's RPC does (the cookie is in /data/<network>/). The start period covers opening the
# chain database and building the proof-of-work cache.
HEALTHCHECK --interval=30s --timeout=10s --start-period=120s --retries=3 \
  CMD ["lataris-cli", "getblockcount"]
ENTRYPOINT ["lataris-entrypoint"]
CMD ["latarisd"]
