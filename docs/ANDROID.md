# The Android app (`apps/mobile`)

A Tauri 2 app, "Lataris", for Android 8 (API 26) and newer. It holds the wallet and follows the chain
itself, through the light client ([LIGHT.md](LIGHT.md)); it runs no node and no server. The screens are
the web wallet's (`apps/wallet-web`).

**Pre-launch, not audited.** The app connects to the public test network only (the app shows Testnet; its
identifier is `devnet`). The coins have no value.

```
Lataris (one process)
 ├─ webview "main"   wallet-web, embedded in the app (local origin), no network of its own
 │                    └─ IPC: one command, `api`  ←  window.fetch for /api/session and /api/rpc (src/shim.js)
 └─ Rust (src-tauri/src)
      ├─ bridge.rs   runs each `api` call through ltr-walletd's own routes (tower oneshot): the session,
      │              CSRF, Origin/Host and method-allowlist checks are walletd's, unchanged
      ├─ ltr-walletd Service   the wallet, every method of ltr-wallet-api, over LightNode
      └─ ltr-light   header sync, compact-block filters, matching blocks, broadcast (P2P over TCP)
```

## No port is opened

Any app on an Android phone can connect to `127.0.0.1`, so the wallet service must not listen there.
The app has no listener at all: the page's calls reach the service as function calls.

- `src/shim.js` runs in the window before the page's own scripts. It replaces `fetch` for `/api/session`
  and `/api/rpc` only; every other request is the browser's own, and the app's files come from the app
  itself (Tauri's embedded assets). (Android's custom-protocol interception does not give the app a
  request's body, so a custom protocol could not carry the wallet's POSTs. The `api` command does.)
- The `api` command (`capabilities/main.json`: the one permission, the app's own window) takes
  `{method, path, headers, body}`, refuses any other path or method, and runs it through
  `ltr_walletd::router(...)`.
- **The bridge is the walletd client.** It signs in with a one-time token from walletd's cookie-protected
  `websignin` (a random password that exists in this process only), keeps the session cookie and the CSRF
  token itself, and sends its own `Host: 127.0.0.1` and `Origin: http://127.0.0.1`. The page's `Cookie`,
  `Host`, `Origin`, `Authorization` and `X-CSRF-Token` are dropped; the page is told a placeholder CSRF
  token. When the service forgets the session (idle, sign-out) the bridge signs in again and repeats the
  call once (the refusal comes before any of the call runs). walletd's browser rules hold: the browser's
  method allowlist (no `stop`, no `websignin`, no recovery-words reveal), the 5-minute unlock limit,
  one JSON-RPC call per request, 1 MiB bodies.
- No walletd change was needed: the bridge presents the loopback names walletd already accepts, and only
  calls from this app's own window reach the bridge.

## Files

Under the app's private directory (`/data/data/org.lataris.wallet/files`, mode 700, not readable by other
apps): `light/devnet/` (headers, filter headers), `wallet/devnet/` (the wallet file, its database).

## Security

