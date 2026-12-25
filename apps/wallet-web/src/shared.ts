// Shared wallets in the web wallet (docs/WALLET.md, "Shared wallets"): the pure parts of its screens. A shared wallet
// is made by its cosigners, one device each. Each device makes its own keys first and gives the others its key file
// (a bundle of public keys); the setup and its fingerprint are computed by the service from every cosigner's keys, and
// the cosigners compare the fingerprint over a second channel before the wallet is written.

import { inDesktopApp, networkName } from "@ltr/ui-kit";
import type { Decoded, KeyBundle, RestoreShared, SharedInfo, SharedSetup, WalletInfo } from "./api";
import { t } from "./i18n/t";
import { type Refusal, sameJudgement } from "./signer";
import { samePayment } from "./review";
import { inFours } from "./text";

/** The largest setup file saved and restored here: the largest call the service reads that carries every cosigner's keys
 * (`WEB_MAX_BUNDLE_BODY` in bins/ltr-walletd/src/web.rs), less what surrounds them; the desktop app saves files as large
 * (`MAX_BYTES` in apps/desktop/src-tauri/src/saves.rs). */
export const MAX_SETUP_BYTES = (64 << 20) - 4096;
/** The most bytes of the key files of one call together: half of that, so that a new shared wallet always has room for as
 * many keys again. */
const MAX_FILES_BYTES = (32 << 20) - 4096;
/** The most keys per chain of a key file (the service's most per call). */
export const MAX_FILE_KEYS = 1000;
/** The bytes of one key in a key file, at most: its 1,952 bytes in hex and its path. */
const KEY_BYTES = 4000;

/**
 * Keys per chain of a key file that is only a file, for a wallet of `cosigners`: the most, in round figures, with which
 * every cosigner's file together takes at most half of the largest setup file (bins/ltr-walletd/src/web.rs tests the same
 * table by the size of real files). Every device of the wallet makes as many.
 */
export function fileKeys(cosigners: number): number {
  const fits = Math.floor(MAX_FILES_BYTES / (2 * KEY_BYTES * cosigners));
  return Math.min(MAX_FILE_KEYS, roundKeys(fits));
}

/** `keys` in round figures, never more: hundreds, below 300 fifties. */
const roundKeys = (keys: number): number => {
  const step = keys < 300 ? 50 : 100;
  return Math.floor(keys / step) * step;
};

/** The keys a setup holds, of every cosigner on both chains. */
const setupKeys = (setup: SharedSetup): number => setup.cosigner_keys.reduce((n, c) => n + c.keys.receive + c.keys.change, 0);

/**
 * The most keys per chain of each cosigner's next key file: as many as a first one, or as many as the setup file has room
 * for ({@link MAX_SETUP_BYTES}), in round figures. 0: the setup file has no room for more keys.
 */
export function nextKeys(setup: SharedSetup): number {
  const room = Math.floor(MAX_SETUP_BYTES / KEY_BYTES) - setupKeys(setup);
  return Math.min(fileKeys(setup.cosigners), Math.max(0, roundKeys(Math.floor(room / (2 * setup.cosigners)))));
}

/** Whether the setup file of `setup` can be saved and restored here. */
export const setupFileFits = (setup: SharedSetup): boolean => setupKeys(setup) * KEY_BYTES <= MAX_SETUP_BYTES;

/** The most cosigners whose key files of `count` keys per chain fit one call. */
export function mostCosigners(count: number): number {
  return Math.min(MAX_COSIGNERS, Math.max(2, Math.floor(MAX_FILES_BYTES / (2 * KEY_BYTES * Math.max(1, count)))));
}

/** The size of a key file of `count` keys per chain, in megabytes (at least 1). */
export const fileMegabytes = (count: number): number => Math.max(1, Math.round((2 * KEY_BYTES * count) / 1_000_000));
/** Keys per chain of a key file that can also be passed as QR frames (a call carries at most 265 per chain). */
export const QR_KEYS = 100;
/** The bytes of PSLT one QR frame carries here (as the offline signer's small frames). */
export const FRAME_BYTES = 1000;
/** The largest key file read: 1,000 keys per chain are about 7.9 MB, so a file much larger is not one. */
export const MAX_KEY_FILE_BYTES = 12 << 20;
/** The most cosigners a setup has (the lock's limit). */
export const MAX_COSIGNERS = 16;
/** The largest payment offered as QR frames: past this it travels as a file. */
export const MAX_QR_PSLT_CHARS = 16_000;
/** How long a shared wallet's page unlocks it, for one signature. */
export const SIGN_UNLOCK_SECS = 60;

