# The Android app (`apps/mobile`)

A Tauri 2 app, "Lataris", for Android 8 (API 26) and newer. It holds the wallet and follows the chain
itself, through the light client ([LIGHT.md](LIGHT.md)); it runs no node and no server. The screens are
the web wallet's (`apps/wallet-web`).

**Pre-launch, not audited.** The app connects to the public test network only (the app shows Testnet; its
identifier is `devnet`). The coins have no value.

```
Lataris (one process)
 ├─ webview "main"   wallet-web, embedded in the app (local origin), no network of its own
 │                    ├─ IPC: `api`  ←  window.fetch for /api/session and /api/rpc (src/shim.js)
 │                    └─ IPC: biometric_status/enable/disable/unlock  ←  window.__LATARIS_BIOMETRIC__ (src/shim.js)
 ├─ Kotlin           BiometricPlugin.kt: the sensor, one Keystore key, the biometric prompt
 └─ Rust (src-tauri/src)
      ├─ bridge.rs   runs each `api` call through ltr-walletd's own routes (tower oneshot): the session,
      │              CSRF, Origin/Host and method-allowlist checks are walletd's, unchanged
      ├─ ltr-walletd Service   the wallet, every method of ltr-wallet-api, over LightNode
      ├─ biometric*.rs, phone.rs   biometric unlock: its rules and file; the plugin as the phone's side
      ├─ pow.rs      the RandomX-LTR engine the light client checks headers with (ltr-randomx, light mode)
      └─ ltr-light   header sync, compact-block filters, matching blocks, broadcast (P2P over TCP)
```

## No port is opened

Any app on an Android phone can connect to `127.0.0.1`, so the wallet service must not listen there.
The app has no listener at all: the page's calls reach the service as function calls.

- `src/shim.js` runs in the window before the page's own scripts. It replaces `fetch` for `/api/session`
  and `/api/rpc` only; every other request is the browser's own, and the app's files come from the app
  itself (Tauri's embedded assets). (Android's custom-protocol interception does not give the app a
  request's body, so a custom protocol could not carry the wallet's POSTs. The `api` command does.)
- The `api` command (`capabilities/main.json`: the app's own window only, with biometric unlock's four commands) takes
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
apps): `light/devnet/` (headers, filter headers), `wallet/devnet/` (the wallet file, its database),
`wallet/devnet.attempts` (the count of wrong passwords) and, once biometric unlock is turned on,
`wallet/devnet.biometric` (the sealed password and its rules' state, below).

## Security

| | |
|---|---|
| Backup | `android:allowBackup="false"`, and `backup_rules.xml` / `data_extraction_rules.xml` exclude every domain from cloud backup and device-to-device transfer. The recovery words are the backup. |
| Screenshots | `FLAG_SECURE` is **always on**, for the whole app (`MainActivity.kt`): no screenshot, screen recording or recent-apps picture of any screen. (A per-screen switch needs the web wallet to tell the app which screen it shows; always-on is simpler and also hides the balance.) Only the emulator smoke build turns it off: the activity asks the native library (`NativeBuild.allowsScreenshots`), which says yes only when compiled with the Cargo feature `smoke`, the feature whose marker `check-apk.sh` refuses in a release. No environment variable of the build decides it. |
| Wrong passwords | Counted as on the desktop ([WALLET.md](WALLET.md), "Password attempts"), and kept in the app's private storage (`wallet/<network>.attempts`), so a force-stop does not start the count or its wait again. |
| Permissions | `INTERNET` (the light client's peer-to-peer connections), and `USE_BIOMETRIC` with, for Android 8 and 8.1, `USE_FINGERPRINT` (biometric unlock; both normal permissions, from androidx.biometric's manifest, granted at install and never asked for). No dangerous permission: no storage, no camera in this pass, no location. `check-apk.sh` refuses any other. |
| Cleartext | Not allowed for HTTP(S); the app makes no HTTP request. (The peer-to-peer protocol is raw TCP, which this setting does not govern; peers' traffic is the encrypted v2 transport when the peer offers it.) |
| 16 KB pages | Native libraries are linked with `max-page-size=16384` (`src-tauri/.cargo/config.toml`) and stored uncompressed, 16 KB aligned, in the APK. `scripts/check-apk.sh` checks both. Tested on an Android 17 (API 37) 16 KB-page emulator image. |
| WebView | The window has one capability (`api`), CSP `default-src 'self'`, no remote content, no plugins. |
| Biometric unlock | Optional, off by default: the wallet password sealed by an AES-GCM key of the Android Keystore that only a strong biometric opens, once per use. See "Biometric unlock" below. |

## Biometric unlock

Optional and off by default. Once the wallet is unlocked with its password, Settings offers **Unlock with fingerprint
or face** on a phone with a strong (class 3) fingerprint or face sensor and one enrolled
(`BiometricManager.canAuthenticate(BIOMETRIC_STRONG)`); the page shows it only in this app (`window.__LATARIS_BIOMETRIC__`,
defined by `src/shim.js`), never in a browser, the desktop app or the browser wallet.

- **Turning it on** asks for the wallet password again. The wallet service checks it first with its own `unlock`, in
  the page's session and for the time the unlock had left, so a wrong one counts as any other ([WALLET.md](WALLET.md),
  "Password attempts"). Then `BiometricPlugin.kt` makes a fresh AES-256-GCM key in the Android Keystore
  (`setUserAuthenticationRequired(true)`, from Android 11 `setUserAuthenticationParameters(0, AUTH_BIOMETRIC_STRONG)`,
  before it the per-use default; `setInvalidatedByBiometricEnrollment(true)`; in StrongBox when the phone has one) and
  seals the password with it after a biometric prompt (`BiometricPrompt` with a `CryptoObject`, strong biometrics only, no
  device PIN; `setConfirmationRequired(true)`, so a face or iris that recognises the person passively still needs a tap).
  The IV and ciphertext are kept in `wallet/<network>.biometric` in the app's private storage, which is
  never backed up (`allowBackup="false"`, every domain excluded from cloud backup and device transfer).
- **Unlocking**: the unlock screen shows **Unlock with fingerprint or face** above the password form. The prompt opens the
  sealed password and the app gives it to the wallet service's own `unlock` (in the page's session, 5 minutes, the
  browser maximum), so the page signs with it exactly as after a typed password. The password never reaches the page; the
  page gets `{outcome, status, error}`.
