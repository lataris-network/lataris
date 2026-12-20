# Packaging notes

This is the StartOS package of the Lataris node. It lives in `contrib/start9/` of the Lataris repository and builds a
`.s9pk` for StartOS. It holds packaging only: the application comes from the pinned node image
(`contrib/docker/`, `docs/DOCKER.md`). Do not copy application source into this folder.

## Mechanics

- The image is built for x86-64 only, so `ARCHES` in the `Makefile` is `x86` and `arch` in the manifest is `x86_64`.
- `images.lataris.source.dockerTag` in `startos/manifest/index.ts` names the published image by tag and digest.
  `contrib/docker/pin-image.sh <tag> <digest>` writes them after an image is published; `contrib/docker/pin-image.sh --check`
  fails on a placeholder digest of zeros. Do not build a package for publishing with a placeholder.
- There is no `package-lock.json`. `npm install` was not possible where this package was written (nothing may be
  downloaded there). Run it on a machine with network access, commit the lock file, then `make`.
- The node and the block explorer run in one container: the image's entrypoint starts both when `LTR_EXPLORER=1`
  (`contrib/docker/entrypoint.sh`). Do not split them into two daemons without a way to hand the explorer the node's cookie.
- The volume is mounted root-owned by StartOS at every start and the image's programs run as `10001:10001`, so the
  `own-data` oneshot hands the volume to that user. The `find ... -exec chown` form keeps a restart with the chain on
  disk from rewriting every file.
- Locales: the strings are in English, Spanish, German, Polish and French. The name `Lataris` stays as written in all of them.

## What was relied on

The package was written from the StartOS packaging guide, https://docs.start9.com/packaging/ (the pages Quick Start, New
Package Checklist, Project Structure, Manifest, Versions, Main, Interfaces, Recipe: Prebuilt Image, Recipe: Backups,
Recipe: Health Checks, Writing READMEs, Writing Instructions, Makefile), and from the official package template
(`projects/start-sdk/docs/package-template` in https://github.com/Start9Labs/start-technologies) with the SDK version its
`package.json` names. The real package `bitcoin-core-startos` was read for how a node package declares its peer interface
and what its backups leave out.

## Tested, and not tested

The node image this package runs is tested (`contrib/docker/test.sh`): the explorer mode, the run as `10001:10001`, a
start and a stop on SIGTERM. Nothing of the package itself was run. It was **not** compiled (no `npm install`, so no
TypeScript check), **not** packed into an `.s9pk` (`make` needs the StartOS tools), and **not** installed on a StartOS
server or in a StartOS test environment. Untested in particular:

- That the manifest, `main.ts`, `interfaces.ts` and `backups.ts` type-check against the SDK version of `package.json`,
  and that the `exec` options used (`abort`, `user: 'root'`) exist as written.
- That the `own-data` oneshot makes the volume writable for the node, and that the daemon runs as the image's user.
- That the `Block Explorer` and `Node` health checks report as described (`lataris-cli gethealth` output is parsed:
  `fatal_error` and `chain.initialblockdownload` and `chain.blocks`).
- That the two interfaces (an HTTP `ui` on 47335 and a raw TCP `peer` on 47333) appear and are reachable, and that the
  Block Explorer page loads behind StartOS's proxy.
- A backup and a restore, and an update from one package version to the next.
- The look of the listing and the translations (written without a native reader).
