// The vault's worker (docs/WALLET.md, "The browser wallet"; design: web-wallet-design.md §3–4, §8–9). It owns
// the wallet core (wasm, crates/ltr-wallet-web), the vault's IndexedDB store, the sync with the wallet
// service and the auto-lock. The page reaches it only through the messages of src/backend/protocol.ts.
//
// - Integrity: the page started this script from a Blob URL after checking its SHA-384; this script checks the
//   core's wasm the same way before instantiating it.
// - Deadlines: every message, every resume and every sync tick checks them first (deadline.ts): past the lock
//   deadline signing locks, past the close deadline the vault closes, then the message is handled.
// - Flush before ack: a call that changes the vault is answered only after its IndexedDB transaction
//   completed. The sync flushes at least every 2 s.
// - Secrets: password and word buffers are wiped once the core has copied them.

import { Core, initSync } from "virtual:ltr-wallet-core";
import type { Event, Request, Status, WireError, WorkerState } from "../backend/protocol";
import { type Moment, Deadlines } from "./deadline";
import { beforeTry, CLEAR, type Guard } from "./guard";
import { openDb, VaultStore } from "./idb";
import { decodeChanges, encodeRows, fromHex, toHex } from "./rows";
import { ServiceError, WalletService } from "./service";

interface Scope {
  postMessage(message: unknown, transfer?: Transferable[]): void;
  onmessage: ((e: MessageEvent<Request>) => void) | null;
}
const scope = globalThis as unknown as Scope;

const VISIBLE_POLL_MS = 15_000;
const HIDDEN_POLL_MS = 120_000;
const FLUSH_MS = 2_000;
const FEES_MS = 30_000;
/** A restore's scan waits this long between rounds while the service's node catches up. */
const SCAN_RETRY_MS = 3_000;

const Code = {
  MISC: -1,
  BAD_PARAMETER: -8,
  LOCKED: -13,
  TOO_MANY_ATTEMPTS: -52,
  WRONG_PASSWORD: -14,
  REJECTED: -26,
  CLOSED: -60,
  INCONSISTENT: -61,
  TESTNET_RESET: -62,
  SERVICE_UNAVAILABLE: -64,
  BAD_FILE: -65,
} as const;

class Fail extends Error {
  readonly code: number;
  readonly waitSecs: number | undefined;
  constructor(code: number, message: string, waitSecs?: number) {
    super(message);
    this.code = code;
    this.waitSecs = waitSecs;
  }
}

/** A core error ("<code>|<text>") or anything else, as a Fail. */
function failOf(e: unknown): Fail {
  if (e instanceof Fail) return e;
  if (e instanceof ServiceError) return new Fail(e.status === 422 ? Code.REJECTED : Code.SERVICE_UNAVAILABLE, e.code, e.retryAfter ?? undefined);
  const text = e instanceof Error ? e.message : String(e);
  const m = /^(-?\d+)\|([\s\S]*)$/.exec(text);
  return m ? new Fail(Number(m[1]), m[2] ?? "") : new Fail(Code.MISC, "internal");
}

const now = (): Moment => ({ wall: Date.now(), mono: performance.now() });
const wipe = (...bufs: (Uint8Array | undefined)[]) => {
  for (const b of bufs) b?.fill(0);
};

let core: Core | null = null;
let store: VaultStore | null = null;
/** The open vault's id (hex), or null. */
let vaultId: string | null = null;
let deadlines = new Deadlines(now());
let persisted: boolean | null = null;
let keepData = false;
let hidden = false;
let nextSync = 0;
let feesAt = 0;
let lastFlush = 0;
let syncing: Promise<void> | null = null;
/** A restore's scan is running its own rounds: the background sync waits (one round at a time). */
let scanning = false;
/** A restore or an import is under way (its scan, the check that it opens, the switch). */
let restoring = false;
let dead = false;
let ticker: ReturnType<typeof setInterval> | null = null;

function c(): Core {
  if (!core) throw new Fail(Code.CLOSED, "starting");
  return core;
}

function s(): VaultStore {
  if (!store) throw new Fail(Code.CLOSED, "starting");
  return store;
}

function state(): WorkerState {
  if (!core) return "none";
  const st = core.state();
  return st === "closed" || st === "view" || st === "unlocked" ? st : "none";
}

function isOpen(): boolean {
  const st = state();
  return st === "view" || st === "unlocked";
}