/** A loaded shared wallet's setup, or null (any other wallet, or none). */
export function sharedOf(info: WalletInfo | undefined): SharedInfo | null {
  return info?.loaded === true && info.kind === "multisig" ? (info.multisig ?? null) : null;
}

/** Whether `info` is a loaded shared wallet. */
export function isShared(info: WalletInfo | undefined): boolean {
  return info?.loaded === true && info.kind === "multisig";
}

/** This device's cosigner keys wait for their shared wallet (`getwalletinfo.multisig_keys_pending`). */
export function keysPending(info: WalletInfo | undefined): boolean {
  return info?.loaded === false && info.multisig_keys_pending === true;
}

/** The keys per chain this device's waiting keys were made with, or null when none wait. */
export function pendingCount(info: WalletInfo | undefined): number | null {
  return info?.loaded === false && info.multisig_keys_pending === true ? (info.multisig_keys_count ?? MAX_FILE_KEYS) : null;
}

/** The words of this device's waiting keys were shown and never checked: they are shown again before anything else. */
export function pendingUnchecked(info: WalletInfo | undefined): boolean {
  return info?.loaded === false && info.multisig_keys_pending === true && info.multisig_keys_unchecked === true;
}

/** A fingerprint or a key ID (40 digits) in groups of four characters, for reading aloud: `3fa9 02c1 d8e7 b456 …`. */
export function groupFingerprint(id: string): string {
  return inFours(id).join(" ");
}

/** The default threshold for `n` cosigners: a majority (2 of 3, 3 of 5), never fewer than 1. */
export function defaultThreshold(n: number): number {
  return Math.max(1, Math.floor(n / 2) + 1);
}

/** The sentence on what a threshold means: any one device, any M of the N, or all of them. */
export function thresholdSentence(m: number, n: number): string {
  if (m <= 1) return t("shared.threshold_one", { n });
  return m >= n ? t("shared.threshold_all", { n }) : t("shared.threshold_means", { m, n });
}

/** The place in a shared wallet a later key file says its keys are for (`exportmultisigkeys` of a shared wallet). */
export interface FilePlace {
  setupId: string;
  slot: number;
}

/** A key file read from text: the addresses it prepares (its keys for receiving) and its place, or why it is not one. */
export type ReadBundle = { ok: true; file: KeyBundle; addresses: number; place: FilePlace | null } | { ok: false; error: string };

/** The keys for receiving among a key file's `keys`: a path ends in the chain (0 receives, 1 is change) and the index. */
export function receiveKeys(keys: unknown[]): number {
  return keys.filter((k) => /\/0'\/\d+'$/.test(String((k as { path?: unknown } | null)?.path ?? ""))).length;
}

/** Read a cosigner's key file (JSON, as `exportmultisigkeys` answers). The service checks every key; this only tells a
 * wrong file from a key file, so the person sees at once what they picked. */
export function readBundle(text: string): ReadBundle {
  if (text.length > MAX_KEY_FILE_BYTES) return { ok: false, error: t("shared.file_too_large") };
  let v: unknown;
  try {
    v = JSON.parse(text);
  } catch {
    return { ok: false, error: t("shared.not_a_key_file") };
  }
  if (typeof v !== "object" || v === null || Array.isArray(v)) return { ok: false, error: t("shared.not_a_key_file") };
  const o = v as Record<string, unknown>;
  if (o.format !== "lataris-watch-keys" || !Array.isArray(o.keys) || o.keys.length === 0) return { ok: false, error: t("shared.not_a_key_file") };
  const file: KeyBundle = {
    format: o.format,
    version: typeof o.version === "number" ? o.version : 1,
    network: typeof o.network === "string" ? o.network : "",
    keys: o.keys,
    ...(typeof o.key_id === "string" ? { key_id: o.key_id } : {}),
  };
  const place = typeof o.setup_id === "string" && typeof o.cosigner === "number" ? { setupId: o.setup_id, slot: o.cosigner } : null;
  return { ok: true, file, addresses: receiveKeys(o.keys), place };
}

