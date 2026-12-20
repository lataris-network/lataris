#!/usr/bin/env node
// The emulator smoke test of Lataris Miner (docs/ANDROID.md, "Lataris Miner"). apps/mobile/scripts/smoke.mjs is the
// wallet's: the emulator, adb and page-driving code below is that one's, trimmed to what the miner needs.
//
//   scripts/heavy.sh node apps/miner/scripts/smoke.mjs --apk <smoke apk> [--out <dir>] [--bin <dir>] [--dry]
//
// One heavy job: it starts a regtest `latarisd` and a regtest `ltr-walletd` (which only gives a payout address), a
// headless x86_64 emulator (android-37, 16 KB pages), installs the SMOKE build of the app (built with
// apps/miner/scripts/build-apk.sh --smoke 10.0.2.2:<p2p port>: it mines on regtest through that one node only, the
// test-only override whose marker LATARIS-SMOKE-OVERRIDE the release check looks for), and drives the app's page over
// the WebView's debugging port the way a person would:
//
//   Settings -> the payout address typed and saved -> Start mining on the battery (the system asks for notifications,
//   the test allows it, and the page does not call them off; the service waits for the charger and holds no wake lock)
//   -> Stop -> plugged in -> Start mining (an earlier pause must not stick) -> the foreground service runs (foreground,
//   with a wake lock and its notification) -> the app mines until the node has accepted blocks that pay the address ->
//   unplugged: hashing stops at once, the core is paused 30 s then ends, the wake lock gone within 50 s and not after ->
//   plugged in: the core starts once the charger has stayed 15 s, and it mines again -> hot with the screen on: it
//   waits, the core paused, the wake lock held -> cool: it mines again at once -> hot with the screen off: the core ends
//   at once, no wake lock -> cool, screen on: it mines again -> battery saver: it waits -> a quick Stop then Start goes on mining -> Stop mining ends the service -> mining in the background, which
//   goes on until Stop (docs/ANDROID.md, "Lataris Miner"): Start, then the app swiped away from the recent apps (its
//   task removed, as the recents screen does): the service, its notification and the node's accepted blocks go on
//   without the window -> the miner's process killed by PID with no window: Android starts it again and it mines ->
//   the app updated in place (install -r): it mines again without being opened -> the emulator rebooted: it mines again
//   without being opened -> the app opened: the page shows the running miner, one miner process, one service -> the
//   miner's process killed with the window open: it comes back and the page follows -> Stop, reboot: it stays off ->
//   0.1.1's settings (mining_on true, no resume_allowed) and an update over them: nothing starts until the app is
//   opened -> off the charger (the emulator's battery), reboot: the service waits with no core (no core start in the
//   log, under 3 s of CPU in a minute), then mines once the charger is connected -> the notification's own Stop ->
//   notifications taken back, then a reboot: no mining until the app is opened, and the page says why; the app closed
//   with notifications off: mining stops until it is opened again -> uninstall.
//
// This image restarts its whole framework when an activity's task is removed (see settle): if the swipe does that,
// every app's process ends with it, and the test says so plainly instead of claiming the miner outlived the swipe; the
// miner must then still come back by itself (Android sends BOOT_COMPLETED again after such a restart).
//
// --dry runs the node and the wallet only (no emulator): their RPC and the payout check of the regtest blocks, a
// development aid. It stops everything it started, by PID, when it ends or fails. Exit 0 only if every check passed.

