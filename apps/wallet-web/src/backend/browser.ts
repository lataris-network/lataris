// The browser backend (wallet.lataris.com): the vault's worker, started from a checked script, and wallet
// calls sent to it. The page fetches the worker's script, checks its SHA-384 against the constant built into
// this (SRI-checked) bundle, and starts it from a Blob URL through the Trusted Types policy `lataris-vault`,
// which admits only the Blob URLs made here. The worker checks the core's wasm the same way.

import { WORKER_SHA384, WORKER_URL } from "virtual:vault-integrity";
import { ApiError, type Session } from "../api";
import { can, type WalletBackend } from ".";
import { type Event, isEvent, isReply, type Op, type Status, type WireError } from "./protocol";

/** A refusal from the worker: `code` as in {@link WireError}. */
export class WorkerError extends Error {
  readonly code: number;
  readonly waitSecs: number | undefined;
  readonly data: unknown;
  constructor(e: WireError) {
    super(e.message);
    this.code = e.code;
    this.waitSecs = e.wait_secs;
    this.data = e.data;
  }
}

interface ScriptUrlPolicy {
  createScriptURL(url: string): unknown;
}
interface TrustedTypesFactory {
  createPolicy(name: string, rules: { createScriptURL(url: string): string }): ScriptUrlPolicy;
}

/** The Blob URLs this page made for the worker: the only script URLs the policy admits. */
const ours = new Set<string>();
let policy: ScriptUrlPolicy | null | undefined;

function vaultPolicy(): ScriptUrlPolicy | null {
  if (policy !== undefined) return policy;
  const tt = (globalThis as { trustedTypes?: TrustedTypesFactory }).trustedTypes;
  policy = tt
    ? tt.createPolicy("lataris-vault", {
        createScriptURL(url: string) {
          if (!ours.has(url)) throw new TypeError("lataris-vault");
          return url;
        },
      })
    : null;
  return policy;
}

function b64(buf: ArrayBuffer): string {
  let s = "";
  for (const b of new Uint8Array(buf)) s += String.fromCharCode(b);
  return btoa(s);
}

/** The vault's worker, as the page talks to it. */
export class VaultClient {
  private worker: Worker | null = null;
  private url: string | null = null;
  private next = 1;
  private readonly pending = new Map<number, { resolve(v: unknown): void; reject(e: unknown): void }>();
  private readonly listeners = new Set<(e: Event) => void>();
  /** This tab's claim on the vault's store (idb.ts, `owner`): the same for every worker the tab starts. */
  private readonly token = Array.from(crypto.getRandomValues(new Uint8Array(16)), (b) => b.toString(16).padStart(2, "0")).join("");

  /**
   * Fetch and check the worker's script, start it, and open the stored vault (sealed). `steal`: take the vault
   * from another tab ("Use it here", or this tab holds the Web Lock); without it a vault another tab holds is
   * refused (code -68).
   */
  async start(steal = false): Promise<Status> {
    this.stop();
    const r = await fetch(WORKER_URL, { cache: "no-store", credentials: "same-origin" });
    const bytes = await r.arrayBuffer();
    if (!r.ok || b64(await crypto.subtle.digest("SHA-384", bytes)) !== WORKER_SHA384) {
      this.emit({ event: "fatal", code: "integrity" });
      throw new WorkerError({ code: -1, message: "integrity" });
    }
    const url = URL.createObjectURL(new Blob([bytes], { type: "text/javascript" }));
    ours.add(url);
    this.url = url;
    const p = vaultPolicy();
    const scriptUrl = (p ? p.createScriptURL(url) : url) as string | URL;
    const w = new Worker(scriptUrl, { type: "module", name: "vault" });
    w.onmessage = (e: MessageEvent<unknown>) => this.receive(e.data);
    w.onerror = () => this.emit({ event: "fatal", code: "worker" });
    this.worker = w;
    // The end-to-end tests' fast clock (window.__LTR_TEST_TIME_SCALE); the worker ignores it but on regtest.
    const timeScale = (globalThis as { __LTR_TEST_TIME_SCALE?: number }).__LTR_TEST_TIME_SCALE;
    const owner = { token: this.token, steal };
    return this.send<Status>(timeScale ? { op: "start", owner, timeScale } : { op: "start", owner });
  }

  /** End the worker (its memory goes with it). Calls waiting for an answer are refused. */
  stop(): void {
    this.worker?.terminate();
    this.worker = null;
    if (this.url) {
      URL.revokeObjectURL(this.url);
      ours.delete(this.url);
      this.url = null;
    }
    for (const p of this.pending.values()) p.reject(new WorkerError({ code: -60, message: "closed" }));
    this.pending.clear();
  }

  get running(): boolean {
    return this.worker !== null;
  }

  /** Send `op`; `transfer` moves secret buffers to the worker (this page no longer holds them). */
  send<T>(op: Op, transfer: Transferable[] = []): Promise<T> {
    const w = this.worker;
    if (!w) return Promise.reject(new WorkerError({ code: -60, message: "closed" }));
    const id = this.next++;
    return new Promise<T>((resolve, reject) => {
      this.pending.set(id, { resolve: (v) => resolve(v as T), reject });
      w.postMessage({ id, ...op }, transfer);
    });
  }

  on(f: (e: Event) => void): () => void {
    this.listeners.add(f);
    return () => this.listeners.delete(f);
  }

  private emit(e: Event) {
    for (const f of this.listeners) f(e);
  }

  private receive(m: unknown) {
    if (isReply(m)) {
      const p = this.pending.get(m.id);
      this.pending.delete(m.id);
      if (!p) return;
      if ("error" in m) p.reject(new WorkerError(m.error));
      else p.resolve(m.result);
    } else if (isEvent(m)) {
      this.emit(m);
    }
  }
}

/** The wallet backend over `client` (the pages' `wallet.*` calls). */
export function browserBackend(client: VaultClient, network: () => string): WalletBackend {
  return {
    kind: "browser",
    can,
    async call<T>(method: string, params: unknown = []): Promise<T> {
      try {
        return await client.send<T>({ op: "call", method, params });
      } catch (e) {
        if (e instanceof WorkerError) throw new ApiError(200, e.message, e.code, e.data);
        throw e;
      }
    },
    session: async (): Promise<Session> => ({ network: network() }),
    signOut: async () => {},
  };
}