- **The password stays**: for sending while the wallet is locked (the send rules are unchanged), checking the recovery
  words, changing the password, and before the next biometric unlock after **5 failed biometric attempts** in a row
  (counted across prompts and restarts; the prompt closes itself at the limit; Android's own lockout counts as reaching it;
  the attempts a prompt allows are saved as spent before it opens and given back as it ends, so killing the app while a
  prompt is open leaves them spent)
  or **72 hours** after the password was last used, or **a restart of the phone** since then (the kernel's boot id,
  `/proc/sys/kernel/random/boot_id`, else Android's `Settings.Global.BOOT_COUNT`, is kept with the time the password was
  used and compared at the next unlock; a file written before it was kept asks once; with neither readable, a shorter
  time since boot than at the password counts as a restart). The 72 hours are the longer of the wall clock's and the time
  since boot's (`/proc/uptime`), and a wall clock set back more than 5 minutes behind the latest one seen counts as the
  time having passed, so neither setting the clock back nor restarting the app extends them, and a restart with the
  clock set to match does not hide itself. A password unlock on the page
  starts both again; a biometric unlock clears the failed attempts only when the wallet actually unlocked.
- **The count of wrong passwords** is the wallet service's: a biometric unlock goes through it like a typed password, waits
  when it says wait (-52, the page shows the wait), and clears it only by unlocking the wallet.
- **Turned off by itself**, the sealed password deleted and the key deleted, with the reason shown in plain words on the
  unlock screen and in Settings until it is turned on again or dismissed: a fingerprint or face added (Android invalidates
  the key: `KeyPermanentlyInvalidatedException`), none left on the phone, or the screen lock removed (Android deletes the
  key); the password changed on the page; and any change of the wallet file `wallet.ltw`, whose SHA-256 it keeps (a
  restore, a replacement, a password change made elsewhere) or its removal. A stored password the wallet refuses also
  turns it off. A Keystore key that seals nothing (turned off, a file that does not read) is deleted at the next look.
