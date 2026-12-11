#!/usr/bin/env node
// Smoke test of the packaged desktop app on Windows and macOS (.github/workflows/check.yml, jobs
// windows-smoke and macos-smoke; scripts/desktop_smoke.sh does the same for the Linux installers):
//
//   node apps/desktop/scripts/smoke.mjs --installer Lataris_<v>_x64-setup.exe [--out DIR]   (Windows)
//   node apps/desktop/scripts/smoke.mjs --app path/to/Lataris.app [--out DIR]               (macOS)
//
// 1. Windows: the installer runs silently (/S), per user: the app in %LOCALAPPDATA%\Programs\Lataris
//    with WebView2Loader.dll beside it, the programs in bin\ (no miner), an uninstall entry under HKCU only,
//    lataris: links registered to it under HKCU\Software\Classes. macOS: the .app's Info.plist declares
//    lataris: links and its bin/ holds the CPU miner.
// 2. A regtest settings.json in the app's config folder (so the first-run screen is skipped), then the app
//    starts: on Windows the installed lataris-desktop.exe, with WebView2's remote debugging port open
//    (WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS, and the machine policy key of the same name: WebView2 ignores
//    every WEBVIEW2_* variable when the app runs elevated, as it does on a GitHub runner, and honours HKLM);
//    on macOS the .app through `open`, as a user opens it.
// 3. latarisd and ltr-walletd run from the app's own bin folder; the node answers on 127.0.0.1:47572 and
//    the wallet service serves the web wallet on 127.0.0.1:47574 (regtest's ports for the app).
// 4. One payment with the bundled ltr-wallet-cli: create a wallet, mine 101 blocks to it over the node's
//    RPC (its cookie), unlock, send 12.5 LTR, mine one more block, see it confirmed.
// 5. Windows: Playwright connects over the debugging port (connectOverCDP): the wallet window shows the
//    Overview of the new wallet on regtest with a balance; screenshots go to DIR.
// 6. The app is closed as a user closes it (Windows: WM_CLOSE to its main window, which is what the close
//    button sends; macOS: Quit), and the app, latarisd and ltr-walletd are gone within a minute. When they
//    are not, the log prints the process tree, the app's windows and the app's own log.
// 7. Windows: the uninstaller runs silently and leaves neither the files, the uninstall entry nor the lataris:
//    link handler.
//
// Exit status 0 when every step passed. Playwright comes from the workspace (apps/wallet-web's
// @playwright/test, `pnpm install --frozen-lockfile` first); no browser is downloaded.

import { execFileSync, spawn, spawnSync } from "node:child_process";
import fs from "node:fs";
import { createRequire } from "node:module";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { findCdp } from "./cdp.mjs";

const here = path.dirname(fileURLToPath(import.meta.url));
const repo = path.resolve(here, "../../..");
const IDENTIFIER = "org.lataris.desktop";
const NODE_PORT = 47572;
const WALLET_PORT = 47574;
const CDP_PORT = 9222;
const PASSWORD = "smoke-test-password-1";

const args = process.argv.slice(2);
const opt = (name) => {
  const i = args.indexOf(name);
  return i >= 0 ? args[i + 1] : undefined;
};
const installer = opt("--installer");
const appBundle = opt("--app");
const out = path.resolve(opt("--out") ?? path.join(os.tmpdir(), "lataris-smoke"));
if (Boolean(installer) === Boolean(appBundle)) {
  console.error("usage: smoke.mjs --installer <setup.exe> | --app <Lataris.app> [--out DIR]");
  process.exit(2);
}
const windows = Boolean(installer);
if (windows !== (process.platform === "win32") || (!windows && process.platform !== "darwin")) {
  console.error("smoke.mjs: --installer runs on Windows, --app on macOS");
  process.exit(2);
}

