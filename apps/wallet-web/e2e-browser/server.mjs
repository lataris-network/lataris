// The wallet site as Caddy serves it (contrib/deploy/templates/caddy/sites/wallet.caddy), for the browser
// wallet's end-to-end tests: the static build with the site's headers, `try_files {path} /index.html`, and
// a same-origin proxy of /api/wallet/v1/* and /api/region to ltr-explorer; every other /api path is 404.
// The page's headers are read from wallet.caddy itself, so a change there is a change under test.
//
//   node server.mjs <port> <dist dir> <explorer port> <control port>
//
// The explorer limits each visitor (docs/EXPLORER.md, "Limits": 20,000 keys per 10 minutes, one broadcast
// per 10 seconds), and Caddy would hand it the visitor's address in X-Forwarded-For. Every test here comes
// from loopback, so this server stands in for the visitors: it sends X-Forwarded-For with the current
// visitor's address, and `POST http://127.0.0.1:<control port>/visitor` (not on the site's origin) starts
// the next one. Run the explorer with --real-ip-header X-Forwarded-For.
//
// node:http only, no dependencies.

import { createReadStream, readFileSync, statSync } from "node:fs";
import { createServer, request as httpRequest } from "node:http";
import path from "node:path";
import { fileURLToPath } from "node:url";

const [portArg, distArg, explorerArg, controlArg] = process.argv.slice(2);
if (!portArg || !distArg || !explorerArg || !controlArg) {
  console.error("usage: node server.mjs <port> <dist> <explorer port> <control port>");
  process.exit(2);
}
const port = Number(portArg);
const dist = path.resolve(distArg);
const explorerPort = Number(explorerArg);
const controlPort = Number(controlArg);
let visitor = 1;
const visitorAddress = () => `10.${(visitor >> 16) & 255}.${(visitor >> 8) & 255}.${visitor & 255}`;
const here = path.dirname(fileURLToPath(import.meta.url));
const caddy = readFileSync(path.join(here, "../../../contrib/deploy/templates/caddy/sites/wallet.caddy"), "utf8");

/** The `header { … }` block of wallet.caddy: `Name "value"` lines. */
function caddyHeaders(text) {
  const block = /^\theader \{\n([\s\S]*?)^\t\}/m.exec(text);
  if (!block) throw new Error("no header block in wallet.caddy");
  const out = {};
  for (const line of block[1].split("\n")) {
    const m = /^\s*([A-Za-z-]+) "(.*)"\s*$/.exec(line);
    if (m) out[m[1]] = m[2];
  }
  return out;
}

const siteHeaders = {
  // The snippet's headers (Caddyfile `security_headers`); the "?" ones fill only what the site left empty.
  "Strict-Transport-Security": "max-age=63072000; includeSubDomains; preload",
  "X-Content-Type-Options": "nosniff",
  "Referrer-Policy": "no-referrer",
  "X-Frame-Options": "DENY",
  ...caddyHeaders(caddy),
};
for (const required of ["Content-Security-Policy", "Permissions-Policy", "Cross-Origin-Opener-Policy", "Cross-Origin-Resource-Policy", "Integrity-Policy"]) {
  if (!siteHeaders[required]) throw new Error(`wallet.caddy has no ${required}`);
}

const types = {
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".mjs": "text/javascript; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".wasm": "application/wasm",
  ".json": "application/json",
  ".webmanifest": "application/manifest+json",
  ".svg": "image/svg+xml",
  ".png": "image/png",
  ".ico": "image/x-icon",
  ".woff2": "font/woff2",
  ".txt": "text/plain; charset=utf-8",
};

function send(res, status, headers, body) {
  res.writeHead(status, { ...siteHeaders, ...headers });
  res.end(body);
}

function fileFor(urlPath) {
  let rel;
  try {
    rel = decodeURIComponent(urlPath);
  } catch {
    return null;
  }
  const full = path.join(dist, path.normalize(rel));
  if (full !== dist && !full.startsWith(dist + path.sep)) return null;
  try {
    const st = statSync(full);
    return st.isFile() ? full : null;
  } catch {
    return null;
  }
}