function status(): Status {
  const st = state();
  return {
    state: st,
    network: core?.network() ?? "",
    autolockMinutes: Math.round(deadlines.idle / 60_000),
    persisted,
    signingLeftSecs: st === "unlocked" ? deadlines.signingLeftSecs(now()) : null,
    epoch: isOpen() ? (core?.epoch() ?? null) : null,
    keepData,
  };
}

function emit(ev: Event) {
  scope.postMessage(ev);
}

function emitState() {
  emit({ event: "state", status: status() });
}

/** Write what the core changed, in one transaction (`create`: the vault's first write). */
async function flush(create?: { staging: boolean }, activate = false): Promise<void> {
  if (!core || !vaultId) return;
  const ch = decodeChanges(core.take_changes());
  if (!create && !ch.ltw && ch.rows.length === 0 && !activate) return;
  await s().write(vaultId, ch, create ? { network: core.network(), staging: create.staging } : undefined, activate);
  lastFlush = Date.now();
}

/** Open the stored vault, sealed (state `closed`), or none. */
async function openStored(): Promise<void> {
  const id = await s().active();
  vaultId = null;
  if (!id) return;
  const v = await s().load(id);
  if (!v) return;
  try {
    c().open(fromHex(id), v.record.ltw, encodeRows(v.rows));
    vaultId = id;
  } catch (e) {
    const f = failOf(e);
    emit({ event: "fatal", code: f.code === Code.BAD_FILE ? "testnet_reset" : "inconsistent" });
  }
}

/** Close: flush, drop everything read (the page then ends this worker), and stand sealed again. */
async function closeVault(): Promise<void> {
  if (!core) return;
  await flush().catch(() => undefined);
  core.close();
  vaultId = null;
  await openStored();
  emitState();
}

/** The deadlines, checked before anything else. */
async function enforce(): Promise<void> {
  // A restore's scan derives keys as it finds payments: locked, the wallet could not widen its window and the
  // scan would never end. The person is waiting on it; the deadlines start again when it ends.
  if (!isOpen() || scanning || restoring) return;
  const due = deadlines.due(now());
  if (due === "close") {
    await closeVault();
  } else if (due === "lock" && state() === "unlocked") {
    c().lock_keys();
    await flush();
    emitState();
  }
}

// --- Sync. ---

/** One round with the service: every request of the round, the transactions they name. */
async function round(onProgress?: (keys: number, found: number) => void): Promise<void> {
  const service = new WalletService();
  let keys = 0;
  let found = 0;
  for (;;) {
    if (!isOpen()) throw new Fail(Code.CLOSED, "closed");
    const req = c().sync_request(Math.floor(Date.now() / 1000));
    if (req === undefined) break;
    const body = JSON.parse(req) as { keys: string[] };
    keys += body.keys.length;
    const reply = await service.history(body);
    const txids = JSON.parse(c().sync_apply_history(JSON.stringify(reply))) as string[];
    if (txids.length) {
      found += txids.length;
      const txs = await service.txs(txids);
      c().sync_apply_txs(JSON.stringify({ txs, truncated: false }));
    }
    onProgress?.(keys, found);
    if (Date.now() - lastFlush >= FLUSH_MS) await flush();
  }
  await flush();
}

/** The service's tip and fee rates, then a round. A service on another test network is fatal. */
async function syncOnce(onProgress?: (keys: number, found: number) => void, needCaughtUp = false): Promise<void> {
  const service = new WalletService();
  try {
    const tip = await service.tip();
    c().set_tip(JSON.stringify(tip));
    // A restore's scan ends only with a round whose every answer says the service has caught up; a round
    // started while it is still indexing would ask the whole window again for nothing.
    if (needCaughtUp && (tip as { caught_up?: unknown }).caught_up !== true) {
      throw new Fail(Code.SERVICE_UNAVAILABLE, "not_caught_up", 3);
    }
  } catch (e) {
    const f = failOf(e);
    if (f.code === Code.TESTNET_RESET) {
      emit({ event: "fatal", code: "testnet_reset" });
      await closeVault();
    }
    throw f;
  }
  if (Date.now() - feesAt >= FEES_MS) {
    c().set_fees(JSON.stringify(await service.fees()));
    feesAt = Date.now();
  }
  const before = c().epoch();
  await round(onProgress);
  if (c().epoch() !== before) emit({ event: "changed" });
}