/** Whether the key files (`cosigners` of a call) fit one call together. */
export function setupFits(cosigners: unknown[]): boolean {
  return cosigners.reduce<number>((n, c) => n + JSON.stringify(c).length + 1, 0) <= MAX_FILES_BYTES;
}

/** A shared wallet's setup file (`exportmultisigsetup`, "Save the setup file"), as a restore gives it to the service. */
export interface SetupFile {
  threshold: number;
  cosigners: KeyBundle[];
  setupId: string;
}

export type ReadSetup = { ok: true; setup: SetupFile } | { ok: false; error: string };

/**
 * Read a setup file for `network`. Strict: its format and version, the network, a size one call can carry, between 2 and
 * 16 cosigners with a key file each, a threshold among them, and all 40 digits of the fingerprint. The service then checks
 * every key, and that the keys give the fingerprint the file names.
 */
export function readSetupFile(text: string, network: string): ReadSetup {
  const no = (error: string): ReadSetup => ({ ok: false, error });
  if (text.length > MAX_SETUP_BYTES) return no(t("shared.setup_file_too_large"));
  let v: unknown;
  try {
    v = JSON.parse(text);
  } catch {
    return no(t("shared.not_a_setup_file"));
  }
  if (typeof v !== "object" || v === null || Array.isArray(v)) return no(t("shared.not_a_setup_file"));
  const o = v as Record<string, unknown>;
  if (o.format !== "lataris-multisig-setup" || o.version !== 1 || typeof o.network !== "string") return no(t("shared.not_a_setup_file"));
  if (o.network !== network) return no(t("shared.setup_file_other_network", { file: networkName(o.network), wallet: networkName(network) }));
  const cosigners = o.cosigners;
  const files = Array.isArray(cosigners)
    ? cosigners.filter((c): c is KeyBundle => {
        const b = c as Partial<KeyBundle> | null;
        return typeof b === "object" && b !== null && b.format === "lataris-watch-keys" && b.network === o.network && Array.isArray(b.keys) && b.keys.length > 0;
      })
    : [];
  const threshold = o.threshold;
  if (
    !Array.isArray(cosigners) ||
    files.length !== cosigners.length ||
    files.length < 2 ||
    files.length > MAX_COSIGNERS ||
    typeof threshold !== "number" ||
    !Number.isInteger(threshold) ||
    threshold < 1 ||
    threshold > files.length ||
    typeof o.setup_id !== "string" ||
    !/^[0-9a-f]{40}$/.test(o.setup_id)
  ) {
    return no(t("shared.setup_file_damaged"));
  }
  return { ok: true, setup: { threshold, cosigners: files, setupId: o.setup_id } };
}

/** The key file as it is written: the keys and the key id, without the frames. */
export function bundleFile(b: KeyBundle, keyId: string): string {
  const { frames: _frames, key_id: _id, ...rest } = b;
  return JSON.stringify({ ...rest, key_id: keyId });
}

/** The name a key file is saved under. */
export const keyFileName = (keyId: string) => `lataris-keys-${keyId}.json`;
/** The name the setup file is saved under. */
export const setupFileName = (setupId: string) => `lataris-shared-wallet-${setupId}.json`;
/** The name a payment is saved under. */
export const paymentFileName = (txid: string) => `lataris-payment-${txid.slice(0, 12)}.pslt`;

/** What became of a file the page saved. */
export type SaveOutcome = "saved" | "cancelled" | "failed";
/** The event the desktop app sends the wallet page once a save ended (`page_event` in apps/desktop/src-tauri/src/saves.rs):
 * its `detail` names the saved data's `url` and the `outcome`. */
export const SAVE_EVENT = "lataris-save";

/** The desktop app's word on the save of `url`, once the person answered its dialog. */
function desktopOutcome(url: string): Promise<SaveOutcome> {
  return new Promise((resolve) => {
    const on = (e: Event) => {
      const d = (e as CustomEvent<{ url?: unknown; outcome?: unknown } | null>).detail;
      if (d?.url !== url) return;
      window.removeEventListener(SAVE_EVENT, on);
      resolve(d.outcome === "saved" || d.outcome === "cancelled" ? d.outcome : "failed");
    };
    window.addEventListener(SAVE_EVENT, on);
  });
}