- **Why the password and not a key derived from it**: the wallet core has no unlock by key. `wallet.ltw` and an
  encrypted database each run Argon2id over the password with a salt of their own, and an unlock may write `wallet.ltw`
  again under the password; unlocking by key would change the wallet's file format code. The password is what is sealed.

| | |
|---|---|
| Code | `src/biometric.rs` (rules, file), `src/biometric_unlock.rs` (the steps over the prompt and the wallet service), `src/phone.rs` (the plugin), `src/bridge.rs` (`app_rpc`, `watch`), `gen/android/.../BiometricPlugin.kt`, `apps/wallet-web/src/biometric.ts`, `src/pages/Biometric.tsx` |
| Tests | Rust: the rules (`biometric::tests`: off by default, kept, failures, 72 h by either clock, a clock set back, a restart, each reason to turn off, an unreadable file), the steps with a scripted phone and wallet (`biometric_unlock::tests`), one against the real wallet service (`the_wrong_password_count_is_cleared_only_by_an_unlock_that_unlocked`), the bridge's watching and its own unlock in the page's session; Kotlin unit tests (`BiometricRulesTest`: the sensor's and prompt's endings, the failure counter); Vitest (`src/biometric.test.ts`); `signing_test.sh` (the permissions) |
| On the emulator | The smoke test checks that the plugin is in the release-optimised APK and answers through the app (a sensor, no print enrolled, nothing offered) |
| Not covered | The prompt and the Keystore key on a device: no phone with a sensor was at hand, and the emulator cannot enrol a print (below); StrongBox; Android 8's `USE_FINGERPRINT` path; the prompt's look in each language |

**Why the smoke test has no fingerprint step.** The emulator's image has the simulated sensor (`hw.fingerprint=yes`,
the `ranchu` fingerprint HAL, class 3, touched with `adb emu finger touch 1`), and Android's enrolment screens can be
walked from a script (a PIN with `locksettings set-pin`, `am start -a android.settings.FINGERPRINT_ENROLL`, uiautomator
for its buttons, `adb emu finger touch 1` and `finger remove 1`). But on the android-37.0 16 KB image (r7) the second touch of the enrolment ("Lift, then touch again")
restarts the framework every time, as the screen-read abort below does, and the phone comes back locked with no print
enrolled: 5 tries of 5, with the finger lifted between touches or not. Without an enrolled print nothing of biometric
unlock can be driven, so the step was left out; a phone, or an image whose enrolment completes, is needed.

## Proof of work

The light client checks RandomX-LTR on the headers it selects ([LIGHT.md](LIGHT.md)), so the app installs the engine
every other program installs (`ltr_randomx::RandomxEngine`) before the light client starts (`src/pow.rs`, called from
`node::start`). Without an engine the client accepts no header at all: that was the case from the RandomX merge (447c977)
until this change, and the phone wallet could not sync.