/** The background sync: every 15 s while visible, every 120 s while hidden; after a refusal, when the service says. */
function sync(): void {
  if (syncing || scanning || !isOpen() || Date.now() < nextSync) return;
  syncing = (async () => {
    try {
      await syncOnce();
      nextSync = Date.now() + (hidden ? HIDDEN_POLL_MS : VISIBLE_POLL_MS);
    } catch (e) {
      const f = failOf(e);
      if (core && isOpen()) core.sync_failed(f.message);
      const wait = f.waitSecs !== undefined ? f.waitSecs * 1000 : VISIBLE_POLL_MS;
      nextSync = Date.now() + wait;
    } finally {
      syncing = null;
    }
  })();
}

/** A restore's scan: rounds until the service's node has caught up and the window has nothing more. */
async function scan(): Promise<void> {
  scanning = true;
  try {
    await syncing;
    await scanRounds();
  } finally {
    scanning = false;
  }
}

async function scanRounds(): Promise<void> {
  // Addresses asked about over every round so far (a round cut short is asked again from where it stopped).
  let asked = 0;
  for (let tries = 0; ; tries++) {
    let round = 0;
    await syncOnce((keys, found) => {
      round = keys;
      emit({ event: "progress", keys: asked + keys, found });
    }, true).catch(async (e: unknown) => {
      const f = failOf(e);
      if (f.code !== Code.SERVICE_UNAVAILABLE || tries > 200) throw f;
      await new Promise((r) => setTimeout(r, (f.waitSecs ?? 3) * 1000));
    });
    asked += round;
    const info = JSON.parse(c().call("getwalletinfo", "{}")) as { result?: { restore_scanning?: boolean } };
    if (!info.result?.restore_scanning) return;
    if (tries > 200) throw new Fail(Code.SERVICE_UNAVAILABLE, "scan");
    await new Promise((r) => setTimeout(r, SCAN_RETRY_MS));
  }
}

// --- Operations. ---

function newId(): Uint8Array {
  return crypto.getRandomValues(new Uint8Array(16));
}

/** A password try, counted before the key derivation runs (guard.ts). */
async function guarded<T>(f: () => T): Promise<T> {
  if (!vaultId) throw new Fail(Code.CLOSED, "closed");
  const id = vaultId;
  const g: Guard = await s().guard(id);
  const b = beforeTry(g, Date.now());
  if (b.refused) throw new Fail(Code.TOO_MANY_ATTEMPTS, "too_many_attempts", b.waitSecs);
  await s().putGuard(id, b.pessimistic);
  let out: T;
  try {
    out = f();
  } catch (e) {
    const fail = failOf(e);
    // Only a wrong password counts; anything else leaves the count as it was.
    if (fail.code !== Code.WRONG_PASSWORD) await s().putGuard(id, g);
    throw fail;
  }
  await s().putGuard(id, CLEAR);
  return out;
}

async function unlock(password: Uint8Array): Promise<null> {
  try {
    if (state() === "none") throw new Fail(Code.CLOSED, "closed");
    await guarded(() => c().unlock(password));
  } finally {
    wipe(password);
  }
  deadlines.touch(now());
  await flush();
  nextSync = 0;
  emitState();
  sync();
  return null;
}

async function changePassword(old: Uint8Array, next: Uint8Array): Promise<null> {
  try {
    if (!isOpen()) throw new Fail(Code.CLOSED, "closed");
    await guarded(() => c().change_password(old, next));
  } finally {
    wipe(old, next);
  }
  await flush();
  return null;
}

async function lock(): Promise<null> {
  if (state() === "unlocked") c().lock_keys();
  await flush();
  emitState();
  return null;
}

async function afterNew(staging: boolean): Promise<void> {
  await flush({ staging }, !staging);
  keepData = persisted !== true;
  await s().putPref("keepdata", keepData);
  deadlines.touch(now());
  nextSync = 0;
}

/**
 * A new vault from words or a wallet file, scanned. Replacing (forgot password) follows the design's order: a
 * staged vault under a fresh id, the scan, then the check that it opens with the new password (and, from
 * words, that its first address is theirs), one transaction to make it the vault in use, and only then a
 * second that deletes the old one. A failure before the switch keeps the old vault and drops the staged one.
 */
async function restoreLike(
  make: (id: Uint8Array) => void,
  password: Uint8Array,
  replace: boolean,
  confirm: () => boolean,
  failAt?: number,
): Promise<{ addresses: number; lastUsed: number | null }> {
  const old = vaultId;
  if (isOpen() || (old && !replace)) throw new Fail(Code.BAD_PARAMETER, "vault_exists");
  restoring = true;
  try {
    return await restoreSteps(make, password, old, confirm, failAt);
  } finally {
    restoring = false;
    deadlines.touch(now());
  }
}

