// Takes WebRTC out of the page, before any of the page's own scripts run.
//
// A Tauri initialization script, added for all frames (`initialization_script_for_all_frames`). The wallet
// (apps/mobile/src-tauri/src/lib.rs) and Lataris Miner (apps/miner/src-tauri/src/lib.rs, which includes this same
// file) both register it. It is a script of its own, not part of shim.js, because shim.js talks to the app's
// commands and belongs in the main frame only.
//
// Why. Both apps cut their WebView off the network with a proxy address where nothing listens (MainActivity.kt,
// `cutTheWebViewOffTheNetwork`). That covers what goes through Chromium's network stack: HTTP, HTTPS and WebSocket
// requests. WebRTC's connectivity checks (ICE: STUN over UDP) do not go through a proxy, and Chromium has no
// Content-Security-Policy directive for them (its list of directives has no `webrtc` one, and `connect-src` does not
// apply). So a script that ran in the page could still send a few bytes to a STUN server it names, whatever the proxy
// says. Neither app uses WebRTC, so its entry points are taken away.
//
// What it does. Each name below is removed from the window and put back as a property that holds `undefined`, cannot be
// written and cannot be deleted or redefined: `typeof RTCPeerConnection` is "undefined", `new RTCPeerConnection()`
// throws a TypeError, and a later script cannot bring a polyfill or the original back under that name.
//
// What stays: `navigator.mediaDevices.getUserMedia` (the wallet's QR scanner reads the camera with it). It is not a
// peer connection and is not touched.
//
// What it covers, and what it does not (docs/ANDROID.md, "What the app connects to"):
// - On Android, wry hands every initialization script to `WebViewCompat.addDocumentStartJavaScript` for all origins
//   (wry 0.58, src/android/kotlin/RustWebView.kt; the per-script "main frame only" flag is not passed to Android). Android
//   runs such a script in any frame whose origin matches, when its document begins to load, so this file runs in
//   the page's own frame and in every frame that loads a document. A WebView without that feature gets the script
//   pasted into the head of the HTML pages the app serves instead (wry's fallback, which wry's own notes say reaches the
//   main frame only).
// - Not shown to be covered: an empty frame that a script makes (`about:blank`, `srcdoc`) has no document that
//   "begins to load", and Android does not say whether such a frame gets the script. If it does not, a script that is
//   already running in the page could read a fresh `RTCPeerConnection` out of that frame. The page's CSP forbids
//   frames that load anything (`frame-src 'none'`), which leaves only these. The emulator test reads such a frame
//   and records what it finds (apps/mobile/scripts/smoke.mjs).
// - Not covered: a worker (a document-start script does not run in one, and whether this WebView exposes WebRTC to a
//   worker was not checked; the page's `worker-src` falls back to `script-src 'self'`, so a worker could only be made
//   from the app's own files), and any WebView older than version 72, which also takes no proxy.
// - This is a second layer behind the page's own CSP (`script-src 'self'`): it matters only to a script that is
//   already running in the page.
(() => {
  "use strict";
  const names = [
    // The peer connection and the classes that exist only to be used with one.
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
    // QUIC over UDP to a server the page names. The page's `connect-src` covers it too; this is the second layer.
    "WebTransport",
  ];
  for (const name of names) {
    try {
      delete window[name];
    } catch (e) {
      // A property that cannot be deleted may still be emptied by the next step.
    }
    try {
      Object.defineProperty(window, name, { value: undefined, writable: false, configurable: false });
    } catch (e) {
      // Never silent: a name that could not be taken away is in the log (logcat shows the WebView's console).
      console.error("lataris: could not remove " + name + ": " + e);
    }
  }
})();
