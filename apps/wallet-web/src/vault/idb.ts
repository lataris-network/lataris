// The vault's storage: IndexedDB `lataris-wallet` v1 (docs/WALLET.md, "The browser wallet").
//
//   vault  {id, format: "lataris-vault", v: 1, network, ltw, staging?, check?}   the wallet file ([WAL-3]), by vault id
//   rows   {vault, key, value}                                            sealed rows ([WAL-13]/[WAL-14]); key in hex
//   guard  {vault, failures, waitUntil}                                   wrong-password backoff (plain, advisory)
//   prefs  {name, value}                                                  `active` (the vault in use), `autolock`,
//                                                                          `owner` (the worker that may write), …
//
// Everything but `guard`, `prefs` and a vault's `check` is ciphertext. Every write the worker answers for is one
// transaction, and the promise resolves only on its `complete` event: the worker answers a state-changing call
// after that.
//
// One worker writes (review C, L2): a worker claims the store with a token of its tab (`owner`, a lease it renews),
// and every write it makes reads `owner` first in the same transaction and aborts when it is another tab's. A
// worker another tab displaced ("Use it here") therefore writes nothing once that tab's claim committed, with or
// without Web Locks; without them the lease also tells a second tab that the vault is open elsewhere.

import type { Guard } from "./guard";
import type { Row } from "./rows";
import { fromHex, toHex } from "./rows";

export const DB_NAME = "lataris-wallet";
const VERSION = 1;
/** The `prefs` record naming the worker that may write. */
export const OWNER = "owner";
/** How long a claim holds without being renewed (a tab that died frees the vault after this). */
export const LEASE_MS = 15_000;

interface Lease {
  token: string;
  until: number;
}

/** A write refused because another tab's worker holds the store now. */
export class Displaced extends Error {
  constructor() {
    super("elsewhere");
  }
}
export interface VaultRecord {
  id: string;
  format: "lataris-vault";
  v: 1;
  network: string;
  ltw: Uint8Array;
  /** A restore not yet confirmed (it replaces the active vault only once it opens with its password). */
  staging?: boolean;
  /** The words check (the core's `words_check` for this id): a keyed hash of the vault's words and passphrase,
   * which tells nothing of them; a replacing restore compares it before deleting the vault (review C, L1). */
  check?: Uint8Array;
}

function done(tx: IDBTransaction): Promise<void> {
  return new Promise((resolve, reject) => {
    tx.oncomplete = () => resolve();
    tx.onerror = () => reject(tx.error ?? new Error("idb"));
    tx.onabort = () => reject(tx.error ?? new Error("idb"));
  });
}

function result<T>(r: IDBRequest<T>): Promise<T> {
  return new Promise((resolve, reject) => {
    r.onsuccess = () => resolve(r.result);
    r.onerror = () => reject(r.error ?? new Error("idb"));
  });
}

export function openDb(factory: IDBFactory = indexedDB): Promise<IDBDatabase> {
  return new Promise((resolve, reject) => {
    const r = factory.open(DB_NAME, VERSION);
    r.onupgradeneeded = () => {
      const db = r.result;
      if (!db.objectStoreNames.contains("vault")) db.createObjectStore("vault", { keyPath: "id" });
      if (!db.objectStoreNames.contains("rows")) db.createObjectStore("rows", { keyPath: ["vault", "key"] });
      if (!db.objectStoreNames.contains("guard")) db.createObjectStore("guard", { keyPath: "vault" });
      if (!db.objectStoreNames.contains("prefs")) db.createObjectStore("prefs", { keyPath: "name" });
    };
    r.onsuccess = () => resolve(r.result);
    r.onerror = () => reject(r.error ?? new Error("idb"));
    r.onblocked = () => reject(new Error("idb"));
  });
}

export class VaultStore {
  /** This worker's claim (its tab's token) once {@link claim} took the store. */
  private owner: string | null = null;

