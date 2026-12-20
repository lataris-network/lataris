// node --test apps/mobile/scripts/no_webrtc.test.mjs
//
// The script that takes WebRTC out of both Android apps' pages (apps/mobile/src-tauri/src/no_webrtc.js, also included by
// Lataris Miner), run the way the WebView runs it: once, in a fresh global, before any page script. The WebView and
// its frames are not here (the emulator test, smoke.mjs, reads the real page); this checks what the script does to the
// global it runs in, and that the camera's getUserMedia is left alone.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import vm from "node:vm";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const SCRIPT = fs.readFileSync(path.join(here, "../src-tauri/src/no_webrtc.js"), "utf8");

/** What Chromium's window has before any script runs (writable and configurable, as the interface objects are). */
const WEBRTC = [
  "RTCPeerConnection",
  "webkitRTCPeerConnection",
  "RTCDataChannel",
  "RTCSessionDescription",
  "RTCIceCandidate",
  "RTCPeerConnectionIceEvent",
  "RTCDataChannelEvent",
  "RTCIceTransport",
  "RTCDtlsTransport",
  "RTCSctpTransport",
  "RTCRtpSender",
  "RTCRtpReceiver",
  "RTCRtpTransceiver",
  "RTCCertificate",
  "WebTransport",
];

/** A window as the page starts: `window` is the global, WebRTC is there, and so is the camera. */
function freshWindow(have = WEBRTC) {
  const sandbox = { console, navigator: { mediaDevices: { getUserMedia: async () => "stream" } } };
  sandbox.window = sandbox;
  vm.createContext(sandbox);
  for (const name of have) vm.runInContext(`window.${name} = function ${name}() { this.opened = true; };`, sandbox);
  return sandbox;
}

const run = (code, sandbox) => vm.runInContext(code, sandbox);

/** The page's errors come from the window's own realm, so `instanceof TypeError` of this realm cannot see them. */
const typeError = (e) => e?.name === "TypeError";

test("every WebRTC entry point is gone: typeof is undefined and constructing throws", () => {
  const w = freshWindow();
  run(SCRIPT, w);
  for (const name of WEBRTC) {
    assert.equal(run(`typeof ${name}`, w), "undefined", name);
    assert.equal(run(`window.${name}`, w), undefined, name);
  }
  assert.throws(() => run("new RTCPeerConnection({ iceServers: [{ urls: 'stun:stun.example.org:3478' }] })", w), typeError);
  assert.throws(() => run("new webkitRTCPeerConnection()", w), typeError);
  assert.throws(() => run("new window.RTCPeerConnection()", w), typeError);
});

test("a later script can neither write, delete nor redefine them", () => {
  const w = freshWindow();
  run(SCRIPT, w);
  for (const name of WEBRTC) {
    const d = run(`Object.getOwnPropertyDescriptor(window, ${JSON.stringify(name)})`, w);
    assert.ok(d, `${name} is defined, as undefined`);
    assert.equal(d.value, undefined, name);
    assert.equal(d.writable, false, name);
    assert.equal(d.configurable, false, name);
    assert.equal(d.enumerable, false, name);
    // The page's own scripts run in strict mode (ES modules).
    assert.throws(() => run(`"use strict"; window.${name} = function () {}`, w), typeError, `writing ${name}`);
    // A refused delete on a vm context's global is a TypeError in one Node version and a quiet refusal in another
    // (a WebView throws): what counts is that the name is still closed afterwards.
    try {
      run(`"use strict"; delete window.${name}`, w);
    } catch (e) {
      assert.equal(e.name, "TypeError", `deleting ${name}`);
    }
    const after = run(`Object.getOwnPropertyDescriptor(window, ${JSON.stringify(name)})`, w);
    assert.ok(after && after.value === undefined && after.configurable === false, `${name} after a delete`);
    assert.throws(
      () => run(`Object.defineProperty(window, ${JSON.stringify(name)}, { value: function () {}, configurable: true })`, w),
      typeError,
      `redefining ${name}`,
    );
    assert.equal(run(`typeof ${name}`, w), "undefined", `${name} after the attempts`);
  }
});

test("a name the engine lacks is closed the same way, so a script cannot bring one in", () => {
  const w = freshWindow(["RTCPeerConnection"]);
  run(SCRIPT, w);
  assert.throws(() => run(`"use strict"; window.webkitRTCPeerConnection = function () {}`, w), typeError);
  assert.equal(run("typeof webkitRTCPeerConnection", w), "undefined");
  assert.equal(run("typeof WebTransport", w), "undefined");
});

test("the camera's getUserMedia is left alone", async () => {
  const w = freshWindow();
  run(SCRIPT, w);
  assert.equal(run("typeof navigator.mediaDevices.getUserMedia", w), "function");
  assert.equal(await run("navigator.mediaDevices.getUserMedia({ video: true })", w), "stream");
});

test("it adds nothing else to the window and says nothing when it works", () => {
  const w = freshWindow();
  const before = new Set(Object.getOwnPropertyNames(w));
  const lines = [];
  w.console = { error: (...a) => lines.push(a.join(" ")), log: (...a) => lines.push(a.join(" ")) };
  run(SCRIPT, w);
  const added = Object.getOwnPropertyNames(w).filter((n) => !before.has(n));
  assert.deepEqual(added, [], "no new global");
  assert.deepEqual(lines, []);
});

test("a name that cannot be taken away is reported, and the others are still removed", () => {
  const w = freshWindow();
  // A window that refuses to let `RTCPeerConnection` go (a non-configurable, non-writable property).
  run(`Object.defineProperty(window, "RTCPeerConnection", { value: function () {}, writable: false, configurable: false })`, w);
  const lines = [];
  w.console = { error: (...a) => lines.push(a.join(" ")) };
  run(SCRIPT, w);
  assert.equal(lines.length, 1);
  assert.match(lines[0], /could not remove RTCPeerConnection/);
  assert.equal(run("typeof RTCDataChannel", w), "undefined");
  assert.equal(run("typeof WebTransport", w), "undefined");
});

test("the file is one self-contained script (no import, no reach into the app's commands)", () => {
  assert.doesNotMatch(SCRIPT, /__TAURI|invoke\(|import\s|require\(/);
  assert.match(SCRIPT, /^\/\/ Takes WebRTC out of the page/);
});