| | |
|---|---|
| Backup | `android:allowBackup="false"`, and `backup_rules.xml` / `data_extraction_rules.xml` exclude every domain from cloud backup and device-to-device transfer. The recovery words are the backup. |
| Screenshots | `FLAG_SECURE` is **always on**, for the whole app (`MainActivity.kt`): no screenshot, screen recording or recent-apps picture of any screen. (A per-screen switch needs the web wallet to tell the app which screen it shows; always-on is simpler and also hides the balance.) Only the emulator smoke build turns it off: the activity asks the native library (`NativeBuild.allowsScreenshots`), which says yes only when compiled with the Cargo feature `smoke`, the feature whose marker `check-apk.sh` refuses in a release. No environment variable of the build decides it. |
| Wrong passwords | Counted as on the desktop ([WALLET.md](WALLET.md), "Password attempts"), and kept in the app's private storage (`wallet/<network>.attempts`), so a force-stop does not start the count or its wait again. |
| Permissions | `INTERNET` only (the light client's peer-to-peer connections). No storage, no camera in this pass, no location. |
| Cleartext | Not allowed for HTTP(S); the app makes no HTTP request. (The peer-to-peer protocol is raw TCP, which this setting does not govern; peers' traffic is the encrypted v2 transport when the peer offers it.) |
| 16 KB pages | Native libraries are linked with `max-page-size=16384` (`src-tauri/.cargo/config.toml`) and stored uncompressed, 16 KB aligned, in the APK. `scripts/check-apk.sh` checks both. Tested on an Android 17 (API 37) 16 KB-page emulator image. |
| WebView | The window has one capability (`api`), CSP `default-src 'self'`, no remote content, no plugins. |
| Biometric unlock | **Not in this pass.** It needs the web wallet to offer "unlock with fingerprint" and a bridge to a Keystore key that wraps the wallet password; storing a password-equivalent on the phone is a decision for the owner and a design of its own (an authentication-bound AES-GCM key in the Android Keystore with `setUserAuthenticationRequired(true)` and `setInvalidatedByBiometricEnrollment(true)`, the wallet password wrapped by it, the password always the fallback). Nothing of it is built. |

## Build

Prerequisites: JDK 21, Android SDK (platform 37.0, which `compileSdk` names; build-tools 35+), NDK 27.1.12297006, the Rust targets
`aarch64-linux-android` and `x86_64-linux-android`, pnpm. `apps/mobile/scripts/env.sh` sets the paths used on
the build machine. The app is its **own Cargo workspace** (like the desktop app): the main workspace never
compiles Tauri.

```sh
# from the repository root, one heavy job at a time
scripts/heavy.sh apps/mobile/scripts/build-apk.sh            # out/lataris-arm64.apk, out/lataris-x86_64.apk
apps/mobile/scripts/check-apk.sh apps/mobile/out/lataris-x86_64.apk
```

Without the release key (`keystore.properties`, below) `build-apk.sh` refuses to build. A test build may be signed
with the Android **debug key**: `build-apk.sh --debug-sign` (and every `--smoke` build). `check-apk.sh` fails an APK
signed with the debug key unless it is told it checks a test build (`--debug-signed`, `--smoke`): a debug-signed APK
is never a release (and cannot be updated by a release-signed one). `apps/mobile/scripts/signing_test.sh` checks both
rules with fake Android tools.

### Release signing (the owner's step)

1. Make the release key once and keep it (and a copy) offline:
   `keytool -genkeypair -v -keystore lataris-release.jks -alias lataris -keyalg EC -groupname secp256r1 -validity 10000`
2. Create `apps/mobile/src-tauri/gen/android/keystore.properties` (git-ignored) with `storeFile=/abs/path/lataris-release.jks`,
   `storePassword=…`, `keyAlias=lataris`, `keyPassword=…`.
3. `scripts/heavy.sh apps/mobile/scripts/build-apk.sh` signs with it (APK signature scheme v2/v3). For Google Play,
   build an `.aab` (`tauri android build --aab`) and enrol in Play App Signing.
4. Publish the APKs with their SHA-256 in the release's `SHA256SUMS` and the signing certificate's SHA-256
   (`apksigner verify --print-certs`), so a download can be checked.

## Smoke test on an emulator

`apps/mobile/scripts/smoke.mjs` is one heavy job (`scripts/heavy.sh node apps/mobile/scripts/smoke.mjs`; it needs the APK
of `build-apk.sh --smoke`, the release code's APK (`build-apk.sh`, or `build-apk.sh --debug-sign` without the release key),
node binaries in `target/debug`, and an AVD it creates itself):

1. two regtest `latarisd` (`--blockfilterindex`, loopback P2P ports 38601 and 38602) and a regtest `ltr-walletd` (the
   "other side": a full-node wallet);
2. a headless x86_64 emulator on the android-37.0 16 KB-page image (2.25 GB RAM), run by PID and stopped by PID;
3. the **smoke build** of the app: Cargo feature `smoke` and `LATARIS_SMOKE=1`, built with
   `LATARIS_SMOKE_PEER=10.0.2.2:38601,10.0.2.2:38602` (10.0.2.2 is the emulator's name for the host's loopback). The
   light client cross-checks filter headers across at least two peers ([LIGHT.md](LIGHT.md)), so "one peer" is two
   regtest nodes. The override exists only with the `smoke` feature (`node.rs`, `Target::for_build`); `check-apk.sh`
   fails a release APK that contains the marker string `LATARIS-SMOKE-OVERRIDE`. The same feature turns on the
   WebView debugging port the test drives the page with, and turns `FLAG_SECURE` off (`allows_screenshots`);
   `LATARIS_SMOKE=1` adds only the local-network permission, which `check-apk.sh` refuses in a release;
4. the flow: no listening socket (`/proc/net/tcp`) -> create a wallet (words, quiz) -> coins mined to it -> seen at 1
   confirmation -> confirmed at 3 -> spendable -> sent back to the other wallet, which receives them -> restart of the
   app (the wallet is still there) -> the release build's window carries `FLAG_SECURE` -> uninstall.

Screenshots come from the emulator console (`adb emu screenrecord screenshot`), not `adb screencap`: on the android-37.0
image (r7) the guest's buffer mapper aborts on a CPU read of the screen (`hasReadColorBufferDma`), which also takes
surfaceflinger down every few seconds while the gesture navigation bar samples the screen; the test switches to the
three-button bar, which does not. The emulator package was updated to 37.3.10 for this (36.5.10 crashed the same way).

Last clean run (one heavy job, from a fresh AVD): 2026-12-11, merged with main (light-client security fixes), exit 0,
every check passed and 14 screenshots were taken. Since then the app's wallet service attaches the swap runtime
(`Service::attach_swaps`, docs/SWAPS.md) and steps it on a thread of its own; swaps are refused on the phone until it
has a fee source ("Swaps and fee rates" below), so its Swap tab stays hidden.

## Swaps and fee rates

The light client sees no mempool, so it has no fee estimate: the fee rate it gives the wallet is the relay floor
(`ltr-light`, `LightNode::fee_rate`). Payments made at the floor confirm on an uncongested chain, but a swap must
not depend on that: its lock, claim and refund have deadlines, and at the floor they could not outbid congestion.
The app's swap runtime is therefore built with `lataris_fee_estimates: false` (`node.rs`, `swap_config`), and the
runtime refuses swaps there (`getswapinfo` says `no_fee_estimates`, the Swap tab stays hidden) whatever Bitcoin
sources a release names. Swaps open on Android only with a fee source of the light client's own (for example fee
rates read from recent blocks' transactions it already downloads, or from the wallet service), at which point
that switch is turned on in the same change.

## CI and release wiring

The `android` job of `.github/workflows/check.yml` (every push and pull request, ubuntu-24.04, [TESTING.md](TESTING.md))
builds the app the way this page describes, on pinned tools: Temurin 21.0.13 (`actions/setup-java`), the Android
command-line tools build 11076708 (its SHA-256 is checked; `sdkmanager` checks each package against the SHA-1 in
Google's index), `platforms;android-37.0` (the app's `compileSdk`), `build-tools;36.0.0` (the Android Gradle plugin's
default), NDK 27.1.12297006, and the two Rust targets. The Gradle wrapper checks its download against
`distributionSha256Sum`. The job builds the web wallet, runs rustfmt, clippy `-D warnings` (host, `aarch64-linux-android`,
`x86_64-linux-android`) and the tests of `src-tauri`, builds both APKs with `build-apk.sh --debug-sign` (CI has no release key), runs `check-apk.sh --debug-signed` on each
and keeps them, with `SHA256SUMS`, as the `android-apks` artifact (14 days). The CI APKs are signed with the debug key.

To change a pinned version, change the `ANDROID_*` values at the top of `check.yml` (and, for the SDK tools, the SHA-256
beside the build number) together with this page.

**Not in CI**: the emulator smoke test. It needs the main workspace's debug binaries, a second app build and a KVM emulator
with a 16 KB-page system image, which does not fit the job's budget; it stays a local, one-at-a-time job.

**Not done yet** (the release stream's): signing with the release key from a secret (written to
`gen/android/keystore.properties`), and adding `lataris-<version>-arm64.apk` and `-x86_64.apk` to a release's `SHA256SUMS`.

## Open points

- **Release key**: until the owner makes it, only debug-signed test builds exist (`--debug-sign`, see "Release signing"). Google Play needs an `.aab` and an account.
- **Biometric unlock** and a per-screen `FLAG_SECURE`: not built (see "Security").
- **Background**: the light client runs while the app's process lives; Android may freeze it in the background. The wallet
  catches up on return (headers and filters are fetched from where it stopped). There is no foreground service and no
  notification of an incoming payment when the app is closed.
- **First sync**: a new wallet scans filters from genesis (`scan_start` 0); a birth height would shorten a restore.
- **Session**: the bridge signs in again when walletd's 12-hour session ends; the page never shows its "paste a login link"
  screen in the app.
- **Camera / QR scanning** (the wallet's scan page) needs the `CAMERA` permission and a runtime request: not in this pass.
