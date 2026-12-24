// A stand-in for ltr-walletd's pay listener: serves the built page (dist/) under the listener's own headers
// and answers /api/invoice/<token> from fixtures. The token's first character picks the invoice's state:
//   1 waiting  2 mempool  3 confirming  4 confirmed  5 underpaid  6 overpaid  7 expired  8 late payment (mempool)
//   9 not found  a unavailable  b testnet waiting  d a state the page does not know
//   e waiting, after a payment that was seen and is gone
// Other states by name (below): "partly" (a part is on its way), "paidlate" (all confirmations, after the time to pay).
// POST /__set/<token>/<state> changes a token's state (the long-poll then answers), for the live-update tests; the
// state "unavailable" is the service without its node, which answers 503.
import { createServer } from "node:http";
import { readFile } from "node:fs/promises";
import { extname, join, normalize } from "node:path";
import { fileURLToPath } from "node:url";

const DIST = fileURLToPath(new URL("../dist/", import.meta.url));
const PORT = 4175;
const CSP = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; font-src 'self'; connect-src 'self'; manifest-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";
const HEADERS = {
  "Content-Security-Policy": CSP,
  "Referrer-Policy": "no-referrer",
  "X-Content-Type-Options": "nosniff",
  "X-Frame-Options": "DENY",
};
const TYPES = { ".html": "text/html; charset=utf-8", ".js": "text/javascript", ".css": "text/css", ".svg": "image/svg+xml", ".woff2": "font/woff2", ".png": "image/png" };
const BY_FIRST = { 1: "waiting", 2: "mempool", 3: "confirming", 4: "confirmed", 5: "underpaid", 6: "overpaid", 7: "expired", 8: "mempool", d: "refunded", e: "dropped" };
const overrides = new Map();
const waiters = new Map();
const ADDRESS = "lt1qw508d6qejxtdg4y5r3zarvary0c5xw7kv8f3t4";

function invoice(token) {
  const first = token[0];
  const set = overrides.get(token) ?? BY_FIRST[first] ?? "waiting";
  const dropped = set === "dropped";
  const state = { dropped: "waiting", partly: "mempool", paidlate: "confirmed" }[set] ?? set;
  const now = Math.floor(Date.now() / 1000);
  const amount = 150_000_000;
  const received = set === "partly" ? 100_000_000 : { mempool: amount, confirming: amount, confirmed: amount, underpaid: 100_000_000, overpaid: 200_000_000 }[state] ?? 0;
  const test = first === "b";
  return {
    state,
    status: state,
    late: first === "8" || set === "paidlate",
    network: test ? "devnet" : "main",
    amount: "1.50000000",
    amount_units: amount,
    received: (received / 1e8).toFixed(8),
    received_units: received,
    unconfirmed_units: state === "mempool" ? received : 0,
    dropped,
    address: ADDRESS,
    uri: `lataris:${ADDRESS}?amount=1.5&label=1042`,
    created: now - 60,
    expires: state === "expired" || set === "paidlate" ? now - 10 : now + 900,
    now,
    confirmations: state === "confirming" ? 3 : state === "confirmed" || state === "overpaid" ? 10 : 0,
    confirmations_needed: 10,
    reference: "1042",
    text: "Two coffees",
    shop_name: "Corner Café",
    return_url: "https://shop.example/orders/1042",
    version: `${set}${first}`.padEnd(16, "0").slice(0, 16),
  };
}

const json = (res, status, body) => {
  res.writeHead(status, { ...HEADERS, "Content-Type": "application/json", "Cache-Control": "no-store" });
  res.end(JSON.stringify(body));
};

createServer(async (req, res) => {
  const url = new URL(req.url, `http://127.0.0.1:${PORT}`);
  const set = /^\/__set\/([0-9a-f]{64})\/([a-z]+)$/.exec(url.pathname);
  if (set && req.method === "POST") {
    overrides.set(set[1], set[2]);
    for (const w of waiters.get(set[1]) ?? []) w();
    waiters.delete(set[1]);
    return json(res, 200, { ok: true });
  }
  const api = /^\/api\/invoice\/([0-9a-f]{64})$/.exec(url.pathname);
  if (api) {
    const token = api[1];
    if (token[0] === "9") return json(res, 404, { error: "There is no payment request at this address.", reason: "not_found" });
    const blind = () => (overrides.get(token) ?? (token[0] === "a" ? "unavailable" : "")) === "unavailable";
    const refuse = () => json(res, 503, { error: "The payment request cannot be shown right now. Please try again in a moment.", reason: "unavailable" });
    if (blind()) return refuse();
    const wait = url.searchParams.get("wait");
    if (wait && invoice(token).version === wait) {
      await new Promise((ok) => {
        const t = setTimeout(ok, 5000);
        waiters.set(token, [...(waiters.get(token) ?? []), () => { clearTimeout(t); ok(); }]);
      });
    }
    if (blind()) return refuse();
    return json(res, 200, invoice(token));
  }
  const page = /^\/i\/[0-9a-f]{64}$/.test(url.pathname);
  const rel = page ? "index.html" : normalize(url.pathname).replace(/^\/+/, "");
  try {
    const file = join(DIST, rel);
    if (!file.startsWith(DIST)) throw new Error("outside");
    const body = await readFile(file);
    const cache = rel.startsWith("assets/") ? "public, max-age=31536000, immutable" : "no-store";
    res.writeHead(200, { ...HEADERS, "Content-Type": TYPES[extname(file)] ?? "application/octet-stream", "Cache-Control": cache });
    res.end(body);
  } catch {
    res.writeHead(404, { ...HEADERS, "Content-Type": "text/plain", "Cache-Control": "no-store" });
    res.end("Not found");
  }
}).listen(PORT, "127.0.0.1");