/**
 * Offer `text` as a file download, the way Settings saves labels. In the desktop app the answer is what became of the file;
 * a browser saves on its own and says nothing to a page, so there a save it was given counts as saved.
 */
export function saveTextFile(name: string, text: string, type = "application/json"): Promise<SaveOutcome> {
  const url = URL.createObjectURL(new Blob([text], { type }));
  const outcome: Promise<SaveOutcome> = inDesktopApp() ? desktopOutcome(url) : Promise.resolve("saved");
  const a = document.createElement("a");
  a.href = url;
  a.download = name;
  a.click();
  // Later, not at once: WebKit (Safari, the desktop app on Linux and macOS) reads the data after the click.
  setTimeout(() => URL.revokeObjectURL(url), 60_000);
  return outcome;
}

/** Save the wallet's setup file. Whether it is saved: a dialog the person closed is not, and a save that failed is an error. */
export async function saveSetupFile(w: { exportMultisigSetup(): Promise<Record<string, unknown>> }): Promise<boolean> {
  const file = await w.exportMultisigSetup();
  const outcome = await saveTextFile(setupFileName(String(file.setup_id)), JSON.stringify(file));
  if (outcome === "failed") throw new Error(t("shared.setup_file_save_failed"));
  return outcome === "saved";
}

/** Whether a batch of `count` keys per chain can also travel as QR frames. */
export const qrKeys = (count: number) => count <= 265;

/** The wallet service's port on each network when none is chosen (`default_port` in bins/ltr-walletd/src/lib.rs). */
const DEFAULT_PORTS: Readonly<Record<string, number>> = { main: 47334, devnet: 47434, regtest: 47534 };

/**
 * The command that prints the fingerprint as the wallet service computed it, for the service that serves this page: its
 * network, and its port where that is not the network's own. Null where no such command can be given: in the desktop app,
 * whose wallet service has a folder and a port of its own.
 */
export function checkCommand(network: string, port: string, desktop: boolean): string | null {
  if (desktop || network === "") return null;
  const own = DEFAULT_PORTS[network];
  const other = port !== "" && Number(port) !== own ? ["--rpcport", String(Number(port))] : [];
  return ["ltr-wallet-cli", "--network", network, "call", ...other, "getwalletinfo"].join(" ");
}

/** `folder` as one word of a command line: in double quotes (Windows), as it is, or in single quotes. */
function shellWord(folder: string): string {
  if (/^([A-Za-z]:)?\\/.test(folder)) return `"${folder}"`;
  return /^[\w@+=:,./-]+$/.test(folder) ? folder : `'${folder.replaceAll("'", "'\\''")}'`;
}

/** The command that restores a shared wallet from a setup file of any size, into the folder of the wallet service that serves
 * this page (`getwalletinfo.wallet_dir`): the desktop app's own as well. */
export function restoreCommand(info: WalletInfo | undefined): string | null {
  if (info?.loaded !== false || !info.wallet_dir) return null;
  return ["ltr-wallet-cli", "--network", info.network, "--walletdir", shellWord(info.wallet_dir), "create-multisig", "--setup", "FILE"].join(" ");
}

/** The most characters two copies of a payment have together to be combined in one call (1 MiB a call). */
export const MAX_COMBINE_CHARS = (1 << 20) - 1024;

/** Where a payment stands among the cosigners (from `decodepslt`). */
export interface SignatureProgress {
  /** Signatures that verify on every input, the fewest over the inputs. */
  have: number;
  /** What the policy needs (`threshold`); 0 where the payment holds no shared-wallet input. */
  need: number;
  /** The service's own count of signatures still missing, over every input (null: not known). */
  missing: number | null;
  /** The places, in setup order, whose signature verifies on every input. */
  signedBy: number[];
  /** Every input has the signatures it needs. */
  complete: boolean;
}

export function signatureProgress(d: Decoded): SignatureProgress {
  const shared = d.inputs.flatMap((i) => (i.multisig ? [i.multisig] : []));
  const need = shared.reduce((n, m) => Math.max(n, m.threshold), 0);
  const per = shared.map((m) => new Set(m.signed_by));
  const first = per[0];
  const signedBy = first ? [...first].filter((s) => per.every((p) => p.has(s))).sort((a, b) => a - b) : [];
  const have = shared.length === 0 ? 0 : Math.min(...shared.map((m) => m.signed_by.length));
  return { have, need, missing: d.signatures_missing ?? null, signedBy, complete: d.complete && d.signatures_missing === 0 };
}

