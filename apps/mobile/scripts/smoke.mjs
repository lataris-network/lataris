#!/usr/bin/env node
// The emulator smoke test of the Android app (docs/ANDROID.md, "Smoke test on an emulator").
//
//   scripts/heavy.sh node apps/mobile/scripts/smoke.mjs --apk <smoke apk> [--out <dir>] [--bin <dir>] [--one-node]
//                                                        [--no-signer | --only-signer]
//
// One heavy job: it starts two regtest `latarisd` (with --blockfilterindex) and a regtest `ltr-walletd` (the
// other side), a headless x86_64 emulator (android-37, 16 KB pages, 2.25 GB or LATARIS_EMU_MEMORY), installs the SMOKE build of the
// app (built with scripts/build-apk.sh --smoke 10.0.2.2:<p2p1>,10.0.2.2:<p2p2>: it connects to those two
// nodes only), and drives the app's page over the WebView's debugging port:
//
//   create a wallet (words, quiz) -> coins mined to it on regtest -> seen at 1 confirmation -> confirmed at 3
//   -> mature -> sent back to the other wallet, which receives them -> the app in the background gives its RandomX
//   cache back and checks the next block's header after it returns -> restart -> screenshots -> the release build:
//   FLAG_SECURE off on an ordinary screen, on while recovery words are typed -> the offline signer phase (below) ->
//   uninstall.
//
// The offline signer phase (docs/ANDROID.md, "Offline signer"; offlineSignerPhase() below): a fresh install of the smoke
// build, the offline signer chosen on the first screen, a wallet made in it, and from then on no peer of the regtest
// nodes and no socket of the app; the watch-only export read off the screen (the page's SVG drawing of each frame, read
// by the page's own decoder, qrframes.mjs), made a watch-only wallet by a second ltr-walletd on the host, which gets a
// coinbase, builds a payment and hands it to the phone by the page's paste field; the phone's review, a wrong and the
// right password, the signed payment read off the screen the same way, finalised and sent by the host, mined, received;
// then, in Settings, the way back online refused without a password and with a wrong one, and allowed with the right
// one: the light client connects and the wallet's balance is the host's. It runs in the two-node run only (--one-node
// skips it); --no-signer skips it, --only-signer runs it alone (nodes, emulator, the phase, uninstall).
//
// The light client's scan (docs/LIGHT.md): with both nodes up it has two filter peers in two network groups (one
// address, two ports), so it scans from cross-checked filters (filter mode); the log says which mode it ended in, and
// no check depends on it. --one-node starts node 0 only: the app, built for both, then has one filter peer and can
// only scan from whole blocks (block mode), which the run checks in the app's log.
//
// It stops everything it started, by PID, when it ends or fails. Exit 0 only if every check passed.

