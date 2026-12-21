// The browser vault as the pages see it (docs/WALLET.md, "The browser wallet"): the state of the vault
// in this tab's worker, and the operations that are not wallet methods (create, unlock, restore, export).
// The worker holds the keys; nothing here ever sees the seed, a key or a decrypted row. The words come out
// of the worker only while a wallet is being created, and passwords and words go in as bytes the worker
// wipes after use.

import { useQueryClient } from "@tanstack/react-query";
import { createContext, type ReactNode, useCallback, useContext, useEffect, useMemo, useRef, useState } from "react";
import { setBackend } from "../backend";
import { browserBackend, VaultClient, WorkerError } from "../backend/browser";
import { type Event, secret, type Status } from "../backend/protocol";
import { buildHash as buildHashOf } from "../sw/tripwire";
import { parseProblem, type SheetProblem, sheetLines } from "../sheets";
import { BROWSER_NETWORK } from "./network";

/**
 * Where the vault stands in this tab.
 * - `starting`: the worker is loading.
 * - `none`: this browser holds no wallet.
 * - `closed`: a wallet is stored, sealed; the password opens it.
 * - `view`: open, signing locked (balance, history and receive work; sending asks for the password).
 * - `unlocked`: open, and it can sign.
 * - `elsewhere`: another tab of this browser has the wallet open.
 * - `tripwire`: this site sent code that is not a signed release: the vault was closed.
 * - `unsupported`: this browser cannot run the wallet (no Web Workers, IndexedDB or WebAssembly).
 */
export type VaultState = "starting" | "none" | "closed" | "view" | "unlocked" | "elsewhere" | "tripwire" | "unsupported";

/** Worker error codes (the `code` of a {@link VaultError}). */
export const VaultCode = {
  /** Locked: unlock first. */
  LOCKED: -13,
  WRONG_PASSWORD: -14,
  /** Too many wrong passwords: wait `waitSecs`. */
  TOO_MANY_ATTEMPTS: -52,
  /** A created wallet whose words were not checked hands out no address. */
  BACKUP_REQUIRED: -53,
  /** The vault was closed (auto-lock, another tab, the tripwire). */
  CLOSED: -60,
  /** The stored data does not add up: restore from the recovery words. */
  INCONSISTENT: -61,
  /** The wallet service runs another test network than this wallet: the testnet was reset. */
  TESTNET_RESET: -62,
  /** A wallet file sealed below the minimum key-derivation cost. */
  WEAK_FILE: -63,
  /** The wallet service cannot be reached. */
  SERVICE_UNAVAILABLE: -64,
  /** Not a wallet file, or not this network's. */
  BAD_FILE: -65,
  /** The words are not 24 words of the list, or their checksum does not match. */
  BAD_WORDS: -66,
  /** The password is too short (at least 10 characters). */
  WEAK_PASSWORD: -67,
  /** Another tab of this browser holds the vault. */
  ELSEWHERE: -68,
  /** A replacing restore's words and passphrase are not the stored wallet's: it was kept. */
  NOT_THIS_WALLET: -69,
} as const;

/** A refused vault operation: `code` is one of {@link VaultCode} (or a wallet RPC code). */
export class VaultError extends Error {
  readonly code: number;
  /** For {@link VaultCode.TOO_MANY_ATTEMPTS}: seconds before the next try is looked at. */
  readonly waitSecs?: number;
  constructor(code: number, message: string, waitSecs?: number) {
    super(message);
    this.code = code;
    if (waitSecs !== undefined) this.waitSecs = waitSecs;
  }
}

/** How far a restore scan has come. */
export interface ScanProgress {
  /** Addresses asked about so far. */
  keys: number;
  /** Transactions found so far. */
  found: number;
}

/** What a restore (or a wallet file import) found: "Restored N addresses, last used index K". */
export interface Restored {
  addresses: number;
  /** The last receive index with a payment, or null when none was ever used. */
  lastUsed: number | null;
}

/** Why the vault cannot be used here: the service is on a reset test network, the stored data does not add
 * up, or this site's code failed its integrity check. */
