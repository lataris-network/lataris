// Runs in the app's window before the web wallet's own scripts (Tauri initialization script).
//
// The web wallet talks to its wallet service over HTTP (`fetch("/api/...")`). In the app there is no
// HTTP server (no port is opened): every `/api/` call goes to the app's `api` command, which runs it
// through the wallet service's routes in the same process. Nothing else is touched: other URLs keep
// the browser's own fetch (they are the app's own files).
//
// The wallet's session (cookie and CSRF token) is kept by the app, never by this page. The page
// still goes through its sign-in: a link-shaped token in the address makes it call
// `POST /api/session`, and the app signs in with a real one-time token of its own, whatever the page
// sent.
(() => {
  "use strict";
  const invoke = (...a) => window.__TAURI_INTERNALS__.invoke(...a);
  const nativeFetch = window.fetch.bind(window);
  const API = /^\/api\/(session|rpc)$/;

  window.fetch = async (input, init) => {
    const req = input instanceof Request ? input : null;
    const url = new URL(req ? req.url : String(input), window.location.href);
    if (url.origin !== window.location.origin || !API.test(url.pathname)) {
      return nativeFetch(input, init);
    }
    const method = ((init && init.method) || (req && req.method) || "GET").toUpperCase();
    const headers = {};
    new Headers((init && init.headers) || (req && req.headers) || {}).forEach((v, k) => {
      headers[k] = v;
    });
    let body = null;
    if (init && typeof init.body === "string") body = init.body;
    else if (req && method !== "GET" && method !== "HEAD") body = await req.text();
    const reply = await invoke("api", { request: { method, path: url.pathname, headers, body } });
    return new Response(reply.status === 204 ? null : reply.body, {
      status: reply.status,
      headers: reply.headers,
    });
  };

  // Biometric unlock (docs/ANDROID.md): the page asks, the app shows the phone's prompt and unlocks the wallet in
  // the page's own session. The password the prompt opens goes from the app to the wallet service, never here;
  // every call answers {outcome, status, error}. Only this app defines it, so the page offers it only here.
  window.__LATARIS_BIOMETRIC__ = Object.freeze({
    status: () => invoke("biometric_status"),
    enable: (password, texts) => invoke("biometric_enable", { password, texts }),
    disable: () => invoke("biometric_disable"),
    unlock: (secs, texts) => invoke("biometric_unlock", { secs, texts }),
  });

  // Which network the app is on (docs/ANDROID.md, "Networks"): `status()` answers {network, choices, error}, with
  // `choices` empty when the app cannot switch; `choose(network)` switches (the app stops the wallet service and the
  // light client and starts them on the other network) and answers {outcome, state, error}. The page reloads after
  // `done`: its session is the other network's.
  // `connection()` answers, read-only, the light client's {peers: [{address, authenticated, group}], scan, state,
  // verified_height, tip, pinned_seeds, wallet_on_chain, error}: `state` is "verified" while a seed that proved its
  // identity backs the chain (docs/LIGHT.md, "Who it trusts"), "unverified" otherwise, "not_running" when the light
  // client did not start; the page shows received payments as not yet verified unless verified (also when this call
  // is missing or fails).
  window.__LATARIS_NETWORK__ = Object.freeze({
    status: () => invoke("network_status"),
    choose: (network) => invoke("network_choose", { network }),
    connection: () => invoke("network_connection"),
  });

  // The offline signer (docs/ANDROID.md, "Offline signer"): `status()` gives the app's mode ("online" or "signer")
  // and the signer's bounds; `choose(mode, confirmed, password)` changes the mode only when `confirmed` is exactly
  // true (the page has asked and the person agreed) and, with a wallet on the phone (either way), when the app's
  // wallet service accepts `password` as that of every wallet on it; it restarts the wallet. `export({ start, count,
  // frame_bytes })` gives the signer's public keys as the frames of a watch-only export.
  // Not defined where the app does not offer the signer (`__LATARIS_SIGNER_OFF__`, set by the app before this
  // script): the page then shows no signer door, mode or screen.
  if (window.__LATARIS_SIGNER_OFF__ !== true) {
    window.__LATARIS_SIGNER__ = Object.freeze({
      status: () => invoke("signer_status"),
      choose: (mode, confirmed, password) =>
        invoke("signer_choose", {
          mode,
          confirmed: confirmed === true,
          password: typeof password === "string" ? password : null,
        }),
      export: (request) => invoke("signer_export", { request }),
    });
  }

  // Screenshots (docs/ANDROID.md, "Security"): the window carries FLAG_SECURE until the page says no secret is on
  // screen (wallet-web's screen.ts, the one caller). `secure(on)` keeps the protection unless `on` is exactly false.
  // The calls go one after another, in the order made, so the last one made is the one in force; the first, made
  // here at every page load, turns the protection on, and `ready` settles with the app's answer to it (the page
  // counts the protection as confirmed only once it has resolved).
  const ready = Promise.resolve().then(() => invoke("screen_secure", { secure: true }));
  ready.catch(() => {});
  let screen = ready.catch(() => {});
  window.__LATARIS_SCREEN__ = Object.freeze({
    ready,
    secure: (on) => {
      const next = screen.then(() => invoke("screen_secure", { secure: on !== false }));
      screen = next.catch(() => {});
      return next;
    },
  });

  // wallet-web signs in when the address carries `#token=<64 hex>`: that is how the app starts it.
  // The value is never used (the app signs in itself).
  if (!/token=[0-9a-f]{64}/i.test(window.location.hash)) {
    history.replaceState(null, "", window.location.pathname + window.location.search + "#token=" + "0".repeat(64));
  }
})();
