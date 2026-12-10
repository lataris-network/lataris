// The development setup as `pnpm --filter @ltr/pos dev` runs it: a Vite dev server with the proxy
// from dev-proxy.ts in front of a real POS server (with a stand-in wallet). A page on the dev server
// can make invoices; a page on another origin still cannot.

import { formatPaymentUri, parseLtr, type RpcTransport } from "@ltr/sdk";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { request } from "node:http";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import path from "node:path";
import { createServer as createVite, type ViteDevServer } from "vite";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { devProxy } from "./dev-proxy";
import { createPosServer } from "./server/src/server";

const A = "rlt1pqurswpc8qurswpc8qurswpc8qurswpc8qurswpc8qurswpc8qursd4f7fz";

const wallet: RpcTransport = {
  call(method, params) {
    const p = params as Record<string, unknown>;
    if (method !== "createinvoice") return Promise.reject(new Error(`unexpected ${method}`));
    const units = parseLtr(String(p.amount));
    return Promise.resolve({
      id: 1,
      address: A,
      uri: formatPaymentUri({ address: A, amount: units }),
      label: null,
      message: null,
      created: 1_000,
      expires: 1_900,
      status: "unpaid",
      late: false,
      confirmations: 0,
      txids: [],
      amount: String(p.amount),
      amount_units: Number(units),
      received: "0",
      received_units: 0,
      unconfirmed: "0",
      unconfirmed_units: 0,
    });
  },
};

interface Answer {
  status: number;
  headers: Record<string, string | string[] | undefined>;
  json: unknown;
}

function call(port: number, method: string, route: string, headers: Record<string, string>, body?: string): Promise<Answer> {
  return new Promise((resolve, reject) => {
    const req = request({ host: "127.0.0.1", port, method, path: route, headers: { host: `127.0.0.1:${port}`, ...headers } }, (res) => {
      let text = "";
      res.setEncoding("utf8");
      res.on("data", (c: string) => (text += c));
      res.on("end", () => {
        let json: unknown = null;
        try {
          json = JSON.parse(text);
        } catch {
          json = null;
        }
        resolve({ status: res.statusCode ?? 0, headers: res.headers, json });
      });
    });
    req.on("error", reject);
    req.end(body);
  });
}

const root = mkdtempSync(path.join(tmpdir(), "ltr-pos-dev-"));
writeFileSync(path.join(root, "index.html"), "<!doctype html><title>POS</title>");
const pos = createPosServer({ network: "regtest", wallet, host: "127.0.0.1", staticDir: root, invoiceExpiry: 900, invoicesPerMinute: 30 });
let vite: ViteDevServer;
let devPort = 0;

beforeAll(async () => {
  await new Promise<void>((r) => pos.listen(0, "127.0.0.1", r));
  const target = `http://127.0.0.1:${(pos.address() as AddressInfo).port}`;
  vite = await createVite({
    configFile: false,
    root,
    logLevel: "silent",
    server: { host: "127.0.0.1", port: 0, hmr: false, watch: null, proxy: devProxy(target) },
  });
  await vite.listen();
  devPort = (vite.httpServer?.address() as AddressInfo).port;
});

afterAll(async () => {
  await vite.close();
  await new Promise((r) => pos.close(r));
  rmSync(root, { recursive: true, force: true });
});

describe("the dev server's proxy to the POS server", () => {
  it("lets the dev server's own page make an invoice, and still refuses another origin", async () => {
    const own = `http://127.0.0.1:${devPort}`;
    const session = await call(devPort, "GET", "/api/session", { "sec-fetch-site": "same-origin" });
    expect(session.status).toBe(200);
    const cookie = String(session.headers["set-cookie"]).split(";")[0] ?? "";
    const csrf = (session.json as { csrf: string }).csrf;
    const rpc = (origin: string) =>
      call(
        devPort,
        "POST",
        "/api/rpc",
        { cookie, "x-csrf-token": csrf, origin, "content-type": "application/json", "sec-fetch-site": "same-origin" },
        JSON.stringify({ jsonrpc: "2.0", id: 1, method: "createinvoice", params: { amount: "1" } }),
      );
    const made = await rpc(own);
    expect(made.status).toBe(200);
    expect((made.json as { result?: { id?: number } }).result?.id).toBe(1);
    expect((await rpc("http://attacker.test")).status).toBe(403);
    expect((await rpc(`http://localhost:${devPort}`)).status).toBe(403);
  });
});
