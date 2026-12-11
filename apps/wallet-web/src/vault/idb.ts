// The vault's storage: IndexedDB `lataris-wallet` v1 (docs/WALLET.md, "The browser wallet").
//
//   vault  {id, format: "lataris-vault", v: 1, network, ltw, staging?}   the wallet file ([WAL-3]), by vault id
//   rows   {vault, key, value}                                            sealed rows ([WAL-13]/[WAL-14]); key in hex
//   guard  {vault, failures, waitUntil}                                   wrong-password backoff (plain, advisory)
//   prefs  {name, value}                                                  `active` (the vault in use), `autolock`, …
//
// Everything but `guard` and `prefs` is ciphertext. Every write the worker answers for is one transaction, and
// the promise resolves only on its `complete` event: the worker answers a state-changing call after that.

import type { Guard } from "./guard";
import type { Row } from "./rows";
import { fromHex, toHex } from "./rows";

export const DB_NAME = "lataris-wallet";
const VERSION = 1;

export interface VaultRecord {
  id: string;
  format: "lataris-vault";
  v: 1;
  network: string;
  ltw: Uint8Array;
  /** A restore not yet confirmed (it replaces the active vault only once it opens with its password). */
  staging?: boolean;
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
  constructor(private readonly db: IDBDatabase) {}

  async getPref<T>(name: string): Promise<T | undefined> {
    const tx = this.db.transaction("prefs", "readonly");
    const rec = (await result(tx.objectStore("prefs").get(name))) as { value: T } | undefined;
    return rec?.value;
  }

  async putPref(name: string, value: unknown): Promise<void> {
    const tx = this.db.transaction("prefs", "readwrite");
    tx.objectStore("prefs").put({ name, value });
    await done(tx);
  }

  /** The vault in use, if this browser holds one. */
  async active(): Promise<string | null> {
    const id = await this.getPref<string>("active");
    return typeof id === "string" ? id : null;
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
    create?: { network: string; staging: boolean },
    activate = false,
  ): Promise<void> {
    const tx = this.db.transaction(["vault", "rows", "prefs"], "readwrite");
    const vaults = tx.objectStore("vault");
    if (create) {
      if (!changes.ltw) throw new Error("idb");
      const rec: VaultRecord = { id, format: "lataris-vault", v: 1, network: create.network, ltw: changes.ltw };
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
    await done(tx);
  }

  /** Step 4 of a replacing restore: one transaction makes the staged vault the one in use. */
  async flip(id: string): Promise<void> {
    const tx = this.db.transaction(["vault", "prefs"], "readwrite");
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
    await done(tx);
  }

  /** Delete a vault, its rows and its guard (one transaction); `active` is cleared when it was this one. */
  async remove(id: string): Promise<void> {
    const tx = this.db.transaction(["vault", "rows", "guard", "prefs"], "readwrite");
    tx.objectStore("vault").delete(id);
    tx.objectStore("rows").delete(IDBKeyRange.bound([id, ""], [id, "￿"]));
    tx.objectStore("guard").delete(id);
    const prefs = tx.objectStore("prefs");
    const get = prefs.get("active");
    get.onsuccess = () => {
      if ((get.result as { value?: string } | undefined)?.value === id) prefs.delete("active");
    };
    await done(tx);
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
    const tx = this.db.transaction("guard", "readwrite");
    tx.objectStore("guard").put({ vault: id, ...g });
    await done(tx);
  }
}
