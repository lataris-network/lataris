#!/usr/bin/env node
// The emulator smoke test of the Android app (docs/ANDROID.md, "Smoke test on an emulator").
//
//   scripts/heavy.sh node apps/mobile/scripts/smoke.mjs --apk <smoke apk> [--out <dir>] [--bin <dir>]
//
// One heavy job: it starts two regtest `latarisd` (with --blockfilterindex) and a regtest `ltr-walletd` (the
// other side), a headless x86_64 emulator (android-37, 16 KB pages, 2.25 GB), installs the SMOKE build of the
// app (built with scripts/build-apk.sh --smoke 10.0.2.2:<p2p1>,10.0.2.2:<p2p2>: it connects to those two
// nodes only), and drives the app's page over the WebView's debugging port:
//
//   create a wallet (words, quiz) -> coins mined to it on regtest -> seen at 1 confirmation -> confirmed at 3
//   -> mature -> sent back to the other wallet, which receives them -> the app in the background gives its RandomX
//   cache back and checks the next block's header after it returns -> restart -> screenshots -> uninstall.
//
// It stops everything it started, by PID, when it ends or fails. Exit 0 only if every check passed.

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
const APK = path.resolve(arg("apk", path.join(here, "../out/lataris-x86_64-smoke.apk")));
const RELEASE_APK = arg("release-apk", path.join(here, "../out/lataris-x86_64.apk"));
const OUT = path.resolve(arg("out", path.join(here, "../smoke-out")));
const BIN = path.resolve(arg("bin", path.join(repo, "target/debug")));
const PKG = "org.lataris.wallet";
const P2P = [38601, 38602];
const RPC = [38611, 38612];
const WALLETD_RPC = 38621;
const CDP_PORT = 39222;
const AVD = "lataris-smoke";
/** The image's apps the test does not use, turned off to leave the app memory (see startEmulator). */
const UNUSED_APPS = [
  "com.google.android.as", "com.google.android.as.oss", "com.google.android.googlequicksearchbox", "com.android.chrome",
  "com.google.android.apps.messaging", "com.google.android.dialer", "com.android.camera2", "com.google.android.partnersetup",
  "com.google.android.gm", "com.google.android.youtube", "com.google.android.apps.photos", "com.google.android.apps.maps",
  "com.google.android.apps.youtube.music", "com.google.android.apps.docs", "com.google.android.calendar",
];
const PASSWORD = "smoke test password 1";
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

async function until(what, fn, { timeout = 60_000, every = 500 } = {}) {
  const end = Date.now() + timeout;
  let last;
  for (;;) {
    try {
      const v = await fn();
      if (v) return v;
    } catch (e) {
      last = e;
    }
    if (Date.now() > end) throw new Error(`timed out waiting for ${what}${last ? `: ${last.message ?? last}` : ""}`);
    await sleep(every);
  }
}

function adb(...args) {
  return execFileSync(adbBin, args, { encoding: "utf8", maxBuffer: 64 << 20 });
}
const shell = (cmd) => adb("shell", cmd);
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
  for (const i of [0, 1]) {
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
  for (const i of [0, 1]) await until(`node${i} rpc`, async () => (await node(i).call("getblockcount")) >= 0, { timeout: 60_000 });
  await node(0).call("addnode", [`127.0.0.1:${P2P[1]}`, "add"]);
  log("two regtest nodes up");
}

