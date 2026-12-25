// The offline signer (docs/SIGNER.md, "A phone as offline signer"; docs/ANDROID.md, "Offline signer"). In the
// Android app the window script defines `__LATARIS_SIGNER__`: the app's mode (online, or an offline signer that never
// connects), its change only when the person has confirmed it, and the signer's public keys as the frames of a
// watch-only export. Anywhere else it is absent and the mode is always online.
//
// The review a signer shows before it signs (SIGNER.md, section 6) is worked out here from `decodepslt`, as this
// wallet judges the payment by its own keys: what leaves the wallet, to which whole addresses; its own change and
// receive outputs; data outputs and their bytes; the fee and the fee rate; delays; and the refusal, if any, by name.
import { useQuery } from "@tanstack/react-query";
import { ApiError, type Decoded } from "./api";
import { t } from "./i18n/t";
import { type Signer, samePayment, signReviewed } from "./review";

export type Mode = "online" | "signer";

/** The app's mode and the offline signer's bounds. */
export interface ModeState {
  mode: Mode;
  /** The keys of each chain the signer recognises, from index 0. */
  signer_keys: number;
  /** The most keys of each chain one export carries. */
  max_export: number;
  /** The frame sizes the export offers, in bytes. */
  frame_sizes: number[];
  /** Why the wallet is not running, if it is not. */
  error: string | null;
}

/** `password_refused`: with a wallet on the phone the mode changes, either way, only with a password that opens every
 * wallet on it, which the app checks. */
export type ModeOutcome = "done" | "unchanged" | "not_confirmed" | "password_refused" | "swaps_open" | "failed";

/** A mode change's answer. */
export interface ModeAnswer {
  outcome: ModeOutcome;
  state: ModeState;
  error: string | null;
}

/** The indexes of one chain an export holds. */
export interface ChainRange {
  count: number;
  from: number | null;
  to: number | null;
  /** Every index from `from` to `to` is there. */
  contiguous: boolean;
}

/** What a watch-only export holds (`encodewatchframes`, `decodewatchframes`). */
export interface WatchSummary {
  network: string;
  keys: number;
  receive: ChainRange;
  change: ChainRange;
  /** The receive address at the lowest index, for comparing on both screens. */
  first_address: string | null;
}

/** A watch-only export: what it holds, and its frames. */
export interface WatchExport extends WatchSummary {
  frames: string[];
}

/** One batch of keys to export: indexes `start` to `start + count - 1` of each chain, in frames of `frame_bytes`. */
export interface ExportRequest {
  start: number;
  count: number;
  frame_bytes: number;
}

/** The app's calls (apps/mobile/src-tauri/src/shim.js). */
export interface SignerBridge {
  status(): Promise<ModeState>;
  /** `password`: the wallet's, needed either way when the phone holds a wallet. */
  choose(mode: Mode, confirmed: boolean, password?: string): Promise<ModeAnswer>;
  export(request: ExportRequest): Promise<WatchExport>;
}

/**
 * Whether a computer's wallet offers the offline phone: the door to a watch-only wallet made from a phone's export,
 * and "Show it to your phone" on a watch-only wallet's payment. Off, as the released Android app offers no signer
 * (docs/KNOWN_ISSUES.md, "The offline phone signer is not in the released apps"): a door to a phone nobody has would
 * lead nowhere. The phone's own screens follow the app's bridge below, not this. On only in a page built with
 * `VITE_PHONE_SIGNER=1`, to try the exchange with a signer preview (docs/ANDROID.md, "Signer preview"): no release
 * script sets it.
 */
export const PHONE_SIGNER_OFFERED: boolean = import.meta.env.VITE_PHONE_SIGNER === "1";

/** The app's calls, or null outside the Android app (or in an app older than the page). */
export function signerBridge(): SignerBridge | null {
  return (globalThis as { __LATARIS_SIGNER__?: SignerBridge }).__LATARIS_SIGNER__ ?? null;
}

/** The query of the app's mode. */
export const MODE_QUERY = ["signer", "mode"] as const;

/**
 * The app's mode state: `null` outside the Android app (always online there), `undefined` while the app has not
 * answered yet.
 */
export function useModeState(): ModeState | null | undefined {
  const bridge = signerBridge();
  const query = useQuery({
    queryKey: MODE_QUERY,
    queryFn: async () => (bridge === null ? null : await bridge.status()),
    enabled: bridge !== null,
    staleTime: Infinity,
  });
  if (bridge === null) return null;
  return query.data ?? undefined;
}

/** The app's mode: online outside the Android app; `undefined` while the app has not answered yet. */
export function useMode(): Mode | undefined {
  const s = useModeState();
  if (s === null) return "online";
  return s?.mode;
}