export type VaultProblem = "testnet_reset" | "inconsistent" | "integrity" | null;

export interface VaultApi {
  state: VaultState;
  problem: VaultProblem;
  /** `navigator.storage.persisted()`: null until known (or where the browser cannot say). */
  persisted: boolean | null;
  /** Minutes without use before signing locks (1 to 60, default 5). */
  autolockMinutes: number;
  /** Seconds left before signing locks, while `unlocked`. */
  signingLeftSecs: number | null;
  /** The running build's hash (About). */
  buildHash: string;
  /** The vault's epoch (About), while open. */
  epoch: number | null;
  /** True after an unlock or a create in this tab that the persist interstitial has not yet answered. */
  needsKeepDataNotice: boolean;
  /** The interstitial was answered ("Continue" or "Download wallet file"). */
  ackKeepDataNotice(): Promise<void>;

  /** Create: 24 new words, held in the worker until {@link create}. */
  newWords(): Promise<string[]>;
  /** The same words again, while a create is open ("Show the words again"). */
  showWords(): Promise<string[]>;
  /** Three word positions (1-based, ascending) to check. */
  quiz(): Promise<number[]>;
  /** True when `words` are the words at the quiz's positions, in order. */
  confirmWords(words: string[]): Promise<boolean>;
  /**
   * Create: the words being created as sheets (docs/WALLET.md, "Split recovery words"), `count` of them, any `threshold`
   * of which restore the wallet. Only while a wallet is being created, before it is sealed; each call is a new set.
   */
  newSheets(threshold: number, count: number): Promise<string[]>;
  /** Null when the sheets restore a wallet; else why not: the reason and its figures (read this before the calls below). */
  sheetsProblem(sheets: string[]): Promise<SheetProblem | null>;
  /** True when the sheets are the words being created (a check in place of the three words). */
  confirmSheets(sheets: string[]): Promise<boolean>;
  /** Seal the checked words under `password` (with an optional passphrase) as this browser's wallet. */
  create(password: string, passphrase: string): Promise<void>;
  /**
   * Restore from words: a new vault, scanned until the service has nothing more (5,000-address window).
   * With `replace`, the words and passphrase must be the old vault's ({@link VaultCode.NOT_THIS_WALLET}), and
   * the old vault is kept until the new one opens with the new password; only then is it replaced.
   */
  restore(
    words: string,
    passphrase: string,
    password: string,
    opts: { replace: boolean; onProgress?: (p: ScanProgress) => void },
  ): Promise<Restored>;
  /** As {@link restore}, from the sheets that restore the words. */
  restoreSheets(
    sheets: string[],
    passphrase: string,
    password: string,
    opts: { replace: boolean; onProgress?: (p: ScanProgress) => void },
  ): Promise<Restored>;
  /** Open a wallet file (`.ltw`) with its password, sealed again under `newPassword` here, then scanned. */
  importFile(
    file: Uint8Array,
    password: string,
    newPassword: string,
    opts: { replace: boolean; onProgress?: (p: ScanProgress) => void },
  ): Promise<Restored>;
  /** Unlock (from `closed` it opens the vault; from `view` it allows signing). */
  unlock(password: string): Promise<void>;
  /** Lock signing now (`unlocked` → `view`). */
  lock(): Promise<void>;
  /** Close the vault (`→ closed`): everything read from it is dropped. */
  close(): Promise<void>;
  /** The wallet file (the sealed `.ltw`), to save. */
  exportFile(): Promise<Blob>;
  /** Remove this browser's wallet (after the user confirmed). */
  forget(): Promise<void>;
  changePassword(old: string, next: string): Promise<void>;
  setAutolock(minutes: number): Promise<void>;
  /** `navigator.storage.persist()` on the user's tap; the answer is kept in `persisted`. */
  requestPersist(): Promise<boolean>;
  /** Take the wallet from the other tab ("Use it here"). */
  useHere(): void;
}

export const VaultContext = createContext<VaultApi | null>(null);

/** The vault of this tab (inside {@link VaultProvider}). */
export function useVault(): VaultApi {
  const v = useContext(VaultContext);
  if (!v) throw new Error("VaultProvider");
  return v;
}

