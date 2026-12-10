# Releases

A release is a commit, built so that anyone can build it again and get the same bytes, then signed by
maintainers who did so. Nothing in a release depends on the machine that built it: it is built in one
pinned image (`contrib/build-image`), from `git archive` of the commit, with no network.

## Making one
```sh
scripts/release.sh --in-image [COMMIT]                       # the release, in the pinned image (default HEAD)
scripts/release.sh --in-image --sign ~/.ssh/id_ed25519 --signer <name> [COMMIT]
scripts/repro_release.sh [COMMIT]                            # the whole release twice, compared byte for byte
```
`--in-image` builds the image of the commit's `contrib/build-image/Dockerfile` (docker's cache makes that
quick after the first time), fetches the commit's dependencies with network (`cargo fetch --locked` for the
workspace and for the desktop app, `pnpm fetch --frozen-lockfile`), and then runs the commit's own
`scripts/release.sh` in one container with `--network none`. The image builds the release as the caller's
user ID. Downloads are kept in `target/release-cache` between runs (crates and npm packages, each checked
against `Cargo.lock` or `pnpm-lock.yaml`; no build output). Logs: `target/release-build/logs/` (`image.txt`
records the image ID and the SHA-256 of its package, toolchain and tool lists). `RELEASE_JOBS` (default 4)
and `RELEASE_MEMORY` (default 8g) size the build. Each heavy step runs under `scripts/heavy.sh` (one heavy
job at a time, under a lock; a machine can add a memory watchdog in `.heavy.local`); do not wrap
`release.sh` itself in it.

Without `--in-image` the same steps run on the host (each under `scripts/heavy.sh`), with the host's
compilers and without the desktop installers. That is a quick local build, not a release: its bytes depend
on the machine.