/** What a review of a payment in a shared wallet lets this device do with it. */
export interface CosignOffer {
  /** "Sign" is offered: this device signs, the payment is for this network, nothing refuses it and a signature is missing. */
  sign: boolean;
  /** "Send" is offered: no signature is missing. */
  send: boolean;
  /** Signing needs a separate tick: the fee is above this wallet's limits, the one refusal a person may lift. */
  override: boolean;
  /** This device's signature is on every input already. */
  signed: boolean;
}

/** `signs`: this device holds a cosigner's keys, at `ownSlot`. A refusal takes "Sign" away (`false_change` first of all),
 * but for one the service lets a person lift (a fee above the limits), which asks for a tick; and so does this device's
 * own signature being on every input already. Only the service's own count (`signatures_missing` 0) offers "Send". */
export function cosignOffer(d: Decoded, signs: boolean, ownSlot: number | null = null): CosignOffer {
  const judged = d.outputs.every((o) => o.mine !== undefined) && d.refusal !== undefined;
  const refusal = (d.refusal ?? null) as Refusal | null;
  const refused = refusal !== null && !refusal.overridable;
  const p = signatureProgress(d);
  const missing = p.missing === null ? true : p.missing > 0;
  const signed = ownSlot !== null && p.signedBy.includes(ownSlot);
  // A warning is the refusal in the service's own words: one that comes without a refusal is not known here.
  const unknown = refusal === null && (d.warnings ?? []).length > 0;
  const sign = signs && !signed && judged && d.network_matches && !refused && !unknown && missing && !p.complete;
  return {
    sign,
    send: d.network_matches && d.signatures_missing === 0 && d.complete,
    override: sign && refusal !== null,
    signed,
  };
}

/** What signing a shared wallet's payment needs of the service (`wallet` in api.ts; tests give their own). */
export interface SharedSigner {
  unlock(password: string, timeout: number): Promise<unknown>;
  lock(): Promise<unknown>;
  sign(pslt: string, allowHighFee?: boolean): Promise<{ pslt: string; signed: number; complete: boolean }>;
  decode(pslt: string): Promise<Decoded>;
}

/**
 * This device's signature on the payment the person reviewed (`read`): unlock with `password` (none: unlocked by this
 * page already), read the payment again with the keys at hand and sign only if it is judged as on the screen
 * ({@link sameJudgement}), then read what came back: it must be the payment that was reviewed
 * ({@link samePayment}) and hold more valid signatures than before. `allowHighFee`: the person confirmed a fee above the
 * limits. The wallet is locked again whatever happens.
 */
export async function signShared(
  w: SharedSigner,
  read: { pslt: string; decoded: Decoded },
  password: string | undefined,
  allowHighFee = false,
  secs: number = SIGN_UNLOCK_SECS,
): Promise<{ pslt: string; decoded: Decoded }> {
  try {
    if (password !== undefined) await w.unlock(password, secs);
    if (!sameJudgement(read.decoded, await w.decode(read.pslt))) throw new Error(t("signer.judgement_changed"));
    const signed = await w.sign(read.pslt, allowHighFee);
    const decoded = await w.decode(signed.pslt);
    if (!samePayment(read.decoded, decoded)) throw new Error(t("send.the_signed_payment_is_not_the_one"));
    if (signatureProgress(decoded).have <= signatureProgress(read.decoded).have && !decoded.complete) throw new Error(t("shared.no_signature_added"));
    return { pslt: signed.pslt, decoded };
  } finally {
    await w.lock().catch(() => undefined);
  }
}

/** The steps of the creation, in order: none is passed over. */
export const CREATE_STEPS = ["how", "keys", "others", "compare", "save", "done"] as const;
export type CreateStep = (typeof CREATE_STEPS)[number];
/** The step after `step` (the last one stays). */
export const stepAfter = (step: CreateStep): CreateStep => CREATE_STEPS[CREATE_STEPS.indexOf(step) + 1] ?? "done";
/** What a device's keys show first: the words, whenever the service gave them (new keys, or words never checked). */
export const firstKeysPart = (words: string[]): "words" | "file" => (words.length > 0 ? "words" : "file");