  /** `onDisplaced`: called when a write or a renewal finds another tab's claim. */
  constructor(
    private readonly db: IDBDatabase,
    private readonly onDisplaced: () => void = () => undefined,
  ) {}

  /**
   * Take the store for the tab `token`: when nobody holds it, its lease ran out, it is this tab's already, or
   * `steal` ("Use it here", or this tab holds the Web Lock). False when another tab holds it.
   */
  async claim(token: string, steal: boolean, now: number): Promise<boolean> {
    const tx = this.db.transaction("prefs", "readwrite");
    const prefs = tx.objectStore("prefs");
    let taken = false;
    const get = prefs.get(OWNER);
    get.onsuccess = () => {
      const cur = (get.result as { value?: Lease } | undefined)?.value;
      if (steal || !cur || cur.token === token || cur.until <= now) {
        prefs.put({ name: OWNER, value: { token, until: now + LEASE_MS } });
        taken = true;
      }
    };
    await done(tx);
    if (taken) this.owner = token;
    return taken;
  }

  /** Renew this worker's lease; false (and `onDisplaced`) when another tab took the store. */
  async renew(now: number): Promise<boolean> {
    const token = this.owner;
    if (token === null) return false;
    try {
      await this.fenced(["prefs"], (tx) => {
        tx.objectStore("prefs").put({ name: OWNER, value: { token, until: now + LEASE_MS } });
      });
      return true;
    } catch (e) {
      if (e instanceof Displaced) return false;
      throw e;
    }
  }

  /**
   * One readwrite transaction over `stores` (and `prefs`) that runs `body` only while this worker holds the
   * store: `owner` is read first, in the same transaction, so nothing is written after another tab's claim.
   */
  private fenced(stores: string[], body: (tx: IDBTransaction) => void): Promise<void> {
    const tx = this.db.transaction([...new Set([...stores, "prefs"])], "readwrite");
    let displaced = false;
    const get = tx.objectStore("prefs").get(OWNER);
    get.onsuccess = () => {
      const cur = (get.result as { value?: Lease } | undefined)?.value;
      if (this.owner === null || cur?.token !== this.owner) {
        displaced = true;
        tx.abort();
        return;
      }
      body(tx);
    };
    return done(tx).catch((e: unknown) => {
      if (displaced) {
        this.onDisplaced();
        throw new Displaced();
      }
      throw e;
    });
  }

  async getPref<T>(name: string): Promise<T | undefined> {
    const tx = this.db.transaction("prefs", "readonly");
    const rec = (await result(tx.objectStore("prefs").get(name))) as { value: T } | undefined;
    return rec?.value;
  }

  async putPref(name: string, value: unknown): Promise<void> {
    await this.fenced(["prefs"], (tx) => {
      tx.objectStore("prefs").put({ name, value });
    });
  }

  /** The vault in use, if this browser holds one. */
  async active(): Promise<string | null> {
    const id = await this.getPref<string>("active");
    return typeof id === "string" ? id : null;
  }

  /** A vault's record alone (its file and words check), without its rows. */
  async record(id: string): Promise<VaultRecord | null> {
    const tx = this.db.transaction("vault", "readonly");
    return ((await result(tx.objectStore("vault").get(id))) as VaultRecord | undefined) ?? null;
  }

  /** A vault's file and rows. */
  async load(id: string): Promise<{ record: VaultRecord; rows: { key: Uint8Array; value: Uint8Array }[] } | null> {
    const tx = this.db.transaction(["vault", "rows"], "readonly");
    const record = (await result(tx.objectStore("vault").get(id))) as VaultRecord | undefined;
    if (!record) return null;
    const range = IDBKeyRange.bound([id, ""], [id, "￿"]);
    const all = (await result(tx.objectStore("rows").getAll(range))) as { key: string; value: Uint8Array }[];
    return { record, rows: all.map((r) => ({ key: fromHex(r.key), value: r.value })) };
  }