| | |
|---|---|
| Build | `crates/ltr-randomx/build.rs` compiles the vendored RandomX with the NDK 27.1 clang and clang++ for each ABI (`tauri android build` sets `CC_`/`CXX_<target>`; `scripts/env.sh` sets them too, for clippy): `aarch64` with `-march=armv8-a+crypto` and the ARMv8 JIT, `x86_64` with the x86 JIT. The C++ runtime is static: the NDK's `libc++_static.a` and `libc++abi.a` are copied into the build's `OUT_DIR` and linked from there, never from their sysroot folder, which also holds a static `libc.a` (a first build that searched it linked bionic into the library, and the app crashed at load); on `aarch64`, compiler-rt's builtins archive supplies the JIT's `__clear_cache`. No `libc++_shared.so` is packaged; the library needs only `libc.so`, `libm.so`, `libdl.so`, `liblog.so` and `libandroid.so`. The APKs grew by 559 KiB (arm64) and 486 KiB (x86_64) and stay 16 KB aligned. |
| Mode | Light mode: a 256 MiB cache per key (Argon2d), 2 MiB per hashing thread. The JIT runs in RandomX's secure mode, where each JIT page is writable or executable but never both (Android's W^X), as long as the process may make anonymous memory executable (the library tries `mprotect(PROT_EXEC)` first); otherwise the interpreter, with the same hashes, about 9 times slower. On the android-37.0 x86_64 emulator the app logs `proof of work: RandomX-LTR in light mode, jit+aes+ssse3`. |
| Memory | At most 2 caches, and 1 unless a batch crosses a key change: the engine drops a cache as soon as the light client no longer pins its key (`RandomxEngine::holding_only_pinned`). Only a batch that extends the chain pins its keys; a peer's fork never does, so a key of the fork's own gets the second cache at most (once every 10 s, never the active chain's), until the next batch pins again. 5 s after the app leaves the screen (`MainActivity.onPause` without `onResume`, which call the library through `NativeBuild.onScreen`; Tauri's own `WindowEvent::Suspended` did not reach the app's window on Android) the caches are given back, once per stay (`pow::Keeper`, `RandomxEngine::release_idle`). The next header check builds one again (the light client treats an engine that cannot hash now as "ask again in 2 s", never as a verdict), and a cache it builds while the app is still in the background is kept. 5 s, because Android freezes a cached app's process within seconds and a frozen process gives nothing back, while a biometric prompt or a glance at another app costs nothing. |
| Tests | `pow::tests::the_app_s_light_client_checks_real_randomx_headers`, run by `cargo test` of the mobile crate and so by the CI android job: the app's engine installed as the app installs it, the light client's header chain (`HeaderChain::connect`) takes a real RandomX-LTR regtest header and refuses one that misses its target (an app without an engine fails it: nothing connects). Also `starting_the_wallet_installs_the_engine`, the background rule, `ltr-randomx`'s `release_idle` and `holding_only_pinned` tests, clippy for both Android targets (which compiles the C++ with the NDK), the APK build (which links it), and `check-apk.sh`, which fails a library that does not need `libc.so` (the C library linked statically) or that needs `libc++_shared.so`. |

**Timing.** `rx_bench` (`crates/ltr-randomx/examples`, built for x86_64-linux-android with 16 KB pages) on the smoke AVD
(4 virtual cores of this build machine under KVM), one thread: cache build 1,913 ms (average of 3), light hash with the
JIT 52.7 ms (19 H/s), interpreter with software AES (the reference path) 487 ms. A header check is one light hash, plus
the cache build when its key's cache is not held: regtest's window of 6 headers is a fraction of a second on the
emulator's cores, testnet's 120 about 2 s on 4 cores, and once synced the client hashes one header a minute.
**An arm64 phone (not measured, an estimate)**: the same code with the ARMv8 JIT in secure mode. Expect the cache to take
2 to 5 s (Argon2d over 256 MiB on one core) and a light hash on a big core in the same range as here, roughly 40 to
100 ms (little cores 2 to 4 times slower). Where a device refuses executable memory the interpreter runs instead, about 10
times slower (0.4 to 1 s a hash): a first sync's window then takes tens of seconds, and a synced chain's one header a
minute is still checked.

**Memory on small phones.** The cache is 256 MiB whatever the phone. On the 2.25 GB emulator image, which runs many
Google services, it left so little memory that the low-memory killer ended the app's WebView, and Android's WebView ends
the app when its renderer is killed (the app does not handle `onRenderProcessGone`); the smoke test turns off the image's
unused Google apps. Phones with 2 GB may see the same under memory pressure; 4 GB and more are not expected to.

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
4. the flow: no listening socket (`/proc/net/tcp`) -> the app logs that it installed the RandomX-LTR engine, and in which
   mode -> the biometric plugin answers through the app's command (the AVD
   has the simulated sensor, `hw.fingerprint=yes`, and no print enrolled: `sensor` is `none_enrolled`, nothing is offered,
   and Settings has no biometric section) -> create a wallet (words, quiz) -> coins mined to it -> seen at 1
   confirmation -> confirmed at 3 -> spendable -> sent back to the other wallet, which receives them -> the app leaves the screen (screen off): its RandomX cache is given back, and back on the screen
   the next block's header is checked with a new one (on this image a framework restart makes it "not checked", below) -> restart of the
   app (the wallet is still there) -> the release build's window carries `FLAG_SECURE` -> uninstall.

Screenshots come from the emulator console (`adb emu screenrecord screenshot`), not `adb screencap`: on the android-37.0
image (r7) the guest's buffer mapper aborts on a CPU read of the screen (`hasReadColorBufferDma`), which also takes
surfaceflinger down every few seconds while the gesture navigation bar samples the screen; the test switches to the
three-button bar, which does not. The emulator package was updated to 37.3.10 for this (36.5.10 crashed the same way).

