// Test helpers: a recorded, scripted `fetch`, and the shared [WAL-8] vectors.

import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

export interface Recorded {
  url: string;
  method: string;
  headers: Record<string, string>;
  body: unknown;
  credentials: RequestCredentials | undefined;
}

/** A `fetch` that answers with `handler` and records each request (body parsed as JSON). */
export function mockFetch(handler: (req: Recorded, n: number) => Response | Promise<Response>): {
  fetch: typeof globalThis.fetch;
  calls: Recorded[];
} {
  const calls: Recorded[] = [];
  const fetch = async (input: RequestInfo | URL, init?: RequestInit): Promise<Response> => {
    const headers: Record<string, string> = {};
    new Headers(init?.headers).forEach((v, k) => {
      headers[k] = v;
    });
    const text = typeof init?.body === "string" ? init.body : "";
    const req: Recorded = {
      url: String(input),
      method: init?.method ?? "GET",
      headers,
      body: text === "" ? undefined : (JSON.parse(text) as unknown),
      credentials: init?.credentials,
    };
    calls.push(req);
    if (init?.signal?.aborted) throw init.signal.reason;
    return handler(req, calls.length - 1);
  };
  return { fetch: fetch as typeof globalThis.fetch, calls };
}

export function json(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });
}

/** A JSON-RPC answer to `req` (single call). */
export function rpcResult(req: Recorded, result: unknown): Response {
  return json({ jsonrpc: "2.0", id: (req.body as { id: number }).id, result });
}

export function rpcFailure(req: Recorded, code: number, message: string): Response {
  return json({ jsonrpc: "2.0", id: (req.body as { id: number }).id, error: { code, message } });
}

export interface Wal8 {
  network: "regtest";
  addresses: { A: string; MAIN: string };
  address_vectors: {
    valid: { address: string; network: string; kind: string; program: string; active_versions?: number[] }[];
    invalid: { address: string; reason: string; why: string; active_versions?: number[] }[];
  };
  policy_tree_vectors: {
    valid: { address: string; network: string; kind: string; program: string; active_versions: number[] }[];
    invalid: { address: string; reason: string; why: string; active_versions?: number[] }[];
  };
  uris: {
    valid: {
      uri: string;
      network?: string;
      request: { address: string; amount?: string; label?: string; message?: string };
      canonical: string;
    }[];
    invalid: { uri: string; reason: string; why?: string }[];
  };
  text: { valid: [string, string | null][]; invalid: string[] };
  coins_text: [string, string][];
}

const raw = JSON.parse(
  readFileSync(fileURLToPath(new URL("../vectors/wal8.json", import.meta.url)), "utf8"),
) as Wal8;

/** The vectors, and a function that fills in `{A}`, `{A_UPPER}` and `{MAIN}`. */
export const WAL8 = raw;
export function fill(text: string): string {
  return text
    .replaceAll("{A_UPPER}", raw.addresses.A.toUpperCase())
    .replaceAll("{A}", raw.addresses.A)
    .replaceAll("{MAIN}", raw.addresses.MAIN);
}

/** A `createinvoice`/`getinvoice` result as ltr-walletd writes it. */
export function invoiceJson(over: Record<string, unknown> = {}): Record<string, unknown> {
  const A = raw.addresses.A;
  return {
    id: 7,
    address: A,
    uri: `lataris:${A}?amount=1.5&label=Table%204`,
    label: "Table 4",
    message: null,
    created: 1_000,
    expires: 1_900,
    status: "unpaid",
    late: false,
    confirmations: 0,
    txids: [],
    amount: "1.50000000",
    amount_units: 150_000_000,
    received: "0.00000000",
    received_units: 0,
    unconfirmed: "0.00000000",
    unconfirmed_units: 0,
    ...over,
  };
}