let failures = 0;
const pass = (m) => console.log(`PASS ${m}`);
const fail = (m) => {
  console.log(`FAIL ${m}`);
  failures += 1;
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
async function waitFor(what, ms, probe) {
  const end = Date.now() + ms;
  let last;
  while (Date.now() < end) {
    try {
      const v = await probe();
      if (v !== undefined && v !== false) return v;
    } catch (e) {
      last = e;
    }
    await sleep(500);
  }
  throw new Error(`timed out after ${ms / 1000}s waiting for ${what}${last ? `: ${last.message ?? last}` : ""}`);
}

fs.rmSync(out, { recursive: true, force: true });
fs.mkdirSync(out, { recursive: true });
const datadir = path.join(out, "data");
const instdir = windows ? path.join(process.env.LOCALAPPDATA, "Programs", "Lataris") : null;
const binDir = windows ? path.join(instdir, "bin") : path.join(appBundle, "Contents", "Resources", "bin");
const exe = (n) => (windows ? `${n}.exe` : n);
const uninstallKey = "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\Lataris";
// lataris: links: the installer registers the scheme for the user (and removes it on uninstall), the .app
// declares it in Info.plist (tauri.conf.json, plugins.deep-link).
const linkKey = "HKCU\\Software\\Classes\\lataris\\shell\\open\\command";

/** The running processes as [pid, image name or command]. */
function processes() {
  if (windows) {
    const csv = execFileSync("tasklist", ["/FO", "CSV", "/NH"], { encoding: "utf8" });
    return csv
      .split(/\r?\n/)
      .filter(Boolean)
      .map((l) => l.split('","').map((f) => f.replace(/^"|"$/g, "")))
      .map((f) => [Number(f[1]), f[0]]);
  }
  return execFileSync("ps", ["-axo", "pid=,comm="], { encoding: "utf8" })
    .split("\n")
    .map((l) => l.trim().match(/^(\d+)\s+(.*)$/))
    .filter(Boolean)
    .map((m) => [Number(m[1]), path.basename(m[2])]);
}
const running = (name) => processes().filter(([, n]) => n.toLowerCase() === exe(name).toLowerCase());

/** WebView2's machine policy for extra browser arguments: honoured by an elevated app, unlike the environment. */
const policyKey = "HKLM\\Software\\Policies\\Microsoft\\Edge\\WebView2\\AdditionalBrowserArguments";
let policySet = false;
function setBrowserPolicy(value) {
  const r = spawnSync("reg", ["add", policyKey, "/v", "*", "/t", "REG_SZ", "/d", value, "/f"], { encoding: "utf8" });
  policySet = r.status === 0;
  console.log(policySet ? `the WebView2 policy ${policyKey} is set` : `cannot set ${policyKey} (${(r.stderr || r.stdout).trim()}); the environment variable alone is left`);
}
function clearBrowserPolicy() {
  if (policySet) spawnSync("reg", ["delete", policyKey, "/v", "*", "/f"], { encoding: "utf8" });
  policySet = false;
}
const powershell = (command) => spawnSync("powershell", ["-NoProfile", "-Command", command], { encoding: "utf8" }).stdout?.trim() ?? "";
const elevated = () => powershell("([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)") === "True";

/** The app's data folder: its log is in logs/ there. */
const dataFolder = windows
  ? path.join(process.env.LOCALAPPDATA, "Lataris Desktop")
  : path.join(os.homedir(), "Library", "Application Support", "Lataris Desktop");

/** The processes whose image name starts with one of `names`, each under its parent (Windows: CIM; macOS: ps). */
function processTree(names) {
  const rows = windows
    ? [JSON.parse(powershell("Get-CimInstance Win32_Process | Select-Object ProcessId,ParentProcessId,Name | ConvertTo-Json -Compress") || "[]")]
        .flat()
        .map((r) => ({ pid: r.ProcessId, ppid: r.ParentProcessId, name: r.Name }))
    : execFileSync("ps", ["-axo", "pid=,ppid=,comm="], { encoding: "utf8" })
        .split("\n")
        .map((l) => l.trim().match(/^(\d+)\s+(\d+)\s+(.*)$/))
        .filter(Boolean)
        .map((m) => ({ pid: Number(m[1]), ppid: Number(m[2]), name: path.basename(m[3]) }));
  const mine = rows.filter((r) => names.some((x) => r.name.toLowerCase().startsWith(x)));
  const ids = new Set(mine.map((r) => r.pid));
  const byPid = new Map(rows.map((r) => [r.pid, r]));
  const children = (pid) => mine.filter((r) => r.ppid === pid);
  const lines = [];
  const walk = (r, depth) => {
    lines.push(`${"  ".repeat(depth)}${r.name} (${r.pid})`);
    for (const c of children(r.pid)) walk(c, depth + 1);
  };
  // Roots: those whose parent is not one of them; the parent's name says who started them.
  for (const r of mine.filter((x) => !ids.has(x.ppid))) {
    const parent = byPid.get(r.ppid);
    lines.push(`started by ${parent ? `${parent.name} (${parent.pid})` : `a process that has ended (${r.ppid})`}:`);
    walk(r, 1);
  }
  return lines.join("\n");
}

/** The windows of process `pid` (Windows), and with `close`, WM_CLOSE to the visible one with that title. */
function appWindows(pid, close) {
  const argv = ["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", path.join(here, "windows.ps1"), "-ProcessId", String(pid)];
  if (close) argv.push("-Close", close);
  const r = spawnSync("powershell", argv, { encoding: "utf8" });
  return { status: r.status, output: `${r.stdout ?? ""}${r.stderr ?? ""}`.trim() };
}

/** What a failed start needs to be read from the job's log: the app's own log, the processes, how WebView2 was started. */
function diagnose() {
  try {
    console.log("---- diagnostics ----");
    const logFile = path.join(out, "app.log");
    if (fs.existsSync(logFile)) {
      const text = fs.readFileSync(logFile, "utf8");
      console.log(`app.log (${text.length} bytes):\n${text.split("\n").slice(-60).join("\n") || "(empty)"}`);
    }
    const names = ["lataris-desktop", "latarisd", "ltr-walletd", "msedgewebview2"];
    const list = processes().filter(([, n]) => names.some((x) => n.toLowerCase().startsWith(x)));
    console.log(`processes: ${list.map(([pid, n]) => `${n}(${pid})`).join(", ") || "none"}`);
    console.log(`process tree:\n${processTree(names) || "(none of them runs)"}`);
    const appLog = path.join(dataFolder, "logs", "lataris-desktop.log");
    if (fs.existsSync(appLog)) {
      const text = fs.readFileSync(appLog, "utf8");
      console.log(`the app's own log ${appLog} (${text.length} bytes, the last 80 lines):\n${text.split("\n").slice(-80).join("\n")}`);
    } else console.log(`the app's own log ${appLog} does not exist`);
    if (windows) {
      for (const [pid] of running("lataris-desktop")) console.log(`windows of lataris-desktop.exe (${pid}):\n${appWindows(pid).output || "(none)"}`);
      console.log(`this process is elevated: ${elevated()} (the app inherits that; WebView2 then ignores WEBVIEW2_* variables)`);
      console.log(`policy key: ${spawnSync("reg", ["query", policyKey], { encoding: "utf8" }).stdout?.trim() || "absent"}`);
      console.log(`WebView2 browser command lines:\n${powershell("Get-CimInstance Win32_Process -Filter \"name='msedgewebview2.exe'\" | Where-Object { $_.CommandLine -notmatch '--type=' } | ForEach-Object { $_.CommandLine }") || "(no browser process)"}`);
      console.log(`TCP ports listening in 9000-9999:\n${execFileSync("netstat", ["-ano", "-p", "TCP"], { encoding: "utf8" }).split(/\r?\n/).filter((l) => /LISTENING/.test(l) && /:9\d{3}\s/.test(l)).join("\n") || "(none)"}`);
    }
  } catch (e) {
    console.log(`diagnostics failed: ${e.message ?? e}`);
  }
}

async function rpc(port, cookie, method, params = []) {
  const auth = Buffer.from(fs.readFileSync(cookie, "utf8").trim()).toString("base64");
  const r = await fetch(`http://127.0.0.1:${port}/`, {
    method: "POST",
    headers: { "content-type": "application/json", authorization: `Basic ${auth}` },
    body: JSON.stringify({ jsonrpc: "2.0", id: 1, method, params }),
  });
  const body = await r.json();
  if (body.error) throw new Error(`${method}: ${body.error.message}`);
  return body.result;
}
const nodeCookie = path.join(datadir, "regtest", ".cookie");
const walletDir = path.join(datadir, "regtest", "wallet");

/** ltr-wallet-cli of the installed app, against the app's wallet service; `input` goes to its stdin. */
function cli(cliArgs, input) {
  const r = spawnSync(path.join(binDir, exe("ltr-wallet-cli")), cliArgs, {
    input: input ?? "",
    encoding: "utf8",
    env: { ...process.env, LTR_NETWORK: "regtest", LTR_WALLETDIR: walletDir, LTR_WALLET_RPCPORT: String(WALLET_PORT) },
  });
  if (r.status !== 0) throw new Error(`ltr-wallet-cli ${cliArgs.join(" ")}: exit ${r.status}: ${r.stderr || r.stdout}`);
  return r.stdout.trim();
}
const json = (text) => {
  try {
    return JSON.parse(text);
  } catch {
    return text.replace(/^"|"$/g, "");
  }
};
const addressOf = (v) => (typeof v === "string" ? v : (v.address ?? v.addr));

let app = null;
try {
  // ---- 1. install (Windows) -----------------------------------------------------------------------------
  if (windows) {
    const r = spawnSync(path.resolve(installer), ["/S"], { stdio: "inherit" });
    if (r.status !== 0) throw new Error(`the installer exited with ${r.status}`);
    const want = ["lataris-desktop.exe", "WebView2Loader.dll", "uninstall.exe", "BUILD-INFO.txt", "wallet-web/index.html",
      "bin/latarisd.exe", "bin/ltr-walletd.exe", "bin/ltr-wallet-cli.exe"];
    const missing = want.filter((f) => !fs.existsSync(path.join(instdir, f)));
    if (missing.length === 0) pass(`installed per user in ${instdir}: ${want.join(", ")}`);
    else fail(`not installed in ${instdir}: ${missing.join(", ")}`);
    const hkcu = spawnSync("reg", ["query", uninstallKey, "/v", "DisplayVersion"], { encoding: "utf8" });
    const hklm = spawnSync("reg", ["query", uninstallKey.replace(/^HKCU/, "HKLM")], { encoding: "utf8" });
    if (hkcu.status === 0 && hklm.status !== 0) pass("the uninstall entry is the user's (HKCU), not the machine's");
    else fail(`uninstall entry: HKCU ${hkcu.status === 0 ? "present" : "missing"}, HKLM ${hklm.status === 0 ? "present" : "absent"}`);
    const link = spawnSync("reg", ["query", linkKey, "/ve"], { encoding: "utf8" });
    const opens = `"${path.join(instdir, "lataris-desktop.exe")}" "%1"`;
    if (link.status === 0 && link.stdout.includes(opens)) pass(`lataris: links open the app (${linkKey}: ${opens})`);
    else fail(`lataris: links: ${linkKey} is ${link.status === 0 ? link.stdout.trim() : "missing"}, not ${opens}`);
    if (!fs.existsSync(path.join(instdir, "bin", "ltr-miner.exe"))) pass("no miner in the Windows installation");
    else fail("ltr-miner.exe is installed on Windows (an unsigned miner is quarantined)");
  } else {
    const plist = execFileSync("plutil", ["-extract", "CFBundleURLTypes", "json", "-o", "-", path.join(appBundle, "Contents", "Info.plist")], { encoding: "utf8" });
    const schemes = JSON.parse(plist).flatMap((u) => u.CFBundleURLSchemes ?? []);
    if (schemes.includes("lataris")) pass(`Info.plist declares lataris: links (CFBundleURLSchemes ${schemes.join(", ")})`);
    else fail(`Info.plist's CFBundleURLTypes has no lataris scheme: ${plist.trim()}`);
    if (fs.existsSync(path.join(binDir, "ltr-miner"))) pass("the .app carries the CPU miner (Contents/Resources/bin/ltr-miner)");
    else fail(`no ltr-miner in ${binDir}`);
  }

  // ---- 2. settings and start ----------------------------------------------------------------------------
  const configDir = windows
    ? path.join(process.env.APPDATA, IDENTIFIER)
    : path.join(os.homedir(), "Library", "Application Support", IDENTIFIER);
  fs.mkdirSync(configDir, { recursive: true });
  fs.writeFileSync(path.join(configDir, "settings.json"), `${JSON.stringify({ network: "regtest", datadir, mode: "local" })}\n`, { mode: 0o600 });
  const log = fs.openSync(path.join(out, "app.log"), "w");
  if (windows) {
    setBrowserPolicy(`--remote-debugging-port=${CDP_PORT}`);
    app = spawn(path.join(instdir, "lataris-desktop.exe"), [], {
      stdio: ["ignore", log, log],
      env: { ...process.env, WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${CDP_PORT}` },
    });
  } else {
    const logFile = path.join(out, "app.log");
    execFileSync("open", ["-n", "--stdout", logFile, "--stderr", logFile, appBundle]);
  }
  const appPid = await waitFor("the app's process", 60_000, () => running("lataris-desktop")[0]?.[0]);
  pass(`the app runs (pid ${appPid})`);

  // ---- 3. the node and the wallet service ---------------------------------------------------------------
  await waitFor("latarisd and ltr-walletd", 180_000, () => running("latarisd").length > 0 && running("ltr-walletd").length > 0);
  if (windows) {
    const paths = execFileSync("powershell", ["-NoProfile", "-Command", "(Get-Process latarisd,ltr-walletd).Path"], { encoding: "utf8" })
      .split(/\r?\n/)
      .filter(Boolean);
    if (paths.length === 2 && paths.every((p) => p.toLowerCase().startsWith(binDir.toLowerCase())))
      pass(`latarisd and ltr-walletd run from the app's bin folder (${paths.join(", ")})`);
    else fail(`latarisd and ltr-walletd paths: ${paths.join(", ")}`);
  } else {
    pass("latarisd and ltr-walletd run");
  }
  const height = await waitFor("the node's RPC", 180_000, () => fs.existsSync(nodeCookie) && rpc(NODE_PORT, nodeCookie, "getblockcount"));
  pass(`the node answers on 127.0.0.1:${NODE_PORT} (height ${height === true ? 0 : height})`);
  await waitFor("the web wallet", 180_000, async () => /<html/i.test(await (await fetch(`http://127.0.0.1:${WALLET_PORT}/`)).text()));
  pass(`the wallet service serves the web wallet on 127.0.0.1:${WALLET_PORT}`);

  // ---- 4. one payment with ltr-wallet-cli ---------------------------------------------------------------
  const created = json(cli(["call", "--rpcwait", "60", "createwallet", "-"], PASSWORD));
  if (typeof created !== "object" || !created.mnemonic) throw new Error(`createwallet: ${JSON.stringify(created)}`);
  const funded = addressOf(json(cli(["call", "getnewaddress"])));
  await rpc(NODE_PORT, nodeCookie, "generatetoaddress", [101, funded]);
  const balance = await waitFor("a spendable balance", 120_000, () => {
    const b = json(cli(["call", "getbalances"]));
    return b.confirmed_units > 0 ? b.confirmed_units : undefined;
  });
  pass(`wallet created, 101 blocks mined to ${funded}: ${balance} units spendable`);
  cli(["call", "unlock", "-", "600"], PASSWORD);
  const to = addressOf(json(cli(["call", "getnewaddress"])));
  const sent = json(cli(["send", to, "12.5"]));
  const txid = typeof sent === "string" ? sent : sent.txid;
  if (!/^[0-9a-f]{64}$/.test(txid ?? "")) throw new Error(`send: ${JSON.stringify(sent)}`);
  await rpc(NODE_PORT, nodeCookie, "generatetoaddress", [1, funded]);
  const confs = await waitFor(`${txid} confirmed`, 120_000, () => {
    const t = json(cli(["call", "gettransaction", txid]));
    return t.confirmations >= 1 ? t.confirmations : undefined;
  });
  pass(`one payment: ltr-wallet-cli send 12.5 LTR, ${txid}, ${confs} confirmation(s)`);

  // ---- 5. the UI over WebView2's debugging port (Windows) ---------------------------------------------
  if (windows) {
    const { chromium } = createRequire(path.join(repo, "apps/wallet-web/package.json"))("@playwright/test");
    // IPv4 and IPv6 loopback are tried; the WebView2 browser starts with the first window, long before this.
    const cdp = await waitFor("WebView2's debugging port", 120_000, async () => {
      const { base, errors } = await findCdp(CDP_PORT);
      if (!base) throw new Error(errors.join("; "));
      return base;
    });
    pass(`WebView2's debugging port answers on ${cdp}`);
    const browser = await chromium.connectOverCDP(cdp);
    const pages = () => browser.contexts().flatMap((c) => c.pages());
    const wallet = await waitFor("the wallet window's page", 60_000, () => pages().find((p) => p.url().startsWith(`http://127.0.0.1:${WALLET_PORT}`)));
    const titles = await Promise.all(pages().map(async (p) => `${await p.title()} <${p.url()}>`));
    pass(`over CDP: ${titles.join("; ")}`);
    await wallet.reload();
    await wallet.getByRole("heading", { name: "Overview" }).waitFor({ timeout: 60_000 });
    const banner = await wallet.getByRole("banner").innerText();
    if (/Regtest/.test(banner)) pass("the wallet window shows the Overview, on Regtest");
    else fail(`the wallet window's banner does not say Regtest: ${banner}`);
    const total = await wallet.locator(".ledger-row", { has: wallet.locator("dt", { hasText: /^Total$/ }) }).locator("dd").innerText();
    if (/LTR/.test(total) && !/^0(\.0+)?\s*LTR$/.test(total.trim())) pass(`the Overview shows the balance: ${total.trim()}`);
    else fail(`the Overview's total: ${total}`);
    await wallet.screenshot({ path: path.join(out, "wallet-overview.png") });
    for (const [i, p] of pages().entries()) await p.screenshot({ path: path.join(out, `window-${i}.png`) }).catch(() => {});
    await browser.close().catch(() => {});
  }

  // ---- 6. close the app as a user does ------------------------------------------------------------------
  // Windows: WM_CLOSE to the app's main window, which is what the close button sends. Not `taskkill /PID`:
  // that posts WM_CLOSE to every top-level window of the process, the hidden ones its libraries keep for
  // their own use (the event loop's message target, the single-instance and tray windows) too, and a
  // default close destroys those; and not with /T, which gives up on the app itself because WebView2's
  // helpers have no window to close.
  if (windows) {
    const closed = appWindows(appPid, "Lataris");
    console.log(`the app's windows, and the close:\n${closed.output}`);
    if (closed.status !== 0) throw new Error(`the app's main window could not be closed (${closed.status})`);
  } else spawnSync("osascript", ["-e", 'tell application "Lataris" to quit'], { stdio: "inherit" });
  const gone = () => ["lataris-desktop", "latarisd", "ltr-walletd"].every((n) => running(n).length === 0);
  try {
    await waitFor("the app, latarisd and ltr-walletd to exit", 60_000, gone);
    pass("after closing, no app, latarisd or ltr-walletd process remains");
  } catch (e) {
    fail(e.message);
    diagnose();
  }
} catch (e) {
  fail(e.message);
  diagnose();
} finally {
  // Whatever happened: nothing left running, and (Windows) the app uninstalled.
  if (windows) clearBrowserPolicy();
  for (const n of ["lataris-desktop", "latarisd", "ltr-walletd"]) {
    for (const [pid] of running(n)) {
      if (windows) spawnSync("taskkill", ["/PID", String(pid), "/T", "/F"]);
      else spawnSync("kill", ["-KILL", String(pid)]);
    }
  }
  if (windows && fs.existsSync(path.join(instdir, "uninstall.exe"))) {
    // _?= runs the uninstaller in place and waits for it (it cannot delete itself then).
    const r = spawnSync(path.join(instdir, "uninstall.exe"), ["/S", `_?=${instdir}`], { stdio: "inherit" });
    const left = ["lataris-desktop.exe", "WebView2Loader.dll", "bin", "wallet-web"].filter((f) => fs.existsSync(path.join(instdir, f)));
    const key = spawnSync("reg", ["query", uninstallKey], { encoding: "utf8" });
    const link = spawnSync("reg", ["query", linkKey], { encoding: "utf8" });
    if (r.status === 0 && left.length === 0 && key.status !== 0 && link.status !== 0) pass("the uninstaller removed the app, its uninstall entry and the lataris: link handler");
    else fail(`uninstall: exit ${r.status}, left behind: ${left.join(", ") || "no files"}, entry ${key.status === 0 ? "still there" : "gone"}, link handler ${link.status === 0 ? "still there" : "gone"}`);
    fs.rmSync(instdir, { recursive: true, force: true });
  }
  console.log(`smoke.mjs: ${failures === 0 ? "all passed" : `${failures} FAILED`}; logs and screenshots in ${out}`);
  process.exitCode = failures === 0 ? 0 : 1;
}
