// A new wallet's recovery words are checked before the wallet is used (docs/WALLET.md, "The web wallet").
//
// Two pieces:
// - The creation flow (`CreateFlow`): its step and, from `createwallet` (or `revealmnemonic`) until the check, the
//   words and the wallet password the check is sent with. In this page's memory only, never stored; kept here rather
//   than in the page's component so that the shell can hold every route on the flow while it runs, and so the words
//   and the password are dropped in one place once checked.
// - The wallet's own record (`getwalletinfo`'s `words_unchecked`): the service writes it when it creates a new
//   wallet (not a restored one) and removes it at the first check that passes. While it is there, the shell shows
//   nothing but the way to finish: the password, the words again (`revealmnemonic`, which a browser session may call
//   only then, R-11), and their check. A reload, a change of language or the app closed during the words therefore
//   loses nothing, and clearing the site's storage changes nothing: the record is the wallet's.

import { useSyncExternalStore } from "react";
import type { WalletInfo } from "./api";

export type CreateStep = "password" | "words" | "verify" | "done";

export type CreateFlow = {
  step: CreateStep;
  /** The recovery words, from `createwallet` (or `revealmnemonic`) until they are checked. */
  words: string[];
  /** A recovery passphrase was set. */
  passphrase: boolean;
  /** The wallet password, for `checkrecoverywords`; until the words are checked. */
  password: string;
  /** `createwallet` (or `revealmnemonic`) is on its way. */
  creating: boolean;
  /** Finishing a creation that was cut short: once checked, the hold ends without the "ready" step. */
  resumed: boolean;
};

let flow: CreateFlow | null = null;
const listeners = new Set<() => void>();
const notify = () => {
  for (const f of listeners) f();
};
const subscribe = (f: () => void) => {
  listeners.add(f);
  return () => {
    listeners.delete(f);
  };
};

export const getFlow = () => flow;

export function setFlow(next: CreateFlow | null) {
  flow = next;
  notify();
}

/** The creation flow, as React state. */
export function useCreateFlow(): CreateFlow | null {
  return useSyncExternalStore(subscribe, getFlow, getFlow);
}

/** A flow holding nothing secret. */
const empty = () => ({ words: [] as string[], passphrase: false, password: "", creating: false });

// ------------------------------------------------------------------------------------------------- the steps

/** "Create the wallet" pressed (or, `resumed`, the password given to see the words again). */
export function startCreating(resumed = false) {
  setFlow({ ...empty(), step: "password", creating: true, resumed });
}

/** `createwallet` (or `revealmnemonic`) answered with the words; `password` is the wallet password just used. */
export function created(mnemonic: string, passphrase: boolean, password: string) {
  const resumed = flow?.resumed ?? false;
  setFlow({ step: "words", words: mnemonic.split(" "), passphrase, password, creating: false, resumed });
}

/**
 * `createwallet` (or `revealmnemonic`) failed. If an answer that did not arrive hides a wallet that was made, the
 * wallet's own record holds the shell on the way to finish (`backupHold`).
 */
export function creationFailed() {
  setFlow(null);
}

/** The session ended (signed out, or it ran out): the words and the password leave this page's memory. The next
 * sign-in finds the wallet's own record and asks for the password again before the words are shown. */
export function sessionEnded() {
  setFlow(null);
}

/** The words matched: they and the password leave this page's memory, and the wallet may be used. */
export function wordsChecked() {
  if (flow === null) return;
  setFlow(flow.resumed ? null : { ...empty(), step: "done", resumed: false });
}

// ------------------------------------------------------------------------------------------------- the hold

/** What the shell shows: the creation flow ("flow"), the way to finish a cut-short one ("resume"), or the page (null). */
export type Hold = "flow" | "resume" | null;

/** The loaded wallet is a new one whose words were never checked (the wallet's own record): a wallet of its own words, or
 * a shared wallet this device holds a cosigner's keys of. */
export function wordsUnchecked(info: WalletInfo | undefined): boolean {
  if (info?.loaded !== true || info.words_unchecked !== true) return false;
  return info.kind === "hd" || (info.kind === "multisig" && info.multisig?.own_slot !== null);
}

/**
 * The hold on every route.
 * - The flow holds from `createwallet` sent until the words are checked.
 * - Without it (a reload, a change of language, the app restarted), the wallet's record holds until the words are
 *   checked: the password, the words again, their check.
 */
export function backupHold(a: { flow: CreateFlow | null; unchecked: boolean }): Hold {
  const f = a.flow;
  if (f && (f.step === "words" || f.step === "verify" || (f.step === "password" && f.creating))) return "flow";
  return a.unchecked ? "resume" : null;
}

/** The hold, as React state, for the loaded wallet's `info`. */
export function useBackupHold(info: WalletInfo | undefined): Hold {
  return backupHold({ flow: useCreateFlow(), unchecked: wordsUnchecked(info) });
}

/** Where the shell sends a held route. */
export const HOLD_PATH = "/create";