/** Whether this browser can run the vault at all. */
function supported(): boolean {
  return (
    typeof Worker !== "undefined" &&
    typeof indexedDB !== "undefined" &&
    typeof WebAssembly !== "undefined" &&
    typeof crypto !== "undefined" &&
    crypto.subtle !== undefined
  );
}

function asVaultError(e: unknown): VaultError {
  if (e instanceof VaultError) return e;
  if (e instanceof WorkerError) return new VaultError(e.code, e.message, e.waitSecs);
  return new VaultError(-1, e instanceof Error ? e.message : String(e));
}

/** Decode words the worker sent, and wipe its buffer. */
function words(bytes: Uint8Array): string[] {
  const out = new TextDecoder().decode(bytes).split(" ");
  bytes.fill(0);
  return out;
}

/** Decode the sheets the worker sent (one per line), and wipe its buffer. */
function sheetsOf(bytes: Uint8Array): string[] {
  const out = new TextDecoder().decode(bytes).split("\n");
  bytes.fill(0);
  return out;
}

/** Throttle for "the person used the page" reports. */
const ACTIVITY_MS = 10_000;
const LOCK_NAME = "lataris-vault";

interface Locks {
  request(name: string, opts: { ifAvailable?: boolean; steal?: boolean }, cb: (lock: unknown) => Promise<void>): Promise<void>;
}

/**
 * The vault of this tab: starts the worker (one tab holds the vault, through the Web Lock `lataris-vault`),
 * follows its state, reports use and visibility (page events lock at once on `pagehide`; the worker enforces
 * the deadlines itself), and ends the worker whenever the vault closes, so nothing read from it stays in memory.
 */
