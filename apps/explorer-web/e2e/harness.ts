// Starting and talking to real processes: latarisd (regtest), ltr-walletd and ltr-explorer.

import { readFileSync } from "node:fs";
import { createServer } from "node:net";
import path from "node:path";
import { fileURLToPath } from "node:url";

export const REPO = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../../..");
export const STATE_FILE = path.join(REPO, "target", "explorer-e2e.json");

export interface State {
  dir: string;
  pids: number[];
  node: { url: string; cookie: string };
  wallet: { url: string; cookie: string; password: string };
  explorer: string;
  miner: string;
  recipient: string;
  payment: { txid: string; height: number; amount: string };
}

export function loadState(): State {
  return JSON.parse(readFileSync(STATE_FILE, "utf8")) as State;
}

export function freePort(): Promise<number> {
  return new Promise((resolve, reject) => {
    const s = createServer();
    s.once("error", reject);
    s.listen(0, "127.0.0.1", () => {
      const addr = s.address();
      const port = typeof addr === "object" && addr ? addr.port : 0;
      s.close(() => resolve(port));
    });
  });
}

/** A JSON-RPC call authenticated with a cookie file (`user:password`). */
export async function rpc<T = unknown>(
  endpoint: { url: string; cookie: string },
  method: string,
  params: unknown = [],
): Promise<T> {
  const auth = Buffer.from(readFileSync(endpoint.cookie, "utf8").trim()).toString("base64");
  const r = await fetch(endpoint.url, {
    method: "POST",
    headers: { "content-type": "application/json", authorization: `Basic ${auth}` },
    body: JSON.stringify({ jsonrpc: "2.0", id: 1, method, params }),
  });
  const body = (await r.json()) as { result?: T; error?: { code: number; message: string } };
  if (body.error) throw new Error(`${method}: ${body.error.message} (${body.error.code})`);
  return body.result as T;
}

export async function waitFor<T>(what: string, ms: number, probe: () => Promise<T | undefined>): Promise<T> {
  const end = Date.now() + ms;
  let last: unknown;
  while (Date.now() < end) {
    try {
      const v = await probe();
      if (v !== undefined) return v;
    } catch (e) {
      last = e;
    }
    await new Promise((r) => setTimeout(r, 150));
  }
  throw new Error(`timed out waiting for ${what}${last ? `: ${String(last)}` : ""}`);
}

/** Mine `n` blocks to `address`; returns the new height. */
export async function mine(s: State, n: number, address = s.miner): Promise<number> {
  await rpc(s.node, "generatetoaddress", [n, address]);
  return rpc<number>(s.node, "getblockcount");
}

/** Resolves once the explorer has indexed the node's tip. */
export async function explorerCaughtUp(s: State): Promise<number> {
  const height = await rpc<number>(s.node, "getblockcount");
  await waitFor("the explorer to index the tip", 20_000, async () => {
    const r = await fetch(`${s.explorer}/api/health`);
    const h = (await r.json()) as { ok: boolean; height: number | null };
    return h.ok && h.height === height ? true : undefined;
  });
  return height;
}

/** Pay `amount` coins to `address` from the test wallet; returns the txid. */
export async function pay(s: State, address: string, amount: string): Promise<string> {
  const r = await rpc<{ txid: string }>(s.wallet, "send", { address, amount });
  return r.txid;
}