function serveStatic(req, res, urlPath) {
  // try_files {path} /index.html
  const file = fileFor(urlPath) ?? path.join(dist, "index.html");
  const rel = path.relative(dist, file).split(path.sep).join("/");
  const cache = rel.startsWith("assets/") ? "public, max-age=31536000, immutable" : "no-cache";
  res.writeHead(200, {
    ...siteHeaders,
    "Content-Type": types[path.extname(file)] ?? "application/octet-stream",
    "Cache-Control": cache,
  });
  if (req.method === "HEAD") return res.end();
  createReadStream(file).pipe(res);
}

/** The wallet service's body limit in wallet.caddy (`request_body max_size 2200KB`). */
const MAX_BODY = 2200 * 1024;

// Every request the site saw, with its headers, body and the answer's status: the page's and its workers'
// (Playwright does not report a worker's). `GET <control>/log` reads it, `POST <control>/log/clear` empties it.
const requestLog = [];
function logRequest(req, body, entry = {}) {
  const e = { method: req.method, url: req.url, headers: req.headers, body, status: null, ...entry };
  requestLog.push(e);
  return e;
}

function proxy(req, res) {
  const headers = { ...req.headers, host: `127.0.0.1:${explorerPort}`, "x-forwarded-for": visitorAddress() };
  const declared = Number(req.headers["content-length"] ?? 0);
  if (declared > MAX_BODY) return send(res, 413, { "Cache-Control": "no-store" }, "request too large");
  const chunks = [];
  req.on("data", (c) => chunks.push(c));
  req.on("end", () => {
    const body = Buffer.concat(chunks);
    const entry = logRequest(req, body.toString("utf8"));
    forward(req, res, headers, body, entry);
  });
}

function forward(req, res, headers, body, entry) {
  const up = httpRequest({ host: "127.0.0.1", port: explorerPort, method: req.method, path: req.url, headers }, (r) => {
    entry.status = r.statusCode;
    // The site's `header` directive sets its values on every answer, over the upstream's; the `@service`
    // handle adds Cache-Control no-store.
    const out = {};
    for (const [k, v] of Object.entries(r.headers)) if (v !== undefined) out[k] = v;
    for (const [k, v] of Object.entries(siteHeaders)) {
      for (const have of Object.keys(out)) if (have.toLowerCase() === k.toLowerCase()) delete out[have];
      out[k] = v;
    }
    // Caddy's `header` replaces the upstream's value: one Cache-Control, never two.
    delete out["cache-control"];
    out["Cache-Control"] = "no-store";
    res.writeHead(r.statusCode ?? 502, out);
    // A refusal's code and Retry-After are what a failing test needs to see.
    if (r.statusCode >= 400) {
      entry.retryAfter = r.headers["retry-after"] ?? null;
      const parts = [];
      r.on("data", (c) => parts.push(c));
      r.on("end", () => {
        entry.answer = Buffer.concat(parts).toString("utf8").slice(0, 300);
      });
    }
    r.pipe(res);
  });
  up.on("error", () => send(res, 502, { "Cache-Control": "no-store" }, "bad gateway"));
  up.end(body);
}

createServer((req, res) => {
  const url = new URL(req.url ?? "/", "http://x");
  const p = url.pathname;
  if (p.startsWith("/api/wallet/v1/") || p === "/api/region") return proxy(req, res);
  logRequest(req, "");
  if (p === "/api" || p.startsWith("/api/")) {
    return send(res, 404, { "Content-Type": "text/plain; charset=utf-8", "Cache-Control": "no-store" }, "not found");
  }
  if (req.method !== "GET" && req.method !== "HEAD") return send(res, 405, {}, "method not allowed");
  serveStatic(req, res, p);
}).listen(port, "127.0.0.1", () => {
  console.log(`wallet site on http://127.0.0.1:${port}`);
});

// The test's side door: the next visitor. Loopback only, a port of its own.
createServer((req, res) => {
  if (req.method === "POST" && req.url === "/visitor") {
    visitor += 1;
    res.writeHead(200, { "Content-Type": "text/plain" });
    return res.end(visitorAddress());
  }
  if (req.method === "GET" && req.url === "/log") {
    res.writeHead(200, { "Content-Type": "application/json" });
    return res.end(JSON.stringify(requestLog));
  }
  if (req.method === "POST" && req.url === "/log/clear") {
    requestLog.length = 0;
    res.writeHead(200).end();
    return;
  }
  res.writeHead(404).end();
}).listen(controlPort, "127.0.0.1");