export function VaultProvider({ children, onTripwire }: { children: ReactNode; onTripwire?: (trip: () => void) => void }) {
  const client = useRef(new VaultClient()).current;
  const queries = useQueryClient();
  const [status, setStatus] = useState<Status | null>(null);
  const [state, setState] = useState<VaultState>("starting");
  const [problem, setProblem] = useState<VaultProblem>(null);
  const [buildHash, setBuildHash] = useState("");
  const network = useRef<string>(BROWSER_NETWORK);
  const release = useRef<(() => void) | null>(null);
  const lastActivity = useRef(0);
  const wasOpen = useRef(false);

  useMemo(() => setBackend(browserBackend(client, () => network.current)), [client]);

  const apply = useCallback(
    (st: Status) => {
      network.current = st.network || network.current;
      setStatus(st);
      const open = st.state === "view" || st.state === "unlocked";
      if (wasOpen.current && !open) {
        // Closed: end the worker (its memory goes with it) and start a fresh one on the sealed vault.
        queries.clear();
        void client.start().then(
          (s) => setStatus(s),
          (e: unknown) => {
            if (e instanceof WorkerError && e.code === VaultCode.ELSEWHERE) {
              client.stop();
              setState("elsewhere");
            } else setProblem("integrity");
          },
        );
      }
      wasOpen.current = open;
      setState((prev) => (prev === "tripwire" || prev === "elsewhere" ? prev : st.state));
    },
    [client, queries],
  );

  /** Start the worker on this tab's claim (`steal`: take the vault from another tab). */
  const boot = useCallback(
    async (steal: boolean) => {
      try {
        apply(await client.start(steal));
      } catch (e) {
        if (e instanceof WorkerError && e.code === VaultCode.ELSEWHERE) {
          client.stop();
          setState("elsewhere");
          return;
        }
        setProblem("integrity");
        setState("unsupported");
      }
    },
    [client, apply],
  );

  /** Another tab took the vault: end the worker here and say so. */
  const lost = useCallback(() => {
    client.stop();
    wasOpen.current = false;
    queries.clear();
    setState("elsewhere");
  }, [client, queries]);

  // The worker's events.
  useEffect(
    () =>
      client.on((e: Event) => {
        if (e.event === "state") apply(e.status);
        else if (e.event === "changed") void queries.invalidateQueries();
        else if (e.event === "fatal" && e.code === "elsewhere") lost();
        else if (e.event === "fatal")
          setProblem(e.code === "testnet_reset" ? "testnet_reset" : e.code === "inconsistent" ? "inconsistent" : "integrity");
      }),
    [client, apply, queries, lost],
  );

  // One tab holds the vault: the Web Lock where the browser has one, and in every case the worker's claim on the
  // store (idb.ts), which a worker another tab displaced cannot write past.
  const hold = useCallback(
    (steal: boolean) => {
      const locks = (navigator as { locks?: Locks }).locks;
      if (!locks) {
        // No Web Locks: the claim alone (a lease in IndexedDB) says whether another tab holds the vault.
        setState("starting");
        void boot(steal);
        return;
      }
      locks
        .request(LOCK_NAME, steal ? { steal: true } : { ifAvailable: true }, async (lock) => {
          if (!lock) {
            setState("elsewhere");
            return;
          }
          setState("starting");
          // This tab holds the lock: its worker takes the store, and the displaced one writes nothing more.
          await boot(true);
          await new Promise<void>((r) => {
            release.current = r;
          });
        })
        .catch(() => {
          // Another tab took the vault ("Use it here" there): close it here.
          lost();
        });
    },
    [boot, lost],
  );

  useEffect(() => {
    if (!supported()) {
      setState("unsupported");
      return;
    }
    hold(false);
    // The build hash comes from the pinned service worker (src/sw/tripwire.ts), not from a file the server
    // could change; none in development.
    if (import.meta.env.PROD) {
      buildHashOf()
        .then((h) => setBuildHash(h ?? ""))
        .catch(() => undefined);
    }
    return () => {
      release.current?.();
      client.stop();
    };
  }, [hold, client]);

  // Use, visibility, and the lock on leaving the page.
  useEffect(() => {
    const send = (op: Parameters<VaultClient["send"]>[0]) => {
      if (client.running) void client.send(op).catch(() => undefined);
    };
    const onInput = () => {
      const t = Date.now();
      if (t - lastActivity.current < ACTIVITY_MS) return;
      lastActivity.current = t;
      send({ op: "activity" });
    };
    const onVisibility = () => send({ op: "visibility", hidden: document.visibilityState === "hidden" });
    const onPageHide = () => {
      send({ op: "visibility", hidden: true });
      send({ op: "lock" });
    };
    const onPageShow = () => send({ op: "visibility", hidden: document.visibilityState === "hidden" });
    window.addEventListener("pointerdown", onInput, { passive: true });
    window.addEventListener("keydown", onInput);
    document.addEventListener("visibilitychange", onVisibility);
    window.addEventListener("pagehide", onPageHide);
    window.addEventListener("pageshow", onPageShow);
    return () => {
      window.removeEventListener("pointerdown", onInput);
      window.removeEventListener("keydown", onInput);
      document.removeEventListener("visibilitychange", onVisibility);
      window.removeEventListener("pagehide", onPageHide);
      window.removeEventListener("pageshow", onPageShow);
    };
  }, [client]);

  // The tripwire (src/sw/tripwire.ts): close the vault and say why.
  useEffect(() => {
    onTripwire?.(() => {
      void client.send({ op: "close" }).catch(() => undefined).finally(() => client.stop());
      queries.clear();
      setState("tripwire");
    });
  }, [onTripwire, client, queries]);

  const op = useCallback(
    async <T,>(o: Parameters<VaultClient["send"]>[0], transfer: Transferable[] = []): Promise<T> => {
      try {
        return await client.send<T>(o, transfer);
      } catch (e) {
        throw asVaultError(e);
      }
    },
    [client],
  );

  const api: VaultApi = useMemo(() => {
    const bytes = (s: string) => {
      const b = secret(s);
      return b;
    };
    const scan = async (o: Parameters<VaultClient["send"]>[0], transfer: Transferable[], onProgress?: (p: ScanProgress) => void) => {
      const off = client.on((e) => {
        if (e.event === "progress") onProgress?.({ keys: e.keys, found: e.found });
      });
      try {
        return await op<Restored>(o, transfer);
      } finally {
        off();
      }
    };
    return {
      state,
      problem,
      persisted: status?.persisted ?? null,
      autolockMinutes: status?.autolockMinutes ?? 5,
      signingLeftSecs: status?.signingLeftSecs ?? null,
      buildHash,
      epoch: status?.epoch ?? null,
      needsKeepDataNotice: status?.keepData === true && status.persisted !== true,
      ackKeepDataNotice: () => op<null>({ op: "keepdata" }).then(() => undefined),
      newWords: async () => words(await op<Uint8Array>({ op: "newwords" })),
      showWords: async () => words(await op<Uint8Array>({ op: "showwords" })),
      quiz: () => op<number[]>({ op: "quiz" }),
      confirmWords: (w) => {
        const b = bytes(w.join(" "));
        return op<boolean>({ op: "confirmwords", words: b }, [b.buffer]);
      },
      newSheets: async (threshold, count) => sheetsOf(await op<Uint8Array>({ op: "newsheets", threshold, count })),
      sheetsProblem: async (sheets) => {
        const b = bytes(sheetLines(sheets));
        return parseProblem(await op<string | null>({ op: "sheetsproblem", sheets: b }, [b.buffer]));
      },
      confirmSheets: (sheets) => {
        const b = bytes(sheetLines(sheets));
        return op<boolean>({ op: "confirmsheets", sheets: b }, [b.buffer]);
      },
      create: async (password, passphrase) => {
        const [p, pp] = [bytes(password), bytes(passphrase)];
        await op<null>({ op: "create", password: p, passphrase: pp }, [p.buffer, pp.buffer]);
      },
      restore: (w, passphrase, password, o) => {
        const [wb, pp, p] = [bytes(w), bytes(passphrase), bytes(password)];
        const failAt = (globalThis as { __LTR_TEST_FAIL_AT?: number }).__LTR_TEST_FAIL_AT;
        return scan(
          { op: "restore", words: wb, passphrase: pp, password: p, replace: o.replace, ...(failAt ? { failAt } : {}) },
          [wb.buffer, pp.buffer, p.buffer],
          o.onProgress,
        );
      },
      restoreSheets: (sheets, passphrase, password, o) => {
        const [sb, pp, p] = [bytes(sheetLines(sheets)), bytes(passphrase), bytes(password)];
        return scan(
          { op: "restoresheets", sheets: sb, passphrase: pp, password: p, replace: o.replace },
          [sb.buffer, pp.buffer, p.buffer],
          o.onProgress,
        );
      },
      importFile: (file, password, newPassword, o) => {
        const [p, np] = [bytes(password), bytes(newPassword)];
        return scan({ op: "import", file, password: p, newPassword: np, replace: o.replace }, [p.buffer, np.buffer], o.onProgress);
      },
      unlock: async (password) => {
        const p = bytes(password);
        await op<null>({ op: "unlock", password: p }, [p.buffer]);
      },
      lock: () => op<null>({ op: "lock" }).then(() => undefined),
      close: () => op<null>({ op: "close" }).then(() => undefined),
      exportFile: async () => new Blob([await op<Uint8Array<ArrayBuffer>>({ op: "export" })], { type: "application/octet-stream" }),
      forget: async () => {
        await op<null>({ op: "forget" });
        queries.clear();
      },
      changePassword: async (old, next) => {
        const [o, n] = [bytes(old), bytes(next)];
        await op<null>({ op: "changepassword", old: o, next: n }, [o.buffer, n.buffer]);
      },
      setAutolock: (minutes) => op<number>({ op: "setautolock", minutes }).then(() => undefined),
      requestPersist: async () => {
        let got = false;
        try {
          got = (await navigator.storage?.persist?.()) ?? false;
        } catch {
          got = false;
        }
        await op<null>({ op: "setpersisted", persisted: got }).catch(() => undefined);
        return got;
      },
      useHere: () => hold(true),
    };
  }, [state, problem, status, buildHash, op, client, queries, hold]);

  return <VaultContext.Provider value={api}>{children}</VaultContext.Provider>;
}