import { execFileSync, spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { pageDecoder, readSvg } from "./qrframes.mjs";

const here = path.dirname(fileURLToPath(import.meta.url));
const repo = path.resolve(here, "../../..");
const arg = (name, dflt) => {
  const i = process.argv.indexOf(`--${name}`);
  return i > 0 ? process.argv[i + 1] : dflt;
};
const APK = path.resolve(arg("apk", path.join(here, "../out/lataris-x86_64-smoke.apk")));
const RELEASE_APK = arg("release-apk", path.join(here, "../out/lataris-x86_64.apk"));
const OUT = path.resolve(arg("out", path.join(here, "../smoke-out")));
const BIN = path.resolve(arg("bin", path.join(repo, "target/debug")));
const PKG = "org.lataris.wallet";
/** --one-node: node 0 only, so the light client runs block mode (see the top of the file). */
const ONE_NODE = process.argv.includes("--one-node");
/** The offline signer phase (see the top of the file): in the two-node run, not in --one-node, not with --no-signer. */
const ONLY_SIGNER = process.argv.includes("--only-signer");
const SIGNER_PHASE = ONLY_SIGNER || (!ONE_NODE && !process.argv.includes("--no-signer"));
const NODES = ONE_NODE ? [0] : [0, 1];
const P2P = [38601, 38602];
const RPC = [38611, 38612];
const WALLETD_RPC = 38621;
/** The host's watch-only wallet service of the offline signer phase. */
const WATCH_RPC = 38622;
const CDP_PORT = 39222;
const AVD = "lataris-smoke";
/** The navigation bar the test runs with (see startEmulator). */
const NAVBAR = "com.android.internal.systemui.navbar.threebutton";
/** The image's apps the test does not use, turned off to leave the app memory (see startEmulator). */
const UNUSED_APPS = [
  "com.google.android.as", "com.google.android.as.oss", "com.google.android.googlequicksearchbox", "com.android.chrome",
  "com.google.android.apps.messaging", "com.google.android.dialer", "com.android.camera2", "com.google.android.partnersetup",
  "com.google.android.gm", "com.google.android.youtube", "com.google.android.apps.photos", "com.google.android.apps.maps",
  "com.google.android.apps.youtube.music", "com.google.android.apps.docs", "com.google.android.calendar",
];
const PASSWORD = "smoke test password 1";
/** The emulator's RAM in MB. 2304 is what the 13 GB build machine can give beside the nodes; LATARIS_EMU_MEMORY raises it. */
const EMU_MEMORY = process.env.LATARIS_EMU_MEMORY ?? "2304";
if (!/^[1-9]\d{3,4}$/.test(EMU_MEMORY)) throw new Error(`LATARIS_EMU_MEMORY is a number of megabytes, not "${EMU_MEMORY}"`);
const num = (x) => Number.parseFloat(String(x ?? 0)) || 0;

const sdk = process.env.ANDROID_HOME ?? path.join(os.homedir(), "Android/Sdk");
const adbBin = path.join(sdk, "platform-tools/adb");
// --resume <work dir>: continue a run held by --hold-on-fail from the receive step (development aid).
const RESUME = arg("resume", null);
const work = RESUME ?? fs.mkdtempSync(path.join(os.tmpdir(), "lataris-smoke-"));
fs.mkdirSync(OUT, { recursive: true });

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const log = (...a) => console.log(new Date().toISOString().slice(11, 19), ...a);
const children = [];
let emulatorPid = null;

/** The page's debugging socket closed: the app, or its WebView, is gone. No wait for the page can end well after it. */
class Gone extends Error {}

async function until(what, fn, { timeout = 60_000, every = 500 } = {}) {
  const end = Date.now() + timeout;
  let last;
  for (;;) {
    try {
      const v = await fn();
      if (v) return v;
    } catch (e) {
      if (e instanceof Gone) throw new Gone(`waiting for ${what}: ${e.message}`);
      last = e;
    }
    if (Date.now() > end) throw new Error(`timed out waiting for ${what}${last ? `: ${last.message ?? last}` : ""}`);
    await sleep(every);
  }
}

/** adb, with a time limit: a device that has stopped answering fails the call instead of holding the run. */
function adb(...args) {
  return execFileSync(adbBin, args, { encoding: "utf8", maxBuffer: 64 << 20, timeout: 120_000 });
}
const shell = (cmd) => adb("shell", cmd);
/** A shell command whose failure is an answer (a service not up yet, the device restarting): its output, or null. */
function tryShell(cmd, timeout = 30_000) {
  try {
    return execFileSync(adbBin, ["shell", cmd], { encoding: "utf8", maxBuffer: 64 << 20, timeout, stdio: ["ignore", "pipe", "pipe"] });
  } catch {
    return null;
  }
}
/** Start the app. Right after a force-stop `am start` can answer "Activity class does not exist" for a few seconds. */
const startApp = () =>
  until("the app to start", () => {
    try {
      const out = shell(`am start -n ${PKG}/${PKG}.MainActivity`);
      return !/does not exist|Error/.test(out);
    } catch {
      return false;
    }
  }, { timeout: 60_000, every: 3000 });

/** Install `apk` over whatever is there, granting what it declares (the smoke build's local network needs it). */
const installApk = (apk) =>
  until("the APK to install", () => {
    try {
      adb("install", "-r", "-g", apk);
      return true;
    } catch (e) {
      log("install failed, retrying:", String(e.message).split("\n")[0].slice(0, 120));
      return false;
    }
  }, { timeout: 120_000, every: 5000 });

// ---------------------------------------------------------------------------------------- the nodes

function spawnLogged(name, bin, args, env = {}) {
  const logFile = fs.openSync(path.join(work, `${name}.log`), "a");
  const c = spawn(bin, args, { stdio: ["ignore", logFile, logFile], env: { ...process.env, ...env } });
  c.on("exit", (code) => log(`${name} exited (${code})`));
  children.push({ name, c });
  return c;
}

function cookieAuth(file) {
  return "Basic " + Buffer.from(fs.readFileSync(file, "utf8").trim()).toString("base64");
}

async function jsonrpc(port, auth, method, params = []) {
  const r = await fetch(`http://127.0.0.1:${port}/`, {
    method: "POST",
    headers: { "content-type": "application/json", authorization: auth },
    body: JSON.stringify({ jsonrpc: "2.0", id: 1, method, params }),
  });
  const j = await r.json();
  if (j.error) throw new Error(`${method}: ${JSON.stringify(j.error)}`);
  return j.result;
}

const node = (i) => ({
  dir: path.join(work, `node${i}`),
  call: (m, p) => jsonrpc(RPC[i], cookieAuth(path.join(work, `node${i}`, "regtest", ".cookie")), m, p),
});

async function startNodes() {
  for (const i of NODES) {
    fs.mkdirSync(node(i).dir, { recursive: true });
    spawnLogged(`latarisd${i}`, path.join(BIN, "latarisd"), [
      "--network", "regtest", "--log", "info",
      "--datadir", node(i).dir,
      "--rpcport", String(RPC[i]), "--p2pport", String(P2P[i]),
      "--blockfilterindex",
      // One 256 MiB RandomX cache each (rebuilt at regtest's key change, height 73): with the emulator and the app's
      // own cache, two per node would leave this one-heavy-job machine too little memory.
      "--randomxcaches", "1",
    ]);
  }
  for (const i of NODES) await until(`node${i} rpc`, async () => (await node(i).call("getblockcount")) >= 0, { timeout: 60_000 });
  if (ONE_NODE) {
    log("one regtest node up: the light client has one filter peer, so it should scan whole blocks (block mode)");
    return;
  }
  await node(0).call("addnode", [`127.0.0.1:${P2P[1]}`, "add"]);
  log("two regtest nodes up: the light client should scan cross-checked filters (filter mode)");
}

async function mine(n, address) {
  await node(0).call("generatetoaddress", [n, address]);
  // Both nodes must have it, and both must have built their filters, before the app is asked.
  const tip = await node(0).call("getblockcount");
  if (!ONE_NODE) await until("node1 at the tip", async () => (await node(1).call("getblockcount")) === tip, { timeout: 120_000 });
  await sleep(1500);
  return tip;
}

// ---------------------------------------------------------------------- the other side (a full wallet)

const other = {
  dir: path.join(work, "other-wallet"),
  call(method, params = []) {
    const cookie = path.join(this.dir, ".cookie");
    return jsonrpc(WALLETD_RPC, cookieAuth(cookie), method, params);
  },
};

async function startOther() {
  fs.mkdirSync(other.dir, { recursive: true });
  spawnLogged("walletd-other", path.join(BIN, "ltr-walletd"), [
    "--network", "regtest", "--datadir", node(0).dir, "--walletdir", other.dir,
    "--rpcport", String(WALLETD_RPC), "--node-url", `http://127.0.0.1:${RPC[0]}/`, "--poll-ms", "300",
  ]);
  await until("other walletd", async () => Boolean(await other.call("getwalletinfo")), { timeout: 60_000 });
  await other.call("createwallet", [PASSWORD]);
  const address = await other.call("getnewaddress");
  log("other wallet address", address);
  return address;
}

/**
 * The offline signer phase's watch-only wallet: a second ltr-walletd over node 0, with a wallet folder of its own and
 * no wallet in it until the phone's export makes one (`createwatchonly`). It stands for the computer of docs/SIGNER.md.
 */
const watch = {
  dir: path.join(work, "watch-wallet"),
  call(method, params = []) {
    return jsonrpc(WATCH_RPC, cookieAuth(path.join(this.dir, ".cookie")), method, params);
  },
};

async function startWatch() {
  fs.mkdirSync(watch.dir, { recursive: true });
  spawnLogged("walletd-watch", path.join(BIN, "ltr-walletd"), [
    "--network", "regtest", "--datadir", node(0).dir, "--walletdir", watch.dir,
    "--rpcport", String(WATCH_RPC), "--node-url", `http://127.0.0.1:${RPC[0]}/`, "--poll-ms", "300",
  ]);
  await until("watch-only walletd", async () => Boolean(await watch.call("getwalletinfo")), { timeout: 60_000 });
}

/** A new address of the other side's wallet (unlocking it first if its unlock has run out). */
async function otherNewAddress() {
  try {
    return await other.call("getnewaddress");
  } catch (e) {
    if (!/locked/i.test(String(e.message))) throw e;
    await other.call("unlock", [PASSWORD, 600]);
    return other.call("getnewaddress");
  }
}

// --------------------------------------------------------------------------------------- the emulator


/** The framework's two processes, "<surfaceflinger pid> <system_server pid>", or "" while either is down or doubled. */
function framework() {
  const pids = (tryShell("echo $(pidof surfaceflinger) $(pidof system_server)") ?? "").trim();
  return /^\d+ \d+$/.test(pids) ? pids : "";
}

/**
 * Whether the framework that runs now has finished booting: user 0 is running and unlocked. sys.boot_completed
 * alone does not say so: it is set once and stays 1 through a restart of the framework.
 */
function booted() {
  return (tryShell("getprop sys.boot_completed") ?? "").trim() === "1"
    && /RUNNING_UNLOCKED/.test(tryShell("am get-started-user-state 0") ?? "");
}

/**
 * Wait until surfaceflinger and system_server have kept their PIDs for 25 s and that framework has finished
 * booting; returns the two PIDs. On this image the framework restarts when an activity's task is removed (the task
 * snapshot reads the screen with the CPU, which the buffer mapper aborts on), e.g. at a force-stop or an uninstall;
 * nothing can be trusted until it is back.
 */
async function settle() {
  let last = framework();
  let since = Date.now();
  await until("a stable framework", () => {
    const now = framework();
    if (now !== last || now === "") {
      last = now;
      since = Date.now();
    }
    return Date.now() - since > 25_000 && booted();
  }, { timeout: 240_000, every: 2000 });
  return last;
}

/** Whether the three-button navigation bar is the one in use. */
function threeButtonBar() {
  return (tryShell("cmd overlay list") ?? "").split("\n").some((l) => l.trim() === `[x] ${NAVBAR}`);
}

/** The packages `pm list packages <flags>` names, or null when the package service does not answer. */
function packages(flags = "") {
  const out = tryShell(`pm list packages ${flags}`);
  return out === null ? null : new Set(out.split("\n").map((l) => l.trim().replace(/^package:/, "")).filter(Boolean));
}

/** The image's apps this test turns off that are still on (null: no answer). */
function unusedAppsStillOn() {
  const have = packages();
  const off = packages("-d");
  return have && off ? UNUSED_APPS.filter((p) => have.has(p) && !off.has(p)) : null;
}

/**
 * Set the device up for the run, and say whether it is: the three-button bar, no animations, the unused apps off.
 * Each is read back, because a command given while the framework goes down can be answered and still be lost.
 */
function prepare() {
  if (!booted()) return false;
  if (!threeButtonBar()) {
    tryShell(`cmd overlay enable ${NAVBAR}`);
    return false;
  }
  if (tryShell("settings put global window_animation_scale 0; settings put global transition_animation_scale 0; settings put global animator_duration_scale 0") === null) return false;
  // The image runs Google apps this test never uses. Beside the app's 256 MiB RandomX cache they leave the device
  // so little memory that the low-memory killer ends the app's WebView (and with it the app): off for the run.
  const on = unusedAppsStillOn();
  if (on === null) return false;
  for (const p of on) tryShell(`pm disable-user --user 0 ${p}`);
  return on.length === 0;
}

/** Kill the app's process the way Android's low-memory killer does (no task removal, so no framework restart). */
function killApp() {
  adb("root");
  return until("the app to be killed", () => {
    try {
      shell(`kill -9 $(pidof ${PKG})`);
    } catch {}
    return shell(`pidof ${PKG} || true`).trim() === "";
  }, { timeout: 30_000, every: 1000 });
}

async function startEmulator() {
  // One place for the AVD, whatever XDG_CONFIG_HOME says (avdmanager and the emulator must agree).
  const avdHome = process.env.ANDROID_AVD_HOME ?? path.join(os.homedir(), ".android/avd");
  process.env.ANDROID_AVD_HOME = avdHome;
  fs.mkdirSync(avdHome, { recursive: true });
  if (!fs.existsSync(path.join(avdHome, `${AVD}.avd`))) {
    execFileSync(
      path.join(sdk, "cmdline-tools/latest/bin/avdmanager"),
      ["create", "avd", "-n", AVD, "-k", "system-images;android-37.0;google_apis_ps16k;x86_64", "-d", "pixel_6", "--force"],
      { input: "no\n", stdio: ["pipe", "inherit", "inherit"] },
    );
  }
  // The default data partition is too small to install a 20 MB app on this image.
  const cfg = path.join(avdHome, `${AVD}.avd/config.ini`);
  let t = fs.readFileSync(cfg, "utf8");
  // The simulated fingerprint sensor, so the biometric plugin has a sensor to report (no print is enrolled: this
  // image restarts its framework during enrolment, docs/ANDROID.md "Biometric unlock").
  for (const [k, v] of [["hw.ramSize", EMU_MEMORY], ["disk.dataPartition.size", "8G"], ["hw.fingerprint", "yes"],
    // A back camera that needs no 3D scene: the emulator's own moving picture, for the QR scanner's permission step.
    ["hw.camera.back", "emulated"]]) {
    const re = new RegExp(`^${k.replace(".", "\\.")}=.*$`, "m");
    t = re.test(t) ? t.replace(re, `${k}=${v}`) : `${t.trimEnd()}\n${k}=${v}\n`;
  }
  fs.writeFileSync(cfg, t);
  const logFile = fs.openSync(path.join(work, "emulator.log"), "a");
  const c = spawn(
    path.join(sdk, "emulator/emulator"),
    ["-avd", AVD, "-no-window", "-no-audio", "-no-boot-anim", "-no-snapshot", "-wipe-data", "-gpu", process.env.LATARIS_EMU_GPU ?? "swiftshader_indirect",
     "-memory", EMU_MEMORY, "-no-metrics", "-netdelay", "none", "-netspeed", "full"],
    { stdio: ["ignore", logFile, logFile], detached: false },
  );
  emulatorPid = c.pid;
  children.push({ name: "emulator", c });
  c.on("exit", (code) => log(`emulator exited (${code})`));
  log("emulator pid", emulatorPid, "memory", EMU_MEMORY, "MB");
  // This image's surfaceflinger aborts in RegionSampling (mapper.ranchu: hasReadColorBufferDma) whenever the
  // gesture navigation bar samples the screen: once as the screen comes on during the boot, and again a few
  // seconds after the boot completes. Each abort restarts the framework. The three-button bar registers no
  // sampling listener, so it is chosen as soon as the overlay service takes the command, before the screen comes
  // on: the framework that boots is then the one the test runs on. Chosen only after sys.boot_completed, as it
  // was, it had a few seconds to win against the second abort; it lost on a CI runner, where the app then started
  // on a framework booting for the third time and was gone 10 s later.
  await until("the three-button navigation bar", () => tryShell(`cmd overlay enable ${NAVBAR}`) !== null && threeButtonBar(),
    { timeout: 420_000, every: 1000 });
  const chosenOn = framework();
  await until("the emulator to boot", booted, { timeout: 420_000, every: 2000 });
  // The setup, read back, on a framework that has settled; again if a restart took any of it away.
  let fw;
  for (let round = 1; ; round++) {
    await until("the device's setup (three-button bar, no animations, unused apps off)", prepare, { timeout: 240_000, every: 2000 });
    fw = await settle();
    if (threeButtonBar() && unusedAppsStillOn()?.length === 0) break;
    if (round === 3) throw new Error("the emulator's framework keeps restarting: the device's setup did not hold");
  }
  log("emulator booted:", shell("getprop ro.build.version.release").trim(), "api", shell("getprop ro.build.version.sdk").trim(),
    "page size", shell("getconf PAGE_SIZE").trim(),
    fw === chosenOn ? "(the first framework)" : `(the framework restarted: ${chosenOn || "none yet"} when the bar was chosen, ${fw} now)`);
}

/**
 * A screenshot of the whole screen, 1080x2400. `adb screencap` cannot be used: on this image the guest's
 * buffer mapper aborts on a CPU read of the screen (it takes surfaceflinger down with it), so the emulator
 * itself writes the picture, from the host side.
 */
function screenshot(name) {
  const tmp = fs.mkdtempSync(path.join(work, "shot-"));
  adb("emu", "screenrecord", "screenshot", tmp);
  const png = fs.readdirSync(tmp).find((f) => f.endsWith(".png"));
  if (!png) throw new Error("the emulator wrote no screenshot");
  const file = path.join(OUT, `${name}.png`);
  fs.copyFileSync(path.join(tmp, png), file);
  log("screenshot", file, fs.statSync(file).size, "bytes");
  return file;
}

/** The app's window flags (`dumpsys window`), and whether they carry FLAG_SECURE. */
function windowFlags() {
  const windows = shell("dumpsys window windows");
  const mine = windows.split(/\n(?=\s*Window #)/).find((w) => w.includes(`${PKG}/${PKG}.MainActivity`));
  const flags = mine?.match(/\bfl=([^\n]*)/)?.[1] ?? "";
  return { flags, secure: /\bSECURE\b/.test(flags) };
}

/**
 * Where on the screen the first element whose text or description matches `re` is (uiautomator's view of the page,
 * which FLAG_SECURE does not hide), or null. For the release build, which has no debugging port. An element below the
 * screen is scrolled up to first. The last dump is deleted first: a dump that fails must not leave the one before it
 * to be read as this screen.
 */
function onScreen(re) {
  const xml = tryShell("rm -f /sdcard/lataris-ui.xml; uiautomator dump /sdcard/lataris-ui.xml >/dev/null 2>&1; cat /sdcard/lataris-ui.xml 2>/dev/null", 60_000);
  if (!xml) return null;
  const height = Number(shell("wm size").match(/(\d+)x(\d+)\s*$/m)?.[2] ?? 2400);
  for (const m of xml.matchAll(/<node [^>]*>/g)) {
    const node = m[0];
    const label = `${node.match(/ text="([^"]*)"/)?.[1] ?? ""} ${node.match(/ content-desc="([^"]*)"/)?.[1] ?? ""}`;
    if (!re.test(label)) continue;
    const b = node.match(/bounds="\[(\d+),(\d+)\]\[(\d+),(\d+)\]"/);
    if (!b) continue;
    const [x1, y1, x2, y2] = b.slice(1).map(Number);
    if (x2 <= x1 || y2 <= y1) continue;
    const at = { x: Math.round((x1 + x2) / 2), y: Math.round((y1 + y2) / 2) };
    if (at.y > height * 0.85) {
      shell(`input swipe ${at.x} ${Math.round(height * 0.7)} ${at.x} ${Math.round(height * 0.3)} 300`);
      return null;
    }
    return at;
  }
  return null;
}

// ------------------------------------------------------------------------------- driving the page (CDP)

let ws;
let nextId = 1;
const pending = new Map();

async function attach() {
  const pid = await until("the app's process", () => shell(`pidof ${PKG}`).trim(), { timeout: 60_000 });
  const socket = await until("the WebView's debugging socket", () => {
    const m = shell("cat /proc/net/unix").match(/@(webview_devtools_remote_\d+)/g);
    return m?.[0]?.slice(1);
  }, { timeout: 60_000 });
  adb("forward", `tcp:${CDP_PORT}`, `localabstract:${socket}`);
  const targets = await until("a page", async () => {
    const t = await (await fetch(`http://127.0.0.1:${CDP_PORT}/json`)).json();
    return t.filter((x) => x.type === "page").length ? t : null;
  }, { timeout: 60_000 });
  const page = targets.find((x) => x.type === "page");
  log("page", pid, page.url);
  // The socket of an app that was stopped on purpose (a restart of the app) is let go without a word.
  if (ws) ws.onclose = null;
  pending.clear();
  const cdp = new WebSocket(page.webSocketDebuggerUrl);
  await new Promise((res, rej) => {
    cdp.onopen = res;
    cdp.onerror = () => rej(new Error("cdp socket"));
  });
  cdp.onmessage = (m) => {
    const j = JSON.parse(m.data);
    const p = pending.get(j.id);
    if (p) {
      pending.delete(j.id);
      j.error ? p.rej(new Error(JSON.stringify(j.error))) : p.res(j.result);
    }
  };
  // When the app or its WebView dies the socket closes: what waits for an answer is told at once, not after
  // minutes of waiting for an answer that cannot come.
  cdp.onclose = () => {
    for (const [id, p] of pending) {
      pending.delete(id);
      p.rej(new Gone(GONE));
    }
  };
  ws = cdp;
  await send("Runtime.enable");
}

const GONE = "the page's debugging socket closed (the app or its WebView is gone)";

function send(method, params = {}) {
  if (ws.readyState !== WebSocket.OPEN) return Promise.reject(new Gone(GONE));
  const id = nextId++;
  ws.send(JSON.stringify({ id, method, params }));
  return new Promise((res, rej) => {
    pending.set(id, { res, rej });
    setTimeout(() => {
      if (pending.delete(id)) rej(new Error(`no answer to ${method} in 240 s (the page does not answer)`));
    }, 240_000);
  });
}

async function ev(expression) {
  const r = await send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
  if (r.exceptionDetails) throw new Error(`page: ${r.exceptionDetails.exception?.description ?? r.exceptionDetails.text}`);
  return r.result.value;
}

const pageText = () => ev("document.body.innerText");
const waitText = (re, timeout = 60_000) =>
  until(`page text ${re}`, async () => (re.test(await pageText()) ? true : null), { timeout });

/** Click the first visible button or link whose text matches `re` (within the element `within` names, if given). */
async function click(re, within = null) {
  await until(`a control "${re}"${within ? ` in ${within}` : ""}`, () =>
    ev(`(() => {
      const re = ${re.toString()};
      const root = ${within === null ? "document" : `document.querySelector(${JSON.stringify(within)})`};
      if (!root) return false;
      const el = [...root.querySelectorAll('button, a, [role=button]')]
        .find((e) => e.offsetParent !== null && !e.disabled && re.test(e.textContent.trim()));
      if (!el) return false;
      el.click();
      return true;
    })()`));
}

/** Set a React-controlled input (by CSS selector) the way typing would. */
async function fill(selector, value) {
  await until(`input ${selector}`, () =>
    ev(`(() => {
      const el = document.querySelector(${JSON.stringify(selector)});
      if (!el) return false;
      const set = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set;
      set.call(el, ${JSON.stringify(value)});
      el.dispatchEvent(new Event('input', { bubbles: true }));
      return true;
    })()`));
}

/** Set every React-controlled input that `selector` names (the two new-password fields of a creation) the way typing would. */
async function fillEvery(selector, value) {
  await until(`inputs ${selector}`, () =>
    ev(`(() => {
      const els = [...document.querySelectorAll(${JSON.stringify(selector)})];
      if (els.length === 0) return false;
      const set = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set;
      for (const el of els) {
        set.call(el, ${JSON.stringify(value)});
        el.dispatchEvent(new Event('input', { bubbles: true }));
      }
      return true;
    })()`));
}

/** Set a React-controlled text area (by CSS selector) the way pasting would. */
async function fillArea(selector, value) {
  await until(`text area ${selector}`, () =>
    ev(`(() => {
      const el = document.querySelector(${JSON.stringify(selector)});
      if (!el) return false;
      const set = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value').set;
      set.call(el, ${JSON.stringify(value)});
      el.dispatchEvent(new Event('input', { bubbles: true }));
      return true;
    })()`));
}

/** Tick the check box `selector` names (once it is there), and say it is ticked. */
const tick = (selector) =>
  until(`check box ${selector}`, () =>
    ev(`(() => {
      const el = document.querySelector(${JSON.stringify(selector)});
      if (!el) return false;
      if (!el.checked) el.click();
      return el.checked;
    })()`));

/** Run `fn(...args)` in the page: a plain function, with nothing of this file's scope (its source is sent over). */
const inPage = (fn, ...args) => ev(`(${fn.toString()})(...${JSON.stringify(args)})`);

/** The wallet API as the page uses it: through the app's `api` command. */
const walletRpc = (method, params = []) =>
  ev(`fetch('/api/rpc', { method: 'POST', headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: ${JSON.stringify(method)}, params: ${JSON.stringify(params)} }) })
      .then(async (r) => { const j = await r.json(); if (j.error) throw new Error(JSON.stringify(j.error)); return j.result; })`);

const go = (p) =>
  ev(`(history.pushState({}, '', ${JSON.stringify(p)}), dispatchEvent(new PopStateEvent('popstate')), location.pathname)`);

/**
 * The page has no WebRTC (src-tauri/src/no_webrtc.js, docs/ANDROID.md, "What the app connects to"): the WebView's proxy
 * cut-off does not stop WebRTC's UDP, so the app takes the entry points away before the page's scripts run. The page
 * itself must not have `RTCPeerConnection` and must not be able to make one, and the camera's `getUserMedia`, which the
 * QR scanner uses, must still be there. A fresh frame made by a script is read too: Android does not say whether a
 * document-start script runs in such a frame, so what it finds is reported, and it fails nothing (a gap the docs name).
 */
async function pageHasNoWebRtc(where) {
  const seen = await ev(`(() => {
    const names = ['RTCPeerConnection', 'webkitRTCPeerConnection', 'RTCDataChannel', 'RTCSessionDescription', 'RTCIceCandidate'];
    const left = (w) => names.filter((n) => typeof w[n] !== 'undefined');
    let constructs = false;
    try {
      new RTCPeerConnection({ iceServers: [{ urls: 'stun:127.0.0.1:3478' }] }).close();
      constructs = true;
    } catch {}
    const frame = document.createElement('iframe');
    frame.style.display = 'none';
    document.body.append(frame);
    const inFrame = left(frame.contentWindow);
    frame.remove();
    return {
      type: typeof RTCPeerConnection,
      left: left(window),
      constructs,
      inFrame,
      camera: typeof navigator.mediaDevices?.getUserMedia,
    };
  })()`);
  check(`the page has no WebRTC: RTCPeerConnection is undefined and cannot be constructed (${where})`,
    seen.type === "undefined" && seen.left.length === 0 && !seen.constructs, JSON.stringify(seen));
  check(`the camera's getUserMedia is still there (${where})`, seen.camera === "function", JSON.stringify(seen));
  if (seen.inFrame.length === 0) check(`a new empty frame has no WebRTC either (${where})`, true, "the document-start script ran in it");
  else notChecked(`a new empty frame has no WebRTC either (${where})`, `known gap: the frame still has ${seen.inFrame.join(", ")} (docs/ANDROID.md says a frame a script makes is not shown to be covered)`);
}

// -------------------------------------------------------------------------------------------- the run

const results = [];
/** A check this run could not make (the environment, not the app): reported as such, never as passed. */
function notChecked(name, why) {
  results.push({ name, ok: null, detail: `not checked: ${why}` });
  log("NOT CHECKED", name, `(${why})`);
}

function check(name, ok, detail = "") {
  results.push({ name, ok: Boolean(ok), detail });
  log(ok ? "PASS" : "FAIL", name, detail);
  if (!ok) throw new Error(`check failed: ${name} ${detail}`);
}

/**
 * The light client's scan mode, from the app's log (the engine logs `scan mode changed from=… to=…`). With one node it
 * can only have reached the payment in block mode, and that is checked; with two it is reported, not checked: which
 * mode it passes through first depends on how fast the two connections come up.
 */
function scanMode() {
  let lines = [];
  try {
    lines = shell(`logcat -d -s lataris:I | grep "scan mode changed"`).split("\n").map((l) => l.trim()).filter(Boolean);
  } catch {}
  const modes = lines.map((l) => l.match(/to=(\w+)/)?.[1]).filter(Boolean);
  const last = modes.at(-1) ?? null;
  log(`the light client's scan: ${last ?? "unknown"} (${modes.join(" -> ") || "no mode change in the log"})`);
  if (!ONE_NODE) return;
  const name = "with one node the light client scans from whole blocks (block mode)";
  if (last === null) notChecked(name, "the app's log holds no scan mode line");
  else check(name, last === "Blocks", modes.join(" -> "));
}

async function stopAll() {
  try {
    signerWatcher?.stop();
  } catch {}
  try {
    if (ws) ws.close();
  } catch {}
  if (RESUME) return; // the held run owns the emulator and the nodes
  try {
    adb("emu", "kill");
  } catch {}
  await sleep(2000);
  for (const { name, c } of children.reverse()) {
    if (c.exitCode === null && c.pid) {
      try {
        process.kill(c.pid, "SIGTERM");
      } catch {}
    }
    log("stopped", name, c.pid);
  }
  await sleep(3000);
  for (const { c } of children) {
    if (c.exitCode === null && c.pid) {
      try {
        process.kill(c.pid, "SIGKILL");
      } catch {}
    }
  }
}

async function main() {
  check("the smoke APK exists", fs.existsSync(APK), APK);
  if (RESUME) {
    await attach();
    if (process.argv.includes("--only-finish")) return finish();
    return receiveAndSend(await other.call("getnewaddress"));
  }
  await startNodes();
  const otherAddress = await startOther();
  await startEmulator();
  if (ONLY_SIGNER) {
    await offlineSignerPhase();
    return uninstall();
  }

  // Install and start.
  await installApk(APK);
  // "install -g" grants every permission the app declares (the smoke build's local network needs it). The camera is
  // taken back before the app first starts, so that the scanner meets Android's question as on a person's phone.
  // Right after an install the package manager may not have settled: the revoke is repeated until it shows.
  const cameraLine = () => shell(`dumpsys package ${PKG}`).match(/android\.permission\.CAMERA: granted=\w+[^\n]*/)?.[0] ?? "no CAMERA line";
  const revoked = await until("the camera taken back", () => {
    tryShell(`pm revoke ${PKG} android.permission.CAMERA`, 30_000);
    return /granted=false/.test(cameraLine()) ? true : null;
  }, { timeout: 60_000, every: 3000 }).catch(() => false);
  check("the camera is not granted before the scanner asks", revoked === true, cameraLine());
  await startApp();
  await sleep(4000);
  await attach();
  await waitText(/Create a new wallet|Create a wallet/i, 120_000);
  screenshot("01-welcome");

  // No listening socket: nothing in /proc/net/tcp is in state LISTEN (0A) for the app's uid.
  const uid = shell(`pm list packages -U ${PKG}`).match(/uid:(\d+)/)?.[1] ?? "";
  const tcp = shell("cat /proc/net/tcp /proc/net/tcp6");
  const listeners = tcp.split("\n").filter((l) => /^\s*\d+:\s/.test(l)).map((l) => l.trim().split(/\s+/))
    .filter((f) => f[3] === "0A" && f[7] === uid);
  check("the app listens on no port", listeners.length === 0, `uid ${uid}, listeners ${JSON.stringify(listeners)}`);
  await pageHasNoWebRtc("first screen");

  // Biometric unlock's phone side: the Kotlin plugin (kept by R8) answers through the app's command. The emulator has
  // the sensor and no fingerprint enrolled, so biometric unlock is not offered.
  const bio = await ev("window.__LATARIS_BIOMETRIC__.status()");
  // The light client checks RandomX-LTR (docs/LIGHT.md): the app installs the engine before it starts.
  const rx = shell(`logcat -d -s lataris:I | grep "proof of work: RandomX-LTR" | tail -1`).trim();
  check("the app installs the RandomX-LTR engine", rx.includes("RandomX-LTR in light mode"), rx.replace(/^.*proof of work/, "proof of work"));
  check("the biometric plugin answers: a sensor, no fingerprint enrolled, not offered",
    bio.outcome === "done" && bio.status.sensor === "none_enrolled" && !bio.status.available && !bio.status.enabled, JSON.stringify(bio));

  // Create the wallet.
  await click(/Create a (new )?wallet/i);
  await waitText(/Create the wallet/i);
  await ev(`(() => { for (const el of document.querySelectorAll('input[type=password]')) {
    const set = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set;
    set.call(el, ${JSON.stringify(PASSWORD)}); el.dispatchEvent(new Event('input', { bubbles: true })); } })()`);
  screenshot("02-password");
  await click(/Create the wallet/i);
  await until("the recovery words", () => ev("document.querySelectorAll('ol.words li').length === 24"), { timeout: 300_000 });
  const words = await ev("[...document.querySelectorAll('ol.words li')].map((li) => li.textContent.trim().replace(/^\\d+\\s*/, ''))");
  check("24 recovery words are shown", words.length === 24 && words.every((w) => /^[a-z]+$/.test(w)), words.slice(0, 2).join(" ") + " ...");
  screenshot("03-recovery-words");
  await ev("document.querySelector('.check input[type=checkbox]').click()");
  await click(/^Continue$/i);
  await waitText(/Check your recovery words|word/i);
  // The wallet names the three positions: the fields are there once it has answered.
  await until("the quiz's fields", () => ev("document.querySelectorAll('input[id^=word-]').length === 3"), { timeout: 60_000 }).catch(() => {});
  const asked = await ev("[...document.querySelectorAll('input[id^=word-]')].map((e) => Number(e.id.slice(5)))");
  check("the quiz asks for 3 words", asked.length === 3, JSON.stringify(asked));
  screenshot("04-quiz");
  for (const n of asked) await fill(`#word-${n}`, words[n - 1]);
  await click(/^Check$/i);
  await until("the overview", async () => /Overview|Balance|Receive/i.test(await pageText()) && !/Check your recovery words/.test(await pageText()), { timeout: 60_000 });
  await go("/");
  await sleep(1500);
  // The app's own connections go to its nodes only. The WebView is cut off from the network (MainActivity): left
  // alone it asks Google's autofill service about the fields of a form it shows, and the password form was just
  // shown and filled. Read a few seconds later, so a connection opened by that form would be there.
  await sleep(4000);
  const elsewhere = appSockets(uid).filter((s) => !toOwnNodeOrLocal(s));
  if (elsewhere.length > 0) whoConnects(uid);
  check("the app's connections go to its nodes only (the wallet is made, its password form was shown)", elsewhere.length === 0,
    elsewhere.join("; ") || `${appSockets(uid).length} sockets, all to 10.0.2.2 or local`);
  screenshot("05-overview-empty");
  await go("/settings");
  await waitText(/Change password/);
  check("Settings offers no fingerprint unlock without an enrolled fingerprint", !(await ev("!!document.getElementById('biometric')")));

  return receiveAndSend(otherAddress);
}

/**
 * The QR scanner on Send: opening it makes Android ask for the camera (the app declares CAMERA; without that the
 * system refuses without asking, which is the fault people met). "Don't allow" must be told with a way to try again,
 * and "While using the app" must give a live picture. Reading a code out of the picture is not done here (the
 * emulated camera shows no code); the decoder has its own tests (apps/wallet-web/src/qrdecode.test.ts).
 */
async function cameraScanner() {
  const tapOn = async (what, re) => {
    const at = await until(what, () => onScreen(re), { timeout: 45_000, every: 1000 });
    shell(`input tap ${at.x} ${at.y}`);
  };
  await click(/Scan a QR code/i);
  await tapOn("Android's question about the camera", /^Don.t allow\s*$/i);
  check("Android asks for the camera when the scanner opens", true);
  await waitText(/Camera access was refused/i, 30_000);
  check("a refused camera is told, and the app goes on", /Try again/.test(await pageText()));
  screenshot("09a-camera-refused");
  await click(/^Try again$/i);
  await tapOn("Android's question again", /While using the app/i);
  const live = await until("a live camera picture", () =>
    ev(`(() => { const v = document.querySelector('video.scanner-video');
      return !!v && v.videoWidth > 0 && v.srcObject?.getVideoTracks()[0]?.readyState === 'live'; })()`),
    { timeout: 45_000, every: 1000 }).catch(() => false);
  check("the scanner shows a live picture once the camera is allowed", live === true);
  screenshot("09b-camera-live");
  check("Android records the camera as granted", /android\.permission\.CAMERA: granted=true/.test(shell(`dumpsys package ${PKG}`)));
  await click(/Stop the camera/i);
  await sleep(500);
  check("stopping the scanner ends the picture", !(await ev("!!document.querySelector('video.scanner-video')")));
  notChecked("reading a QR code from the camera picture", "the emulated camera shows no code; the decoder is tested in qrdecode.test.ts");
}

async function receiveAndSend(otherAddress) {
  let tip;
  // Receive: one coinbase to the app's address, then 100 blocks to the other wallet to mature it.
  const addr = await walletRpc("getreceiveaddress");
  check("the app gives a regtest address", typeof addr === "string" && addr.startsWith("rlt"), addr);
  await go("/receive");
  await sleep(1500);
  screenshot("06-receive");
  tip = await mine(1, addr);
  const seen = await until("the payment at 1 confirmation", async () => {
    const txs = await walletRpc("listtransactions");
    const t = txs.find((x) => x.confirmations >= 1);
    return t ?? null;
  }, { timeout: 120_000, every: 1000 });
  check("the payment is seen at 1 confirmation", seen.confirmations === 1, JSON.stringify(seen).slice(0, 160));
  scanMode();
  await go("/history");
  await sleep(1500);
  screenshot("07-seen-1-confirmation");
  tip = await mine(2, otherAddress);
  await until("3 confirmations", async () => (await walletRpc("listtransactions")).some((x) => x.confirmations >= 3), { timeout: 120_000, every: 1000 });
  check("the payment is confirmed at 3", true);
  await sleep(1000);
  screenshot("08-confirmed-3");
  tip = await mine(100, otherAddress);
  const bal = await until("a spendable balance", async () => {
    const b = await walletRpc("getbalances");
    return b.confirmed_units > 0 ? b : null;
  }, { timeout: 180_000, every: 1500 });
  check("the coins are spendable", bal.confirmed_units > 0, JSON.stringify(bal));
  await go("/");
  await sleep(1500);
  screenshot("09-balance");

  // Send back 1 LTR to the other wallet.
  await go("/send");
  await waitText(/Pay to|Review payment/i);
  await cameraScanner();
  await fill("#to", otherAddress);
  await fill("#amount", "1");
  await sleep(500);
  screenshot("10-send-form");
  await click(/Review payment/i);
  await waitText(/Send payment/i, 60_000);
  await sleep(500);
  const hasPw = await ev("!!document.querySelector('input[type=password]')");
  if (hasPw) await ev(`(() => { for (const el of document.querySelectorAll('input[type=password]')) {
    const set = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set;
    set.call(el, ${JSON.stringify(PASSWORD)}); el.dispatchEvent(new Event('input', { bubbles: true })); } })()`);
  screenshot("11-send-review");
  await click(/Send payment/i);
  await waitText(/Send another payment/i, 120_000);
  screenshot("12-sent");
  // The light client sent it to a node; mine it, and the other wallet must see 1 LTR.
  await until("the payment in the node's mempool", async () => (await node(0).call("getrawmempool")).length > 0, { timeout: 60_000 });
  tip = await mine(1, otherAddress);
  const got = await until("the other wallet receives 1 LTR", async () => {
    const txs = await other.call("listtransactions");
    return txs.find((t) => !t.coinbase && num(t.received) === 1 && t.confirmations >= 1) ?? null;
  }, { timeout: 120_000, every: 1500 }).catch(async (e) => {
    log("other wallet transactions", JSON.stringify(await other.call("listtransactions")).slice(0, 600));
    throw e;
  });
  check("the other wallet received the payment sent from the app", got && num(got.received) === 1, JSON.stringify(got).slice(0, 200));
  await until("the app sees the send confirmed", async () => {
    const txs = await walletRpc("listtransactions");
    return txs.some((t) => num(t.sent) > 0 && t.confirmations >= 1);
  }, { timeout: 120_000, every: 1500 });
  await go("/history");
  await sleep(1500);
  screenshot("13-history-after-send");
  await backgroundAndBack(otherAddress);
  return finish();
}

/**
 * The app leaves the screen: after 5 s its RandomX cache is given back (docs/ANDROID.md, "Proof of work"). It comes
 * back, a block is mined, and the light client builds the cache again to check that block's header. The screen is
 * turned off rather than Home pressed: this image restarts its framework when it snapshots a task for Recents (see
 * settle()); if it restarts anyway, the check is reported as not made, never as passed.
 */
async function backgroundAndBack(otherAddress) {
  const name = "in the background the app gives its RandomX cache back";
  const framework = () => shell("pidof system_server").trim();
  const before = framework();
  shell("logcat -c");
  shell("input keyevent 223");
  const released = await until("the RandomX cache given back", () => {
    const l = shell(`logcat -d -s lataris:I | grep "in the background" | tail -1`).trim();
    return /given back/.test(l) ? l : null;
  }, { timeout: 30_000, every: 2000 }).catch(() => null);
  shell("input keyevent 224; wm dismiss-keyguard");
  if (framework() !== before) {
    notChecked(name, "the image restarted its framework when the app left the screen");
    await settle();
    await startApp();
    await sleep(4000);
    await attach();
    return;
  }
  check(name, released !== null && /: [1-9]\d* RandomX cache\(s\) given back/.test(released),
    (released ?? "no line").replace(/^.*the app/, "the app"));
  await startApp();
  await sleep(3000);
  await attach();
  const tip = await mine(1, otherAddress);
  const info = await until("the app at the new tip", async () => {
    const i = await walletRpc("getwalletinfo");
    return i.synced_height >= tip ? i : null;
  }, { timeout: 120_000, every: 1500 });
  check("back on the screen, the light client checks the next header (the cache built again)", info.synced_height >= tip,
    `tip ${tip}, synced ${info.synced_height}`);
}

// ------------------------------------------------------------------------ the offline signer phase

/** The wallet password of the phase: its own, so that nothing can pass by the password of the earlier flow. */
const SIGNER_PASSWORD = "offline signer smoke password 2";
const WRONG_PASSWORD = "a password that is not the signer's";
/** Settings' sections (a Card names its section by its heading's id). */
const MODE_SECTION = 'section[aria-labelledby="signer-mode"]';
const CONNECTION_SECTION = 'section[aria-labelledby="connection"]';

/** The text of the first element `selector` names, white space made single, or null. */
const textOf = (selector) =>
  ev(`document.querySelector(${JSON.stringify(selector)})?.textContent.replace(/\\s+/g, ' ').trim() ?? null`);

/** The app's own log lines (tag `lataris`) that match `pattern`. */
const appLog = (pattern) => {
  try {
    return shell(`logcat -d -s lataris:I | grep "${pattern}"`).split("\n").map((l) => l.trim()).filter(Boolean);
  } catch {
    return [];
  }
};

/** Every peer of every regtest node now: its key (node and id), address, user agent and handshake. */
async function nodePeers() {
  const out = [];
  for (const i of NODES) {
    for (const p of await node(i).call("getpeerinfo")) {
      out.push({ key: `${i}:${p.id}`, node: i, addr: p.addr, subver: String(p.subver ?? ""), inbound: p.inbound === true, handshake: p.handshake === true });
    }
  }
  return out;
}

/** A peer that is an app's light client (user agent `/lataris-light:<version>/`), not a node (`/lataris:<version>/`). */
const isLightClient = (p) => p.subver.startsWith("/lataris-light");
const lightPeers = async () => (await nodePeers()).filter(isLightClient);

/** The phase's watch of the nodes' peers, while it runs (stopAll ends it). */
let signerWatcher = null;

/**
 * Watch the nodes' peers once a second from now on: a peer that was not there at `baseline` and is not a node, or any
 * light client, is a connection from the emulator. `stop()` ends the watch and says what it saw. A poll that fails is
 * counted, not skipped silently.
 */
function watchPeers(baseline) {
  const w = { polls: 0, failures: 0, violations: new Map(), busy: false, timer: null, stop: null };
  w.timer = setInterval(async () => {
    if (w.busy) return;
    w.busy = true;
    try {
      for (const p of await nodePeers()) {
        if (isLightClient(p) || (!baseline.has(p.key) && !p.subver.startsWith("/lataris:"))) w.violations.set(p.key, p);
      }
      w.polls++;
    } catch {
      w.failures++;
    } finally {
      w.busy = false;
    }
  }, 1000);
  w.stop = () => {
    clearInterval(w.timer);
    return w;
  };
  return w;
}

/** `0100007F:1F90` as `127.0.0.1:8080` (IPv4); an IPv6 address is left as the kernel writes it. */
function socketAddress(hex) {
  const [host, port] = hex.split(":");
  const ip = host.length === 8 ? host.match(/../g).reverse().map((b) => Number.parseInt(b, 16)).join(".") : host;
  return `${ip}:${Number.parseInt(port, 16)}`;
}

/** The app's own sockets from the kernel's tables (TCP and UDP, IPv4 and IPv6, any state), as "local -> remote state". */
function appSockets(uid) {
  const tables = shell("cat /proc/net/tcp /proc/net/tcp6 /proc/net/udp /proc/net/udp6 2>/dev/null; true");
  return tables.split("\n").filter((l) => /^\s*\d+:\s/.test(l)).map((l) => l.trim().split(/\s+/))
    .filter((f) => f[7] === uid)
    .map((f) => `${socketAddress(f[1])} -> ${socketAddress(f[2])} state ${f[3]}`);
}

/** One line of `appSockets`: to the runner's nodes (10.0.2.2), to the phone itself, or not connected (a listener-less UDP or unconnected socket). */
function toOwnNodeOrLocal(socket) {
  const remote = socket.split(" -> ")[1]?.split(" ")[0] ?? "";
  return /^(10\.0\.2\.2|127\.\d+\.\d+\.\d+|0\.0\.0\.0):\d+$/.test(remote)
    // The same in the kernel's IPv6 table: an IPv4-mapped 10.0.2.2 or 127.0.0.1, ::1, or all zeros.
    || /^(0{16}FFFF0000(0202000A|0100007F)|0{24}01000000|0{32}):\d+$/i.test(remote);
}

/**
 * What the device can say about a connection of the app that should not be there (log only, never a check): the
 * names the app's uid asked the resolver for (a debug image's `dumpsys dnsresolver` keeps them with the uid)
 * and the log's lines about the web view's own services.
 */
function whoConnects(uid) {
  const say = (title, text) => log(`    ${title}:\n${(text ?? "(no answer)").split("\n").slice(0, 80).join("\n")}`);
  const dns = tryShell("dumpsys dnsresolver 2>/dev/null", 60_000) ?? "";
  const lines = dns.split("\n");
  const byUid = lines.filter((l) => new RegExp(`\\b${uid}\\b`).test(l));
  say(`resolver lines naming uid ${uid}`, byUid.length > 0 ? byUid.join("\n") : "(none)");
  const at = lines.findIndex((l) => /DnsQueryLog/i.test(l));
  say("resolver query log", at >= 0 ? lines.slice(at, at + 60).join("\n") : "(no query log in the dump)");
  say("log lines (autofill, safe browsing, web view services, network)",
    tryShell("logcat -d -t 3000 2>/dev/null | grep -iE 'autofill|safebrowsing|safe_browsing|variations|cr_|chromium|googleapis|gstatic|NetworkSecurity' | tail -n 80"));
}

/** Run one step of the phase; a failure inside it says which. */
async function signerStep(name, fn) {
  log(`--- offline signer: ${name}`);
  try {
    return await fn();
  } catch (e) {
    if (e instanceof Error) e.message = `offline signer, step "${name}": ${e.message}`;
    throw e;
  }
}

/**
 * In the page: step the animated code on the screen by hand, with the page's own Pause and "Next frame" buttons, and give
 * back up to `limit` frames from the one shown: each frame's number, how many there are, and the drawing (the SVG's view box
 * and path, qr.tsx). A plain function: it is sent to the page as text.
 */
async function stepThroughCode(limit) {
  const wait = (ms) => new Promise((r) => setTimeout(r, ms));
  const root = () => document.querySelector(".animated-qr");
  const button = (re) => [...(root()?.querySelectorAll("button") ?? [])].find((b) => re.test(b.textContent.trim()));
  const look = () => {
    const r = root();
    const m = /(\d+) of (\d+)/.exec(r?.querySelector("p.hint")?.textContent ?? "");
    const svg = r?.querySelector("svg.qr");
    const d = svg?.querySelector("path")?.getAttribute("d");
    return m && svg && d ? { at: Number(m[1]), n: Number(m[2]), view: svg.getAttribute("viewBox"), d } : null;
  };
  const first = look();
  if (!first) throw new Error("no QR code is drawn where the animated code should be");
  if (first.n > 1 && !button(/^Next frame$/)) {
    button(/^Pause$/)?.click();
    for (let i = 0; i < 100 && !button(/^Next frame$/); i++) await wait(50);
    if (!button(/^Next frame$/)) throw new Error("the animated code can be neither paused nor stepped by hand");
  }
  const frames = [];
  const seen = new Set();
  for (let step = 0; step < limit; step++) {
    const now = look();
    if (!now) throw new Error("the drawing of the animated code went away");
    if (!seen.has(now.at)) {
      seen.add(now.at);
      frames.push(now);
    }
    if (first.n === 1 || seen.size >= now.n) break;
    button(/^Next frame$/).click();
    for (let i = 0; i < 300; i++) {
      await wait(10);
      const after = look();
      if (after && after.at !== now.at) break;
    }
  }
  return { n: first.n, frames };
}

/** In the page: what the export screen's ledger says (Signer.tsx, WatchSummaryLedger). */
function readExportLedger() {
  const text = (el) => (el ? el.textContent.replace(/\s+/g, " ").trim() : null);
  const rows = [...document.querySelectorAll("dl.ledger .ledger-row")];
  const row = (label) => rows.find((r) => text(r.querySelector("dt")) === label)?.querySelector("dd") ?? null;
  return {
    network: text(row("Network")),
    keys: text(row("Keys in this export")),
    receive: text(row("Receive addresses")),
    change: text(row("Change addresses")),
    first: row("First receive address")?.querySelector("code")?.textContent.replace(/\s+/g, "") ?? null,
  };
}

/** In the page: what the signer's review shows (Signer.tsx, SignerReview): the outputs by section, the totals, any refusal. */
function readReview() {
  const text = (el) => (el ? el.textContent.replace(/\s+/g, " ").trim() : null);
  const rows = [...document.querySelectorAll("dl.ledger .ledger-row")];
  const row = (label) => text(rows.find((r) => text(r.querySelector("dt")) === label)?.querySelector("dd"));
  const outputs = (id) =>
    [...document.querySelectorAll(`section[aria-labelledby="${id}"] .review-output`)].map((li) => ({
      address: li.querySelector(".hash-full code")?.textContent.replace(/\s+/g, "") ?? null,
      amount: text(li.querySelector(".amount-exact")),
    }));
  return {
    leaving: outputs("signer-leaving"),
    own: outputs("signer-own"),
    leavesTotal: row("Amount that leaves the wallet"),
    fee: row("Network fee"),
    feeRate: row("Fee rate"),
    refused: document.querySelector(".notice-warn[role=alert]") !== null,
  };
}

/** The frames of an animated code cannot be read here (no decoder, or one the decoder will not read): not a fault of the app. */
class Unreadable extends Error {}

/**
 * Every frame of the animated code on the page, as the text a camera would hand the wallet, in order: the page's own
 * buttons step through it, and each frame's drawing is read by the page's own decoder (qrframes.mjs). Throws `Unreadable`
 * when the decoder cannot be loaded or will not read a frame, and an ordinary error when the page does not draw the code
 * as it should (no drawing, no way to step it, a frame never shown).
 */
async function readAnimatedCode() {
  let decodeQr;
  try {
    decodeQr = await pageDecoder(repo);
  } catch (e) {
    throw new Unreadable(`the page's decoder cannot be loaded here (${e.message})`);
  }
  const found = new Map();
  let total = null;
  for (let round = 0; total === null || found.size < total; round++) {
    if (total !== null && round > Math.ceil(total / 25) + 5) break;
    const got = await inPage(stepThroughCode, 25);
    total = got.n;
    for (const f of got.frames) if (!found.has(f.at)) found.set(f.at, f);
  }
  if (found.size < total) throw new Error(`only ${found.size} of the ${total} frames of the animated code were seen`);
  const texts = [];
  for (let at = 1; at <= total; at++) {
    const f = found.get(at);
    const text = readSvg(decodeQr, f.view, f.d);
    if (text === null) throw new Unreadable(`frame ${at} of ${total}, drawn as a QR code, is not read by the page's decoder`);
    texts.push(text);
  }
  return texts;
}

/** The frames as a camera might hand them over: from the middle, and the first one twice (any order, copies allowed). */
function asRead(frames) {
  const mid = Math.floor(frames.length / 2);
  return [...frames.slice(mid), ...frames.slice(0, mid), frames[0]];
}

/**
 * The offline signer (docs/ANDROID.md, "Offline signer"), end to end on the emulator and the regtest nodes; see the top
 * of this file for the order of it. Checks print as the others do; what this phase cannot check is reported at its end.
 */
async function offlineSignerPhase() {
  log("=== the offline signer phase");
  let uid = "";
  let hostFunded = false;
  const sockets = [];
  let socketsBefore = [];
  let lightBefore = false;

  // The nodes' peers and the app's sockets, at a point of the phase where the app must be silent: a connection seen
  // fails the phase there, naming the step. That none was seen is reported at the end, with the proof that the means
  // of seeing it work.
  const quiet = (at) => {
    if (signerWatcher && signerWatcher.violations.size > 0) {
      check(`no connection from the emulator reaches a node (${at})`, false, JSON.stringify([...signerWatcher.violations.values()]));
    }
    const open = appSockets(uid);
    sockets.push({ at, n: open.length });
    if (open.length > 0) {
      whoConnects(uid);
      check(`the offline signer holds no socket (${at})`, false, open.join("; "));
    }
  };
  // A stretch of the phase in which nothing may connect, watched once a second.
  const observe = async (seconds, at) => {
    for (let i = 0; i < seconds; i++) {
      await sleep(1000);
      quiet(at);
    }
  };

  await signerStep("a fresh install of the smoke build", async () => {
    // What is installed (the release build, after the checks of FLAG_SECURE) goes with its data: the way this script
    // starts a build from nothing. Its connections to the nodes end with it.
    await killApp().catch(() => {});
    try {
      adb("uninstall", PKG);
    } catch {}
    await settle();
    await installApk(APK);
    uid = await until("the app's uid", () => shell(`pm list packages -U ${PKG}`).match(/uid:(\d+)/)?.[1] ?? null, { timeout: 30_000, every: 1000 });
    await until("the earlier app's connections to the nodes to end", async () => (await lightPeers()).length === 0, { timeout: 90_000, every: 1000 });
    shell("logcat -c");
    await startApp();
    await sleep(4000);
    await attach();
    await waitText(/Create a new wallet|Create a wallet/i, 120_000);
    screenshot("20-signer-first-screen");
    await pageHasNoWebRtc("offline signer phase, first screen");
  });

  await signerStep("the first screen offers the offline signer", async () => {
    const text = await pageText();
    check("the first screen offers to keep the keys on an offline phone", /Keep the keys on an offline phone/.test(text) && /Make this phone an offline signer/.test(text));
    // A new install is an ordinary wallet until the mode is chosen, and its light client starts at once (docs/ANDROID.md):
    // it is what the nodes' peer lists and the app's socket table are first shown to see.
    lightBefore = await until("the fresh install's light client at a node", async () => ((await lightPeers()).length > 0 ? true : null),
      { timeout: 60_000, every: 1000 }).catch(() => false);
    socketsBefore = appSockets(uid);
    log(`before the mode is chosen: light client at a node ${lightBefore}; the app's sockets ${JSON.stringify(socketsBefore)}`);
  });

  await signerStep("choose the offline signer", async () => {
    await click(/Make this phone an offline signer/i);
    await waitText(/I understand that this phone will not connect to the network in this mode/i);
    check("choosing the mode asks for no password while there is no wallet", !(await ev("!!document.querySelector('input[type=password]')")));
    screenshot("21-signer-setup");
    await tick("label.check input[type=checkbox]");
    await click(/Make this phone an offline signer/i);
    const state = await until("the app in the offline signer mode", async () => {
      const st = await ev("window.__LATARIS_SIGNER__.status()");
      return st.mode === "signer" ? st : null;
    }, { timeout: 120_000, every: 1000 });
    await waitText(/Set up the offline signer/i, 120_000);
    check("the app is an offline signer", state.mode === "signer" && state.signer_keys > 0 && state.error === null, JSON.stringify(state));
    log("the app's log:", appLog("the app.s mode").join(" | ") || "no line about its mode");
    screenshot("22-signer-welcome");
    // The light client stopped with the change: the nodes lose it, the app's socket table loses its connections.
    if (lightBefore) {
      const ended = await until("the app's connections to end once the mode is chosen",
        async () => (await lightPeers()).length === 0 && appSockets(uid).length === 0, { timeout: 90_000, every: 1000 }).then(() => true, () => false);
      check("choosing the offline signer ends the light client's connections (no peer at the nodes, no socket of the app)", ended,
        `peers ${JSON.stringify(await lightPeers())}, sockets ${JSON.stringify(appSockets(uid))}`);
    } else {
      notChecked("choosing the offline signer ends the light client's connections", "the fresh install's light client was not seen at a node before the choice");
    }
    signerWatcher = watchPeers(new Set((await nodePeers()).map((p) => p.key)));
    quiet("the mode is chosen");
  });

  await signerStep("create the signer's wallet", async () => {
    await click(/Create a (new )?wallet/i);
    await waitText(/Create the wallet/i);
    await fillEvery("input[type=password][autocomplete=new-password]", SIGNER_PASSWORD);
    screenshot("23-signer-password");
    await click(/Create the wallet/i);
    await until("the recovery words", () => ev("document.querySelectorAll('ol.words li').length === 24"), { timeout: 300_000 });
    const words = await ev("[...document.querySelectorAll('ol.words li')].map((li) => li.textContent.trim().replace(/^\\d+\\s*/, ''))");
    check("the offline signer's wallet shows 24 recovery words", words.length === 24 && words.every((w) => /^[a-z]+$/.test(w)));
    await ev("document.querySelector('.check input[type=checkbox]').click()");
    await click(/^Continue$/i);
    await until("the quiz's fields", () => ev("document.querySelectorAll('input[id^=word-]').length === 3"), { timeout: 60_000 });
    const asked = await ev("[...document.querySelectorAll('input[id^=word-]')].map((e) => Number(e.id.slice(5)))");
    for (const n of asked) await fill(`#word-${n}`, words[n - 1]);
    await click(/^Check$/i);
    await waitText(/Your wallet is ready/i, 60_000);
    await go("/");
    await waitText(/Read a payment/i, 60_000);
    const home = await pageText();
    check("the signer's home offers the export and the signing", /Show this wallet to your computer/.test(home) && /Read a payment/.test(home));
    screenshot("24-signer-home");
    quiet("the wallet is made");
  });

  await signerStep("Settings: the connection and the mode", async () => {
    await go("/settings");
    const connection = await until("Settings' Connection section", async () => await textOf(CONNECTION_SECTION), { timeout: 60_000, every: 500 });
    check("Settings' Connection says the light client is not running", /Not running/.test(connection) && /starts no light client/.test(connection), connection.slice(0, 200));
    const mode = await textOf(MODE_SECTION);
    check("Settings' Mode says offline signer", mode !== null && /Offline signer/.test(mode), (mode ?? "no Mode section").slice(0, 160));
    screenshot("25-signer-settings");
    quiet("Settings is open");
  });

  // The watch-only export, read off the screen.
  let exported = null;
  let frames = [];
  await signerStep("the watch-only export on the phone", async () => {
    await go("/signer/export");
    await waitText(/Show the export/i, 60_000);
    screenshot("26-signer-export-form");
    if (await ev("!!document.querySelector('input[type=password]')")) await fill("input[type=password]", SIGNER_PASSWORD);
    await click(/^Show the export$/i);
    await until("the export's animated code", () => ev("!!document.querySelector('.animated-qr svg.qr')"), { timeout: 300_000, every: 1000 });
    exported = await inPage(readExportLedger);
    log("the export screen:", JSON.stringify(exported));
    check("the export screen shows the keys, both ranges and the first receive address", /\d/.test(exported.keys ?? "") && /^0\D+49$/.test(exported.receive ?? "") && /^0\D+49$/.test(exported.change ?? "") && /^rlt/.test(exported.first ?? ""), JSON.stringify(exported));
    check("the wallet is locked again once the export is shown", (await walletRpc("getwalletinfo")).locked === true);
    screenshot("27-signer-export");
    try {
      frames = await readAnimatedCode();
    } catch (e) {
      if (!(e instanceof Unreadable)) throw e;
      notChecked("reading the export, and everything that needs it (the watch-only wallet, the payment, the signature)", e.message);
      return;
    }
    check("every frame of the export is read off the screen as an LTRW frame", frames.length > 1 && frames.every((f, i) => f.startsWith(`LTRW/${i + 1}/${frames.length}/`)), `${frames.length} frames`);
    quiet("the export is shown");
  });

  // The computer: a watch-only wallet from the frames, coins, a payment.
  let payee = null;
  let minerAddr = null;
  let created = null;
  let expected = null;
  if (frames.length > 0) {
    await signerStep("the host's watch-only wallet", async () => {
      await startWatch();
      const seen = await watch.call("decodewatchframes", { frames: asRead(frames) });
      check("the host reads the export: regtest, the keys and ranges the phone shows, the same first address",
        seen.network === "regtest" && String(seen.keys) === (exported.keys ?? "").replace(/\D/g, "") && seen.receive.from === 0 && seen.receive.to === 49
          && seen.change.from === 0 && seen.change.to === 49 && seen.first_address === exported.first,
        `${seen.network}, ${seen.keys} keys, ${seen.first_address}`);
      await watch.call("createwatchonly", { keys: asRead(frames) });
      // It scans the chain (of at least one block) before it hands out its first address.
      minerAddr = await otherNewAddress();
      await mine(1, minerAddr);
      const info = await until("the watch-only wallet's first scan", async () => {
        const i = await watch.call("getwalletinfo");
        return i.rescanning ? null : i;
      }, { timeout: 180_000, every: 1000 });
      check("the host's wallet made from the frames is watch-only and hands out the phone's first address", info.kind === "watchonly" && (await watch.call("getreceiveaddress")) === exported.first, `${info.kind}`);
      // A coinbase to the phone's first address, matured by 101 more blocks; the payment goes to a fresh address of the other side.
      payee = await otherNewAddress();
      await mine(1, exported.first);
      await mine(101, minerAddr);
      const coins = await until("the watch-only wallet's spendable coin", async () => {
        const b = await watch.call("getbalances");
        return b.confirmed_units > 0 ? b : null;
      }, { timeout: 180_000, every: 1500 });
      check("the host's watch-only wallet has a spendable coin at the phone's address", coins.confirmed_units > 0, JSON.stringify(coins).slice(0, 160));
      hostFunded = true;
      created = await watch.call("createpslt", { outputs: { [payee]: "1.5" }, fee_rate: 2 });
      expected = await watch.call("decodepslt", { pslt: created.pslt });
      check("the host builds an unsigned payment of 1.5 LTR to another address", typeof created.pslt === "string" && expected.fee_units > 0, `fee ${expected.fee}`);
    });

    await signerStep("the phone reviews and signs the payment", async () => {
      const unsigned = (await watch.call("encodepsltframes", { pslt: created.pslt, frame_bytes: 1000 })).frames;
      await go("/signer/sign");
      await fillArea("textarea", asRead(unsigned).join("\n"));
      await click(/^Read the payment$/i);
      await waitText(/Check before you sign/i, 120_000);
      const review = await inPage(readReview);
      log("the review:", JSON.stringify(review));
      screenshot("28-signer-review");
      check("the review shows the destination address and the amount",
        review.leaving.length === 1 && review.leaving[0].address === payee && review.leaving[0].amount === "1.50000000 LTR" && review.leavesTotal === "1.50000000 LTR",
        JSON.stringify(review.leaving));
      check("the review shows the fee", review.fee === `${expected.fee} LTR`, `${review.fee} (the host's reading: ${expected.fee}); fee rate ${review.feeRate}`);
      check("the review shows the change as the wallet's own, and no refusal", review.own.length >= 1 && !review.refused, JSON.stringify(review.own));

      // A wrong password: refused, nothing signed, the wallet still locked.
      await fill("input[type=password]", WRONG_PASSWORD);
      await click(/^Sign$/);
      const message = await until("the refusal of the wrong password", () => textOf("p.field-error[role=alert]"), { timeout: 180_000, every: 1000 });
      const afterWrong = await pageText();
      check("a wrong password is refused and nothing is signed", !/The signed payment/.test(afterWrong) && (await walletRpc("getwalletinfo")).locked === true, message);
      screenshot("29-signer-wrong-password");
      quiet("after a wrong password");

      // The right one signs, and the wallet is locked again.
      await fill("input[type=password]", SIGNER_PASSWORD);
      await click(/^Sign$/);
      await until("the signed payment's animated code", () => ev("!!document.querySelector('.animated-qr svg.qr')"), { timeout: 300_000, every: 1000 });
      await waitText(/Signed\. The wallet is locked again/i, 30_000);
      check("the right password signs, and the wallet is locked again", (await walletRpc("getwalletinfo")).locked === true);
      screenshot("30-signer-signed");
      quiet("after the signature");

      // The signed payment, off the screen, to the host: finalised, sent, mined, received.
      let signedFrames = [];
      try {
        signedFrames = await readAnimatedCode();
      } catch (e) {
        if (!(e instanceof Unreadable)) throw e;
        notChecked("the signed payment taken back to the host, sent, mined and received", e.message);
        return;
      }
      check("every frame of the signed payment is read off the screen as an LTRP frame", signedFrames.length >= 1 && signedFrames.every((f, i) => f.startsWith(`LTRP/${i + 1}/${signedFrames.length}/`)), `${signedFrames.length} frames`);
      const back = await watch.call("decodepsltframes", { frames: asRead(signedFrames) });
      const sent = await watch.call("finalizepslt", { pslt: back.pslt, broadcast: true });
      await until("the signed payment in the node's mempool", async () => (await node(0).call("getrawmempool")).includes(sent.txid), { timeout: 60_000 });
      await mine(1, minerAddr);
      const tx = await until("the node's block with the payment", async () => {
        const t = await watch.call("gettransaction", [sent.txid]);
        return t.confirmations >= 1 ? t : null;
      }, { timeout: 120_000, every: 1000 });
      check("the node confirmed the payment the phone signed", tx.confirmations >= 1 && !(await node(0).call("getrawmempool")).includes(sent.txid), `${sent.txid}, ${tx.confirmations} confirmation(s)`);
      const got = await until("the other side receives 1.5 LTR", async () => {
        const txs = await other.call("listtransactions");
        return txs.find((t) => !t.coinbase && num(t.received) === 1.5 && t.confirmations >= 1) ?? null;
      }, { timeout: 120_000, every: 1500 });
      check("the destination received the amount the phone signed", num(got.received) === 1.5, JSON.stringify(got).slice(0, 200));
    });
  }

  // The way back online.
  await signerStep("Settings: going online is refused without the password", async () => {
    await go("/settings");
    await until("Settings' Mode section", async () => await textOf(MODE_SECTION), { timeout: 60_000, every: 500 });
    await click(/^Use this phone as an ordinary wallet$/i, MODE_SECTION);
    await waitText(/will connect to the network with the keys of this wallet/i);
    await tick(`${MODE_SECTION} input[type=checkbox]`);
    screenshot("31-signer-go-online");
    const offered = await ev(`(() => {
      const b = [...document.querySelectorAll(${JSON.stringify(`${MODE_SECTION} button`)})].find((x) => /ordinary wallet/.test(x.textContent));
      return b ? !b.disabled : null;
    })()`);
    check("the page offers no way online without a password, though the change is confirmed", offered === false, `button enabled: ${offered}`);
    // What a script in the page could do: send the tick without a password. The app itself refuses.
    const without = await ev("window.__LATARIS_SIGNER__.choose('online', true)");
    check("the app refuses to go online without the password, though the change is confirmed", without.outcome === "password_refused" && without.state.mode === "signer", JSON.stringify(without).slice(0, 200));
    // A wrong password typed in the page.
    await fill(`${MODE_SECTION} input[type=password]`, WRONG_PASSWORD);
    await click(/^Use this phone as an ordinary wallet$/i, MODE_SECTION);
    await waitText(/did not accept the password/i, 180_000);
    const stillSigner = await ev("window.__LATARIS_SIGNER__.status()");
    check("a wrong password is refused and the app stays an offline signer", stillSigner.mode === "signer", JSON.stringify(stillSigner).slice(0, 160));
    screenshot("32-signer-refused");
    await observe(8, "after the refused changes");
    const connection = await textOf(CONNECTION_SECTION);
    check("after the refusals Settings still says the light client is not running", connection !== null && /Not running/.test(connection), (connection ?? "").slice(0, 160));
  });

  const watched = signerWatcher.stop();
  check("no connection from the emulator reached a node while the app was an offline signer", watched.violations.size === 0 && watched.polls >= 10,
    `${watched.polls} polls of the nodes' peers (${watched.failures} failed), ${JSON.stringify([...watched.violations.values()])}`);

  await signerStep("Settings: going online with the right password", async () => {
    await fill(`${MODE_SECTION} input[type=password]`, SIGNER_PASSWORD);
    await click(/^Use this phone as an ordinary wallet$/i, MODE_SECTION);
    await until("the app in the ordinary mode", async () => {
      const st = await ev("window.__LATARIS_SIGNER__.status()");
      return st.mode === "online" ? st : null;
    }, { timeout: 240_000, every: 1000 });
    await waitText(/Ordinary wallet, connected to the network/i, 180_000);
    log("the app's log:", appLog("the app.s mode").join(" | ") || "no line about its mode");
    screenshot("33-signer-online");
    const light = await until("the light client at a node", async () => {
      const l = (await lightPeers()).filter((p) => p.handshake);
      return l.length > 0 ? l : null;
    }, { timeout: 180_000, every: 1000 });
    check("the light client connects to the regtest node once the app is online", light.length > 0, light.map((p) => `${p.addr} ${p.subver}`).join(", "));
    const online = appSockets(uid);
    log("the app's sockets while online:", JSON.stringify(online));
    await go("/settings");
    const connection = await until("Settings' Connection lists the node", async () => {
      const c = await textOf(CONNECTION_SECTION);
      return c !== null && /10\.0\.2\.2:3860\d/.test(c) ? c : null;
    }, { timeout: 120_000, every: 1000 });
    check("Settings' Connection lists the regtest node and no longer says not running", !/Not running/.test(connection), connection.slice(0, 200));
    screenshot("34-signer-online-settings");

    // The socket tables saw nothing while the app was a signer: shown to see anything once it is online.
    const quietSamples = sockets.length;
    if (socketsBefore.length > 0 || online.length > 0) {
      check("the app held no socket at any of the checks while it was an offline signer (the same tables showed its sockets online)", sockets.every((s) => s.n === 0),
        `${quietSamples} readings; online: ${(online.length > 0 ? online : socketsBefore).slice(0, 3).join("; ")}`);
    } else {
      notChecked("the app held no socket while it was an offline signer", "the kernel's socket tables showed none of the app's sockets even while it was online, so a reading of none proves nothing");
    }

    // The wallet, scanned from the chain: the balance the host's watch-only wallet (the same keys) has.
    const tip = await node(0).call("getblockcount");
    await until("the app at the tip", async () => {
      const i = await walletRpc("getwalletinfo");
      return i.synced_height >= tip ? i : null;
    }, { timeout: 300_000, every: 2000 });
    if (hostFunded) {
      const want = await watch.call("getbalances");
      await until("the app's balance to be the host's", async () => (await walletRpc("getbalances")).confirmed_units === want.confirmed_units, { timeout: 180_000, every: 2000 }).catch(() => null);
      const have = await walletRpc("getbalances");
      check("the wallet's balance after going online is the chain's: the host's watch-only wallet of the same keys has it", have.confirmed_units === want.confirmed_units && want.confirmed_units > 0,
        `app ${have.confirmed_units} units, host ${want.confirmed_units} units`);
    } else {
      notChecked("the wallet's balance after going online", "no coin was sent to the phone's keys in this run, so the host has nothing to compare with");
    }
    await go("/");
    await sleep(1500);
    screenshot("35-signer-online-overview");
  });

  notChecked("reading the animated QR code with a camera", "the host reads the drawing of each frame with the page's own decoder; the camera, the screen, the light and the speed of a loop are not in it, and the emulated camera shows no code");
  notChecked("biometric unlock before a signature", "the image has the fingerprint sensor and no enrolled print (its framework restarts during enrolment, docs/ANDROID.md)");
  notChecked("flight mode", "the emulator's network stays up: the phase counted the nodes' peers and the app's sockets instead, which is what flight mode would hide");
  notChecked("a real device", "this is an x86_64 emulator: an arm64 phone, its Keystore, its camera and its memory limits are not tested");
  notChecked("a forged change label and a fee above the limit refused on the phone", "tested on the host only (apps/mobile/src-tauri/tests/offline_signer.rs)");
  notChecked("going online with a wallet on the other network too", "no wallet on another network here; tested on the host (lib.rs tests)");
}

async function finish() {
  // Restart the app: the wallet is still there, locked, and the session is renewed without the user.
  await killApp();
  await sleep(1500);
  await startApp();
  await sleep(4000);
  await attach();
  await waitText(/Overview|Balance|Receive/i, 120_000);
  const info = await walletRpc("getwalletinfo");
  check("the wallet survives a restart", info.loaded === true, JSON.stringify(info).slice(0, 160));
  screenshot("14-after-restart");

  // The release build (no smoke override): FLAG_SECURE per screen (docs/ANDROID.md, "Security"). It has no debugging
  // port, so its screen is read and tapped through uiautomator. On the first screen (Welcome: no wallet, nothing
  // secret) the page lifts the protection; on the restore screen, where recovery words are typed, it is on again
  // before the screen is drawn: the screen's text is only there once the app has confirmed the flag.
  if (fs.existsSync(RELEASE_APK)) {
    adb("uninstall", PKG);
    await settle();
    adb("install", "-r", RELEASE_APK);
    await startApp();
    const restoreLink = await until("the release build's first screen (Welcome)", () => onScreen(/Restore from recovery words/i), {
      timeout: 120_000,
      every: 2000,
    });
    const lifted = await until("FLAG_SECURE lifted on the first screen", () => (windowFlags().secure ? null : true), {
      timeout: 60_000,
      every: 1000,
    }).catch(() => false);
    check("the release build allows screenshots of an ordinary screen (Welcome: FLAG_SECURE off)", lifted === true,
      windowFlags().flags.slice(0, 120));
    screenshot("15-release-build-welcome");
    shell(`input tap ${restoreLink.x} ${restoreLink.y}`);
    // The label of the restore screen's first field, near its top (its button is below the fold, where a dump does
    // not reach). The first screen has no element that is exactly these words.
    // The flag coming back on after the tap is the other sign that the screen changed, should the dump not show
    // the label.
    await until("the restore screen", () => onScreen(/^\s*Recovery words\s*$/i) ?? (windowFlags().secure ? true : null), {
      timeout: 60_000,
      every: 1000,
    });
    const onRestore = windowFlags();
    log("release window flags on the restore screen:", onRestore.flags.slice(0, 200));
    check("the release build's window has FLAG_SECURE while recovery words are typed (Restore)", onRestore.secure,
      onRestore.flags.slice(0, 120));
    screenshot("16-release-build-restore-secure");
    // Leaving the secret screen lifts it again (Android's back goes back in the page's history).
    shell("input keyevent KEYCODE_BACK");
    const back = await until("the first screen again", () => onScreen(/Restore from recovery words/i), {
      timeout: 30_000,
      every: 1000,
    }).catch(() => null);
    if (back === null) {
      notChecked("leaving the restore screen lifts FLAG_SECURE", "back did not return to the first screen");
    } else {
      const again = await until("FLAG_SECURE lifted again", () => (windowFlags().secure ? null : true), {
        timeout: 30_000,
        every: 1000,
      }).catch(() => false);
      check("leaving the restore screen lifts FLAG_SECURE", again === true, windowFlags().flags.slice(0, 120));
    }
  }

  // The offline signer, from a fresh install of the smoke build (it leaves that build installed).
  if (SIGNER_PHASE) await offlineSignerPhase();
  else notChecked("the offline signer phase", ONE_NODE ? "it runs in the two-node run only" : "--no-signer");
  return uninstall();
}

async function uninstall() {
  await killApp().catch(() => {});
  adb("uninstall", PKG);
  await settle();
  check("the app is uninstalled", !shell("pm list packages").includes(PKG));
}

// Ctrl-C or a kill of this script still stops what it started.
for (const sig of ["SIGINT", "SIGTERM"]) {
  process.on(sig, () => {
    void stopAll().then(() => process.exit(130));
  });
}

/**
 * What the device says after a failure: whether its framework and the app run, the memory, why Android says the app
 * ended, what the low-memory killer and the kernel killed, the app's and its WebView's last lines. Each command has
 * its own time limit and none can fail the report. (`logcat -t N -s tag` takes the last N lines of everything and
 * then filters them, which showed nothing: the lines are filtered first here, then cut.)
 */
function diagnose() {
  const say = (what, cmd, keep = 3000) => {
    const out = tryShell(cmd, 60_000);
    log(`${what}:${out === null ? " no answer" : `\n${out.trim().slice(-keep) || "(nothing)"}`}`);
  };
  say("device", `echo "framework (surfaceflinger, system_server): $(pidof surfaceflinger) $(pidof system_server)"; `
    + `echo "app: $(pidof ${PKG} || echo not running)"; echo "user 0: $(am get-started-user-state 0 2>&1 | tail -n 1)"; `
    + `grep -E "^(MemTotal|MemFree|MemAvailable|SwapTotal|SwapFree):" /proc/meminfo`);
  say("why the app ended, as Android recorded it", `dumpsys activity exit-info ${PKG} | head -n 16`);
  say("low-memory kills", `logcat -d -s lowmemorykiller:I | grep "Kill '" | tail -n 15 | sed -E "s/ +[0-9]+ +[0-9]+ I lowmemorykiller: Kill / /; s/, uid [0-9]+//; s/ rss, .*; reason/ rss; reason/"`);
  say("the app and its WebView", `logcat -d -s lataris:* RustStdoutStderr:* AndroidRuntime:E chromium:E cr_ChildProcessConn:W | tail -n 60`, 6000);
  say("crashes", `logcat -d -b crash | tail -n 25`);
  say("kernel", `logcat -d -b kernel | grep -i -E "out of memory|oom-kill|killed process|received SIG(ABRT|SEGV|BUS)" | tail -n 15`);
  // The largest processes, the total at each importance (what the low-memory killer chooses by), and the totals.
  say("memory", `m="$(dumpsys -t 40 meminfo)"; echo "$m" | sed -n '/Total PSS by process/,/Total PSS by OOM adjustment/p' | sed -n '2,13p'; `
    + `echo "$m" | sed -n '/Total PSS by OOM adjustment/,/Total PSS by category/p' | grep -E "^ {4}[0-9,]+K: "; `
    + `echo "$m" | grep -E "^ *(Total RAM|Free RAM|Used RAM|Lost RAM|ZRAM):"`, 4000);
}

let failed = null;
try {
  await main();
} catch (e) {
  failed = e;
  log("FAILED:", e.stack ?? e);
  try {
    // A page that still has its socket is given 15 s to say what it shows.
    if (ws?.readyState === WebSocket.OPEN) {
      log("page text:", String(await Promise.race([pageText(), sleep(15_000).then(() => "(no answer in 15 s)")])).slice(0, 800));
    }
  } catch {}
  try {
    screenshot("failure");
  } catch {}
  diagnose();
} finally {
  // --hold-on-fail: keep the emulator and nodes up (and this heavy job holding its lock) until the
  // file <out>/release exists or 40 minutes pass, so a failure can be looked at on the live device.
  if (failed && process.argv.includes("--hold-on-fail")) {
    log(`HOLDING: touch ${path.join(OUT, "release")} to stop everything (CDP on tcp:${CDP_PORT}, adb ready)`);
    const end = Date.now() + 40 * 60_000;
    while (Date.now() < end && !fs.existsSync(path.join(OUT, "release"))) await sleep(2000);
  }
  await stopAll();
  fs.writeFileSync(path.join(OUT, "result.json"), JSON.stringify({ results, failed: failed?.message ?? null }, null, 2));
  log(`logs kept in ${work}`);
}
process.exit(failed ? 1 : 0);