/** The first index of each batch of `count` keys within the signer's `signerKeys`: 0, count, 2 × count, … */
export function batchStarts(signerKeys: number, count: number): number[] {
  const out: number[] = [];
  if (count < 1) return out;
  for (let s = 0; s + count <= signerKeys; s += count) out.push(s);
  return out;
}

/** The batch sizes the export offers: 50, 100 and 150 keys of each chain, as far as one export may carry. */
export function batchSizes(maxExport: number): number[] {
  return [50, 100, 150].filter((n) => n <= maxExport);
}

/** No relative or absolute lock: an input's sequence with every bit set. */
const SEQUENCE_FINAL = 0xffff_ffff;
/** An absolute lock time at or above this is a time (seconds since 1970), below it a block height ([TX-8]). */
export const LOCK_TIME_THRESHOLD = 500_000_000;

/** A relative lock ([TX-9]): a number of blocks, or a time in seconds (units of 512 s). */
export type RelativeLock = { kind: "blocks"; blocks: number } | { kind: "time"; seconds: number };

/** The relative lock an input's `sequence` sets in a transaction of `version`, or null: only from version 2, only
 * with bit 31 clear; bit 22 selects time, the low 16 bits are the value. */
export function relativeLock(version: number, sequence: number): RelativeLock | null {
  if (version < 2 || sequence >= 0x8000_0000) return null;
  const value = sequence & 0xffff;
  return (sequence & 0x0040_0000) !== 0 ? { kind: "time", seconds: value * 512 } : { kind: "blocks", blocks: value };
}

/** The absolute lock time that is a time (seconds since 1970), or null: below the threshold it is a height, and
 * with every input's sequence final it does not apply ([TX-8]). */
export function timeLock(lockTime: number, sequences: number[]): number | null {
  if (lockTime < LOCK_TIME_THRESHOLD) return null;
  return sequences.every((s) => s === SEQUENCE_FINAL) ? null : lockTime;
}

export type DecodedOutput = Decoded["outputs"][number];

/** Why a signer refuses a payment, by name (`decodepslt`'s `refusal`). */
export interface Refusal {
  reason: "false_change" | "outputs_exceed_inputs" | "unsized_multisig_input" | "fee_rate_above_limit" | "fee_above_amount_sent";
  /** Only a separate, deliberate override lifts it: the fee limits. */
  overridable: boolean;
  output?: number;
  input?: number;
  fee_rate?: number;
}

/** One output of the review, with its place in the transaction. */
export interface ReviewOutput {
  index: number;
  output: DecodedOutput;
}

/** What the signer's review shows (SIGNER.md, section 6). */
export interface SignerReview {
  /** Every output that leaves the wallet, with an address or not, and not data. */
  leaving: ReviewOutput[];
  /** Own change outputs. */
  change: ReviewOutput[];
  /** Outputs paying this wallet's own receive addresses (or its vaults). */
  toSelf: ReviewOutput[];
  /** Data outputs (value 0, their bytes in hex). */
  data: ReviewOutput[];
  /** The sum of the outputs that leave the wallet, in units. */
  leavingUnits: number;
  feeUnits: number;
  /** units/vB of the signed transaction, as the wallet computes it. */
  feeRate: number | null;
  /** An absolute lock time that is a time, in seconds since 1970. */
  lockedUntil: number | null;
  /** Inputs whose sequence sets a relative lock. */
  relative: { input: number; lock: RelativeLock }[];
  /** Inputs that do not spend this wallet's coins: it does not sign them. */
  foreignInputs: number;
  /** Own change and receive outputs at an index a restore with the default address window may not reach
   * ({@link RESTORE_WINDOW}). */
  farOwn: ReviewOutput[];
  refusal: Refusal | null;
  /** The payment may be signed as it is (with the override, when the refusal is overridable). */
  signable: boolean;
}

/**
 * The addresses a wallet restored from its words scans from index 0 when none is found used (the wallet service's
 * key pool, docs/WALLET.md, "The address window"). The offline signer never sees the chain, so it cannot know the
 * last address used: an own output at this index or past it may be missed by a restore until a rescan with a
 * larger window (docs/SIGNER.md, section 11).
 */
export const RESTORE_WINDOW = 100;