async function mine(n, address) {
  await node(0).call("generatetoaddress", [n, address]);
  // Both nodes must have it, and both must have built their filters, before the app is asked.
  const tip = await node(0).call("getblockcount");
  await until("node1 at the tip", async () => (await node(1).call("getblockcount")) === tip, { timeout: 120_000 });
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

// --------------------------------------------------------------------------------------- the emulator


/**
 * Wait until surfaceflinger and system_server have kept their PIDs for 25 s. On this image the framework
 * restarts when an activity's task is removed (the task snapshot reads the screen with the CPU, which the
 * buffer mapper aborts on), e.g. at a force-stop or an uninstall; nothing can be trusted until it is back.
 */
async function settle() {
  const pids = () => {
    try {
      return shell("echo $(pidof surfaceflinger) $(pidof system_server)").trim();
    } catch {
      return "";
    }
  };
  let last = pids();
  let since = Date.now();
  await until("a stable framework", () => {
    const now = pids();
    if (now !== last || !/\d+ \d+/.test(now)) {
      last = now;
      since = Date.now();
    }
    return Date.now() - since > 25_000;
  }, { timeout: 240_000, every: 2000 });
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
  for (const [k, v] of [["hw.ramSize", "2304"], ["disk.dataPartition.size", "8G"], ["hw.fingerprint", "yes"]]) {
    const re = new RegExp(`^${k.replace(".", "\\.")}=.*$`, "m");
    t = re.test(t) ? t.replace(re, `${k}=${v}`) : `${t.trimEnd()}\n${k}=${v}\n`;
  }
  fs.writeFileSync(cfg, t);
  const logFile = fs.openSync(path.join(work, "emulator.log"), "a");
  const c = spawn(
    path.join(sdk, "emulator/emulator"),
    ["-avd", AVD, "-no-window", "-no-audio", "-no-boot-anim", "-no-snapshot", "-wipe-data", "-gpu", process.env.LATARIS_EMU_GPU ?? "swiftshader_indirect",
     "-memory", "2304", "-no-metrics", "-netdelay", "none", "-netspeed", "full"],
    { stdio: ["ignore", logFile, logFile], detached: false },
  );
  emulatorPid = c.pid;
  children.push({ name: "emulator", c });
  c.on("exit", (code) => log(`emulator exited (${code})`));
  log("emulator pid", emulatorPid);
  await until("the emulator to boot", () => {
    try {
      return shell("getprop sys.boot_completed").trim() === "1";
    } catch {
      return false;
    }
  }, { timeout: 420_000, every: 3000 });
  // This image's surfaceflinger aborts in RegionSampling (mapper.ranchu: hasReadColorBufferDma) a few
  // seconds after boot with the gesture navigation bar, which registers a sampling listener; the
  // three-button bar does not, so the device stays up.
  shell("cmd overlay enable com.android.internal.systemui.navbar.threebutton");
  shell("settings put global window_animation_scale 0; settings put global transition_animation_scale 0; settings put global animator_duration_scale 0");
  // The image runs Google apps this test never uses. Beside the app's 256 MiB RandomX cache they leave a 2.25 GB device
  // so little memory that the low-memory killer ends the app's WebView (and with it the app): off for the run.
  for (const p of UNUSED_APPS) {
    try {
      shell(`pm disable-user --user 0 ${p} >/dev/null 2>&1 || true`);
    } catch {}
  }
  await settle();
  log("emulator booted:", shell("getprop ro.build.version.release").trim(), "api", shell("getprop ro.build.version.sdk").trim(),
    "page size", shell("getconf PAGE_SIZE").trim());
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
  ws = new WebSocket(page.webSocketDebuggerUrl);
  await new Promise((res, rej) => {
    ws.onopen = res;
    ws.onerror = () => rej(new Error("cdp socket"));
  });
  ws.onmessage = (m) => {
    const j = JSON.parse(m.data);
    const p = pending.get(j.id);
    if (p) {
      pending.delete(j.id);
      j.error ? p.rej(new Error(JSON.stringify(j.error))) : p.res(j.result);
    }
  };
  await send("Runtime.enable");
}

function send(method, params = {}) {
  const id = nextId++;
  ws.send(JSON.stringify({ id, method, params }));
  return new Promise((res, rej) => {
    pending.set(id, { res, rej });
    setTimeout(() => {
      if (pending.delete(id)) rej(new Error(`no answer to ${method} in 240 s (the page or the device is gone)`));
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

/** The wallet API as the page uses it: through the app's `api` command. */
const walletRpc = (method, params = []) =>
  ev(`fetch('/api/rpc', { method: 'POST', headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: ${JSON.stringify(method)}, params: ${JSON.stringify(params)} }) })
      .then(async (r) => { const j = await r.json(); if (j.error) throw new Error(JSON.stringify(j.error)); return j.result; })`);

const go = (p) =>
  ev(`(history.pushState({}, '', ${JSON.stringify(p)}), dispatchEvent(new PopStateEvent('popstate')), location.pathname)`);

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

async function stopAll() {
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

  // Install and start.
  await until("the APK to install", () => {
    try {
      adb("install", "-r", "-g", APK);
      return true;
    } catch (e) {
      log("install failed, retrying:", String(e.message).split("\n")[0].slice(0, 120));
      return false;
    }
  }, { timeout: 120_000, every: 5000 });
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
  const asked = await ev("[...document.querySelectorAll('input[id^=word-]')].map((e) => Number(e.id.slice(5)))");
  check("the quiz asks for 3 words", asked.length === 3, JSON.stringify(asked));
  screenshot("04-quiz");
  for (const n of asked) await fill(`#word-${n}`, words[n - 1]);
  await click(/^Check$/i);
  await until("the overview", async () => /Overview|Balance|Receive/i.test(await pageText()) && !/Check your recovery words/.test(await pageText()), { timeout: 60_000 });
  await go("/");
  await sleep(1500);
  screenshot("05-overview-empty");
  await go("/settings");
  await waitText(/Change password/);
  check("Settings offers no fingerprint unlock without an enrolled fingerprint", !(await ev("!!document.getElementById('biometric')")));

  return receiveAndSend(otherAddress);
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

  // The release build (no smoke override) keeps FLAG_SECURE: no screenshot of it can be taken.
  if (fs.existsSync(RELEASE_APK)) {
    adb("uninstall", PKG);
    await settle();
    adb("install", "-r", RELEASE_APK);
    await startApp();
    await sleep(6000);
    const windows = shell("dumpsys window windows");
    const mine = windows.split(/\n(?=\s*Window #)/).find((w) => w.includes(`${PKG}/${PKG}.MainActivity`));
    const flags = mine?.match(/\bfl=([^\n]*)/)?.[1] ?? "";
    log("release window flags:", flags.slice(0, 200));
    check("the release build's window has FLAG_SECURE", /SECURE/.test(flags), flags.slice(0, 120));
    screenshot("15-release-build-secure-window");
  }

  // Uninstall.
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

let failed = null;
try {
  await main();
} catch (e) {
  failed = e;
  log("FAILED:", e.stack ?? e);
  try {
    if (ws) log("page text:", (await pageText()).slice(0, 800));
    screenshot("failure");
  } catch {}
  try {
    log("logcat tail:\n" + shell("logcat -d -t 80 -s lataris:* RustStdoutStderr:* AndroidRuntime:E").slice(-3000));
  } catch {}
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