async function restoreSteps(
  make: (id: Uint8Array) => void,
  password: Uint8Array,
  old: string | null,
  confirm: () => boolean,
  failAt?: number,
): Promise<{ addresses: number; lastUsed: number | null }> {
  c().close();
  vaultId = null;
  const id = newId();
  const hexId = toHex(id);
  try {
    make(id);
    vaultId = hexId;
    await afterNew(true);
    emitState();
    await scan();
    const sum = JSON.parse(c().restore_summary()) as { addresses: number; last_used: number | null };
    // Step 3: it opens with the new password, from what was stored, and its first address is the words'.
    if (failAt === 3 && c().network() === "regtest") throw new Fail(Code.MISC, "forced");
    c().close();
    const v = await s().load(hexId);
    if (!v) throw new Fail(Code.MISC, "staging");
    c().open(id, v.record.ltw, encodeRows(v.rows));
    c().unlock(password);
    if (!confirm()) throw new Fail(Code.INCONSISTENT, "first_address");
    // Step 4, then step 5.
    await s().flip(hexId);
    if (old) await s().remove(old);
    deadlines.touch(now());
    emitState();
    return { addresses: sum.addresses, lastUsed: sum.last_used };
  } catch (e) {
    c().close();
    vaultId = null;
    await s().remove(hexId).catch(() => undefined);
    await openStored();
    emitState();
    throw failOf(e);
  }
}

async function handle(req: Request): Promise<{ result: unknown; transfer?: Transferable[] }> {
  if (req.op !== "start") await enforce();
  switch (req.op) {
    case "start": {
      const st = await start();
      // The end-to-end tests' fast clock: honoured by the regtest core only, never by a release.
      if (req.timeScale && c().network() === "regtest") deadlines.setScale(req.timeScale);
      return { result: st };
    }
    case "status":
      return { result: status() };
    case "activity":
      deadlines.touch(now());
      return { result: null };
    case "visibility":
      if (req.hidden) {
        hidden = true;
        deadlines.hidden(now());
      } else {
        // enforce() above ran with the hidden time still counted.
        hidden = false;
        deadlines.visible();
        nextSync = 0;
        sync();
      }
      emitState();
      return { result: null };
    case "setautolock": {
      const minutes = Math.min(Math.max(Math.round(req.minutes), 1), 60);
      deadlines.setIdle(minutes * 60_000);
      await s().putPref("autolock", minutes);
      emitState();
      return { result: minutes };
    }
    case "setpersisted":
      persisted = req.persisted;
      if (persisted === true && keepData) {
        keepData = false;
        await s().putPref("keepdata", false);
      }
      emitState();
      return { result: null };
    case "keepdata":
      keepData = false;
      await s().putPref("keepdata", false);
      emitState();
      return { result: null };
    case "newwords": {
      if (vaultId) throw new Fail(Code.BAD_PARAMETER, "vault_exists");
      const w = c().new_words();
      return { result: w, transfer: [w.buffer] };
    }
    case "showwords": {
      const w = c().show_words();
      return { result: w, transfer: [w.buffer] };
    }
    case "quiz":
      return { result: Array.from(c().quiz()) };
    case "confirmwords":
      try {
        return { result: c().confirm_words(req.words) };
      } finally {
        wipe(req.words);
      }
    case "create": {
      if (vaultId) throw new Fail(Code.BAD_PARAMETER, "vault_exists");
      const id = newId();
      try {
        c().create(id, req.password, req.passphrase);
      } finally {
        wipe(req.password, req.passphrase);
      }
      vaultId = toHex(id);
      await afterNew(false);
      emitState();
      sync();
      return { result: null };
    }
    case "restore": {
      const { words, passphrase, password } = req;
      try {
        const out = await restoreLike(
          (id) => c().restore(id, words, passphrase, password),
          password,
          req.replace,
          () => c().first_address_matches(words, passphrase),
          req.failAt,
        );
        return { result: out };
      } finally {
        wipe(words, passphrase, password);
      }
    }
    case "import": {
      const { file, password, newPassword } = req;
      try {
        const out = await restoreLike(
          (id) => c().import_file(id, file, password, newPassword),
          newPassword,
          req.replace,
          () => true,
        );
        return { result: out };
      } finally {
        wipe(password, newPassword);
      }
    }
    case "unlock":
      return { result: await unlock(req.password) };
    case "changepassword":
      return { result: await changePassword(req.old, req.next) };
    case "lock":
      return { result: await lock() };
    case "close":
      await closeVault();
      return { result: null };
    case "export": {
      const id = vaultId ?? (await s().active());
      const v = id ? await s().load(id) : null;
      if (!v) throw new Fail(Code.CLOSED, "closed");
      const file = v.record.ltw.slice();
      return { result: file, transfer: [file.buffer] };
    }
    case "forget": {
      const id = vaultId ?? (await s().active());
      c().close();
      vaultId = null;
      if (id) await s().remove(id);
      keepData = false;
      emitState();
      return { result: null };
    }
    case "call":
      return { result: await callMethod(req.method, req.params) };
  }
}