Before a release, `scripts/repro_release.sh` builds it twice and compares every file (below, "Same
bytes"). `release.sh --sign` signs `SHA256SUMS` on the host after the build; the key never enters the
container.

## What a release holds
`release.sh` writes to `dist/` (`--dist DIR` for another place):

| File | What |
|---|---|
| `lataris-VERSION-x86_64-unknown-linux-gnu.tar.gz` | The server release, which `contrib/deploy/provision.sh` installs. `bin/`: latarisd, lataris-cli, ltr-miner, ltr-walletd, ltr-wallet-cli, ltr-explorer, ltr-faucet, ltr-pool (`RELEASE_BINS`, every binary of the workspace; `release_test.sh` checks that). `web/wallet`, `web/explorer`, `web/faucet`: the pages `ltr-walletd`, `ltr-explorer` and `ltr-faucet` serve with `--web-dir`. `web/website`: the website's static build (`apps/website`, served at `/`, one HTML file per page), its addresses from `contrib/deploy/site.env` (below, "The addresses"); its documentation links point into the public repository. README.md, SECURITY.md, and LICENSE files when the commit has them |
| `lataris-pos-VERSION.tar.gz` | The point-of-sale server and its page: `server/dist/` (the server), `dist/` (the page it serves), `node_modules/@ltr/sdk/` (its one run-time dependency, dependency-free itself), a `package.json` with `"start": "node server/dist/main.js"`, and `POS.md`. Node.js 22 or newer runs it: `node server/dist/main.js --network …` (docs/POS.md). The build fails if the server imports any other package |
| `Lataris_DVERSION_amd64.deb` | The desktop app for Debian and Ubuntu (DVERSION: the desktop app's own version, `apps/desktop/src-tauri/tauri.conf.json`). docs/DESKTOP.md, "Installers" |
| `Lataris_DVERSION_amd64.AppImage` | The desktop app as one file for other Linux systems |
| `lataris-VERSION.cdx.json` | Software bill of materials (CycloneDX 1.5): every Rust crate of the workspace and of the desktop app, and the JS apps with their npm packages (below) |
| `SHA256SUMS` | SHA-256 of every file above |
| `SHA256SUMS.<name>.sig` | One SSH signature of `SHA256SUMS` per maintainer, namespace `lataris-release` |

The build stops if `dist/` does not end up holding exactly these files.

**The addresses.** The website is built with `LTR_SITE_BASE=/`, `VITE_LTR_SOURCE_BASE` (where its
documentation links point: the public repository's files, `https://github.com/lataris-network/lataris/blob/main/`),
`VITE_LTR_EXPLORER_URL`, `VITE_LTR_STATUS_URL` (the status probe's `status.json`, which its status page
reads) and `LTR_WEBSITE_URL` (the website's own canonical address, from `WEBSITE_HOST`: each page's
canonical link and link-preview card, `sitemap.xml` and `robots.txt`, `apps/website/src/seo.ts`).
They come from `contrib/deploy/site.env` of the commit, the deploy kit's one settings file
(contrib/deploy/README.md): `https://<EXPLORER_HOST>/`, `https://<STATUS_HOST>/status.json` and
`https://<WEBSITE_HOST>/`, or the four variables themselves (`VITE_LTR_SOURCE_BASE`, `VITE_LTR_EXPLORER_URL`,
`VITE_LTR_STATUS_URL`, `LTR_WEBSITE_URL`) if the file sets them. Without the file:
`https://github.com/lataris-network/lataris/blob/main/`, `https://explorer.lataris.com/`,
`https://status.lataris.com/status.json` and `https://lataris.com/` (`RELEASE_SITE_DEFAULTS` in
`scripts/release-env.sh`). The file is read, never run: only `NAME=VALUE` or `export NAME=VALUE` lines for
those seven names count, quotes around the value are allowed, and a host name or URL with anything else in
it (a path in a host name, a space, a quote) stops the build. The build log says which addresses it used. A
release is built for one set of addresses: to deploy under other names, change `site.env` in a commit and
build again. A release builds no documentation site: the documentation is the repository itself.

## What makes the bytes repeatable
- **The build system** is one image, `contrib/build-image/Dockerfile`, pinned by digest, Debian snapshot
  date, exact package versions and SHA-256 of every downloaded tool (its README lists them). The release
  binaries link that image's C start-up objects, so they are the same only when built in it ("Two
  distributions" in docs/TESTING.md).
- **The sources**: `git archive` of the commit, never the working tree; `Cargo.lock` and `pnpm-lock.yaml`
  with `--locked` and `--frozen-lockfile`; the toolchain of `rust-toolchain.toml` (1.100.1), which
  `--in-image` checks against the image's.
- **Paths**: the source directory and the cargo home are remapped to `/lataris` and `/cargo` for rustc
  (`RUSTFLAGS`) and for the C that build scripts compile (`CFLAGS`, `-ffile-prefix-map`), for the release
  binaries and for the desktop app. Neither path may contain white space.
- **Dates**: `SOURCE_DATE_EPOCH` is the commit time. Every tar.gz has sorted names, that date on every
  entry, owner 0, modes 0755 or 0644, and gzip with no name or time. The .deb and the AppImage are dated,
  owned and ordered the same way (docs/DESKTOP.md, "Installers"). The SBOM's timestamp is the commit time
  and its serial number is derived from the commit.
- **No network** during the build: what it could fetch would make it depend on the day.

## Same bytes
`scripts/repro_release.sh [COMMIT]` runs `release.sh --in-image` twice, each from an empty work directory,
mounted at a different path in the container (`/work`, then `/build/second/w`) and with a different host
name, and compares every file; for a file that differs it lists which members differ (inside a tar.gz, the
.deb or the AppImage). The report is `target/repro-release/report.txt`. docs/TESTING.md, "The whole
release in the pinned image", describes the check and what it shows. It checks one machine. Independent
builders check each other by comparing `SHA256SUMS` (below).

The older checks still run on their own: `scripts/repro.sh` (the release binaries, two directories, the
host's compiler), `scripts/repro_containers.sh` (two distributions; expected to differ) and
`scripts/repro_containers.sh --pinned` (the binaries twice in the pinned image).

## Checking one
```sh
scripts/release.sh --verify <dir>                  # [--signers FILE] [--min-signers N]
```
`--verify` passes only if every file named in `SHA256SUMS` is in `<dir>` with that hash, `<dir>` holds no
other file (besides `SHA256SUMS` and its `.sig` files: an unnamed file is covered by no signature), **and** the
`SHA256SUMS.*.sig` files hold valid signatures (`ssh-keygen -Y verify`, namespace `lataris-release`) from
**at least two distinct keys** listed in `contrib/release-signers`. Each signature is checked against each
listed key on its own, so a key listed under two names, or one key signing twice under two file names,
counts once; a key whose line allows another namespace only does not count. It fails, saying why, while
`contrib/release-signers` lists no key, which is the case today: no release can be verified yet, and none
has been published. `scripts/release_test.sh` tests these cases with throwaway keys made in a temporary
directory (`check.sh` runs it), together with what a release holds (below). By hand, one signature at a time:
```sh
sha256sum -c SHA256SUMS
ssh-keygen -Y verify -f contrib/release-signers -I <name> -n lataris-release \
  -s SHA256SUMS.<name>.sig < SHA256SUMS
```
Use `contrib/release-signers` from a copy of the repository you already trust, not from the release.
Better still, build the same commit with `scripts/release.sh --in-image` and compare `SHA256SUMS`: every
file must match byte for byte. Only the signatures differ between builders. Compare the image too:
`target/release-build/logs/image.txt` holds the SHA-256 of the image's `packages.txt`, `toolchain.txt` and
`tools.txt`, which must match (the image ID need not; contrib/build-image/README.md).

`scripts/release_test.sh` also checks, without building anything: that `RELEASE_BINS` is every binary of
the workspace (`cargo metadata`); the website's link settings (defaults, values from a `site.env`, and
host names and values that are refused and never run); that no documentation site is built; the file list a build is held to; that
`release_tar` gives the same bytes for files with other dates, modes and umask; that `release.sh` refuses
bad arguments before it builds; that every download in the Dockerfile has a SHA-256, none comes from a
`continuous`, `latest` or `nightly` tag, and every Debian package is named at a version; and that
`bundle-linux.sh` stops outside the image.

## The SBOM
`scripts/sbom_merge.py` writes one CycloneDX 1.5 file from three sources:
- **Rust, the workspace**: the per-package BOMs of `cargo cyclonedx`, every crate once (by purl).
- **Rust, the desktop app** (`apps/desktop/src-tauri`, a Cargo workspace of its own): its BOM from
  `cargo cyclonedx` run there, so Tauri, the WebKitGTK and GTK bindings and the rest of what the installers
  carry are listed too. The system libraries the AppImage bundles (WebKitGTK, GTK and their dependencies,
  from Debian 12) are not in it: `contrib/build-image`'s `packages.txt` names their exact versions.
- **JS**: the apps that ship (the website, the web wallet, the explorer, the faucet page, the point-of-sale
  app and the desktop app's UI) are components of type `application`. Their npm packages come from
  `pnpm-lock.yaml`: each app's `dependencies` (never `devDependencies`), followed through the lockfile's
  snapshots (`dependencies` and `optionalDependencies`) and through workspace packages the app links
  (`apps/ui-kit`, `packages/sdk`). Each package is a `library` with its purl, the SHA-512 of the lockfile's
  `integrity`, scope `optional` when only optional dependencies reach it, and a `lataris:apps` property
  naming the apps that ship it. The `dependencies` section holds the graph. With the current lockfile that is
  16 npm packages: react, react-dom, scheduler; react-router, @remix-run/route-pattern, cookie-es;
  @tanstack/react-query, @tanstack/query-core; @zxing/library, ts-custom-error, @zxing/text-encoding
  (optional); uqr; @tauri-apps/api; and, optional, @types/react, csstype and @types/react-dom (react-router
  and TanStack Query declare the type packages as optional peers). Plus the two workspace packages.
  This is what the lockfile allows into the bundles, not what the bundler kept: type packages, for one, never
  reach a browser. The list errs towards more.

`scripts/assurance_test.py` checks it against the real lockfile (production dependencies in, development
ones out, transitive ones and hashes present, workspace links followed) and that the merge is a function of
its inputs.

## Keys
`contrib/release-signers` lists the keys allowed to sign. A maintainer adds their key in a commit that an
existing maintainer reviews. More signers make a release harder to fake: a
user can require that two or more independent builders signed the same `SHA256SUMS`. Until two keys are
listed, `--verify` cannot pass with its default of two signers, and no release should be published.

## The desktop installers' signing secrets
`.github/workflows/release-desktop.yml` runs only for a pushed `v*` tag, and both of its jobs run in the
GitHub Environment `release`; the signing secrets live in that Environment and nowhere else. The
repository's owner sets it up once, under Settings → Environments → New environment, named `release`:

1. **Required reviewers**: at least one maintainer other than the one who pushes release tags, and
   "Prevent self-review" on. A run waits for that approval before any job sees a secret.
2. **Allow administrators to bypass configured protection rules**: off.
3. **Deployment branches and tags**: "Selected branches and tags", with one rule of type *Tag*, pattern
   `v*`, and no branch rule. A run from any branch, or from a tag not matching `v*`, cannot enter the
   Environment.
4. **Environment secrets** (each optional; without them the installers are unsigned): `APPLE_CERTIFICATE`,
   `APPLE_CERTIFICATE_PASSWORD`, `APPLE_ID`, `APPLE_PASSWORD`, `APPLE_TEAM_ID`, `APPLE_API_ISSUER`,
   `APPLE_API_KEY`, `APPLE_API_PRIVATE_KEY`, `WINDOWS_CERTIFICATE`, `WINDOWS_CERTIFICATE_PASSWORD`,
   `AZURE_TENANT_ID`, `AZURE_CLIENT_ID`, `AZURE_CLIENT_SECRET` (what each is: the workflow's header).
   **Environment variables**: `AZURE_SIGNING_ENDPOINT`, `AZURE_SIGNING_ACCOUNT`, `AZURE_SIGNING_PROFILE`.
5. **Repository secrets**: none of the names above. Delete any that were set at repository level, so that
   no other workflow, branch or pull request can read them.

Also, under Settings → Rules → Rulesets, a tag ruleset for `v*` that only maintainers may create, update or
delete keeps anyone else from pushing a tag that would start the workflow.

## Not yet
- **Release keys.** `contrib/release-signers` is empty; the first two maintainers' keys are added before
  the first release.
- **macOS and Windows.** Their installers are built by `.github/workflows/release-desktop.yml` on those
  systems' runners, outside this pipeline, and are not part of `SHA256SUMS` or of the reproducibility
  check (docs/DESKTOP.md). Linux x86-64 is the only platform `release.sh` builds.
- **A second machine.** Two builds on one machine have been compared (docs/TESTING.md, "The whole release
  in the pinned image"); two builders on different machines have not.