/** The review of `d`, a `decodepslt` answer with this wallet's own judgement. */
export function signerReview(d: Decoded): SignerReview {
  const outs = d.outputs.map((output, index) => ({ index, output }));
  const isData = (o: DecodedOutput) => o.kind === "data";
  const leaving = outs.filter((o) => !isData(o.output) && (o.output.mine === null || o.output.mine === undefined));
  const refusal = (d.refusal ?? null) as Refusal | null;
  const version = d.version ?? 1;
  const relative = d.inputs.flatMap((i, input) => {
    const lock = i.sequence === undefined ? null : relativeLock(version, i.sequence);
    return lock === null ? [] : [{ input, lock }];
  });
  // Without the wallet's own judgement (no `mine`), nothing can be signed.
  const judged = d.outputs.every((o) => o.mine !== undefined) && d.refusal !== undefined;
  return {
    leaving,
    change: outs.filter((o) => o.output.mine === "change"),
    toSelf: outs.filter((o) => o.output.mine === "receive" || o.output.mine === "vault"),
    data: outs.filter((o) => isData(o.output)),
    leavingUnits: leaving.reduce((n, o) => n + o.output.amount_units, 0),
    feeUnits: d.fee_units,
    feeRate: d.fee_rate ?? null,
    lockedUntil: timeLock(d.lock_time ?? 0, d.inputs.map((i) => i.sequence ?? SEQUENCE_FINAL)),
    relative,
    foreignInputs: d.inputs.filter((i) => i.mine !== true).length,
    farOwn: outs.filter(
      (o) => (o.output.mine === "change" || o.output.mine === "receive") && o.output.key_index !== undefined && o.output.key_index >= RESTORE_WINDOW,
    ),
    refusal,
    signable: judged && d.network_matches && !d.complete && (refusal === null || refusal.overridable),
  };
}

/**
 * Whether `again`, the payment decoded once more with the wallet unlocked, is judged as `reviewed` was when the
 * person checked it: the same payment ({@link samePayment}), checked against the recovery words (`verified`), and
 * every input and output counted as the wallet's own, or not, as before. A review made while the wallet was
 * locked judges by the wallet's database alone; if that database was altered, an output shown as the wallet's own
 * may not be, and nothing may be signed.
 */
export function sameJudgement(reviewed: Decoded, again: Decoded): boolean {
  const mine = (m: unknown) => (m === undefined ? null : m);
  return (
    again.verified === true &&
    samePayment(reviewed, again) &&
    reviewed.inputs.length === again.inputs.length &&
    reviewed.inputs.every((i, n) => mine(i.mine) === mine(again.inputs[n]?.mine)) &&
    reviewed.outputs.every((o, n) => mine(o.mine) === mine(again.outputs[n]?.mine))
  );
}

/** What the signer's sequences need of the wallet service (`wallet` in api.ts; tests give their own). */
export interface SignerWallet extends Signer {
  unlock(password: string, timeout: number): Promise<unknown>;
  lock(): Promise<unknown>;
}

/**
 * The phone's signature of the payment the person reviewed (`read`, shown while the wallet may have been locked):
 * unlock with `password` for `secs` (none: unlocked already, by biometric unlock), read the payment again with the
 * keys at hand and sign only if it is judged as on the screen ({@link sameJudgement}), then give back the signed PSLT
 * only if every input is signed and it is the payment reviewed ({@link signReviewed}). The wallet is locked again
 * whatever happens. An error says why nothing was given back.
 */
export async function signOnPhone(
  w: SignerWallet,
  read: { pslt: string; decoded: Decoded },
  allowHighFee: boolean,
  password: string | undefined,
  secs: number,
): Promise<string> {
  try {
    if (password !== undefined) await w.unlock(password, secs);
    if (!sameJudgement(read.decoded, await w.decode(read.pslt))) throw new Error(t("signer.judgement_changed"));
    return await signReviewed(w, read.pslt, read.decoded, allowHighFee, {
      incomplete: t("signer.could_not_sign_every_input"),
      changed: t("send.the_signed_payment_is_not_the_one"),
    });
  } finally {
    // The keys leave memory again once the payment is signed, or not.
    await w.lock().catch(() => undefined);
  }
}

/**
 * The phone's watch-only export: unlock with `password` for `secs` (none: unlocked already), make the code with
 * `exportKeys`, and lock the wallet again whatever happens (a lock that fails is not the error shown).
 */
export async function exportFromPhone(
  w: Pick<SignerWallet, "unlock" | "lock">,
  exportKeys: () => Promise<WatchExport>,
  password: string | undefined,
  secs: number,
): Promise<WatchExport> {
  try {
    if (password !== undefined) await w.unlock(password, secs);
    return await exportKeys();
  } finally {
    await w.lock().catch(() => undefined);
  }
}

/** `units` as an exact decimal of LTR with 8 decimals, by integer arithmetic only (never through a fraction). */
export function fixed8(units: number): string {
  if (!Number.isSafeInteger(units) || units < 0) return "";
  const whole = Math.floor(units / 100_000_000);
  return `${whole}.${String(units - whole * 100_000_000).padStart(8, "0")}`;
}

/** An error of the app's calls (a plain `{ code, message, data }`, as the wallet service words one) as an error the
 * pages show by its reason. */
export function appError(e: unknown): unknown {
  if (e instanceof Error || e === null || typeof e !== "object" || !("message" in e)) return e;
  const o = e as { code?: unknown; message: unknown; data?: unknown };
  return new ApiError(200, String(o.message), typeof o.code === "number" ? o.code : null, o.data ?? null);
}