/** A wallet method. The password methods map to the vault's own operations; a finalized payment is sent here. */
async function callMethod(method: string, params: unknown): Promise<unknown> {
  const named = (params && typeof params === "object" && !Array.isArray(params) ? params : {}) as Record<string, unknown>;
  const text = (v: unknown) => new TextEncoder().encode(typeof v === "string" ? v : "");
  switch (method) {
    case "unlock":
      return unlock(text(named.password));
    case "lock":
      return lock();
    case "changepassword":
      return changePassword(text(named.old), text(named.new));
  }
  if (method !== "getwalletinfo" && !isOpen()) throw new Fail(Code.CLOSED, "closed");
  if (method === "finalizepslt" && named.broadcast !== false) {
    const { txid, hex } = JSON.parse(c().finalize(String(named.pslt ?? ""))) as { txid: string; hex: string };
    await new WalletService().broadcast(hex);
    c().record_broadcast(hex);
    await flush();
    emit({ event: "changed" });
    nextSync = Date.now() + 2_000;
    return { txid, hex, broadcast: true };
  }
  const out = JSON.parse(c().call(method, JSON.stringify(params ?? []))) as { result?: unknown; error?: WireError };
  await flush();
  if (c().take_woken()) nextSync = 0;
  if (out.error) throw new Fail(out.error.code, out.error.message);
  if (method === "getwalletinfo" && out.result && typeof out.result === "object") {
    const info = out.result as Record<string, unknown>;
    info.unlocked_for = state() === "unlocked" ? deadlines.signingLeftSecs(now()) : null;
    info.persisted = persisted;
  }
  return out.result;
}

function b64(buf: ArrayBuffer): string {
  let s = "";
  for (const b of new Uint8Array(buf)) s += String.fromCharCode(b);
  return btoa(s);
}

/** Load the core (checking the wasm's SHA-384), open the store, drop a restore cut short, open the vault. */
async function start(): Promise<Status> {
  if (core) return status();
  const r = await fetch(new URL(__VAULT_WASM_URL__, self.location.origin), { cache: "no-store", credentials: "omit" });
  const bytes = new Uint8Array(await r.arrayBuffer());
  if (!r.ok || b64(await crypto.subtle.digest("SHA-384", bytes)) !== __VAULT_WASM_SHA384__) {
    dead = true;
    emit({ event: "fatal", code: "integrity" });
    throw new Fail(Code.MISC, "integrity");
  }
  initSync({ module: bytes });
  core = new Core();
  store = new VaultStore(await openDb());
  for (const id of await store.staged()) await store.remove(id);
  const minutes = await store.getPref<number>("autolock");
  deadlines = new Deadlines(now(), (minutes ?? 5) * 60_000);
  keepData = (await store.getPref<boolean>("keepdata")) === true;
  try {
    persisted = (await navigator.storage?.persisted?.()) ?? null;
  } catch {
    persisted = null;
  }
  await openStored();
  ticker ??= setInterval(() => {
    void enforce().then(sync, () => undefined);
  }, 1_000);
  emitState();
  return status();
}

// One message at a time, in order.
let queue: Promise<void> = Promise.resolve();
scope.onmessage = (e: MessageEvent<Request>) => {
  const req = e.data;
  queue = queue.then(async () => {
    if (dead) {
      scope.postMessage({ id: req.id, error: { code: Code.MISC, message: "integrity" } });
      return;
    }
    try {
      const { result, transfer } = await handle(req);
      scope.postMessage({ id: req.id, result }, transfer ?? []);
    } catch (err) {
      const f = failOf(err);
      const error: WireError = { code: f.code, message: f.message };
      if (f.waitSecs !== undefined) error.wait_secs = f.waitSecs;
      scope.postMessage({ id: req.id, error });
    }
  });
};