Last clean run (one heavy job, from a fresh AVD): 2026-12-12, branch w2-android-rx, exit 0, every check passed but one
that this image cannot make (below). The app's wallet service attaches the swap runtime (`Service::attach_swaps`, docs/SWAPS.md) and
steps it on a thread of its own; swaps are refused on the phone until it has a fee source ("Swaps and fee rates" below),
so its Swap tab stays hidden.

**Run of 2026-12-12 (branch w2-android-rx): exit 0.** The app installs RandomX-LTR (`jit+aes+ssse3` on the emulator) and
the whole flow runs through its light client against the two regtest nodes: the coinbase seen at 1 and 3 confirmations,
spendable after 100 more blocks (across regtest's key change at height 73), 1 LTR sent to the other wallet, which
received it, the wallet still there after a restart, `FLAG_SECURE` on the release build, uninstall; 15 screenshots. One
check was **not made**: giving the cache back in the background. Leaving the screen, by Home or by turning the screen
off, makes this image snapshot the task, and the snapshot restarts its framework (the screen-read abort above), which
ends the app; the test reports that check as not made, never as passed. The rule itself is tested on the host
(`pow::tests`), and the app's `onPause`/`onResume` reach it through `NativeBuild.onScreen`. For memory on this machine
the test now gives each regtest node one RandomX cache (`--randomxcaches 1`) and turns off the image's Google apps the
test does not use (with them, the app's 256 MiB cache made the 2.25 GB image's low-memory killer end the app's WebView);
the lowest free memory on the build machine during the run was 1.5 GB.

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
`x86_64-linux-android`; the Android ones compile the vendored RandomX C++ with the NDK's clang++, `scripts/env.sh`) and the
tests of `src-tauri` (among them a real RandomX-LTR regtest header through the light client, "Proof of work"), builds both APKs with `build-apk.sh --debug-sign` (CI has no release key), runs `check-apk.sh --debug-signed` on each
and keeps them, with `SHA256SUMS`, as the `android-apks` artifact (14 days). The CI APKs are signed with the debug key.

To change a pinned version, change the `ANDROID_*` values at the top of `check.yml` (and, for the SDK tools, the SHA-256
beside the build number) together with this page.

**Not in CI**: the emulator smoke test. It needs the main workspace's debug binaries, a second app build and a KVM emulator
with a 16 KB-page system image, which does not fit the job's budget; it stays a local, one-at-a-time job.

**Not done yet** (the release stream's): signing with the release key from a secret (written to
`gen/android/keystore.properties`), and adding `lataris-<version>-arm64.apk` and `-x86_64.apk` to a release's `SHA256SUMS`.

## Open points

- **Release key**: until the owner makes it, only debug-signed test builds exist (`--debug-sign`, see "Release signing"). Google Play needs an `.aab` and an account.
- **Per-screen `FLAG_SECURE`**: not built (see "Security").
- **RandomX on a phone**: measured on the x86_64 emulator only; an arm64 phone's JIT (secure mode under its SELinux
  policy) and timings are estimates (see "Proof of work"). Giving the cache back in the background is tested on the host
  only: the emulator image restarts its framework whenever the app leaves the screen. A WebView renderer killed for memory ends the app
  (`onRenderProcessGone` is not handled); with RandomX's 256 MiB that is likelier on 2 GB phones.
- **Biometric unlock on a device**: the rules, the steps and the plugin's own rules are unit-tested and the APKs build
  and pass `check-apk.sh`, but the prompt and the Keystore key have not run on a device: no phone with a sensor was at
  hand, and the emulator image cannot enrol a fingerprint (see "Biometric unlock").
- **Background**: the light client runs while the app's process lives; Android may freeze it in the background. The wallet
  catches up on return (headers and filters are fetched from where it stopped). There is no foreground service and no
  notification of an incoming payment when the app is closed.
- **First sync**: a new wallet scans filters from genesis (`scan_start` 0); a birth height would shorten a restore.
- **Session**: the bridge signs in again when walletd's 12-hour session ends; the page never shows its "paste a login link"
  screen in the app.
- **Camera / QR scanning** (the wallet's scan page) needs the `CAMERA` permission and a runtime request: not in this pass.