import { execFileSync, spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const repo = path.resolve(here, "../../..");
const arg = (name, dflt) => {
  const i = process.argv.indexOf(`--${name}`);
  return i > 0 ? process.argv[i + 1] : dflt;
};
const APK = path.resolve(arg("apk", path.join(here, "../out/lataris-miner-x86_64-smoke.apk")));
const OUT = path.resolve(arg("out", path.join(here, "../smoke-out")));
const BIN = path.resolve(arg("bin", path.join(repo, "target/debug")));
const DRY = process.argv.includes("--dry");
const PKG = "org.lataris.miner";
// Ports of their own: the wallet's smoke test (38601-38622, 39222) can run beside this one on a developer's machine.
const P2P = 38701;
const RPC = 38711;
const WALLETD_RPC = 38721;
const CDP_PORT = 39322;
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
const work = fs.mkdtempSync(path.join(os.tmpdir(), "lataris-miner-smoke-"));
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


// ---------------------------------------------------------------------------------------- the node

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

const node = {
  dir: path.join(work, "node"),
  call: (m, p) => jsonrpc(RPC, cookieAuth(path.join(work, "node", "regtest", ".cookie")), m, p),
};

async function startNode() {
  fs.mkdirSync(node.dir, { recursive: true });
  spawnLogged("latarisd", path.join(BIN, "latarisd"), [
    "--network", "regtest", "--log", "info", "--datadir", node.dir,
    "--rpcport", String(RPC), "--p2pport", String(P2P),
    // One 256 MiB RandomX cache (rebuilt at regtest's key change): with the emulator and the app's own cache, two
    // would leave this one-heavy-job machine too little memory.
    "--randomxcaches", "1",
  ]);
  await until("the node's rpc", async () => (await node.call("getblockcount")) >= 0, { timeout: 60_000 });
  log("regtest node up at height", await node.call("getblockcount"));
}

// ------------------------------------------------- a payout address (a wallet that only makes one)

const other = {
  dir: path.join(work, "other-wallet"),
  call(method, params = []) {
    return jsonrpc(WALLETD_RPC, cookieAuth(path.join(this.dir, ".cookie")), method, params);
  },
};

async function payoutAddress() {
  fs.mkdirSync(other.dir, { recursive: true });
  spawnLogged("walletd", path.join(BIN, "ltr-walletd"), [
    "--network", "regtest", "--datadir", node.dir, "--walletdir", other.dir,
    "--rpcport", String(WALLETD_RPC), "--node-url", `http://127.0.0.1:${RPC}/`, "--poll-ms", "300",
  ]);
  await until("walletd", async () => Boolean(await other.call("getwalletinfo")), { timeout: 60_000 });
  await other.call("createwallet", [PASSWORD]);
  const address = await other.call("getnewaddress");
  log("payout address", address);
  return address;
}

/**
 * The heights above the genesis whose coinbase pays `address`, with the node's tip. The app mines block after block on
 * regtest, so the heights already read are kept and only the new ones are asked for.
 */
const scan = { next: 1, paying: [] };
async function blocksPaying(address) {
  const tip = await node.call("getblockcount");
  for (; scan.next <= tip; scan.next++) {
    const block = await node.call("getblock", [await node.call("getblockhash", [scan.next]), 2]);
    if (block.tx[0].vout.some((o) => o.lock?.address === address)) scan.paying.push(scan.next);
  }
  return { tip, paying: scan.paying };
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

/**
 * Make adbd root, only if it is not root already. `adb root` restarts adbd, which drops every `adb forward`, the page's
 * debugging socket among them: so it is done before attaching to a page (attach() calls this), never in the middle.
 */
function ensureRoot() {
  if ((tryShell("id -u") ?? "").trim() === "0") return;
  adb("root");
  execFileSync(adbBin, ["wait-for-device"], { timeout: 120_000 });
  for (let i = 0; i < 60 && (tryShell("id -u") ?? "").trim() !== "0"; i++) execFileSync("sleep", ["1"]);
}

/** Kill the app's process the way Android's low-memory killer does (no task removal, so no framework restart). */
function killApp() {
  ensureRoot();
  return until("the app to be killed", () => {
    try {
      shell(`kill -9 $(pidof ${PKG})`);
    } catch {}
    return shell(`pidof ${PKG} || true`).trim() === "";
  }, { timeout: 30_000, every: 1000 });
}

/** The miner's own process (`org.lataris.miner:miner`, where the service runs), its PID(s) or "". */
const minerPid = () => (tryShell(`pidof ${PKG}:miner`) ?? "").trim();
/** The window's process, its PID or "". */
const windowPid = () => (tryShell(`pidof ${PKG}`) ?? "").trim();
/** The app's lines in the log (Kotlin's and Rust's tag). */
const minerLog = () => tryShell("logcat -d -s lataris-miner:*", 60_000) ?? "";

/** Kill the miner's process by its PID, as Android's low-memory killer does; its PID. */
async function killMiner() {
  ensureRoot();
  const pid = await until("the miner's process", () => minerPid(), { timeout: 60_000, every: 1000 });
  shell(`kill -9 ${pid}`);
  await until("the miner's process to end", () => minerPid() !== pid, { timeout: 30_000, every: 500 });
  return pid;
}

/** The CPU time of process `pid` so far, in clock ticks (user + system, /proc/<pid>/stat; needs root). */
function cpuTicks(pid) {
  const st = tryShell(`cat /proc/${pid}/stat`) ?? "";
  const rest = st.slice(st.lastIndexOf(")") + 2).split(" ");
  return Number(rest[11]) + Number(rest[12]);
}

/** The app's own data folder (Context.getDataDir(), Tauri's app_data_dir()). */
const DATA_DIR = `/data/user/0/${PKG}`;

/** Write `settings.json` into the app's data folder as the app would have (owner, mode, SELinux label); needs root. */
function writeSettings(json) {
  const owner = (tryShell(`stat -c %u:%g ${DATA_DIR}`) ?? "").trim();
  if (!/^\d+:\d+$/.test(owner)) throw new Error(`the app's data folder has no owner: "${owner}"`);
  const file = `${DATA_DIR}/settings.json`;
  shell(`echo '${JSON.stringify(json)}' > ${file} && chown ${owner} ${file} && chmod 600 ${file} && restorecon ${file}`);
  return shell(`cat ${file}`).trim();
}

/** Tap the action whose text matches `re` in the notification shade (expanded for it); false if it is not there. */
async function tapNotificationAction(re) {
  tryShell("cmd statusbar expand-notifications");
  await sleep(3000);
  const dump = tryShell("uiautomator dump /sdcard/ui.xml > /dev/null 2>&1; cat /sdcard/ui.xml", 60_000) ?? "";
  const node = (dump.match(/<node [^>]*>/g) ?? []).find((n) => re.test(n.match(/ text="([^"]*)"/)?.[1] ?? ""));
  const b = node?.match(/bounds="\[(\d+),(\d+)\]\[(\d+),(\d+)\]"/);
  if (b) shell(`input tap ${Math.floor((Number(b[1]) + Number(b[3])) / 2)} ${Math.floor((Number(b[2]) + Number(b[4])) / 2)}`);
  await sleep(2000);
  tryShell("cmd statusbar collapse");
  return Boolean(b);
}

/** The app's task in the recent apps, its id or null. */
function taskId() {
  const stacks = tryShell("am stack list") ?? "";
  const m = stacks.match(new RegExp(`taskId=(\\d+): ${PKG.replace(/\./g, "\\.")}/`));
  if (m) return m[1];
  const recents = tryShell("dumpsys activity recents") ?? "";
  return recents.match(new RegExp(`#(\\d+) [^\\n]*A=\\d+:${PKG.replace(/\./g, "\\.")}\\b`))?.[1] ?? null;
}

/** Reboot the emulator and wait until its framework has booted and settled (the setup of startEmulator persists in /data).
 * `keepBattery`: leave the battery as the emulator's hardware says (the test set it with `adb emu power`). */
async function reboot({ keepBattery = false } = {}) {
  log("rebooting the emulator");
  if (ws) ws.onclose = null;
  try {
    ws?.close();
  } catch {}
  try {
    adb("reboot");
  } catch {}
  await sleep(10_000);
  execFileSync(adbBin, ["wait-for-device"], { timeout: 420_000 });
  await until("the emulator to boot again", booted, { timeout: 420_000, every: 3000 });
  const fw = await settle();
  // Back on the charger at 25 C: a reboot forgets the test's battery values.
  if (!keepBattery) tryShell("dumpsys battery set ac 1; dumpsys battery set temp 250");
  log("rebooted, framework", fw);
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
  for (const [k, v] of [["hw.ramSize", EMU_MEMORY], ["disk.dataPartition.size", "8G"], ["hw.fingerprint", "yes"]]) {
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

// ------------------------------------------------------------------------------- driving the page (CDP)

let ws;
let nextId = 1;
const pending = new Map();

async function attach() {
  // Root first: becoming root later would restart adbd and drop this page's forward.
  ensureRoot();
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

/** Click the first visible button or link whose text matches `re`. */
async function click(re) {
  await until(`a control "${re}"`, () =>
    ev(`(() => {
      const re = ${re.toString()};
      const el = [...document.querySelectorAll('button, a, [role=button]')]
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

/**
 * The page has no WebRTC (the wallet app's src-tauri/src/no_webrtc.js, which this app includes; docs/ANDROID.md, "What the
 * app connects to"): the WebView's proxy cut-off does not stop WebRTC's UDP, so the app takes the entry points away
 * before the page's scripts run. The page must not have `RTCPeerConnection` and must not be able to make one. A fresh
 * frame made by a script is read too: Android does not say whether a document-start script runs in such a frame, so what
 * it finds is reported, and it fails nothing (a gap the docs name).
 */
async function pageHasNoWebRtc() {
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
    return { type: typeof RTCPeerConnection, left: left(window), constructs, inFrame };
  })()`);
  check("the page has no WebRTC: RTCPeerConnection is undefined and cannot be constructed",
    seen.type === "undefined" && seen.left.length === 0 && !seen.constructs, JSON.stringify(seen));
  if (seen.inFrame.length === 0) check("a new empty frame has no WebRTC either", true, "the document-start script ran in it");
  else notChecked("a new empty frame has no WebRTC either", `known gap: the frame still has ${seen.inFrame.join(", ")} (docs/ANDROID.md says a frame a script makes is not shown to be covered)`);
}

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


async function stopAll() {
  try {
    if (ws) ws.close();
  } catch {}
  try {
    if (!DRY) adb("emu", "kill");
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



// ------------------------------------------------------------------------- the app, as the page and the phone show it

/** The app's own state (the command the page polls), as the page sees it. */
const status = () => ev("window.__TAURI_INTERNALS__.invoke('miner_status')");
/** Wait until the app's status satisfies `ok`; the last status is in the failure. */
async function untilStatus(what, ok, timeout = 120_000) {
  let last = null;
  try {
    return await until(what, async () => {
      last = await status();
      return ok(last) ? last : null;
    }, { timeout, every: 1000 });
  } catch (e) {
    throw new Error(`${e.message}; last status ${JSON.stringify(last)?.slice(0, 600)}`);
  }
}
/** The foreground service's record in `dumpsys activity services` (empty when it is not running). */
const serviceRecord = () => tryShell(`dumpsys activity services ${PKG}`) ?? "";
const serviceRuns = () => /ServiceRecord\{[^}]*org\.lataris\.miner\/\.MiningService/.test(serviceRecord());
/** Whether the miner holds its wake lock now: only the N lines under "Wake Locks: size=N" (the locks held now) count,
 * since Android 14 and newer also print a log of recent acquires and releases ("Wake Lock Log") with the same tag. */
const wakeLocked = () => {
  const lines = (tryShell("dumpsys power") ?? "").split(/\r?\n/);
  const i = lines.findIndex((l) => /^\s*Wake Locks: size=\d+\s*$/.test(l));
  if (i < 0) return lines.some((l) => l.includes("LatarisMiner:mining"));
  const n = Number(lines[i].match(/size=(\d+)/)[1]);
  return lines.slice(i + 1, i + 1 + n).some((l) => l.includes("LatarisMiner:mining"));
};
/** The miner's ongoing notification (its record in `dumpsys notification`, with the Stop action), or "". */
function miningNotice() {
  const notice = tryShell("dumpsys notification --noredact") ?? "";
  return notice.split(/\n(?=\s*NotificationRecord)/).find((r) => r.includes(PKG) && /Stop/.test(r)) ?? "";
}
/** How many MiningService records Android has (one miner: at most one). */
const serviceCount = () => (serviceRecord().match(/ServiceRecord\{[^}]*org\.lataris\.miner\/\.MiningService/g) ?? []).length;
/** Wait until the node has accepted a block paying `address` that it did not have before; the scan. */
async function morePaying(address, what, timeout = 360_000) {
  const before = (await blocksPaying(address)).paying.length;
  return until(what, async () => {
    const r = await blocksPaying(address);
    return r.paying.length > before ? r : null;
  }, { timeout, every: 3000 });
}
/**
 * A run of the miner that ends within two minutes of its start counts as a quick end (ResumeRules.QUICK_MS), and
 * quick ends in a row make the service wait longer each time: the test lets each run mine that long before it ends it,
 * so what it checks is the plain coming back.
 */
const RUN_MS = 130_000;
let runSince = 0;
async function letItRun() {
  const left = RUN_MS - (Date.now() - runSince);
  if (left > 0) {
    log(`letting this run mine ${Math.ceil(left / 1000)} s more before it is ended (no quick end)`);
    await sleep(left);
  }
}

/** Tap "Allow" on the system's notification permission dialog (Android 13 and newer), found in the screen's UI dump. */
const allowNotifications = () =>
  until("the notification permission dialog", () => {
    const dump = tryShell("uiautomator dump /sdcard/ui.xml > /dev/null 2>&1; cat /sdcard/ui.xml", 60_000) ?? "";
    const node = (dump.match(/<node [^>]*>/g) ?? []).find((n) => /permission_allow_button|text="Allow"/.test(n));
    const b = node?.match(/bounds="\[(\d+),(\d+)\]\[(\d+),(\d+)\]"/);
    if (!b) return false;
    shell(`input tap ${Math.floor((Number(b[1]) + Number(b[3])) / 2)} ${Math.floor((Number(b[2]) + Number(b[4])) / 2)}`);
    return true;
  }, { timeout: 60_000, every: 2000 });
/** Move the page: `#settings` or the main view. */
const view = (hash) => ev(`(location.hash = ${JSON.stringify(hash)}, location.hash)`);

async function main() {
  check("the smoke APK exists", DRY || fs.existsSync(APK), APK);
  await startNode();
  const address = await payoutAddress();
  if (DRY) {
    const before = (await blocksPaying(address)).paying.length;
    await node.call("generatetoaddress", [2, address]);
    const after = await blocksPaying(address);
    check("a regtest block pays the payout address", after.paying.length === before + 2, JSON.stringify(after));
    return;
  }
  await startEmulator();

  await until("the APK to install", () => {
    try {
      // -g: every runtime permission is granted, including POST_NOTIFICATIONS (Android 13 and newer).
      adb("install", "-r", "-g", APK);
      return true;
    } catch (e) {
      log("install failed, retrying:", String(e.message).split("\n")[0].slice(0, 120));
      return false;
    }
  }, { timeout: 120_000, every: 5000 });
  // Every runtime permission was granted by the install (-g: the smoke build also asks for local network access); the
  // notification one is taken back, so the first Start asks for it as it does on a person's phone (Android 13 and newer).
  tryShell(`pm revoke ${PKG} android.permission.POST_NOTIFICATIONS`);
  // The phone is on the charger at 25 C (the emulator says so by default; said again, so a run never depends on it).
  tryShell("dumpsys battery set ac 1; dumpsys battery set temp 250");
  await startApp();
  await sleep(4000);
  await attach();
  await waitText(/Start mining/i, 120_000);
  screenshot("01-main");

  const marker = shell(`logcat -d | grep -c "LATARIS-SMOKE-OVERRIDE" || true`).trim();
  check("the smoke build says it mines on regtest through the test node only", Number(marker) > 0, `marker lines ${marker}`);
  const uid = shell(`pm list packages -U ${PKG}`).match(/uid:(\d+)/)?.[1] ?? "";
  const tcp = shell("cat /proc/net/tcp /proc/net/tcp6");
  const listeners = tcp.split("\n").filter((l) => /^\s*\d+:\s/.test(l)).map((l) => l.trim().split(/\s+/)).filter((f) => f[3] === "0A" && f[7] === uid);
  check("the app listens on no port", listeners.length === 0, `uid ${uid}, listeners ${JSON.stringify(listeners)}`);
  await pageHasNoWebRtc();

  // Without an address the page says what to do and starts nothing.
  const first = await status();
  check("at first it is stopped, charging only, two threads", first.phase === "stopped" && first.settings.charging_only === true && first.settings.threads === 2,
    JSON.stringify(first.settings));
  const asksForNotifications = first.notifications === false;
  if (!asksForNotifications) notChecked("the first Start asks for notifications", "this image has no notification permission to take back (before Android 13)");
  await click(/Start mining/i);
  await waitText(/Enter a payout address\./);

  // Settings: the address typed into the field, saved with the button, as a person does it.
  await view("#settings");
  await waitText(/Payout address/i);
  screenshot("02-settings");
  await fill("#payout", "not an address");
  await click(/^Save$/i);
  await waitText(/not a valid address/i);
  await fill("#payout", address);
  await click(/^Save$/i);
  await waitText(/Saved\./i);
  const saved = await status();
  check("the payout address is saved", saved.settings.payout_address === address, saved.settings.payout_address);

  // A Start on the battery, then a Stop, then a Start on the charger: the pause of the first run must not stick, and
  // the first Start asks for the notification (the person allows it), after which the page must not call them off.
  tryShell("dumpsys battery unplug");
  await view("#");
  tryShell("logcat -c");
  await click(/Start mining/i);
  if (asksForNotifications) await allowNotifications();
  const onBattery = await untilStatus("the first run to wait for the charger", (s) => s.phase === "paused" && s.pause === "not_charging", 120_000);
  if (asksForNotifications) {
    check("the notification the person just allowed is not called off", onBattery.notifications === true && !/Notifications are off/.test(await pageText()),
      `notifications ${onBattery.notifications}`);
  }
  await until("the service to run", () => serviceRuns(), { timeout: 30_000, every: 1000 });
  await sleep(2000);
  check("waiting for the charger, the service holds no wake lock and starts no core", !wakeLocked() && !/the mining core starts/.test(minerLog()),
    minerLog().slice(-300));
  await click(/Stop mining/i);
  await untilStatus("the first run to stop", (s) => s.phase === "stopped", 60_000);
  await until("the first service to end", () => !serviceRuns(), { timeout: 30_000, every: 1000 });
  tryShell("dumpsys battery set ac 1");
  await click(/Start mining/i);
  const mining = await untilStatus("the app to mine", (s) => s.phase === "mining", 240_000);
  check("after a Stop on the battery, a Start on the charger mines (no pause from the earlier run)", mining.phase === "mining" && mining.pause === null,
    JSON.stringify({ height: mining.height, peers: mining.peers, pause: mining.pause }));
  check("the app mines", mining.phase === "mining", JSON.stringify({ height: mining.height, peers: mining.peers }));
  screenshot("03-mining");
  const record = serviceRecord();
  check("the foreground service runs in the foreground, with its type", serviceRuns() && /isForeground=true/.test(record), record.slice(0, 300));
  check("the partial wake lock is held while mining", wakeLocked());
  const mine = miningNotice();
  check("its notification has a Stop action", /Stop/.test(mine) && /Mining|Reading|Starting/.test(mine), mine.slice(0, 400).replace(/\s+/g, " "));
  const start = await node.call("getblockcount");
  const accepted = await until("the node to accept blocks that pay the address", async () => {
    const r = await blocksPaying(address);
    return r.paying.length >= 2 ? r : null;
  }, { timeout: 300_000, every: 3000 });
  check("the node accepted blocks mined by the app, paying the payout address", accepted.paying.length >= 2 && accepted.tip > start,
    `from ${start} to ${accepted.tip}, paying at ${accepted.paying.slice(0, 6).join(",")}`);
  const withFound = await untilStatus("a found block in the list", (s) => s.found.length > 0, 60_000);
  check("the app lists the blocks it found", withFound.found.length > 0, JSON.stringify(withFound.found[0]));
  check("a regtest build links no explorer", withFound.explorer === null, String(withFound.explorer));
  screenshot("04-found");

  // The rules (MiningRules.CoreGate). The screen on, as a person looking at the page; heat is tried with it off too.
  tryShell("input keyevent KEYCODE_WAKEUP; wm dismiss-keyguard");
  // Unplugged, with "mine only while charging": hashing stops at once; the core is only paused for 30 s (a loose charger
  // never ends it), then ends, with the wake lock held until that moment and never after; plugged in again, the core
  // starts once the charger has stayed for 15 s (not before), and it mines again.
  tryShell("logcat -c");
  const unplugAt = Date.now();
  tryShell("dumpsys battery unplug");
  const waiting = await untilStatus("the app to wait for the charger", (s) => s.phase === "paused" && s.pause === "not_charging", 15_000);
  check("unplugged, hashing stops at once (waiting, no hash rate)", waiting.pause === "not_charging" && waiting.hashrate_hs === 0,
    `after ${((Date.now() - unplugAt) / 1000).toFixed(1)} s`);
  screenshot("05-paused-not-charging");
  await sleep(Math.max(0, unplugAt + 20_000 - Date.now()));
  check("20 s unplugged: the core is paused, not ended (a loose charger never ends it)", !/the mining core ends/.test(minerLog()));
  const coreGone = await until("the core to end and its wake lock to go", () => (/the mining core ends/.test(minerLog()) && !wakeLocked() ? Date.now() : null),
    { timeout: Math.max(1_000, unplugAt + 50_000 - Date.now()), every: 1000 });
  check("unplugged, the core ends and the wake lock goes within the idle delay and a margin (30 s + 5 s + 15 s)", coreGone - unplugAt <= 50_000,
    `after ${((coreGone - unplugAt) / 1000).toFixed(1)} s`);
  await sleep(15_000);
  const stillWaiting = await status();
  check("and after that no wake lock, still waiting and why", !wakeLocked() && stillWaiting.phase === "paused" && stillWaiting.pause === "not_charging" && stillWaiting.wanted,
    JSON.stringify({ phase: stillWaiting.phase, pause: stillWaiting.pause }));
  tryShell("logcat -c");
  const plugAt = Date.now();
  tryShell("dumpsys battery set ac 1");
  await until("the core to start again on the charger", () => /the mining core starts/.test(minerLog()), { timeout: 60_000, every: 1000 });
  const resumedAfter = (Date.now() - plugAt) / 1000;
  check("plugged in again, the core starts once the charger has stayed 15 s, not before", resumedAfter >= 14 && resumedAfter <= 45, `after ${resumedAfter.toFixed(1)} s`);
  await untilStatus("the app to mine again", (s) => s.phase === "mining", 180_000);
  check("plugged in again, it mines again", true);

  // Hot with the screen on: it waits at once, the core only paused (it would end after 5 minutes, the wake lock held
  // until then); cool again, it mines again at once (the core is still there).
  tryShell("logcat -c");
  tryShell("dumpsys battery set temp 450");
  const hot = await untilStatus("the app to wait for the heat", (s) => s.phase === "paused" && s.pause === "hot", 15_000);
  check("hot, it waits", hot.pause === "hot");
  screenshot("06-paused-hot");
  await sleep(10_000);
  check("hot with the screen on: the core is paused, not ended, and the wake lock is held until it is due", !/the mining core ends/.test(minerLog()) && wakeLocked());
  tryShell("dumpsys battery set temp 250");
  await untilStatus("the app to mine again when cool", (s) => s.phase === "mining", 20_000);
  check("cool again, it mines again at once", true);

  // Hot with the screen off: nobody is using the phone, so the core ends at once and nothing holds it awake; cool and
  // the screen on again, it mines again.
  // This image's framework sometimes crashes when it stores the picture of a window that leaves the screen
  // (SnapshotPersistQueue): every app ends with it. The app is then opened again, as a person would.
  const fwBeforeSleep = framework();
  if (ws) ws.onclose = null;
  tryShell("input keyevent KEYCODE_SLEEP");
  const screenOff = await until("the screen to be off", () => /mWakefulness=(Asleep|Dozing)/.test(tryShell("dumpsys power") ?? ""), { timeout: 15_000, every: 1000 })
    .catch(() => false);
  if (!screenOff) {
    notChecked("hot with the screen off ends the core at once", "the screen could not be turned off on this image (KEYCODE_SLEEP, dumpsys power)");
  } else {
    tryShell("logcat -c");
    tryShell("dumpsys battery set temp 450");
    await until("the core to end at once (hot, screen off)", () => /the mining core ends/.test(minerLog()), { timeout: 20_000, every: 1000 });
    await sleep(3000);
    check("hot with the screen off: the core ends at once and no wake lock is held", !wakeLocked(), minerLog().slice(-300));
  }
  tryShell("dumpsys battery set temp 250");
  tryShell("input keyevent KEYCODE_WAKEUP; wm dismiss-keyguard");
  await sleep(3000);
  if (framework() !== fwBeforeSleep || windowPid() === "") {
    log("the framework restarted while the screen was off: the app is opened again");
    await settle();
    tryShell("dumpsys battery set ac 1; dumpsys battery set temp 250");
    await startApp();
    await sleep(4000);
  }
  await attach();
  await untilStatus("the app to mine again when cool and the screen is on", (s) => s.phase === "mining", 180_000);
  check("cool again with the screen on, it mines again", true);

  // Battery saver (off the charger, where Android allows it): it waits, and says why; off again and on the charger, it
  // mines again.
  tryShell("dumpsys battery unplug");
  tryShell("cmd power set-mode 1; settings put global low_power 1");
  let saver = null;
  try {
    saver = await untilStatus("the app to wait for battery saver", (s) => s.phase === "paused" && s.pause === "battery_saver", 30_000);
  } catch (e) {
    if (/mBatterySaverEnabled=true|mIsPowerSaveMode=true|powerSaveMode=true/i.test(tryShell("dumpsys power") ?? "")) throw e;
    notChecked("battery saver holds the miner", "this image did not turn battery saver on (cmd power set-mode, low_power)");
  }
  if (saver) check("battery saver on, it waits for it", saver.pause === "battery_saver");
  tryShell("cmd power set-mode 0; settings put global low_power 0");
  tryShell("dumpsys battery set ac 1");
  await untilStatus("the app to mine again after battery saver", (s) => s.phase === "mining", 180_000);
  check("battery saver off and on the charger, it mines again", true);

  // A quick Stop then Start: the old service ends late, and must not stop the new run's miner.
  await ev("(async () => { const t = window.__TAURI_INTERNALS__; await t.invoke('miner_stop'); await t.invoke('miner_start'); return true; })()");
  await untilStatus("the new run to mine", (s) => s.phase === "mining", 240_000);
  await sleep(15_000);
  const quick = await status();
  check("a quick Stop then Start goes on mining after the old service has ended", quick.phase === "mining" && quick.wanted === true && serviceRuns(),
    JSON.stringify({ phase: quick.phase, wanted: quick.wanted }));

  // Stop ends the service.
  await click(/Stop mining/i);
  const stopped = await untilStatus("the app to stop", (s) => s.phase === "stopped", 60_000);
  await until("the service to end", () => !serviceRuns(), { timeout: 30_000, every: 1000 });
  check("Stop mining ends the miner and the service, and keeps it off", stopped.phase === "stopped" && stopped.settings.mining_on === false);
  // The service's last step, after Android has let the service go: the core's threads end, then the lock is released.
  const released = Date.now();
  const none = await until("the wake lock to be released", () => !wakeLocked(), { timeout: 15_000, every: 500 }).catch(() => false);
  check("no wake lock is left", none === true, `${none ? "released" : "still held"} after ${Date.now() - released} ms ${(tryShell("dumpsys power") ?? "").split("\n").filter((l) => /LatarisMiner/.test(l)).join(" | ").slice(0, 400)}`);

  // ------------------------------------------------------------------ in the background, until Stop
  await click(/Start mining/i);
  await untilStatus("the app to mine", (s) => s.phase === "mining", 240_000);
  runSince = Date.now();
  tryShell("logcat -c");

  // Swiped away: the app's task removed, as the recent apps screen does.
  const task = taskId();
  check("the app has a task in the recent apps", task !== null, String(task));
  const beforeSwipe = { fw: framework(), miner: minerPid(), window: windowPid() };
  shell(`am stack remove ${task}`);
  await until("the app's task to be gone", () => taskId() === null, { timeout: 30_000, every: 1000 });
  if (ws) ws.onclose = null;
  const fwAfterSwipe = await settle();
  const restartedBySwipe = fwAfterSwipe !== beforeSwipe.fw;
  // The window's process ends with its task (Android kills a removed task's processes that run no foreground service);
  // should it linger here, it is ended by PID, as Android would, so what follows runs with no window at all.
  if (!restartedBySwipe && windowPid() !== "") {
    log("the window's process outlived its task; ending it by PID");
    await killApp();
  }
  log("swiped away:", JSON.stringify({ before: beforeSwipe, framework: fwAfterSwipe, window: windowPid(), miner: minerPid() }));
  if (restartedBySwipe) {
    notChecked("the miner's process outlives the swipe itself", "this image restarted its whole framework when the task was removed, which ends every app's process (see settle)");
    await until("the miner to come back by itself after the framework restart", () => serviceRuns() && minerPid() !== "", { timeout: 300_000, every: 2000 });
    check("after that restart the miner came back by itself (BOOT_COMPLETED, mining was on)", /BOOT_COMPLETED: mining was on/.test(minerLog()), minerLog().slice(-400));
    runSince = Date.now();
  } else {
    check("swiped away, the miner's process lives on (same PID) and the window's process is gone",
      minerPid() === beforeSwipe.miner && beforeSwipe.miner !== "" && windowPid() === "",
      JSON.stringify({ before: beforeSwipe, miner: minerPid(), window: windowPid() }));
  }
  check("swiped away, the foreground service runs, with its notification and Stop", serviceRuns() && /isForeground=true/.test(serviceRecord()) && miningNotice() !== "",
    miningNotice().slice(0, 300).replace(/\s+/g, " "));
  const afterSwipe = await morePaying(address, "the node to accept a block mined after the swipe");
  check("swiped away, the node goes on accepting the app's blocks", true, `paying at ${afterSwipe.paying.slice(-3).join(",")}, tip ${afterSwipe.tip}`);

  // Android ends the miner's process (no window): it starts the service again, which mines again.
  await letItRun();
  tryShell("logcat -c");
  const killed = await killMiner();
  await until("the miner's process to come back by itself", () => minerPid() !== "" && minerPid() !== killed && serviceRuns(), { timeout: 300_000, every: 2000 });
  runSince = Date.now();
  const restartLog = minerLog();
  check("killed with no window, Android starts the miner again and it may be a foreground service",
    /service start \([^)]*\): mining is on/.test(restartLog) && !/refused the foreground service/.test(restartLog) && /isForeground=true/.test(serviceRecord()),
    restartLog.slice(-500));
  await morePaying(address, "the node to accept a block mined after the kill");
  check("killed with no window, it mines again (the node accepts its blocks)", windowPid() === "", `window ${windowPid() || "not running"}`);

  // Updated in place (the same APK again, as an update does): it mines again without being opened.
  await letItRun();
  tryShell("logcat -c");
  adb("install", "-r", APK);
  await until("the miner to come back after the update", () => serviceRuns() && /MY_PACKAGE_REPLACED: mining was on/.test(minerLog()), { timeout: 300_000, every: 2000 });
  runSince = Date.now();
  await morePaying(address, "the node to accept a block mined after the update");
  check("updated, it mines again without being opened (MY_PACKAGE_REPLACED)", windowPid() === "", `window ${windowPid() || "not running"}`);

  // Rebooted: once the phone is unlocked (this image has no lock screen), it mines again without being opened.
  await letItRun();
  await reboot();
  await until("the miner to start after the reboot", () => serviceRuns() && minerPid() !== "", { timeout: 300_000, every: 2000 });
  runSince = Date.now();
  check("rebooted, the boot receiver starts the miner because mining was on", /BOOT_COMPLETED: mining was on/.test(minerLog()), minerLog().slice(-400));
  await morePaying(address, "the node to accept a block mined after the reboot");
  check("rebooted, it mines without the app being opened", windowPid() === "" && miningNotice() !== "", `window ${windowPid() || "not running"}`);
  check("no quick end was counted along the way (no pause, nothing given up)", !/ended quickly/.test(minerLog()), minerLog().slice(-300));

  // Opened again: the page shows the running miner, not "off", and only one miner runs.
  await startApp();
  await sleep(4000);
  await attach();
  const reopened = await untilStatus("the page's first state", () => true, 60_000);
  check("opened again, the page shows mining on, not off", reopened.wanted === true && reopened.phase !== "stopped", JSON.stringify({ phase: reopened.phase, wanted: reopened.wanted }));
  await untilStatus("the page to show the miner mining", (s) => s.phase === "mining", 240_000);
  await sleep(5000);
  check("one miner: one miner process and one service", minerPid() !== "" && !minerPid().includes(" ") && serviceCount() === 1,
    `miner pids "${minerPid()}", service records ${serviceCount()}`);
  screenshot("07-reopened-mining");

  // The miner's process killed with the window open: the window lives on, the miner comes back and the page follows.
  await letItRun();
  const windowBefore = windowPid();
  const killedOpen = await killMiner();
  await until("the miner's process to come back", () => minerPid() !== "" && minerPid() !== killedOpen && serviceRuns(), { timeout: 300_000, every: 2000 });
  runSince = Date.now();
  const back = await untilStatus("the page to show the miner mining again", (s) => s.phase === "mining", 300_000);
  check("killed with the window open, the window lives on (same process), the miner comes back and the page shows it mining",
    back.phase === "mining" && back.wanted === true && windowBefore !== "" && windowPid() === windowBefore,
    `window ${windowBefore} -> ${windowPid()}`);

  // Stop, then a reboot: it stays off.
  await click(/Stop mining/i);
  const off = await untilStatus("the app to stop", (s) => s.phase === "stopped", 60_000);
  await until("the service to end", () => !serviceRuns(), { timeout: 30_000, every: 1000 });
  check("Stop turns mining off and keeps it off", off.settings.mining_on === false && off.wanted === false);
  await reboot();
  await until("the boot receiver to have read the settings", () => /BOOT_COMPLETED: mining is off/.test(minerLog()), { timeout: 240_000, every: 3000 });
  const offAt = (await blocksPaying(address)).paying.length;
  await sleep(60_000);
  check("stopped, then rebooted: no service, no notification, no new block", !serviceRuns() && miningNotice() === "" && (await blocksPaying(address)).paying.length === offAt,
    `service ${serviceRuns()}, paying blocks ${offAt}`);
  await startApp();
  await sleep(4000);
  await attach();
  const stillOff = await untilStatus("the page's state after the reboot", () => true, 60_000);
  await sleep(5000);
  check("opened after the reboot, the page shows it off and nothing started", stillOff.phase === "stopped" && stillOff.wanted === false && !serviceRuns(),
    JSON.stringify({ phase: stillOff.phase, wanted: stillOff.wanted }));
  screenshot("08-stopped-after-reboot");

  // ------------------------------------------------------------- the review's additions
  // An update over the settings of 0.1.1 (one process: swiping the app away stopped mining but left mining_on true,
  // and its text promised that nothing starts by itself): nothing may start until the app is opened.
  await killApp();
  ensureRoot();
  for (const pid of minerPid().split(" ").filter(Boolean)) shell(`kill -9 ${pid}`);
  await until("no process of the app", () => minerPid() === "" && windowPid() === "", { timeout: 30_000, every: 1000 });
  const published = { payout_address: address, network: "main", threads: 2, charging_only: true, fast_mode: false, mining_on: true };
  log("0.1.1's settings written:", writeSettings(published));
  tryShell("logcat -c");
  const beforeUpdate = (await blocksPaying(address)).paying.length;
  adb("install", "-r", APK);
  await until("the boot receiver to have read 0.1.1's settings", () => /MY_PACKAGE_REPLACED: mining was left on before/.test(minerLog()), { timeout: 120_000, every: 2000 });
  await sleep(60_000);
  check("updated over 0.1.1's settings (mining_on true, never allowed): nothing starts by itself",
    !serviceRuns() && miningNotice() === "" && (await blocksPaying(address)).paying.length === beforeUpdate, minerLog().slice(-300));
  await startApp();
  await sleep(4000);
  await attach();
  const opened = await untilStatus("the opened app to mine", (s) => s.phase === "mining", 300_000);
  runSince = Date.now();
  check("opened, it mines (the person sees it), and may now come back by itself", opened.wanted && opened.settings.resume_allowed === true,
    JSON.stringify(opened.settings));

  // Off the charger after a reboot: the service waits with no core at all, then mines once the charger is connected.
  await letItRun();
  tryShell("dumpsys battery reset");
  adb("emu", "power", "ac", "off");
  adb("emu", "power", "status", "discharging");
  await reboot({ keepBattery: true });
  if (/AC powered: true/.test(tryShell("dumpsys battery") ?? "")) {
    notChecked("no core while waiting for the charger after a reboot", "the emulator's battery could not be set off the charger (adb emu power)");
    tryShell("dumpsys battery set ac 1");
  } else {
    await until("the service to start after the reboot (it waits for the charger)", () => serviceRuns() && minerPid() !== "", { timeout: 300_000, every: 2000 });
    ensureRoot();
    await sleep(20_000);
    const pid = minerPid();
    const cpu0 = cpuTicks(pid);
    await sleep(60_000);
    const cpu1 = cpuTicks(pid);
    const tick = Number((tryShell("getconf CLK_TCK") ?? "100").trim()) || 100;
    const cpuSeconds = (cpu1 - cpu0) / tick;
    const waitLog = minerLog();
    check("off the charger after a reboot: no core (no core start in the log, under 3 s of CPU in a minute), and the notification says why",
      minerPid() === pid && !/the mining core starts/.test(waitLog) && cpuSeconds < 3 && /not charging/i.test(miningNotice()),
      `cpu ${cpuSeconds.toFixed(2)} s in 60 s, notification ${miningNotice().slice(0, 200).replace(/\s+/g, " ")}`);
    adb("emu", "power", "ac", "on");
    adb("emu", "power", "status", "charging");
    await morePaying(address, "the node to accept a block once the charger is connected");
    check("on the charger, the core starts and it mines", /the mining core starts/.test(minerLog()));
    runSince = Date.now();
    tryShell("dumpsys battery set ac 1; dumpsys battery set temp 250");
  }

  // The notification's own Stop: mining off at once, kept off.
  await until("the miner's notification", () => miningNotice() !== "", { timeout: 120_000, every: 2000 });
  const fwBeforeShade = framework();
  const tapped = await tapNotificationAction(/^stop$/i);
  if (framework() !== fwBeforeShade) {
    notChecked("the notification's own Stop", "this image restarted its framework when the notification shade was drawn");
    await settle();
  } else {
    check("the notification's Stop button is there and was tapped", tapped);
    await until("the service to end after the notification's Stop", () => !serviceRuns(), { timeout: 60_000, every: 1000 });
    await startApp();
    await sleep(4000);
    await attach();
    const afterNotice = await untilStatus("the page's state", () => true, 60_000);
    check("the notification's Stop turned mining off and kept it off", afterNotice.wanted === false && afterNotice.settings.mining_on === false && !serviceRuns(),
      JSON.stringify({ phase: afterNotice.phase, wanted: afterNotice.wanted }));
  }

  // Notifications denied, then a reboot: no mining until the app is opened (nothing of it would be visible).
  if (windowPid() === "") {
    await startApp();
    await sleep(4000);
    await attach();
  }
  await waitText(/Start mining/i, 60_000);
  await click(/Start mining/i);
  await untilStatus("the app to mine", (s) => s.phase === "mining", 240_000);
  runSince = Date.now();
  await letItRun();
  if (ws) ws.onclose = null;
  // Taking a permission back ends the app's processes; the sticky restart must not mine without notifications. If the
  // framework crashes at that moment (see above), it comes back without having stored the change, and the app is right
  // to mine: the step is done again, and judged only with the permission taken back and the framework still the same.
  for (let tries = 1; ; tries += 1) {
    const fw = framework();
    tryShell("logcat -c");
    tryShell(`pm revoke ${PKG} android.permission.POST_NOTIFICATIONS`);
    await sleep(30_000);
    const granted = /android\.permission\.POST_NOTIFICATIONS: granted=true/.test(tryShell(`dumpsys package ${PKG}`) ?? "");
    if (framework() === fw && !granted) break;
    if (tries === 4) throw new Error(`the permission could not be taken back (granted ${granted}; the framework restarts each time)`);
    log("the framework restarted while the permission was taken back: once more");
    await settle();
  }
  check("notifications taken back: the miner does not come back by itself", !serviceRuns(), minerLog().slice(-300));
  await reboot();
  await until("the boot receiver to have seen notifications off", () => /notifications are off/.test(minerLog()), { timeout: 240_000, every: 3000 });
  const deniedAt = (await blocksPaying(address)).paying.length;
  await sleep(60_000);
  check("notifications off, then a reboot: no service and no block until the app is opened", !serviceRuns() && (await blocksPaying(address)).paying.length === deniedAt);
  await startApp();
  await sleep(4000);
  await attach();
  const visible = await untilStatus("the opened app to mine", (s) => s.phase === "mining", 300_000);
  check("opened with notifications off, it mines, and the page says that a restart needs notifications",
    visible.notifications === false && /does not continue by itself after the phone restarts/.test(await pageText()), `notifications ${visible.notifications}`);
  // The app closed with notifications off: nothing of the mining could be seen, so it stops until the app is opened.
  tryShell("logcat -c");
  if (ws) ws.onclose = null;
  await killApp();
  await until("mining to stop once the app is closed (notifications off)", () => !serviceRuns(), { timeout: 90_000, every: 2000 });
  check("closed with notifications off, mining stops until the app is opened (mining stays on)", /mining stops until the app is opened/.test(minerLog()),
    minerLog().slice(-300));
  await startApp();
  await sleep(4000);
  await attach();
  const reopenedOff = await untilStatus("the reopened app to mine", (s) => s.phase === "mining", 300_000);
  check("opened again, it mines again", reopenedOff.wanted === true);
  await click(/Stop mining/i);
  await untilStatus("the app to stop", (s) => s.phase === "stopped", 60_000);
  tryShell(`pm grant ${PKG} android.permission.POST_NOTIFICATIONS`);

  // Uninstall.
  await killApp().catch(() => {});
  adb("uninstall", PKG);
  await settle();
  check("the app is uninstalled", !shell("pm list packages").includes(PKG));
  tryShell("dumpsys battery reset");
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
  say("the app and its WebView", `logcat -d -s lataris-miner:* RustStdoutStderr:* AndroidRuntime:E chromium:E cr_ChildProcessConn:W | tail -n 60`, 6000);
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
  if (!DRY) {
    try {
      screenshot("failure");
    } catch {}
    diagnose();
  }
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
