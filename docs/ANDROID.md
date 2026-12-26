# The Android app (`apps/mobile`)

A Tauri 2 app, "Lataris", for Android 8 (API 26) and newer. It holds the wallet and follows the chain
itself, through the light client ([LIGHT.md](LIGHT.md)); it runs no node and no server. The screens are
the web wallet's (`apps/wallet-web`).

**Networks.** A new install is on **main**, where coins have value. **Testnet** (the public test network; its
identifier is `devnet`, its coins have no value) is chosen in Settings, and an install that already has a testnet
wallet stays on it. See "Networks" below.

```
Lataris (one process)
 ├─ webview "main"   wallet-web, embedded in the app (local origin), no network of its own
 │                    ├─ IPC: `api`  ←  window.fetch for /api/session and /api/rpc (src/shim.js)
 │                    ├─ IPC: biometric_status/enable/disable/unlock  ←  window.__LATARIS_BIOMETRIC__ (src/shim.js)
 │                    ├─ IPC: network_status/choose/connection  ←  window.__LATARIS_NETWORK__ (src/shim.js)
 │                    └─ IPC: signer_status/choose/export  ←  window.__LATARIS_SIGNER__ (src/shim.js; the emulator test's build only)
 ├─ Kotlin           BiometricPlugin.kt: the sensor, one Keystore key, the biometric prompt
 └─ Rust (src-tauri/src)
      ├─ bridge.rs   runs each `api` call through ltr-walletd's own routes (tower oneshot): the session,
      │              CSRF, Origin/Host and method-allowlist checks are walletd's, unchanged
      ├─ ltr-walletd Service   the wallet, every method of ltr-wallet-api, over LightNode, and the swaps
      ├─ network.rs  which network the app is on (main for a new install) and the file that keeps the choice
      ├─ mode.rs, signer.rs  the offline signer mode (below): the file that keeps it, the watch-only export
      ├─ connection.rs  the light client's peers, scan mode and verification state, read-only, for Settings
      ├─ swaps.rs    the swaps' sources (the desktop app's, per network) and the light client's fee rate (HTTPS, the network's wallet service)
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
- The window's one capability (`capabilities/main.json`: `main`, `local: true`, the app's own window only, no plugin
  permission) allows twelve commands: `api`, biometric unlock's four (`biometric_status`, `biometric_enable`,
  `biometric_disable`, `biometric_unlock`), the network's three (`network_status`, `network_choose`,
  `network_connection`), `screen_secure` and the offline signer's three (`signer_status`, `signer_choose`,
  `signer_export`). The signer's three are allowed in every build, a release's too: its Rust side refuses them
  ("Offline signer", "Page side"). The `api` command takes `{method, path, headers, body}`, refuses any other path or
  method, and runs it through `ltr_walletd::router(...)`.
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

## What the app connects to

- **The light client** (Rust) connects to Lataris nodes over the peer-to-peer protocol, and to nothing else
  (`docs/LIGHT.md`). As an offline signer it is not started, and the app connects to nothing (below).
- **The WebView's own requests go nowhere.** The page's files come from the app and its calls are function calls
  (above), so the WebView needs no network. Left alone, Android's WebView still makes requests of its own: it asks
  Google's autofill service (`content-autofill.googleapis.com`) about the fields of every form it shows, the wallet
  password's form included, over a connection that belongs to the app. The emulator test found this in the offline
  signer. `MainActivity` therefore gives the WebView a proxy address on the phone itself where nothing listens
  (`127.0.0.1:9`, with no direct way as a second choice), before the WebView exists: every request of its own that
  goes through Chromium's network stack (HTTP, HTTPS, WebSocket) fails there and nothing leaves the phone. A WebView
  older than version 72 takes no proxy; the app then logs that its requests are not blocked.
- **WebRTC is taken out of the page, because the proxy does not stop it.** WebRTC's connectivity checks (STUN over
  UDP) do not go through a proxy, and Chromium has no Content-Security-Policy directive for them: its list of
  directives has no `webrtc` one, and `connect-src` does not apply. So a script that ran in the page could still have
  sent a few bytes to a STUN server it names. Neither app uses WebRTC, so `src/no_webrtc.js` (one file, a Tauri
  initialization script that both apps register for all frames) runs before any script of the page and replaces
  `RTCPeerConnection`, `webkitRTCPeerConnection`, `RTCDataChannel`, `RTCSessionDescription`, `RTCIceCandidate`, the
  other classes of that family and `WebTransport` on the window by `undefined`, not writable and not configurable:
  `typeof RTCPeerConnection` is `"undefined"`, `new RTCPeerConnection()` throws, and a later script cannot put one
  back under that name. The camera's `getUserMedia`, which the QR scanner uses, is not touched. No CSP directive was
  added, since none does anything for WebRTC in Chromium. What this covers, and what it does not:
  - **Covered:** the page's own frame, and every frame that loads a document. On Android wry 0.58 hands every
    initialization script to the WebView with `WebViewCompat.addDocumentStartJavaScript(script, {"*"})`
    (`RustWebView.kt`; `main_pipe.rs` passes only the script's text, so the flag that asks for the main frame only is
    ignored there, for the wallet's `shim.js` and Tauri's own script as well). Android's documentation says such a
    script runs in any frame whose origin matches, when its document begins to load, before the page's own code. The
    script is registered with `initialization_script_for_all_frames`, so the intent is stated and holds on any
    platform that honours the flag. A WebView that does not support `addDocumentStartJavaScript` gets the script
    pasted into the head of the HTML pages the app serves instead (wry's fallback, which wry's own notes say reaches
    the main frame only).
  - **Not shown to be covered:** an empty frame that a script makes (`about:blank`, `srcdoc`). It has no document that
    "begins to load", and Android's documentation does not say whether it gets the script. If it does not, a script
    already running in the page could read a fresh `RTCPeerConnection` from such a frame. The page's CSP has
    `frame-src 'none'`, which stops frames that load anything, and leaves these. The emulator test reads one and
    records what it finds (below). This is the honest limit of the layer: it stops a script that tries the page's
    own `RTCPeerConnection`, not one that goes round it through a fresh frame.
  - **Not covered:** workers (a document-start script does not run in one, and whether this WebView exposes WebRTC to
    a worker was not checked; the page's `worker-src` falls back to `script-src 'self'`, so a worker could only be made
    from the app's own files), a WebView older than version 72 (no proxy either), other apps and Android itself.
  - It is a second layer behind the page's `script-src 'self'`: it matters only to a script already running in the
    page, such as one from an XSS or a compromised dependency.
- **What this does not cover:** other apps and Android itself (Google Play services, the WebView's own update
  service) use the network under their own names, whatever this app does. Flight mode is the only way to stop
  those, which is why the offline signer recommends it.
- **Tested** on the emulator: after a wallet is made (its password form shown and filled) every socket of the
  app goes to its nodes; in the offline signer the app holds no socket at all. The same test reads the page on its
  first screen (and again in the offline signer phase): `typeof RTCPeerConnection` is `"undefined"`, constructing one
  throws, `getUserMedia` is still a function, and a fresh empty frame is read and reported. These checks were
  written without a run. On the host, `apps/mobile/scripts/no_webrtc.test.mjs` (`node --test`, run by the `android` job of
  `check.yml`) runs the script in a fresh global as the WebView does: every name is `undefined` and cannot be written, deleted or redefined, `getUserMedia`
  is left alone, and a name that cannot be removed is logged. Nothing here proves that Android runs the script in a
  frame; that is the emulator's to show.
- **Lataris Miner** gives its WebView the same proxy address and the same WebRTC script (it includes the wallet's
  file): only the miner's own code connects, to its node.

## Networks

| | |
|---|---|
| A new install | **Main.** Its light client connects through the DNS seeds `seed1.lataris.com`, `seed2.lataris.com` and `seed3.lataris.com` (P2P port 47333; today all three, and the fixed seed address, are one server, the seed it authenticates), checks proof of work under main's own RandomX key schedule (a key every 4,096 blocks, announced 128 ahead) and starts from main's launch block (`83826e4b…de06`). The release names no light checkpoint, so only genesis is trusted, and nothing is decided for the wallet before the header chain has main's minimum chain work (that of block 2,500) ([LIGHT.md](LIGHT.md), "The main network"). |
| Testnet | Chosen in Settings, "Network": Main and Testnet as two choices, as on the desktop app's first-run and Settings screens, the same words for each. The page shows the network's badge (a small "Testnet" plate beside the logo) on a test network only, and "Get test coins" (the faucet) on testnet only; main shows neither. In the app "Get test coins" is the faucet's address as text to select and copy, not a link ("Security", "Navigation"). |
| An existing install | Keeps its network. An install made before the choice existed has `wallet/devnet/` or `light/devnet/` and no `network.json`, and reads as testnet; nothing moves its wallet. |
| Where the choice is kept | `network.json` in the app's private storage (`{"network":"main"}` or `{"network":"devnet"}`; `testnet` is read as `devnet`), written aside and renamed, read at every start. Regtest is never a choice. |
| Switching | `window.__LATARIS_NETWORK__.choose(network)` (`network_choose`): the app writes the choice, stops the wallet service and its light client (the connections close and the light client's thread ends), gives the RandomX caches back, waits for the old service to be dropped (its wallet folder is locked until then), and starts both on the other network, in the same process. The page reloads into the new session. If the other network cannot start, the one it left is started again and the choice put back; Settings says why. |
| Open swaps | A swap that is not finished (any state but done, refunded, lost and abandoned) keeps the app on its network: a refund waits for its time lock and needs that network's light client, so Settings refuses to switch until it ends. |
| Separate wallets | Each network has its own wallet, light client files, count of wrong passwords and biometric file (below). Switching never mixes or deletes them: the wallet of the network left stays on the phone, and switching back finds it as it was. A network with no wallet yet shows the create-or-restore screen. Biometric unlock is per network: it is turned on for the wallet of the network it was turned on in. |
| The emulator smoke build | Pinned to named regtest peers, so it offers no choice (`status()` answers an empty `choices`; Settings shows no network section). |
| Connection | Settings, "Connection", read-only, on every network: the nodes the light client is connected to (address, network group, and "Identity proved" for a pinned seed that signed the connection's session id with its key, [P2P-16], else "Not authenticated"), the scan mode (filters cross-checked between two network groups, whole blocks, or what it waits for), and the state, **Verified** while a connected seed that proved its identity has shown a block on the chain the app follows, else **Not verified** ([LIGHT.md](LIGHT.md), "Who it trusts"); **Not running** when the wallet's light client did not start (with nothing else to show). `window.__LATARIS_NETWORK__.connection()` (`network_connection`, `src/connection.rs`) answers `{peers, scan, state, verified_height, tip, pinned_seeds, wallet_on_chain, error}`, `state` one of `verified`, `unverified`, `not_running`, `pinned_seeds` the seed servers the build pins on the network (counted by identity: main pins one server by its name and its address, so 1); the page asks again every 10 s. |
| Received payments | A payment received (or a block reward) counts as verified only at or below `verified_height`, the highest block an authenticated seed has shown, and only while `wallet_on_chain` (the wallet's last block is the light client's block at that height; a payment recorded on a branch the chain has left reads as not verified until the wallet rolls back). Otherwise, or while the state is Not verified or Not running, or while the app gives no answer to go by (none yet, the last one failed, or it is older than 20 s), the history and the payment's page show it as "Not yet verified" with its confirmations instead of as done, and the payment's page says to check anything of value on the block explorer or a full node. Balances, spending and sending are unchanged: the wallet stays usable without a seed. Which seeds the app authenticates is fixed by the release (`crates/ltr-light/src/pins.rs`): today one seed server on main and one on the testnet. If that seed cannot prove its identity (its key lost, the encrypted transport broken on the path), the app still syncs from it as an ordinary unauthenticated peer after a minute without any peer, and shows Not verified. A build that pins none on its network (`pinned_seeds` 0) is never Verified there, and Settings says that this version names no seed node it can verify. |

**Main is not smoke-tested on the emulator.** The emulator smoke test runs regtest nodes of this repository, so that
it needs no outside network; main has run since 2026-12-14. In the repository main is covered by the unit tests: the light client's (`crates/ltr-light/tests/main_network.rs`: seeds, launch block,
key schedule, no checkpoint, no work floor, files that never open as another network's, the pinned seeds, and the release
check `main_pins_at_least_one_seed`, which fails if main ever pins none and which `release-android.yml` runs before it
builds the APKs) and the app's (`network::tests`, `node::tests`, `swaps::tests`, `connection::tests`, and the switch and
the connection in `tests`: both networks started, stopped and started again over one folder). The smoke test still runs on regtest, and the app on testnet through the same code.

## Offline signer

> **Not in the released apps.** The offline signer is built and tested as described here, but the released
> Android app does not offer it and a computer's wallet shows no door to it
> ([KNOWN_ISSUES.md](KNOWN_ISSUES.md), "Wallet"). It runs in the emulator test's build only. In code, "does not offer
> it" means: the page is told so before the shim runs, so it has no `window.__LATARIS_SIGNER__`; the mode loads as
> online whatever `mode.json` says; and the Rust side refuses every way in. Its three commands are not absent: they
> stay in the window's allow-list in every build ("Page side").

The app can be an **offline signer**: a phone that keeps a wallet's keys, never connects to the network, and signs
payments a computer prepares. The computer holds a watch-only wallet of the same keys: it receives, builds the
unsigned PSLT and sends the signed one. The two exchange only animated QR codes. What a signer must check, show and
refuse is [SIGNER.md](SIGNER.md); this section is the app's side of it, and SIGNER.md, "A phone as offline signer",
lists the exchange end to end.

| | |
|---|---|
| Choosing it | On the first screen, before a wallet is created or restored: "Keep the keys on an offline phone", then "Set up the offline signer". The phone then creates a new wallet or restores one from its 24 words. Later, in Settings, "Mode". |
| What it starts | The wallet service over a node that answers every chain question with an error (`ltr_walletd::offline::OfflineNode`: no height, no fee rate, broadcast refused), and of the service's threads only the unlock timer. **No light client, no proof-of-work engine, no swaps, no fee-rate request.** Settings' "Connection" says that the light client is not running and that the app makes no connection. The page offers three screens: the home page, "Show this wallet to your computer" and "Sign a payment", with Settings (recovery words, password, biometric unlock, mode, network, appearance) and the recovery card. |
| Tested | `apps/mobile/src-tauri/tests/offline_mode.rs` starts the app's own production starter in this mode on main and counts the process's sockets (`/proc/self/fd`, checked to see a socket it opens itself first) after each step: none is left by starting, creating a wallet, exporting, unlocking, reviewing a payment (`decodepslt`), signing it (`signpslt`) or locking; no proof-of-work engine is installed and no light-client, sync or proof-of-work thread exists. The count is a snapshot after each step, so a socket opened and closed within one would not be seen: the guarantee is the mode's structure (the offline node holds no client, the light client is never built), which the test checks from the outside. `tests/offline_signer.rs` runs the whole exchange against a regtest node: the export read by a computer's watch-only wallet, a PSLT built there, reviewed and signed on the phone, finalized and accepted by the node, and the refusals of a forged change label and of a fee rate above the limit. `lib.rs`'s tests: the mode changes only when confirmed, an offline signer with a wallet goes online only with its password, also after a switch to a network without a wallet, when its service did not start, or with a second wallet made on another network, an online wallet becomes an offline signer only with its password, a mode that cannot start leaves the one running, and only a signer exports, within its keys. The emulator's smoke test (`apps/mobile/scripts/smoke.mjs`, "Smoke test on an emulator") ends with an **offline signer phase** on a fresh install of the smoke build, against the regtest nodes and a second wallet service on the host: from the choice of the mode on, no peer of the nodes and no socket of the app; Settings' Connection says the light client is not running; the export, taken off the screen frame by frame, makes the host's watch-only wallet, which builds a payment the phone reviews, refuses to sign with a wrong password and signs with the right one, the signed code taken off the screen the same way, sent by the host, mined and received; going online refused without the password and with a wrong one, and allowed with the right one, after which the light client connects and the balance is the host's. It reads no camera (it reads the page's drawing of each frame), and it has not run yet. |
| What it does not do | **The app still declares Android's `INTERNET` permission**, because the same app is also an ordinary wallet: the mode stops the app from using the network, it does not take the permission away, and Android does not stop the app from connecting. The mode does not protect against other apps, malware or the operating system on the phone, and it does not make the phone a hardware wallet: the keys are in the app's private storage, encrypted with the wallet password, as in the ordinary mode. A new install starts as an ordinary wallet until the mode is chosen (no wallet exists yet then, but its light client starts). |
| Flight mode | **Recommended.** Turn on flight mode before the app is first opened, and keep Wi-Fi and Bluetooth off while the phone is an offline signer; the app says so when the mode is chosen and on the signer's home page. The camera works in flight mode. |
| The keys it knows | 1,000 on each chain (receive and change), from index 0: the wallet's key pool in this mode (`node::SIGNER_KEYS`). It exports no key past them, so every change output a watch-only wallet made from its exports builds pays a key it recognises. A wallet made in the ordinary mode keeps 100 ahead; it derives the rest when it is unlocked, and an export past its keys asks for the unlock. |
| The export | "Show this wallet to your computer": the public keys of 50 (the default), 100 or 150 receive addresses and as many change addresses at a time, from a chosen index, as an animated QR code (`LTRW/` frames of 500 or 1,000 bytes, SIGNER.md section 11). No recovery word and no secret key are in it. Every key is checked against the recovery words before it is shown, so the screen asks for the wallet's password (or biometric unlock) and locks the wallet again once the code is shown. The screen shows the network, the keys, both ranges and the first receive address, to compare with the computer's. 50 of each kind is about 198 KB: some 400 frames of 500 bytes (the default), about 160 seconds a loop, or 200 frames of 1,000 bytes, about 80 seconds at 400 ms a frame. How fast and how reliably a computer's camera reads it has not been measured on a device. |
| Signing | "Sign a payment": the camera (or a paste) reads the PSLT's `LTRP/` frames; the phone shows the review SIGNER.md section 6 asks for, on its own screen; a refused fee is signed only after a separate tick and a separate button; the review shown while locked judges the outputs by the wallet's database, so after the unlock (60 seconds, by its password or biometric unlock) the phone reads the payment again with the keys derived from the recovery words and signs only if every input and output is judged as on the screen the person checked; it signs and is **locked again at once**; the signed PSLT is shown as an animated QR code of 500-byte frames for the computer to read. |
| Changing the mode | Settings, "Mode". Never silent: the page says what the change means, the person ticks a confirmation, and only then the button works; the app refuses an unconfirmed change (`signer_choose` with `confirmed` false). The tick is the page's, so a script in the page could send it: going online with a wallet therefore also needs the wallet's password, which the app checks itself through the wallet service (with its wait after wrong passwords) and locks the wallet again; without it the app refuses (`password_refused`). `mode.json` is one file for both networks, so the app decides which wallets the password must open by the files on disk, not by the wallet the running service holds: the password must open **every wallet on the phone**, on main and on testnet (the running network's through its service, the other's through a service started aside in the offline mode and stopped again, each with its own wait after wrong passwords). So switching to testnet, where there is no wallet, or making a wallet there with a known password, does not take main's wallet online; a wallet that cannot be opened to check refuses. One password, not one per wallet: a person whose two wallets have different passwords changes one of them first (Settings, "Change password" on that network). Entering the offline signer with a wallet asks for the same password, checked the same way: leaving the mode needs the typed password (biometric unlock is not accepted for a change of mode), so a person proves they know it before entering a mode that shows no balance. With no wallet on any network, neither way asks for a password; if the app refuses for want of one where the page asked none (a wallet on the other network), the page then shows the field. Going online warns that the keys will then be on a phone that connects. Refused while a swap is open. The app keeps the choice, stops the wallet service, waits for it to be dropped and starts it in the other mode, in the same wallet folder; if that fails, the mode it left is started again and kept. |
| Where it is kept | `mode.json` in the app's private storage (`{"mode":"online"}` or `{"mode":"signer"}`), written aside, flushed to storage, renamed and its folder flushed (so a power loss leaves the old file or the new one, not an empty one), read at every start. No file is the ordinary mode; a file that cannot be read or understood is read as **signer**, so damage never turns a signer online. The mode belongs to the install, not to a network: the network switch in Settings still works and starts the other network's wallet offline. |
| Page side | `window.__LATARIS_SIGNER__` (`src/shim.js`): `status()` (`signer_status`: `{mode, signer_keys, max_export, frame_sizes, error}`), `choose(mode, confirmed, password)` (`signer_choose`: `{outcome, state, error}`, `outcome` one of `done`, `unchanged`, `not_confirmed`, `password_refused`, `swaps_open`, `failed`) and `export({start, count, frame_bytes})` (`signer_export`: the frames and what they hold, refused outside the signer mode and past its keys). The page's other calls go through the bridge and walletd's browser allowlist as in the ordinary mode, except `createwatchonly` and `decodewatchframes`, which the app refuses before the bridge in both modes (`bridge::NOT_IN_THE_APP`): making a watch-only wallet is the computer's side, and no screen of the app does it. A wallet that holds no key (no secrets file: a watch-only wallet, or a multisig setup without a key of its own) needs no password to change the mode: it has no key to protect, and its unlock would refuse every password. **In a released build** `mode::offered()` is false (`run` calls `mode::set_offered(cfg!(feature = "smoke"))`): the shim is given `window.__LATARIS_SIGNER_OFF__ = true` first and defines no `window.__LATARIS_SIGNER__`, but `signer_status`, `signer_choose` and `signer_export` are still in the capability's allow-list, so a script could call them through Tauri's own `invoke`. The Rust side refuses: `signer_choose` towards the signer answers `not_confirmed` with "this build does not offer the offline signer" and changes nothing, whatever the confirmation or password; `signer_export` refuses outside the signer mode (code -8, "only an offline signer exports its keys this way"); `signer_status` answers the mode, always `online`, because the mode loads as online whatever `mode.json` holds (`mode::load_where`), so a damaged or planted file cannot start a mode the build does not show. |

### Signer preview

A build for trying the signer's codes with a real phone and camera, never a release. It offers the offline signer
on the **testnet only** (main is refused), installs beside the wallet as **Lataris Signer Preview**
(`org.lataris.signerpreview`) and is signed with the Android debug key.

- **The APKs** (arm64, x86_64): the Cargo feature `signer-preview`, built by
  `apps/mobile/scripts/build-apk.sh --signer-preview` (a plain Android build of the feature stops in `build.rs`). On
  GitHub: the workflow `rehearsal`, run by hand with `only=signer-preview`; its artifact is `lataris-signer-preview`.
  Each run signs with a new key, so remove an older preview before installing another.
- **The rules.** `check-apk.sh <apk> --signer-preview` requires the debug key, that id, that name and the preview's
  marker in the library; every other mode, a release's first, refuses the id and the marker (`signing_test.sh`).
- **The computer.** A web wallet page built with `VITE_PHONE_SIGNER=1` shows the door to the phone, "Watch a wallet
  kept on an offline phone", which a released build does not have.

## Files

Under the app's private directory (`/data/data/org.lataris.wallet/files`, mode 700, not readable by other
apps): `network.json` (the network chosen, above), `mode.json` (the offline signer mode, above) and, for each network `<network>` (`main` or `devnet`):
`light/<network>/` (headers, filter headers), `wallet/<network>/` (the wallet file, its database),
`wallet/<network>.attempts` (the count of wrong passwords) and, once biometric unlock is turned on,
`wallet/<network>.biometric` (the sealed password and its rules' state, below).

## Security

| | |
|---|---|
| Backup | `android:allowBackup="false"`, and `backup_rules.xml` / `data_extraction_rules.xml` exclude every domain from cloud backup and device-to-device transfer. The recovery words are the backup. |
| Screenshots | Allowed on ordinary screens, blocked while a screen shows or takes secret material: `FLAG_SECURE` (no screenshot, screen recording or recent-apps picture) is on **from the app's start** (`MainActivity.kt`), **again at every page load** (the app on `PageLoadEvent::Started`, and the window script's first call), and stays on until the page positively says that no secret is on screen. The page says so from one place, `apps/wallet-web/src/screen.tsx`: the shell's `ScreenReporter` lifts the flag only while no secret view is mounted, and only once the WebView has drawn two frames since the last one went (`requestAnimationFrame` twice, or 100 ms where it does not exist; a hidden page draws no frames and stays protected; a secret view mounting meanwhile cancels the lift), through `window.__LATARIS_SCREEN__.secure(false)` (`shim.js`, calls in order), the command `screen_secure` (a boolean only, the app's own window only: `capabilities/main.json`) and the Kotlin plugin `ScreenPlugin`, which changes the flag on the UI thread. A secret view turns it on the moment it mounts and is drawn only once the app has confirmed it; after a reload the flag counts as confirmed only once the app has answered the window script's first call (`__LATARIS_SCREEN__.ready`; if that call failed, the page asks for the flag itself). A lift that fails, a page that fails (the shell unmounting) or a reload leaves or puts it on. A restore that fails is tried again three times (after 100, 300 and 900 ms) with the secret kept hidden; if every try fails it cannot be helped from the page, and the secret is then shown anyway rather than lost. The secret screens: **Create a wallet**, the recovery words (`Create.tsx`, `WordsStep`), their check (`VerifyStep`) and the recovery passphrase fields while open or filled (`PasswordStep`); the same words shown again after a creation cut short (a reload, a change of language, the app closed: `Create.tsx`, the same `WordsStep` and `VerifyStep`, after the wallet password in `RevealStep`); **Restore** (`Restore.tsx`: the words and the passphrase are typed); **Settings**, checking the paper copy while its word fields are shown (`Settings.tsx`, `CheckWords`). The app shows no other secret material: the page never shows the words once they are checked, and no private key is exported from it. A masked password field alone is not secret (Unlock, Settings' password change). Only the emulator smoke build never sets the flag: the activity and the plugin ask the native library (`NativeBuild.allowsScreenshots`), which says yes only when compiled with the Cargo feature `smoke`, the feature whose marker `check-apk.sh` refuses in a release. No environment variable of the build decides it. |
| Navigation | The window may load only the app's own pages: `on_navigation` (`page_may_load` in `src/lib.rs`) allows `http://tauri.localhost/` (`tauri://localhost/` on a computer, `https://tauri.localhost/` should the app ever use that scheme) and `about:blank`, and refuses everything else: other sites, the other names the app serves (`ipc.localhost`), pages another app on the phone serves (`http://localhost:<port>`), a user name, port or longer name before or after `tauri.localhost`, and `data:`, `file:`, `content:`, `intent:` and `javascript:` addresses. Without it a link in the page replaced the app's only window with a page the WebView could not load (it has no network) until Back, and a page served by another app on the phone could pose as the wallet. Lataris Miner's window has a guard of its own (`apps/miner/src-tauri/src/lib.rs`, a wider one). The app has no command that opens the phone's browser (that would need a Kotlin plugin and a permission, which the wallet does not take), so "Get test coins" (`GetTestCoins.tsx`) is, in the app, the faucet's address as text to select, with the kit's copy button, to paste into the browser, under the words that were on the button; elsewhere it stays a link. The swap card's link to the download page (`SwapCard.tsx`) exists in the browser wallet only (`isBrowserBuild()`: the app's build has none, which `SwapApi.test.ts` checks), so the app has no other link out. Tests: `the_window_loads_the_apps_own_pages` and `the_window_never_leaves_the_app` (`src/lib.rs`), `GetTestCoins.test.ts`. Not run on a device: how Android's `shouldOverrideUrlLoading` treats each kind of navigation is not tested on the emulator. |
| Keyboard | Every field that takes recovery words, the recovery passphrase or a password is given the same attributes, from one place (`apps/ui-kit/src/secret-input.ts`: the web wallet's pages, the browser wallet's pages and the desktop app's panels all spread it). Recovery words, the recovery passphrase and a pasted login link are `secretInput`: `autocorrect="off"`, `autocapitalize="none"`, `spellcheck="false"`, `autocomplete="off"` and the password managers' opt-outs (`data-1p-ignore`, `data-lpignore`). A wallet's password is `passwordInput`: the same keyboard attributes and the `autocomplete` of its job (`current-password` to unlock or confirm, `new-password` to set one), so that a password manager the person chose can still offer to fill or save it. Why: Chromium turns `autocomplete="off"` into the keyboard's "no suggestions" flag but adds "auto-correct" unless `autocorrect="off"` is said too, and the 24 words are ordinary dictionary words, so a field that left correction on let the keyboard correct and learn them (word history, next-word data). The words stay in a text area (Restore) or text fields (the check of three words), **not** in `type="password"` fields: a password field hides what is typed, so a mistake in 24 words could not be seen, and it is one line, where the words are written and pasted as a list. **Not covered:** Android's "no personalised learning" flag for the keyboard (`IME_FLAG_NO_PERSONALIZED_LEARNING`) is set by the app, not the page, and wry's generated WebView offers no hook for it (it would need a WebView subclass with its own `onCreateInputConnection`), so a keyboard that does not honour `autocomplete="off"` may still learn what is typed; this was not tried on a device. Test: `apps/wallet-web/src/secretfields.test.ts` renders each screen that takes recovery words, a passphrase or a password and reads every field, and scans the sources of the web wallet and the desktop app so that no `type="password"` field is without the helper. |
| Wrong passwords | Counted as on the desktop ([WALLET.md](WALLET.md), "Password attempts"), and kept in the app's private storage (`wallet/<network>.attempts`), so a force-stop does not start the count or its wait again. |
| Permissions | `INTERNET` (the light client's peer-to-peer connections, and the HTTPS requests under "Swaps"; declared in the offline signer mode too, which does not use it: "Offline signer" above), and `USE_BIOMETRIC` with, for Android 8 and 8.1, `USE_FINGERPRINT` (biometric unlock; both normal permissions, from androidx.biometric's manifest, granted at install and never asked for). One dangerous permission, `CAMERA`, for the QR scanner on Send and Transfer: Android asks when the scanner is first opened, never before, and the app works without it (paste instead); `android.hardware.camera` is declared as not required, so a phone without a camera can install the app. No storage, no location. `check-apk.sh` refuses any other, and the camera to any app but the wallet. |
| Cleartext | Not allowed for HTTP(S). The WebView's own requests go to a proxy address where nothing listens ("What the app connects to"), so none leaves the phone; the Rust side's HTTP requests (the fee rate, and for swaps the Bitcoin and Ethereum servers and the makers; "Swaps" below) go through `ltr-swap`'s client: HTTPS with rustls and the Mozilla roots, no redirect followed. The one exception is the desktop's: a maker the user adds by hand may be plain `http://` on a loopback address. (The peer-to-peer protocol is raw TCP, which this setting does not govern; peers' traffic is the encrypted v2 transport when the peer offers it.) |
| 16 KB pages | Native libraries are linked with `max-page-size=16384` (`src-tauri/.cargo/config.toml`) and stored uncompressed, 16 KB aligned, in the APK. `scripts/check-apk.sh` checks both. Tested on an Android 17 (API 37) 16 KB-page emulator image. |
| WebView | The window has one capability, `main` (`capabilities/main.json`: `local: true`, the window `main` only), with twelve commands: `api`, biometric unlock's four, the network's three, `screen_secure` and the offline signer's three (refused by the Rust side in a release: "Offline signer"). No plugin permission, so the page cannot call the Kotlin plugins directly. CSP `default-src 'self'`, `script-src 'self'`, `connect-src 'self' ipc: http://ipc.localhost`, `frame-src 'none'`, `object-src 'none'`; no remote content, no plugins. WebRTC is taken out of the page ("What the app connects to") and the window may load only the app's own pages ("Navigation"). |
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

The launcher icon is the brand's app icon (`brand/logo/`): an adaptive icon with a monochrome layer for Android 13's
themed icons, and the square and round icons for every density. `brand/tools/export.sh --android` renders them from
the brand's SVGs (run it through `scripts/heavy.sh`), and `apps/mobile/scripts/icons_test.sh` checks the files and that
the plate stays inside the 66 dp safe circle.

### Swap end to end (on the host)

```sh
apps/mobile/scripts/swap-e2e.sh      # builds latarisd, then src-tauri's tests/swap_e2e.rs with --features swap-e2e
```

The test (`tests/swap_e2e.rs`, behind the Cargo feature `swap-e2e`, which only adds the maker kit as a dependency and
which no build or APK enables) starts the app's wallet service with `node::start_with_swaps` on regtest, connected to
two `latarisd` serving filters, with the Esplora shims and the demo maker of the swap harness as its swap settings and
the app's own fee rate (regtest names no wallet service, so 10 units/vB), and makes every call through the app's
`Bridge` as the page does. It sells LTR for BTC twice: the first swap is claimed while the wallet is locked (the swap's
keys stay, the seed's go), the second waits across a restart of the app (the service and light client stopped and
started again on the same files) until the page unlocks the wallet. It needs `bitcoind` (`LTR_BITCOIND`, as
`scripts/swap-e2e.sh`) and takes about 90 s. Run of 2026-12-12 (branch w-android-swaps): passed.

### Release signing (the owner's step)

The release APKs are built by the `release-android` workflow (`.github/workflows/release-android.yml`, docs/RELEASE.md,
"Android") in a job with no secret (every build dependency runs there, unsigned APKs out), and signed with the
project's Android release key in one of two places:

- **On the release machine** (what the project does). The key stays beside the release signing keys and is never
  uploaded. A maintainer downloads the workflow's artifact `lataris-android-unsigned` and runs
  `apps/mobile/scripts/sign-release.sh --unsigned <dir> --out <release dir> --keystore lataris-release.jks
  --store-pass-file <file>`: `zipalign`, `apksigner`, the certificate compared with
  `contrib/android-release-cert.sha256`, `check-apk.sh` in release mode, then `SHA256SUMS.android`. Steps 1 to 3
  below, then step 5; step 4 is not needed.
- **In the GitHub Environment `release`**, when the repository variable `ANDROID_SIGN_IN_ENVIRONMENT` is `true`: a
  second job, in the Environment, runs only `zipalign` and `apksigner` from Google's build-tools archive (SHA-256
  pinned) with the key, then deletes it (review F, M2). All five steps below.

Making and keeping the key is done once:

1. **Make the key** on your own machine (not on a build machine), and choose two long passwords:
   `keytool -genkeypair -v -keystore lataris-release.jks -alias lataris -keyalg EC -groupname secp256r1 -validity 10000`
   (10000 days is about 27 years; Android wants a key that outlives every update). `keytool` asks for the store password,
   then the key password (it may offer to reuse the store's), and the certificate's name fields. A key of this kind
   cannot be replaced later without breaking updates: an APK signed by another key cannot update an installed one, the
   owner would have to ask everyone to uninstall first.
2. **Note its certificate fingerprint** and commit it as `contrib/android-release-cert.sha256` (64 lowercase hex
   digits, no colons), so the workflow and anyone can compare an APK with it:
   `keytool -list -v -keystore lataris-release.jks -alias lataris | sed -n 's/.*SHA256: //p' | tr -d : | tr A-F a-f`.
   The workflow signs nothing until the file holds it, and fails a signature by any other certificate; after a build,
   `apksigner verify --print-certs lataris-<version>-arm64.apk` prints the same digest (the run's summary shows it).
3. **Back it up** before it is used: at least two copies of `lataris-release.jks` on separate offline media (an encrypted
   USB stick, kept apart from the one holding the release signing keys' backup), and the two passwords and the alias on
   paper or in a password manager, not beside the file. A lost keystore cannot be recovered. `keytool -list -keystore
   lataris-release.jks` on the copy proves it opens.
4. **Add the four secrets to the Environment** in GitHub: Settings, Environments, `release` (the Environment of docs/RELEASE.md,
   "The desktop installers' signing secrets", with its required reviewers and `v*` rule), Environment secrets, "Add
   environment secret": **not** the repository's own secrets, which any workflow can read.

   | Secret | Value |
   |---|---|
   | `ANDROID_KEYSTORE_BASE64` | `base64 -w0 lataris-release.jks` (macOS: `base64 -i lataris-release.jks`), one line |
   | `ANDROID_KEYSTORE_PASSWORD` | the store password |
   | `ANDROID_KEY_ALIAS` | `lataris` |
   | `ANDROID_KEY_PASSWORD` | the key password |

   With the GitHub CLI, from the folder holding the file, the values never touch the shell history or a screen
   (zsh or bash; `gh` asks for the value on the terminal):
   `base64 -w0 lataris-release.jks | gh secret set ANDROID_KEYSTORE_BASE64 --env release --repo lataris-network/lataris`, then
   `gh secret set ANDROID_KEYSTORE_PASSWORD --env release --repo lataris-network/lataris` (and the same for the alias and the
   key password). Use passwords without backslashes or line breaks.
   The signing job stops before it writes the key if any of the four is missing, and checks that the keystore opens
   with the alias and store password.
5. **Release**: push the `v<version>` tag. Signing on the release machine: download `lataris-android-unsigned` and
   run `sign-release.sh` (above), which writes `lataris-<version>-arm64.apk`, `lataris-<version>-x86_64.apk` and
   `SHA256SUMS.android`. Signing in the Environment: its reviewers approve the signing job; once its APKs pass
   `check-apk.sh` in release mode, the run writes the same three files as the artifact `lataris-android`.
   Add them to the release directory, sign `SHA256SUMS.android` with the release keys, and `scripts/publish_release.sh`
   puts them on the release (docs/RELEASE.md, "Signing"). The website's download page links to
   `releases/download/v<version>/lataris-<version>-arm64.apk`.

On your own machine, `scripts/heavy.sh apps/mobile/scripts/build-apk.sh` signs with `apps/mobile/src-tauri/gen/android/keystore.properties`
(git-ignored: `storeFile=/abs/path/lataris-release.jks`, `storePassword=…`, `keyAlias=lataris`, `keyPassword=…`), and
`build-apk.sh --unsigned` leaves the APKs unsigned, as the workflow's build job does. A build signed on a machine is for
testing; the release is the workflow's. For Google Play, build an `.aab` (`tauri android build --aab`) and enrol in Play App Signing; Play is not used
today.

Publishing the certificate's SHA-256 beside the release lets a user check an APK offline:
`apksigner verify --print-certs lataris-<version>-arm64.apk` must show the digest from step 2.

## Smoke test on an emulator

`apps/mobile/scripts/smoke.mjs` is one heavy job (`scripts/heavy.sh node apps/mobile/scripts/smoke.mjs`; it needs the APK
of `build-apk.sh --smoke`, the release code's APK (`build-apk.sh`, or `build-apk.sh --debug-sign` without the release key),
node binaries in `target/debug`, and an AVD it creates itself):

1. two regtest `latarisd` (`--blockfilterindex`, loopback P2P ports 38601 and 38602) and a regtest `ltr-walletd` (the
   "other side": a full-node wallet);
2. a headless x86_64 emulator on the android-37.0 16 KB-page image (2.25 GB RAM, what the 13 GB build machine can give
   beside the nodes; `LATARIS_EMU_MEMORY=<MB>` gives it more, and the rehearsal on GitHub gives it 4 GB), run by PID and
   stopped by PID;
3. the **smoke build** of the app: Cargo feature `smoke` and `LATARIS_SMOKE=1`, built with
   `LATARIS_SMOKE_PEER=10.0.2.2:38601,10.0.2.2:38602` (10.0.2.2 is the emulator's name for the host's loopback). With
   both nodes the light client has two filter peers in two network groups and scans cross-checked filters (filter mode,
   [LIGHT.md](LIGHT.md)); the run logs the mode it ended in and checks nothing about it. `smoke.mjs --one-node` starts
   the first node only: the app then has one filter peer and can only scan whole blocks (block mode), which the run
   checks in the app's log ("scan mode changed … to=Blocks"). The override exists only with the `smoke` feature (`node.rs`, `Target::for_build`); `check-apk.sh`
   fails a release APK that contains the marker string `LATARIS-SMOKE-OVERRIDE`. The same feature turns on the
   WebView debugging port the test drives the page with, and keeps `FLAG_SECURE` off (`allows_screenshots`);
   `LATARIS_SMOKE=1` adds only the local-network permission, which `check-apk.sh` refuses in a release;
4. the flow: no listening socket (`/proc/net/tcp`) -> the app logs that it installed the RandomX-LTR engine, and in which
   mode -> the biometric plugin answers through the app's command (the AVD
   has the simulated sensor, `hw.fingerprint=yes`, and no print enrolled: `sensor` is `none_enrolled`, nothing is offered,
   and Settings has no biometric section) -> create a wallet (words, quiz) -> coins mined to it -> seen at 1
   confirmation -> confirmed at 3 -> spendable -> sent back to the other wallet, which receives them -> the app leaves the screen (screen off): its RandomX cache is given back, and back on the screen
   the next block's header is checked with a new one (on this image a framework restart makes it "not checked", below) -> restart of the
   app (the wallet is still there) -> the release build (no debugging port: read and tapped through uiautomator):
   `FLAG_SECURE` off on its first screen (Welcome), on once the restore screen, where recovery words are typed, is
   drawn, and off again after back -> the offline signer phase (below) -> uninstall.

   **The offline signer phase** (`offlineSignerPhase()`; in the two-node run only: `--one-node` and `--no-signer` leave it out,
   `--only-signer` runs it alone, after the nodes and the emulator). It starts from a fresh install of the smoke build, and
   a failure names the step it is in:
   - A new install is an ordinary wallet until the mode is chosen ([Offline signer](#offline-signer)), so its light client
     connects first: the run looks for it in both nodes' peer lists (`getpeerinfo`, user agent `/lataris-light`) and in the
     app's sockets, then chooses the offline signer on the first screen (no password asked while there is no wallet) and
     waits for those connections to end.
   - From then on, until the way back online, both nodes' peers are polled once a second: a light client, or a peer that
     was not there and is not a node, fails the phase; and the app's own sockets (TCP and UDP, IPv4 and IPv6, from
     `/proc/net/*` by the app's uid) must be none at the end of each step and for eight seconds after the refused changes of mode. A
     reading of none counts only because both ways of looking are seen to work once the app is online (its light client
     at a node; its sockets). Settings' Connection must say "Not running", and its Mode "Offline signer".
   - A wallet is created in the mode, and "Show the export" asks the password. The page's own Pause and "Next frame" buttons
     step through the animated code, and each frame's drawing (the SVG's path of dark modules, `qr.tsx`) is drawn as pixels
     with a quiet zone and read by the page's own decoder (`qrdecode.ts`, ZXing) in `qrframes.mjs` (tested by
     `qrframes.test.mjs` on frames of the export's size). No hook was added to the app or the page for this. If the decoder
     cannot be loaded or reads no frame, the phase says so, goes on to the change of mode and reports the exchange as not
     checked.
   - A second `ltr-walletd` on the host (the computer) reads the frames (`decodewatchframes`: regtest, the keys and ranges
     the phone shows, the same first address), makes the watch-only wallet (`createwatchonly`), gets a coinbase at the
     phone's first address from the regtest miner, 101 blocks to mature it, and builds an unsigned payment of 1.5 LTR to a
     new address of the other side (`createpslt`, `encodepsltframes`).
   - The payment's frames go to the phone through the page's paste field, from the middle and the first twice, as a camera
     might read them. The review must show the destination address, the amount, the fee as the host reads it and the change
     as the wallet's own; a wrong password is refused with nothing signed and the wallet locked; the right one signs and
     locks the wallet again. The signed code is taken off the screen the same way (`LTRP/` frames), the host finalises and
     sends it (`decodepsltframes`, `finalizepslt`), the node takes it into its mempool, a block is mined, the host's
     watch-only wallet shows it confirmed and the other side's wallet has received the 1.5 LTR.
   - In Settings, going online: the page's button stays off without a password; the app's own command
     (`__LATARIS_SIGNER__.choose` with the confirmation and no password, as a script in the page could send it) answers
     `password_refused`; a wrong password typed in the page is refused and the app stays a signer. With the right password
     the app goes online, its light client connects to the regtest node (the node's peer list, Settings' Connection), and
     once the wallet has caught up its balance is that of the host's watch-only wallet of the same keys.

   The phase ends with what it did not check, printed as `NOT CHECKED`: the camera reading the animated code (the host reads
   the page's drawing, not a picture of a screen, and the emulated camera shows no code), biometric unlock before a
   signature (no print is enrolled), flight mode (the emulator's network stays up; the phase counts peers and sockets
   instead), a real device, the refusals of a forged change label and of a fee over the limit on the phone, and going online
   with a wallet on the other network too (those two are tested on the host only). The phase was written without a run: its
   first is the rehearsal's (`only=wallet-smoke`).

Screenshots come from the emulator console (`adb emu screenrecord screenshot`), not `adb screencap`: on the android-37.0
image (r7) the guest's buffer mapper aborts on a CPU read of the screen (`hasReadColorBufferDma`). The same abort takes
surfaceflinger down, and the framework with it, whenever the gesture navigation bar samples the screen: once as the
screen comes on during the boot, and again a few seconds after the boot completes. The three-button bar does not
sample, so the test chooses it as soon as the overlay service takes the command, before the screen comes on: the
framework that boots is then the one the test runs on (and the boot is about 10 s shorter). It reads its setup back
(the bar, no animations, the unused apps off) and goes on only when the framework has finished booting and has kept
its processes for 25 s; `sys.boot_completed` does not say that, since it stays 1 through a framework restart, so the
test asks for user 0's state (`am get-started-user-state 0`). The emulator package was updated to 37.3.10 for this
(36.5.10 crashed the same way).

When a run fails the test prints what the device says, each command with a time limit: whether the framework and the
app run, the memory, why Android recorded that the app ended (`dumpsys activity exit-info`), the low-memory killer's
last kills, the app's and its WebView's last lines, crashes, the kernel's kills, and memory by importance. A page whose
debugging socket closes (the app or its WebView is gone) ends the wait at once.

Last clean run (one heavy job, from a fresh AVD): 2026-12-12, branch w2-android-rx, exit 0, every check passed but one
that this image cannot make (below). That run was before swaps were turned on; the smoke test runs no swap (see "Swaps":
they are tested on the host).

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

## Swaps

The app runs swaps as the desktop does ([SWAPS.md](SWAPS.md)): the wallet service's own swap runtime
(`Service::attach_swaps`), stepped on its `wallet-swaps` thread, its methods reached through the bridge like every
other call, and the Swap tab shown where `getswapinfo` says swaps are available. What is the app's own is in
`src/swaps.rs`:

- **Sources: the desktop app's, per network.** On **main**, Bitcoin is read from two Bitcoin main-network Esplora
  servers of independent operators (`https://mempool.space/api`, `https://blockstream.info/api`) and Ethereum, for the
  ETH and USDC pairs, from three Ethereum main-network JSON-RPC operators (`https://ethereum-rpc.publicnode.com`,
  `https://mainnet.gateway.tenderly.co`, `https://eth.drpc.org`). On the **testnet**, two signet Esplora servers
  (`https://mempool.space/signet/api`, `https://blockstream.info/signet/api`) and three Sepolia operators
  (`https://ethereum-sepolia-rpc.publicnode.com`, `https://sepolia.gateway.tenderly.co`, `https://1rpc.io/sepolia`). The
  `SwapLock` deployment is the one the release pins on each network (`ltr_swap::eth::release`): **none is pinned on
  main yet, so the Ethereum pairs show as not open there**, as on the desktop; new swaps are closed on main for every pair (docs/SWAPS.md), while swaps already started finish, refund and can be swept. Regtest
  has none. A test compares each of the four lists with the desktop's `config.rs`, so the two apps cannot drift apart.
  The app has no Settings screen for them: a change comes with a release. The user's Ethereum address is asked on the
  Swap screen when an Ethereum-pair swap starts, as on the desktop.
- **Fee rates** (security review C, L9). The light client sees no mempool, and at the relay floor a swap's lock, claim
  and refund could not outbid congestion before their deadlines; a refund stuck past the maker's timeout would let the
  maker take both sides. So the light client's fee rate is the wallet service's (`ltr-light`'s `fees`,
  [LIGHT.md](LIGHT.md), "Fee rates"): `GET /fees` of the service the network's browser wallet uses, read over HTTPS: `https://wallet.lataris.com/api/wallet/v1`
  on main and `https://testnet-wallet.lataris.com/api/wallet/v1` on the testnet (the deploy kit's `WALLET_HOST`,
  `contrib/deploy/README.md`; a test checks both names against it). The answer is kept for a minute, never below the relay floor and never above the wallet's own cap of
  100 units/vB; while it does not answer, ten times the floor (10 units/vB) with a warning in the log. With it the
  runtime is built with `lataris_fee_estimates` on. The same rate prices the app's ordinary payments.
- **Keys and the lock**: the wallet service's rules. While the wallet is unlocked the runtime holds every swap key;
  when it locks (the page's lock, the end of the 5-minute unlock, a sign-out) it keeps only the keys of open swaps, so
  they still claim and refund; starting a swap needs an unlock made in the page's session (biometric unlock is made
  there too).
- **Restarts.** When Android ends the app's process, the swaps stop with it, and the chains keep what was sent. At the
  next start the runtime has no swap key until the wallet is unlocked: open swaps wait for that unlock, and only what
  their records already hold goes out meanwhile, the pre-signed Bitcoin refunds. Android may also freeze the process in
  the background (see "Open points"): a swap's timeouts are hours long, but a swap is best left with the app open.
- **What it asks, and when.** The fee rate is asked when the wallet prices a payment or a swap step, at most once a
  minute; the request carries no key, address or transaction. The Bitcoin and Ethereum servers and the makers are asked
  as on the desktop: only for open swaps, a quote or a start, or a restore from the recovery words (SWAPS.md, "When a
  Bitcoin server is asked").

**Tested on the host, not on the emulator.** The mobile crate's tests check the sources and the fee rate's source of each
network and the enabled runtime on main and the testnet (`swaps::tests`, `node::tests`). A swap end to end runs the app's own `node::start_with` and `Bridge`
against the swap end-to-end harness (a `bitcoind -regtest` through two Esplora shims, two regtest `latarisd` and the
demo maker on loopback; `apps/mobile/scripts/swap-e2e.sh`, below). It is not an emulator step: a swap needs `bitcoind`, the
shims and the maker beside the two regtest nodes and the emulator, which does not fit this machine's memory (the smoke
run alone leaves 1.5 GB free), and the app's HTTP client reaches plain HTTP only on its own loopback.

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

**Not in `check.yml`, in the rehearsal**: the emulator smoke test. It needs the main workspace's debug binaries, a second app
build and a KVM emulator with a 16 KB-page system image, which does not fit the job's budget. `rehearsal.yml`'s
`android-smoke` job runs it (weekly, on `v*` tags, by hand; [TESTING.md](TESTING.md)): the udev rule GitHub documents
opens `/dev/kvm`, the SDK is the `android` job's pins plus the `emulator` and `platform-tools` packages and the image
`system-images;android-37.0;google_apis_ps16k;x86_64` (the emulator and platform-tools are the current ones, checked
by `sdkmanager` against Google's index), the debug builds of `latarisd` and `ltr-walletd` are built, then the
debug-signed and the smoke x86_64 APKs (`LATARIS_ONLY_X86_64=1`), `check-apk.sh` runs on both, and `smoke.mjs` runs as
it does locally, with 4 GB for the emulator (`LATARIS_EMU_MEMORY=4096`; the runner has 16 GB). A run that fails is
tried once more, from a fresh emulator, with a warning on the job; the logs and screenshots of both attempts are kept
as the `android-smoke` artifact when the job fails, and also when only the first attempt did (120 minutes at most for
the job, since the offline signer phase). On hosted runners the image's
framework restarted right after the boot, before the three-button bar was chosen (it was chosen after
`sys.boot_completed` then); one run in three ended with the app gone 10 s after its start. Locally it is still one
heavy job and needs about 7 GB free (the memory watchdog stopped it at 1.4 GB free on a 13 GB desktop that also ran a
browser).

**Release builds**: `release-android.yml` first runs the release check of main's pinned seeds (`cargo test -p ltr-light
--test main_network -- --ignored main_pins_at_least_one_seed`, which fails if `MAIN_PINNED_SEEDS` in
`crates/ltr-light/src/pins.rs` is empty: an app that pins no seed authenticates no node on main, [LIGHT.md](LIGHT.md),
"Who it trusts"; a local release build should run it too), then builds unsigned APKs in a job without secrets (`build-apk.sh --unsigned`), signs
them in a job of the `release` Environment that runs only `zipalign -P 16` and `apksigner` (build-tools 36.0.0 from Google's
archive, SHA-256 pinned) with the key from the Environment's secrets, deleted afterwards, checks each signature's
certificate against `contrib/android-release-cert.sha256` and writes `SHA256SUMS.android` for `lataris-<version>-arm64.apk`
and `-x86_64.apk`; a third job runs `check-apk.sh` in release mode on the signed APKs; `publish_release.sh` attaches them
(docs/RELEASE.md, "Android").

## Lataris Miner (`apps/miner`)

A second Android app, "Lataris Miner" (`org.lataris.miner`), that mines Lataris on a phone. It has **no wallet and no
keys**: the user pastes the address that rewards are paid to (`lt1...` on main, `tlt1...` on the testnet), and the app
mines solo to it. The mining core is the crate `ltr-light-miner` ([LIGHT.md](LIGHT.md)): the light client follows the
chain by its headers, the work is built from that header chain, RandomX-LTR runs on the phone's CPU, and a found block
is sent to the connected full nodes. The app is its own Tauri 2 project and Cargo workspace, built like the wallet
("Build" above); its screens are `apps/miner/src` (React on `@ltr/ui-kit`, in 13 languages).

**Why a separate app.** The stores' rules do not allow mining on the device (Google Play's policy on cryptocurrency
mining, Apple's App Store rule 3.1.5(b)), so the wallet, which belongs in the stores, cannot carry a miner, and the
miner is not offered there. It is distributed as an APK only, from the GitHub release and the website, signed with the
same release key as the wallet. Keeping them apart also keeps the wallet's permission list as short as it is: the
foreground service, the wake lock and the notification belong to the miner alone, and `check-apk.sh` refuses them in
the wallet (and the wallet's biometric permissions in the miner).

```
Lataris Miner (two processes, one app)
 ├─ the window's process "org.lataris.miner"   owns nothing but the page; ends when the app is closed
 │    ├─ webview "main"   apps/miner/src, embedded (local origin), no network of its own
 │    │                    └─ IPC: miner_status / miner_start / miner_stop / miner_save_settings / miner_open_block /
 │    │                            miner_background
 │    ├─ Kotlin           MinerPlugin.kt (the private connection to the miner, start and stop of the service,
 │    │                   Android's question about background use, the explorer link)
 │    └─ Rust             lib.rs (the commands: each one a request over the connection), device.rs
 │                              │  Messenger, bindService to MinerLink (exported="false": this app only)
 └─ the miner's process "org.lataris.miner:miner"   owns the miner, its state and the settings file
      ├─ Kotlin           MiningService.kt (the foreground service, sticky; its rules, MiningRules.kt; its restarts,
      │                   ResumeRules.kt), MinerLink.kt (the connection's other end), BootReceiver.kt (boot, update),
      │                   PhoneFacts.kt (what the phone is), NativeMiner.kt (the library)
      └─ Rust (src-tauri/src, the same library, Tauri never started here)
           ├─ native.rs      the JNI functions: init over the data folder, the connection's requests (JSON),
           │                 start, stop, pause, state, hash rate
           ├─ link.rs        the requests (status, refresh, want, unwant, attend, stop_core, save, facts)
           ├─ controller.rs  what the page sees (Snapshot), the settings, the core's life
           ├─ adapter.rs     the one place that knows ltr-light-miner (its Config, Status and Found)
           └─ settings.rs, device.rs   the saved settings and the limits of this phone
```

**Two processes.** `MiningService`, `MinerLink` and `BootReceiver` run in `android:process=":miner"`, so closing the
app (Tauri ends the window's process when its window is closed) or Android ending the window's process never touches
the miner. Its controller is created without Tauri by `native::init`, over `Context.getDataDir()`: the folder Tauri's
`app_data_dir()` gives on Android (tauri 2.13, `src/path/android.rs` and `PathPlugin.kt`'s `getDataDir`; no
`appDirectoriesOverride` in `tauri.conf.json`), so the settings of earlier versions are the ones read
(`tests/native_init.rs`). Loading the library starts nothing: it has no `JNI_OnLoad`, and Tauri and the WebView start
only when the window's activity calls them. **One owner per thing**: the miner's process owns the core, its state and
`settings.json`, which only its one controller writes (every change, the page's and the service's, under the
controller's lock, the file written whole and renamed, so no change is lost); the window asks it for the snapshot and
sends start, stop and the settings as requests over the private connection (`link.rs`, a Messenger bound with
`BIND_AUTO_CREATE`, answers checked to come from the app's own uid). While the miner's process cannot be reached the
page shows the saved settings, read and never written, and "stopped" (or "starting" when mining is on). A separate
process rather than a sticky restart of the one process: on Android 12 and newer a service restarted from the
background may be refused the foreground (below), and closing the app would end the miner every time.

**The service.** Mining runs in a foreground service (`foregroundServiceType="specialUse"`: `dataSync` has a six-hour
limit on Android 15, and an APK that is not in a store needs no store justification), with an ongoing notification that
shows the state and the hash rate and carries a Stop action, so it goes on with the screen off. A partial wake lock is
held only while the miner is starting (bounded, below), reading headers or hashing, and the phone does not hold it (10 minutes, renewed
every 5 seconds; released at once when the phone holds the miner, when it is stopped, and when the core fails). A core
that fails for good ends the service too: the page keeps the reason, mining is turned off, and one plain notification
(not ongoing, so it can be swiped away) says so. The notification goes with the service, and each run of the service has a
number, so an old service that ends late after a quick Stop then Start stops nothing of the new run. The service owns
the miner: starting it is slow, so it happens on a thread of its own. Permissions: `INTERNET`, `FOREGROUND_SERVICE`,
`FOREGROUND_SERVICE_SPECIAL_USE`, `WAKE_LOCK`, `POST_NOTIFICATIONS` (asked once, when mining is first started; without it,
or with the app's notification channel turned off, mining runs only while the app is open: the service looks every 5 s
and, once the window has not asked for 15 s, stops mining until the app is opened, mining staying on, so it is never out
of sight; the page says so), `RECEIVE_BOOT_COMPLETED` (the boot receiver) and
`REQUEST_IGNORE_BATTERY_OPTIMIZATIONS` (Settings, "Allow background use"; offered, never required).

**Until Stop** (`ResumeRules.kt`, unit-tested). The person presses Start once; mining then goes on until they press
Stop, in the page or in the notification, and it is never hidden: whenever the service runs, its ongoing notification
with the state, the hash rate and Stop is there. It goes on:

| After | How it comes back |
|---|---|
| the app is closed from the recent apps list | nothing to do: the miner's process is not the window's |
| Android ends the miner's process | the service is `START_STICKY`: Android starts it again with a null intent |
| a reboot | `BootReceiver` (`BOOT_COMPLETED`, sent once the phone has been unlocked: the app's files are in credential-encrypted storage) starts the service |
| an update of the app | `BootReceiver` (`MY_PACKAGE_REPLACED`), the same |
| a refusal by Android, a Force stop in the phone's settings, or an unattended return not allowed (below) | the app, when opened, starts the service again if mining is on (a Force stop ends everything, the boot receiver too, until the app is opened) |

The three unattended returns (a null intent, a boot, an update) happen only if mining is on, **and** the person pressed
Start or opened the app in this version (`resume_allowed` in the settings, default false: 0.1.1 left `mining_on` true
when the app was swiped away and promised that nothing starts by itself, so an update over its settings starts nothing
until the app is opened), **and** notifications can be seen (otherwise nothing of the mining would be visible; the
page then says that mining does not continue by itself after a restart without notifications). Otherwise the service
ends at once and the app, when opened, starts it (the opening is the person's own). Stop is saved at once
(`mining_on` and `resume_allowed` false), so none of these brings it back, after a reboot neither. The notification's
Stop turns mining off in the miner's process before anything else, whichever service run is mining. The page's Stop
goes over the private connection, and if that fails, to the service itself (`ACTION_STOP`); the page shows it as done
only once the miner or the settings file says mining is off, and otherwise says it could not be confirmed. The receiver is
`exported="false"`: both broadcasts come from the system itself, which may deliver to a component that is not
exported (AOSP `ActivityManager.checkComponentPermission`, "Root, system server get to do everything"). Starting a
foreground service from these broadcasts is an exemption from Android 12's rule against starting one from the
background ("Restrictions on starting a foreground service from the background", developer.android.com); Android 15
forbids `BOOT_COMPLETED` receivers to start the types dataSync, camera, mediaPlayback, phoneCall, mediaProjection and
microphone, not `specialUse`, and Android 16 and 17 add none (developer.android.com, "Changes to foreground services",
read 2026-12-17). Should Android refuse a start all the same (a sticky restart from the background has no exemption of
its own on paper; AOSP keeps the service's earlier permission across the restart, and the emulator test checks it on
Android 17), nothing crashes: a plain notification says that mining could not continue in the background and opens
the app, and mining stays on. "Allow background use" in Settings shows whether Android's battery optimisation limits
the app and opens Android's own question (`ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS`); an app outside battery
optimisation is itself an exemption. The hint also says that some phone makers (Xiaomi, Huawei, Samsung and others)
have a switch of their own for background activity or automatic start, which no app can set. **Crashes**: a core that
fails for good still ends the service and turns mining off. A process that ends under the miner (a crash, or Android)
is the case for coming back, without a tight loop: a run whose process ended within two minutes of its miner's start
is a quick end; quick ends in a row wait 0, 15, 60 and 300 s before the miner starts again (on top of Android's own
restart delay; the wake lock is held during the pause while the phone lets the miner go, so deep sleep does not stretch
it), and the fifth gives up: mining off, and the page (also with notifications off) and a notification say why. Only
crashes of ours count: from Android 11 the service asks Android why the last process ended
(`ActivityManager.getHistoricalProcessExitReasons`), and an end by the system or the person (low memory, a kill, a
maker's task killer, an update, a changed permission) counts for nothing. A run that lasted longer ends the streak, and
the person's Start or an opening of the app begins afresh.

**Waiting is waiting** (`MiningRules.CoreGate`, unit-tested). The core runs only while nothing holds the phone. A
reason to wait pauses it at once (no hashing) and ends it after 30 s of not charging or battery saver, 5 minutes of
heat (at once with the screen off), under a wake lock held until that moment and a look posted for it, so deep sleep
does not stretch it, so a waiting miner neither follows the network nor checks headers with RandomX, after a boot neither; the
notification and the page still say why it waits, and mining stays on. When the reason is gone the core starts again
once nothing has held the phone for 15 s (a loose charger only pauses and resumes it); the first look of a run starts
it at once. While the core keeps "starting" (no network, or no node answers) the wake lock is held 3 minutes, then one
minute every 15, and the core goes on trying meanwhile.

**A wrong clock.** The core compares the phone's clock with the peers' median and, from 100 minutes of difference, hashes
nothing (blocks it found would be refused as too far in the future, or the chain's newest headers refused as too far
behind). The page and the notification say "Waiting: the phone's clock is wrong", ahead or behind by about how much, and
to turn on automatic date and time; the service holds no wake lock meanwhile (native state 6), and mining goes on by
itself once the clock is right.

**When it mines** (`MiningRules.kt`, unit-tested; priority in this order):

| It waits | When |
|---|---|
| Hot | the thermal status is moderate or worse (Android 10 and newer), or the battery is at 40.0 C or more; it goes on when both have cooled (below 38.0 C) |
| Battery saver | the phone's power-saving mode is on |
| Not charging | "Mine only while charging" is on (the default) and the phone is not charging |

It resumes by itself when the reason is gone. Threads: 1 up to the phone's fast cores (those whose maximum frequency is at
least 65 % of the fastest; half the cores if the phone does not say), 2 by default. **Fast mode** (the 2 GiB dataset,
several times the hash rate) is offered only on a phone with at least 7 GiB of memory (what a phone sold as 8 GB
reports) and is off by default; the light mode needs 256 MiB. Once started it goes on until Stop ("Until Stop" above):
the Settings text says so in the 13 languages ("Once you start it, it keeps mining until you press Stop, in the app or
in the notification: also after you close the app from the recent apps list, after the phone restarts (once it has been
unlocked) and after the app is updated. Stop keeps it off, also after a restart."), and that a Force stop in the phone's
settings stops it until the app is opened.

**The screen** is one page and Settings. The page shows the state (and why it waits), the phone's hash rate, the
network's, the expected time to a block (the network finds one a minute: expected time = 60 s over the phone's share,
said as "about N minutes, hours or days"), the blocks found with a link to the explorer (`explorer.lataris.com/block/<hash>`,
`testnet-explorer.lataris.com` on the testnet; the app's own command checks the hash and the Kotlin side opens only those
two addresses), while the next block is within the launch period "Blocks up to 4,320 pay no reward. Rewards start at
block 4,321, in about ...", always that a reward can be spent 1,000 blocks after its block (100 on the testnet), and
an honest line that a phone rarely finds a block when the network is large. The connected peers are labelled "Network
nodes connected", with a hint that they are the Lataris nodes the phone talks to and not the number of the person's
devices. Settings: the payout address (checked by the core when it starts, and at once by the app), the network (Main,
or Testnet), threads, charging only, fast mode, background use and the language. There is no QR scanner (it needs the camera permission, which the miner does without).

**Limits.** A phone hashes tens of hashes a second per thread in light mode: on a network of any size it will rarely, if
ever, find a block, and the page says so. Heat and battery wear are the user's to weigh; the defaults (charging only, two
threads, a stop at 40 C) are the cautious ones. The notification's words follow the phone's language; the page's follow its
own choice (Settings), and both come from the same catalogues (`apps/miner/src/i18n`, `android.test.ts` keeps the
`res/values-*/strings.xml` in step). The rules for charging and heat are exercised on the emulator by the smoke test (`dumpsys battery`), and not yet on a phone.

**Checks.** `apps/miner/scripts/icons_test.sh` (the launcher icon is the mark on the key-tag red tile of the miner tone,
`brand/tools/make_marks.py`, so that a phone with both apps shows two different icons; `brand/tools/export.sh --android`
writes both apps' icons), the host tests of `src-tauri`, the JUnit tests of the service's rules, `vitest` for the page
and the 13 catalogues, `scripts/check-apk.sh` on its APKs, and `apps/miner/scripts/smoke.mjs`, the emulator test: a
regtest node, the smoke build (`build-apk.sh --smoke 10.0.2.2:38701`, the same test-only Cargo feature `smoke` and the same
marker `LATARIS-SMOKE-OVERRIDE` as the wallet's; never in the release UI), and the page driven through the payout address,
Start on the battery (the first Start asks for the notification, the test taps "Allow" on the system dialog, and the page
must not call notifications off afterwards; the service waits for the charger and holds no wake lock), Stop, then Start on
the charger, which must mine (a pause of the earlier run must not stick); then the foreground service, wake lock and
notification, the blocks the node accepted paying that address, the rules for charging and heat (`dumpsys battery`), a
quick Stop then Start that must go on mining after the old service has ended, and Stop; then mining in the background:
Start, the app swiped away (its task removed, as the recents screen does), and the service, its notification and the
node's accepted blocks must go on with no window; the miner's process killed by PID with no window, and Android must
start it again as a foreground service that mines; the app updated in place (`install -r`, `MY_PACKAGE_REPLACED`) and
the emulator rebooted (`BOOT_COMPLETED`), and it must mine again without being opened; the app opened again, and the page
must show the running miner, with one miner process and one service; the miner's process killed with the window open,
and it must come back with the page following; Stop, a reboot, and it must stay off; 0.1.1's settings file (`mining_on`
true, without `resume_allowed`) and an update over it, and nothing may start until the app is opened; off the charger
(the emulator's own battery, `adb emu power`) and a reboot, and the service must wait with no core (no core start in
the log, under 3 s of CPU in a minute), then mine once the charger is connected; the notification's own Stop (tapped in
the shade); notifications taken back and a reboot, and nothing may mine until the app is opened, whose page must say
why. Each run mines two minutes before
the test ends it, so no quick end is counted. This image restarts its whole framework when an activity's task is
removed: if the swipe does that, the test reports "not checked" for the miner outliving the swipe itself (every app's
process ends with such a restart) and requires it to come back by itself. It runs in `rehearsal.yml` (where the earlier
version of the test passed); by hand with `only` set to `miner-smoke` (Actions, "rehearsal", Run workflow) it skips the
other jobs. `check.yml`'s `android` job builds
both apps (clippy, tests, the APKs debug-signed, the JUnit tests); `rehearsal.yml`'s `miner-smoke` job runs the emulator
test beside the wallet's (weekly, on `v*` tags, by hand; by hand it can run alone, see above). `release-android.yml` builds the miner's unsigned APKs after the
wallet's in the same build job, and the sign and check jobs treat the four APKs alike; the file names are
`lataris-miner-VERSION-arm64.apk` and `lataris-miner-VERSION-x86_64.apk`, and `SHA256SUMS.android` lists all four
([RELEASE.md](RELEASE.md), "Android"). `apps/mobile/scripts/sign-release.sh` signs the miner's unsigned APKs with the
wallet's when they are in the directory.

## Open points

- **Pinned seeds**: main and the testnet each pin one seed server (`crates/ltr-light/src/pins.rs`), and it is the only
  seed: every seed name and the fixed seed are that machine. While it is down or cannot prove its identity the app shows
  "Not verified" (and uses it unauthenticated if it answers at all); a seed added later is authenticated only by a
  release that pins its fingerprint. Its identity keys are in the deploy kit's backups (contrib/deploy/README.md,
  "Backups"). APKs built before pinned seeds existed authenticate no node and show neither the state nor the nodes.
- **Release key**: until the owner makes it and adds the four secrets ("Release signing"), the release workflow refuses to build and only debug-signed test builds exist (`--debug-sign`). Google Play needs an `.aab` and an account.
- **Per-screen `FLAG_SECURE`**: built (see "Security"); the release build's switch is checked by the emulator test, which
  has not run it yet (it first runs on the next release tag).
- **RandomX on a phone**: measured on the x86_64 emulator only; an arm64 phone's JIT (secure mode under its SELinux
  policy) and timings are estimates (see "Proof of work"). Giving the cache back in the background is tested on the host
  only: the emulator image restarts its framework whenever the app leaves the screen. A WebView renderer killed for memory ends the app
  (`onRenderProcessGone` is not handled); with RandomX's 256 MiB that is likelier on 2 GB phones.
- **Biometric unlock on a device**: the rules, the steps and the plugin's own rules are unit-tested and the APKs build
  and pass `check-apk.sh`, but the prompt and the Keystore key have not run on a device: no phone with a sensor was at
  hand, and the emulator image cannot enrol a fingerprint (see "Biometric unlock").
- **Offline signer on a device**: the mode, its absence of sockets and the whole exchange with a computer are tested on
  the host (see "Offline signer"), and the emulator's smoke test has a phase for the page's side of it (written, not yet
  run); the camera reading the frames, biometric unlock before a signature and flight mode have not run on a phone or
  the emulator. The app keeps the `INTERNET` permission in this mode; a build without it
  would be a separate app.
- **Swaps on a device**: run on the host against regtest (see "Swaps"), not yet on a phone or the emulator against the
  testnet's servers.
- **Background**: the light client runs while the app's process lives; Android may freeze it in the background. The wallet
  catches up on return (headers and filters are fetched from where it stopped). There is no foreground service and no
  notification of an incoming payment when the app is closed.
- **First sync**: a restored wallet scans from genesis; a birth height would shorten a restore. With nodes that serve
  filters in two networks it scans filters; with fewer (on main at launch, the seed alone) it reads every block whole
  (block mode, [LIGHT.md](LIGHT.md)): about 175 kB on main today, but 1.44 GB for each day of 1 MB blocks. After a
  restart of the app the scan normally starts at the wallet's next height, so only the blocks since its last sync are
  read again; while a swap is open (or a swap restore is pending) the swap's index reads again from ten blocks below
  the wallet's birth, and the scan then reads from there once; and a start reads from the first block only when the
  scan has already gone past the wallet's next height before the wallet gives it. Creating a wallet never waits for the network: its birth height is the light client's last scanned height
  that filters in two networks or the scan checkpoint back (in block mode on main at most block 640), or 0 while
  nothing is scanned yet, which only makes the wallet scan more. Without an authenticated seed the app trusts whatever
  node it reaches for everything above block 640, a heavier chain forking below it makes the wallet roll back to the
  fork, and the app cannot tell how many nodes it really reaches ([LIGHT.md](LIGHT.md), "Who it trusts"): it then shows
  "Not verified", and no payment it shows as "Not yet verified" is final; check anything of value on the block explorer
  or a full node. With an authenticated seed the app trusts that seed's operator instead.
- **Session**: the bridge signs in again when walletd's 12-hour session ends; the page never shows its "paste a login link"
  screen in the app.