/**
 * The place of a later key file picked at `slot`: the one it names (frames name none, and go where they were read), or why
 * it has none in `setup`: made for another setup, or this device's own.
 */
export function placeOfFile(setup: SharedSetup, slot: number, place: FilePlace | null): { slot: number } | { error: string } {
  if (place && place.setupId !== setup.setup_id) return { error: t("shared.file_of_another_setup") };
  const to = place?.slot ?? slot;
  if (to === setup.own_slot) return { error: t("shared.own_file_among_the_others") };
  if (!Number.isInteger(to) || to < 0 || to >= setup.cosigners) return { error: t("shared.file_of_another_setup") };
  return { slot: to };
}

/** What making the shared wallet needs of the service (`wallet` in api.ts; tests give their own). */
export interface SharedMaker {
  createMultisig(r: { threshold: number; cosigners: unknown[]; password: string; dryRun: boolean; setupId?: string }): Promise<SharedSetup>;
  importMultisigKeys(cosigners: unknown[], dryRun: boolean, setupId?: string): Promise<SharedSetup>;
}

/**
 * Write the shared wallet: only after the cosigners compared `preview`'s fingerprint, and only for that setup (the call
 * carries its `setup_id`, which the service checks against its own computation and, from a browser, requires). The
 * setup written must be the setup shown.
 */
export async function writeShared(
  w: SharedMaker,
  r: { threshold: number; cosigners: unknown[]; password: string; preview: SharedSetup; compared: boolean },
): Promise<SharedSetup> {
  if (!r.compared) throw new Error(t("shared.compare_it_on_every_device"));
  const made = await w.createMultisig({ threshold: r.threshold, cosigners: r.cosigners, password: r.password, dryRun: false, setupId: r.preview.setup_id });
  if (made.setup_id !== r.preview.setup_id) throw new Error(t("shared.setup_changed_while_adding"));
  return made;
}

/** What restoring the shared wallet needs of the service. */
export interface SharedRestorer {
  restoreMultisig(r: RestoreShared & { dryRun: boolean }): Promise<SharedSetup>;
}

/**
 * Restore a cosigner's shared wallet: only after the fingerprint of `preview` (the dry run of the same call) was
 * compared, and only as that setup, which is the one its setup file names.
 */
export async function restoreShared(w: SharedRestorer, r: RestoreShared, preview: SharedSetup, compared: boolean): Promise<SharedSetup> {
  if (!compared || preview.setup_id !== r.setup.setupId) throw new Error(t("shared.compare_it_on_every_device"));
  const made = await w.restoreMultisig({ ...r, dryRun: false });
  if (made.setup_id !== preview.setup_id) throw new Error(t("shared.setup_changed_while_adding"));
  return made;
}

/**
 * The sentence of a refusal that names one of the key files given (`cosigner` counts them from 0, the other cosigners'
 * files first, `labels`, and this device's own last), or null for any other refusal.
 */
export function fileRefusal(reason: string | null, cosigner: unknown, labels: string[]): string | null {
  if (typeof cosigner !== "number") return null;
  const file = labels[cosigner];
  if (reason === "multisig_key_repeated") return file === undefined ? t("shared.own_file_among_the_others") : t("shared.file_keys_repeated", { file });
  if ((reason === "multisig_key_invalid" || reason === "multisig_key_twice") && file !== undefined) return t("shared.file_keys_invalid", { file });
  return null;
}

/** Add later batches of keys: only after `preview`'s new fingerprint was compared, and only for that setup (the call carries
 * its `setup_id`, which the service checks before it writes and, from a browser, requires). */
export async function writeKeys(w: SharedMaker, r: { cosigners: unknown[]; preview: SharedSetup; compared: boolean }): Promise<SharedSetup> {
  if (!r.compared) throw new Error(t("shared.compare_it_on_every_device"));
  const made = await w.importMultisigKeys(r.cosigners, false, r.preview.setup_id);
  if (made.setup_id !== r.preview.setup_id) throw new Error(t("shared.setup_changed_while_adding"));
  return made;
}