  /**
   * Write a vault's changes in one transaction: a new wallet file (a new vault's record when `create` is
   * given) and its rows. With `activate`, the same transaction makes it the vault in use.
   */
  async write(
    id: string,
    changes: { ltw: Uint8Array | null; rows: Row[] },
    create?: { network: string; staging: boolean; check: Uint8Array },
    activate = false,
  ): Promise<void> {
    if (create && !changes.ltw) throw new Error("idb");
    await this.fenced(["vault", "rows"], (tx) => {
      const vaults = tx.objectStore("vault");
      if (create && changes.ltw) {
        const rec: VaultRecord = {
          id,
          format: "lataris-vault",
          v: 1,
          network: create.network,
          ltw: changes.ltw,
          check: create.check,
        };
        if (create.staging) rec.staging = true;
        vaults.put(rec);
      } else if (changes.ltw) {
        const ltw = changes.ltw;
        const get = vaults.get(id);
        get.onsuccess = () => {
          const rec = get.result as VaultRecord | undefined;
          if (rec) vaults.put({ ...rec, ltw });
          else tx.abort();
        };
      }
      const rows = tx.objectStore("rows");
      for (const r of changes.rows) {
        const key = toHex(r.key);
        if (r.value) rows.put({ vault: id, key, value: r.value });
        else rows.delete([id, key]);
      }
      if (activate) tx.objectStore("prefs").put({ name: "active", value: id });
    });
  }

  /** Keep the words check of a vault made before checks were kept (at its first unlock since). */
  async putCheck(id: string, check: Uint8Array): Promise<void> {
    await this.fenced(["vault"], (tx) => {
      const vaults = tx.objectStore("vault");
      const get = vaults.get(id);
      get.onsuccess = () => {
        const rec = get.result as VaultRecord | undefined;
        if (rec) vaults.put({ ...rec, check });
      };
    });
  }

  /** Step 4 of a replacing restore: one transaction makes the staged vault the one in use. */
  async flip(id: string): Promise<void> {
    await this.fenced(["vault"], (tx) => {
      const vaults = tx.objectStore("vault");
      const get = vaults.get(id);
      get.onsuccess = () => {
        const rec = get.result as VaultRecord | undefined;
        if (!rec) {
          tx.abort();
          return;
        }
        delete rec.staging;
        vaults.put(rec);
        tx.objectStore("prefs").put({ name: "active", value: id });
      };
    });
  }

  /** Delete a vault, its rows and its guard (one transaction); `active` is cleared when it was this one. */
  async remove(id: string): Promise<void> {
    await this.fenced(["vault", "rows", "guard"], (tx) => {
      tx.objectStore("vault").delete(id);
      tx.objectStore("rows").delete(IDBKeyRange.bound([id, ""], [id, "￿"]));
      tx.objectStore("guard").delete(id);
      const prefs = tx.objectStore("prefs");
      const get = prefs.get("active");
      get.onsuccess = () => {
        if ((get.result as { value?: string } | undefined)?.value === id) prefs.delete("active");
      };
    });
  }

  /** Every staged vault (a restore cut short): removed when the worker starts. */
  async staged(): Promise<string[]> {
    const tx = this.db.transaction("vault", "readonly");
    const all = (await result(tx.objectStore("vault").getAll())) as VaultRecord[];
    return all.filter((r) => r.staging).map((r) => r.id);
  }

  async guard(id: string): Promise<Guard> {
    const tx = this.db.transaction("guard", "readonly");
    const g = (await result(tx.objectStore("guard").get(id))) as (Guard & { vault: string }) | undefined;
    return g ? { failures: g.failures, waitUntil: g.waitUntil } : { failures: 0, waitUntil: 0 };
  }

  async putGuard(id: string, g: Guard): Promise<void> {
    await this.fenced(["guard"], (tx) => {
      tx.objectStore("guard").put({ vault: id, ...g });
    });
  }
}
