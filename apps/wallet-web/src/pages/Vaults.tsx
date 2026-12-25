import { Amount, Card, Field, formatNumber, Hash, Ledger, passwordInput, useAnnounce } from "@ltr/ui-kit";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { type FormEvent, useEffect, useId, useState } from "react";
import { ApiError, wallet } from "../api";
import { reasonKey, isReason } from "../errorreason";
import { t } from "../i18n/t";
import { usePageTitle } from "../layout";
import {
  actionLabel,
  actionsFor,
  approxDate,
  approxTime,
  claimableNowText,
  claimedInPart,
  claimText,
  claimWaitsText,
  fundingHint,
  kindLabel,
  newRequestId,
  noticeOf,
  planIsStale,
  type RecoveryKey,
  roleLabel,
  saveFile,
  sentText,
  type SheetReply,
  shortWaitText,
  spendNotes,
  spendWaits,
  spendWaitsText,
  termsOf,
  termsText,
  typedFeeRate,
  uncertainText,
  type Vault,
  VAULT_INFO_KEY,
  VAULT_POLL_MS,
  type VaultAction,
  type VaultForm,
  type VaultInfo,
  type VaultNotice,
  type VaultPlan,
  type VaultRequest,
  vaultRequest,
  vaults,
  type VaultSpend,
  vaultStateText,
} from "../vaults";
import { useLoaded } from "../wallet";
import { CompareCode, errorText, QueryView, Section } from "./common";

const INFO_KEY = VAULT_INFO_KEY;

/** The wallet password, asked for only while the wallet is locked. */
function PasswordField({ id, value, onChange }: { id: string; value: string; onChange: (v: string) => void }) {
  return (
    <Field id={id} label={t("savings.wallet_password")} hint={t("vaults.the_wallet_is_unlocked_for_this")}>
      {(p) => <input {...p} {...passwordInput("current-password")} type="password" value={value} onChange={(e) => onChange(e.target.value)} />}
    </Field>
  );
}

/** Run `f` with the wallet unlocked: a locked wallet is unlocked for it only, and locked again. */
async function unlocked<T>(locked: boolean, password: string, f: () => Promise<T>): Promise<T> {
  if (locked) await wallet.unlock(password, 60);
  try {
    return await f();
  } finally {
    if (locked) await wallet.lock().catch(() => undefined);
  }
}

function ErrorLine({ error }: { error: string | null }) {
  return error ? (
    <p className="field-error" role="alert">
      {error}
    </p>
  ) : null;
}

/** The notice an answer carries ([`noticeOf`]) with the box that confirms it; nothing when it carries none. */
export function NoticeToConfirm({ from, confirmed, onConfirm }: { from: VaultNotice; confirmed: boolean; onConfirm: (v: boolean) => void }) {
  const notice = noticeOf(from);
  if (notice === null) return null;
  return (
    <>
      <div className="notice notice-warn" role="status">
        <p>{notice.text}</p>
      </div>
      <label className="check">
        <input type="checkbox" checked={confirmed} onChange={(e) => onConfirm(e.target.checked)} /> {notice.confirm}
      </label>
    </>
  );
}

/**
 * A recovery sheet: what it holds, saved as a file or printed. `onKept` is told when it was saved or printed. The vault's
 * `address` is shown only once a block has held its coins: paid by hand before that, it would not be found from the words.
 */
function SheetView({ sheet, onKept, address = false }: { sheet: SheetReply; onKept?: () => void; address?: boolean }) {
  const print = () => {
    const w = window.open("", "_blank");
    if (w === null) return;
    w.document.title = sheet.file_name;
    const pre = w.document.createElement("pre");
    pre.textContent = `${t("vaults.sheet_print_heading")}\n\n${sheet.text}\n`;
    w.document.body.append(pre);
    w.print();
    onKept?.();
  };
  const save = () => {
    saveFile(sheet.file_name, sheet.text);
    onKept?.();
  };
  return (
    <div className="stack-s">
      <Ledger
        rows={[
          ...(address && sheet.address ? [{ label: t("vaults.address"), value: <Hash value={sheet.address} full copy /> }] : []),
          ...(sheet.recovery_fingerprint ? [{ label: t("vaults.recovery_key_fingerprint"), value: <CompareCode value={sheet.recovery_fingerprint} /> }] : []),
          { label: t("vaults.checksum"), value: <CompareCode value={sheet.checksum} /> },
        ]}
      />
      {sheet.file && <p className="hint">{t("vaults.sheet_written_to", { path: sheet.file })}</p>}
      <div className="actions">
        <button type="button" className="button-secondary" onClick={save}>
          {t("vaults.save_the_sheet")}
        </button>
        <button type="button" className="button-quiet" onClick={print}>
          {t("vaults.print_the_sheet")}
        </button>
      </div>
    </div>
  );
}

/** A payment this page sent, and, once the wallet says so, that it was dropped. */
function SentLine({ txid, sent }: { txid: string; sent: string }) {
  const tx = useQuery({ queryKey: ["tx", "vault", txid], queryFn: () => wallet.tx(txid), refetchInterval: VAULT_POLL_MS });
  return (
    <p>
      {sentText(tx.data?.status, sent)} <Hash value={txid} keep={12} />
    </p>
  );
}

/** What a spend leaves in the vault ([`spendNotes`]): a renewal that leaves coins behind is a warning. */
function SpendNotes({ spend }: { spend: VaultSpend }) {
  return (
    <>
      {spendNotes(spend).map((n) =>
        n.warn ? (
          <p key={n.text} className="notice notice-warn" role="status">
            {n.text}
          </p>
        ) : (
          <p key={n.text} className="hint">
            {n.text}
          </p>
        ),
      )}
    </>
  );
}

/**
 * What a spend of a vault takes and pays, before it is sent: where to, at which fee rate, and, once the wallet has
 * refused a fee above its own limit (`highFee`), a box that allows it. Anything changed is planned again (`onPlan`).
 */
export function SpendForm(p: {
  action: VaultAction;
  plan: VaultSpend | null;
  address: string;
  feeRate: string;
  highFee: boolean;
  allowHighFee: boolean;
  /** Whether the wallet's password is needed for it. */
  locked: boolean;
  watchOnly: boolean;
  busy: boolean;
  password: string;
  onAddress: (v: string) => void;
  onFeeRate: (v: string) => void;
  onAllowHighFee: (v: boolean) => void;
  onPassword: (v: string) => void;
  onPlan: () => void;
  onCancel: () => void;
  onSubmit: (e: FormEvent) => void;
}) {
  const id = useId();
  return (
    <form className="form" noValidate onSubmit={p.onSubmit} aria-label={actionLabel(p.action)}>
      {p.action !== "renew" && (
        <Field id={`${id}-to`} label={t("vaults.pay_to")} hint={t("vaults.leave_empty_for_a_new_address")}>
          {(f) => <input {...f} value={p.address} autoComplete="off" spellCheck={false} onChange={(e) => p.onAddress(e.target.value)} onBlur={p.onPlan} />}
        </Field>
      )}
      {p.action === "renew" && <p>{t("vaults.renewing_pays_the_coins_back")}</p>}
      <Field id={`${id}-rate`} label={t("savings.fee_rate_units_per_vbyte")} hint={t("savings.leave_empty_for_the_node_s")}>
        {(f) => <input {...f} inputMode="numeric" value={p.feeRate} onChange={(e) => p.onFeeRate(e.target.value)} onBlur={p.onPlan} />}
      </Field>
      {p.highFee && (
        <label className="check">
          <input type="checkbox" checked={p.allowHighFee} onChange={(e) => p.onAllowHighFee(e.target.checked)} />
          {t("send.allow_a_high_fee_for_this")}
        </label>
      )}
      {p.plan && (
        <Ledger
          rows={[
            { label: t("vaults.coins"), value: formatNumber(p.plan.coins) },
            { label: t("savings.fee_ltr"), value: <Amount units={p.plan.fee_units} mode="ledger" /> },
            { label: t("vaults.arrives"), value: <Amount units={p.plan.amount_units} mode="ledger" /> },
            { label: t("vaults.pay_to"), value: <Hash value={p.plan.destination} keep={12} /> },
          ]}
        />
      )}
      {p.plan && <SpendNotes spend={p.plan} />}
      {p.locked && <PasswordField id={`${id}-pw`} value={p.password} onChange={p.onPassword} />}
      <div className="actions">
        <button type="submit" className="key-tag" disabled={p.busy || p.plan === null || (p.locked && !p.password)}>
          {p.busy ? t("savings.sending") : p.watchOnly ? t("vaults.make_the_transaction_to_sign") : actionLabel(p.action)}
        </button>
        <button type="button" className="button-quiet" onClick={p.onCancel}>
          {t("vaults.cancel")}
        </button>
      </div>
    </form>
  );
}

/** One vault: its terms, its state and what this wallet can do with it now. */
export function VaultCard({ v, info, locked }: { v: Vault; info: VaultInfo; locked: boolean }) {
  const id = useId();
  const client = useQueryClient();
  const announce = useAnnounce();
  const [action, setAction] = useState<VaultAction | null>(null);
  const [address, setAddress] = useState("");
  const [feeRate, setFeeRate] = useState("");
  // Asked for once the wallet has refused a fee above its own limit.
  const [highFee, setHighFee] = useState(false);
  const [allowHighFee, setAllowHighFee] = useState(false);
  const [password, setPassword] = useState("");
  const [plan, setPlan] = useState<VaultSpend | null>(null);
  const [done, setDone] = useState<VaultSpend | null>(null);
  const [sheet, setSheet] = useState<SheetReply | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  // The sheet of a vault found while the wallet was locked needs the owner's key once.
  const [sheetPassword, setSheetPassword] = useState(false);
  const spacing = info.block_seconds;
  const claim = claimText(v, spacing, undefined, info.catching_up);
  const claimableNow = claimableNowText(v, info);
  const funding = fundingHint(v, info);
  const watchOnly = info.wallet_kind === "watchonly";
  const ownersRecoveryVault = v.role === "owner" && v.kind === "recovery";

  // Plans `a` for the vault as `of` has it, and answers with what stands in the way, which is shown, or null.
  const planned = async (a: VaultAction, allow = allowHighFee, of: Vault = v): Promise<string | null> => {
    setPlan(null);
    setError(null);
    const rate = typedFeeRate(feeRate);
    let problem: string | null = null;
    if (rate === null) {
      problem = t("savings.the_fee_rate_is_a_whole");
    } else {
      setBusy(true);
      try {
        setPlan(await vaults.planSpend(of, a, { address, feeRate: rate, allowHighFee: allow }));
      } catch (e) {
        const tooHigh = e instanceof ApiError && e.reason === "fee_too_high";
        if (tooHigh) setHighFee(true);
        // What waits sets the price: a lower fee would not take its place.
        problem = tooHigh && spendWaits(of) ? t("vaults.replace_costs_more") : errorText(e);
      } finally {
        setBusy(false);
      }
    }
    setError(problem);
    return problem;
  };
  // The vault as the wallet has it now: a payment out of it may have come in since the page asked last.
  const asItIsNow = async (): Promise<Vault> => {
    const now = await client.fetchQuery({ queryKey: INFO_KEY, queryFn: vaults.info, staleTime: 0 }).catch(() => undefined);
    return now?.vaults.find((x) => x.id === v.id) ?? v;
  };
  const choose = async (a: VaultAction) => {
    setAction(a);
    setDone(null);
    await planned(a);
  };
  const run = async (e: FormEvent) => {
    e.preventDefault();
    if (plan === null) return;
    setError(null);
    setBusy(true);
    try {
      const send = () => vaults.spendPlanned(plan, allowHighFee);
      const sent = watchOnly ? await send() : await unlocked(locked, password, send);
      setDone(sent);
      setPlan(null);
      setFeeRate("");
      setHighFee(false);
      setAllowHighFee(false);
      announce(sent.complete ? t("vaults.sent") : t("vaults.ready_to_sign"));
    } catch (err) {
      // What it takes and costs now is shown, to be confirmed anew, with why nothing was sent.
      const again = planIsStale(err) && action !== null ? await planned(action, allowHighFee, await asItIsNow()) : null;
      setError(again === null ? errorText(err) : `${errorText(err)} ${again}`);
    } finally {
      setPassword("");
      setBusy(false);
      await Promise.all(["vaults", "info", "history", "coins"].map((k) => client.invalidateQueries({ queryKey: [k] })));
    }
  };
  const showSheet = async () => {
    setError(null);
    try {
      setSheet(await unlocked(sheetPassword && locked, password, () => vaults.sheet(v.id)));
      setSheetPassword(false);
    } catch (e) {
      if (e instanceof ApiError && e.reason === "wallet_locked" && !sheetPassword) setSheetPassword(true);
      else setError(errorText(e));
    } finally {
      setPassword("");
    }
  };

  return (
    <Card title={v.label !== "" ? v.label : kindLabel(v.kind)}>
      <div className="stack-s">
        <Ledger
          rows={[
            { label: t("vaults.kind"), value: <span className="ledger-text">{kindLabel(v.kind)}</span> },
            { label: t("vaults.this_wallet"), value: <span className="ledger-text">{roleLabel(v.role)}</span> },
            { label: t("vaults.state"), value: <span className="ledger-text">{vaultStateText(v)}</span> },
            { label: t("vaults.terms"), value: <span className="ledger-text">{termsText(v, spacing, undefined, info.catching_up)}</span> },
            { label: uncertainText(info) === null ? t("vaults.in_the_vault") : t("vaults.in_the_vault_checking"), value: <Amount units={v.total_units} mode="ledger" /> },
            ...(v.pending_units > 0 ? [{ label: t("savings.pending"), value: <Amount units={v.pending_units} mode="ledger" /> }] : []),
            ...(claimedInPart(v) > 0 ? [{ label: t("vaults.taken_with_the_recovery_key"), value: <Amount units={v.claimed_units} mode="ledger" /> }] : []),
            ...(v.address && v.funded ? [{ label: t("vaults.address"), value: <Hash value={v.address} keep={12} copy /> }] : []),
          ]}
        />
        {funding && <p className="hint">{funding}</p>}
        {ownersRecoveryVault && v.coin_count > 0 && <p className="hint">{t("vaults.renew_this_often")}</p>}
        {claim && <p className="hint">{claim}</p>}
        {v.role !== "recovery" && v.claim_pending && (
          <p className="notice notice-warn" role="alert">
            {claimWaitsText(info)}
          </p>
        )}
        {ownersRecoveryVault && claimableNow && (
          <p className="notice notice-warn" role="status">
            {claimableNow}
          </p>
        )}
        {ownersRecoveryVault && !v.claim_pending && spendWaits(v) && (
          <p className="notice notice-warn" role="status">
            {spendWaitsText(info)}
          </p>
        )}
        {ownersRecoveryVault && !v.sheet_available && v.coin_count > 0 && (
          <p className="notice notice-warn" role="status">
            {t("vaults.sheet_missing")}
          </p>
        )}
        <div className="actions">
          {actionsFor(v).map((a) => (
            <button key={a} type="button" className="button-secondary" disabled={busy} onClick={() => void choose(a)}>
              {actionLabel(a)}
            </button>
          ))}
          {v.sheet_available && (
            <button type="button" className="button-quiet" disabled={sheetPassword && !password} onClick={() => void showSheet()}>
              {t("vaults.recovery_sheet")}
            </button>
          )}
        </div>
        {sheetPassword && <PasswordField id={`${id}-spw`} value={password} onChange={setPassword} />}
        {action !== null && !done && (
          <SpendForm
            action={action}
            plan={plan}
            address={address}
            feeRate={feeRate}
            highFee={highFee}
            allowHighFee={allowHighFee}
            locked={locked && !watchOnly}
            watchOnly={watchOnly}
            busy={busy}
            password={password}
            onAddress={(a) => {
              setAddress(a);
              setPlan(null);
            }}
            onFeeRate={(r) => {
              setFeeRate(r);
              setPlan(null);
            }}
            onAllowHighFee={(allow) => {
              setAllowHighFee(allow);
              void planned(action, allow);
            }}
            onPassword={setPassword}
            onPlan={() => void planned(action)}
            onCancel={() => setAction(null)}
            onSubmit={(e) => void run(e)}
          />
        )}
        {done && (
          <div className="notice notice-ok" role="status">
            {done.txid ? (
              <SentLine txid={done.txid} sent={t("vaults.sent")} />
            ) : (
              <>
                <p>{t("vaults.sign_this_transaction_in_the_wallet")}</p>
                {done.pslt && <Hash value={done.pslt} keep={16} copy />}
              </>
            )}
            <SpendNotes spend={done} />
          </div>
        )}
        {sheet && <SheetView sheet={sheet} address={v.funded} />}
        <ErrorLine error={error} />
      </div>
    </Card>
  );
}

/**
 * What is checked before a vault is made: the amount, the fee and the terms as they will be sent, the warning about the
 * terms and the notice about vault keys, each with a box of its own, and the password of a locked wallet. The button
 * waits for all of them.
 */
export function VaultReview(p: {
  plan: VaultPlan;
  request: VaultRequest;
  /** Seconds a block takes, for the approximate times. */
  spacing: number;
  locked: boolean;
  busy: boolean;
  understood: boolean;
  noticed: boolean;
  password: string;
  onUnderstood: (v: boolean) => void;
  onNoticed: (v: boolean) => void;
  onPassword: (v: string) => void;
  onSubmit: (e: FormEvent) => void;
}) {
  const id = useId();
  const confirmed = p.understood && (p.noticed || noticeOf(p.plan) === null);
  const shortWait = shortWaitText(p.request.delay_blocks, p.spacing);
  return (
    <form className="form" noValidate onSubmit={p.onSubmit} aria-label={t("vaults.new_vault")}>
      <Ledger
        rows={[
          { label: t("vaults.in_the_vault"), value: <Amount units={p.plan.amount_units} mode="ledger" /> },
          { label: t("savings.fee_ltr"), value: <Amount units={p.plan.fee_units} mode="ledger" /> },
          { label: t("vaults.terms"), value: <span className="ledger-text">{termsText({ ...p.request, tip: p.plan.tip ?? 0 }, p.spacing)}</span> },
          ...(p.plan.recovery_fingerprint ? [{ label: t("vaults.recovery_key_fingerprint"), value: <CompareCode value={p.plan.recovery_fingerprint} /> }] : []),
        ]}
      />
      <div className="notice notice-warn" role="status">
        <p>{p.request.kind === "locked" ? t("vaults.warning_locked") : t("vaults.warning_recovery")}</p>
        {p.request.kind === "recovery" && <p>{t("vaults.renew_this_often")}</p>}
      </div>
      {shortWait && (
        <p className="notice notice-warn" role="status">
          {shortWait}
        </p>
      )}
      <label className="check">
        <input type="checkbox" checked={p.understood} onChange={(e) => p.onUnderstood(e.target.checked)} /> {t("vaults.i_understand")}
      </label>
      <NoticeToConfirm from={p.plan} confirmed={p.noticed} onConfirm={p.onNoticed} />
      {p.locked && <PasswordField id={`${id}-pw`} value={p.password} onChange={p.onPassword} />}
      <div className="actions">
        <button type="submit" className="key-tag" disabled={p.busy || !confirmed || (p.locked && !p.password)}>
          {p.busy ? t("savings.sending") : t("vaults.make_the_vault")}
        </button>
      </div>
    </form>
  );
}

const EMPTY_FORM: VaultForm = { kind: "locked", amount: "", unlockBy: "date", date: "", height: "", delay: "", recoveryKey: "", feeRate: "", label: "" };

/** Why the amounts and states of the vaults are not certain yet ([`uncertainText`]); nothing when they are. */
export function UncertainNotice({ info }: { info: VaultInfo }) {
  const why = uncertainText(info);
  return why === null ? null : (
    <p className="notice notice-warn" role="status">
      {why}
    </p>
  );
}

/**
 * Make a vault: the terms, a dry run with the fee, a plain warning, then the funding. A recovery vault's sheet must be
 * saved or printed before anything else on the page can be done (`onSheetPending`). While the wallet is behind the chain it
 * offers no form: a date becomes a height counted from the chain's tip.
 */
export function CreateVault({ info, locked, onSheetPending }: { info: VaultInfo; locked: boolean; onSheetPending: (pending: boolean) => void }) {
  const id = useId();
  const client = useQueryClient();
  const announce = useAnnounce();
  const [form, setForm] = useState<VaultForm>(EMPTY_FORM);
  const [plan, setPlan] = useState<{ plan: VaultPlan; request: VaultRequest; id: string } | null>(null);
  const [understood, setUnderstood] = useState(false);
  const [noticed, setNoticed] = useState(false);
  const [password, setPassword] = useState("");
  const [made, setMade] = useState<{ txid: string; sheet?: SheetReply } | null>(null);
  const [sheetKept, setSheetKept] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const tip = info.tip ?? 0;
  const pending = !sheetKept && made?.sheet !== undefined;
  useEffect(() => {
    onSheetPending(pending);
    if (!pending) return;
    // Leaving the page before the sheet is kept is asked about.
    const stay = (e: BeforeUnloadEvent) => e.preventDefault();
    window.addEventListener("beforeunload", stay);
    return () => window.removeEventListener("beforeunload", stay);
  }, [pending, onSheetPending]);
  const spacing = info.block_seconds;
  const set = <K extends keyof VaultForm>(k: K) => (value: VaultForm[K]) => {
    setForm((f) => ({ ...f, [k]: value }));
    setPlan(null);
    setUnderstood(false);
    setNoticed(false);
  };
  const asked = vaultRequest(form, tip, spacing, info.max_delay_blocks);

  const dryRun = async (e: FormEvent) => {
    e.preventDefault();
    setError(null);
    setMade(null);
    if ("error" in asked) {
      setError(asked.error);
      return;
    }
    setBusy(true);
    try {
      setPlan({ plan: await vaults.plan(asked.request), request: asked.request, id: newRequestId() });
    } catch (err) {
      setError(errorText(err));
    } finally {
      setBusy(false);
    }
  };
  const create = async (e: FormEvent) => {
    e.preventDefault();
    if (plan === null) return;
    setError(null);
    setBusy(true);
    try {
      const r = await unlocked(locked, password, () => vaults.createPlanned(plan.request, plan.plan, plan.id));
      setSheetKept(r.sheet === undefined);
      setMade({ txid: r.txid, sheet: r.sheet });
      setPlan(null);
      setForm(EMPTY_FORM);
      announce(t("vaults.vault_made"));
    } catch (err) {
      // The vault is in the list now: nothing here is left to be sent again.
      if (err instanceof ApiError && err.reason === "vault_funding_unknown") {
        setPlan(null);
        setForm(EMPTY_FORM);
      }
      setError(errorText(err));
    } finally {
      setPassword("");
      setUnderstood(false);
      setNoticed(false);
      setBusy(false);
      await Promise.all(["vaults", "info", "history", "coins"].map((k) => client.invalidateQueries({ queryKey: [k] })));
    }
  };

  // The terms in words as they are typed, whatever else the form still lacks.
  const { height, delay } = termsOf(form, tip, spacing, info.max_delay_blocks);
  return (
    <Section title={t("vaults.new_vault")} note={t("vaults.a_vault_is_found_again_from")}>
      {!pending && info.catching_up && <p className="hint">{t("err.wallet_not_synced")}</p>}
      {!pending && !info.catching_up && (
        <form className="form" onSubmit={(e) => void dryRun(e)} noValidate>
          <Field id={`${id}-kind`} label={t("vaults.kind")}>
            {(p) => (
              <select {...p} value={form.kind} onChange={(e) => set("kind")(e.target.value as VaultForm["kind"])}>
                <option value="locked">{t("vaults.kind_locked")}</option>
                <option value="recovery">{t("vaults.kind_recovery")}</option>
              </select>
            )}
          </Field>
          <p className="hint">{form.kind === "locked" ? t("vaults.locked_explained") : t("vaults.recovery_explained")}</p>
          <Field id={`${id}-amount`} label={t("vaults.amount_ltr")}>
            {(p) => <input {...p} inputMode="decimal" value={form.amount} onChange={(e) => set("amount")(e.target.value)} />}
          </Field>
          {form.kind === "locked" ? (
            <>
              <Field id={`${id}-by`} label={t("vaults.unlock")}>
                {(p) => (
                  <select {...p} value={form.unlockBy} onChange={(e) => set("unlockBy")(e.target.value as VaultForm["unlockBy"])}>
                    <option value="date">{t("vaults.on_a_date")}</option>
                    <option value="height">{t("vaults.at_a_block_height")}</option>
                  </select>
                )}
              </Field>
              {form.unlockBy === "date" ? (
                <Field id={`${id}-date`} label={t("vaults.unlock_date")} hint={t("vaults.the_date_becomes_a_block_height")}>
                  {(p) => <input {...p} type="date" value={form.date} onChange={(e) => set("date")(e.target.value)} />}
                </Field>
              ) : (
                <Field id={`${id}-height`} label={t("vaults.unlock_height")} hint={t("vaults.the_chain_is_at_block", { tip: formatNumber(tip) })}>
                  {(p) => <input {...p} inputMode="numeric" value={form.height} onChange={(e) => set("height")(e.target.value)} />}
                </Field>
              )}
              {height !== undefined && (
                <p className="hint" role="status">
                  {t("vaults.locked_until_block", { height: formatNumber(height), date: approxDate(height, tip, spacing) })}
                </p>
              )}
            </>
          ) : (
            <>
              <Field id={`${id}-delay`} label={t("vaults.blocks_without_movement")} hint={t("vaults.at_most_blocks", { max: formatNumber(info.max_delay_blocks), time: approxTime(info.max_delay_blocks, spacing) })}>
                {(p) => <input {...p} inputMode="numeric" value={form.delay} onChange={(e) => set("delay")(e.target.value)} />}
              </Field>
              {delay !== undefined && (
                <div className="hint" role="status">
                  <p>{t("vaults.recovery_after_blocks", { blocks: formatNumber(delay), time: approxTime(delay, spacing) })}</p>
                  <p>{t("vaults.renew_this_often")}</p>
                </div>
              )}
              <Field id={`${id}-key`} label={t("vaults.recovery_key")} hint={t("vaults.the_recovery_keys_holder_finds_it")}>
                {(p) => <textarea {...p} rows={3} spellCheck={false} value={form.recoveryKey} onChange={(e) => set("recoveryKey")(e.target.value)} />}
              </Field>
            </>
          )}
          <Field id={`${id}-label`} label={t("vaults.name_optional")}>
            {(p) => <input {...p} value={form.label} onChange={(e) => set("label")(e.target.value)} />}
          </Field>
          <Field id={`${id}-rate`} label={t("savings.fee_rate_units_per_vbyte")} hint={t("savings.leave_empty_for_the_node_s")}>
            {(p) => <input {...p} inputMode="numeric" value={form.feeRate} onChange={(e) => set("feeRate")(e.target.value)} />}
          </Field>
          <div className="actions">
            <button type="submit" className="button-secondary" disabled={busy}>
              {busy && !plan ? t("savings.planning") : t("vaults.check_dry_run")}
            </button>
          </div>
        </form>
      )}
      {plan && !pending && !info.catching_up && (
        <VaultReview
          plan={plan.plan}
          request={plan.request}
          spacing={spacing}
          locked={locked}
          busy={busy}
          understood={understood}
          noticed={noticed}
          password={password}
          onUnderstood={setUnderstood}
          onNoticed={setNoticed}
          onPassword={setPassword}
          onSubmit={(e) => void create(e)}
        />
      )}
      {made && (
        <div className="notice notice-ok stack-s" role="status">
          <SentLine txid={made.txid} sent={t("vaults.vault_made")} />
          {made.sheet && (
            <>
              <p>
                <strong>{pending ? t("vaults.keep_the_sheet_first") : t("vaults.save_or_print_the_sheet_now")}</strong>
              </p>
              <SheetView sheet={made.sheet} onKept={() => setSheetKept(true)} />
            </>
          )}
        </div>
      )}
      <ErrorLine error={error} />
    </Section>
  );
}

/** This wallet's recovery key, for the owner of a vault this wallet may claim, once the notice about vault keys is confirmed. */
export function MyRecoveryKey({ info, locked }: { info: VaultNotice; locked: boolean }) {
  const id = useId();
  const [key, setKey] = useState<RecoveryKey | null>(null);
  const [noticed, setNoticed] = useState(false);
  const confirmed = noticed || noticeOf(info) === null;
  const [password, setPassword] = useState("");
  const [error, setError] = useState<string | null>(null);
  const load = async (fresh: boolean) => {
    setError(null);
    try {
      setKey(await unlocked(locked, password, () => vaults.recoveryKey(fresh)));
    } catch (e) {
      setError(errorText(e));
    } finally {
      setPassword("");
    }
  };
  return (
    <Section title={t("vaults.your_recovery_key")} note={t("vaults.give_this_key_to_the_owner")}>
      {key ? (
        <Ledger
          rows={[
            { label: t("vaults.recovery_key"), value: <Hash value={key.key} keep={16} copy /> },
            { label: t("vaults.recovery_key_fingerprint"), value: <CompareCode value={key.fingerprint} /> },
            { label: t("savings.key_path"), value: <code>{key.path}</code> },
          ]}
        />
      ) : (
        <NoticeToConfirm from={info} confirmed={noticed} onConfirm={setNoticed} />
      )}
      {locked && <PasswordField id={`${id}-pw`} value={password} onChange={setPassword} />}
      <div className="actions">
        <button type="button" className="button-secondary" disabled={!confirmed || (locked && !password)} onClick={() => void load(false)}>
          {t("vaults.show_my_recovery_key")}
        </button>
        {key && (
          <button type="button" className="button-quiet" disabled={locked && !password} onClick={() => void load(true)}>
            {t("vaults.new_key")}
          </button>
        )}
      </div>
      <ErrorLine error={error} />
    </Section>
  );
}

/** How far back the wallet reads for a sheet, in words. */
function readsAgain(r: { from: number; blocks: number }): string {
  return t("vaults.sheet_reads_again", { from: formatNumber(r.from), blocks: formatNumber(r.blocks) });
}

/**
 * Take a vault in from its recovery sheet: as the recovery key's holder, the owner after a restore, or a watch-only wallet.
 * A sheet that makes the wallet read many blocks again is asked about first, with the block it starts from.
 */
export function ImportSheet({ locked, watchOnly }: { locked: boolean; watchOnly: boolean }) {
  const id = useId();
  const client = useQueryClient();
  const [text, setText] = useState("");
  const [password, setPassword] = useState("");
  const [result, setResult] = useState<{ vault: Vault; reads: { from: number; blocks: number } | null; shortOf: string | null } | null>(null);
  // What the sheet asks for, until it is agreed to.
  const [far, setFar] = useState<{ from: number; blocks: number } | null>(null);
  const [agreed, setAgreed] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const sheet = (s: string) => {
    setText(s);
    setFar(null);
    setAgreed(false);
  };
  const file = async (f: File | undefined) => {
    if (f) sheet(await f.text());
  };
  const submit = async (e: FormEvent) => {
    e.preventDefault();
    setError(null);
    setResult(null);
    setBusy(true);
    try {
      const plan = await vaults.planImport(text);
      const reads = plan.rescan_from === null ? null : { from: plan.rescan_from, blocks: plan.rescan_blocks };
      const confirmed = agreed && far !== null ? far.from : undefined;
      if (plan.confirm && reads !== null && (confirmed === undefined || reads.from < confirmed)) {
        setFar(reads);
        setAgreed(false);
        return;
      }
      try {
        const r = await unlocked(locked && !watchOnly, password, () => vaults.importSheet(text, confirmed));
        setResult({ vault: r.vault, reads: r.rescan_from === null ? null : reads, shortOf: plan.short_checksum ? plan.checksum : null });
        sheet("");
      } finally {
        setPassword("");
      }
    } catch (err) {
      setError(errorText(err));
    } finally {
      setBusy(false);
      await client.invalidateQueries({ queryKey: INFO_KEY });
    }
  };
  return (
    <Section title={t("vaults.import_a_recovery_sheet")} note={t("vaults.the_wallet_looks_for_the_vaults")}>
      <form className="form" noValidate onSubmit={(e) => void submit(e)}>
        <Field id={`${id}-file`} label={t("vaults.sheet_file")}>
          {(p) => <input {...p} type="file" accept="application/json,.json" onChange={(e) => void file(e.target.files?.[0])} />}
        </Field>
        <Field id={`${id}-text`} label={t("vaults.or_paste_the_sheet")}>
          {(p) => <textarea {...p} rows={5} spellCheck={false} value={text} onChange={(e) => sheet(e.target.value)} />}
        </Field>
        {far && (
          <>
            <div className="notice notice-warn" role="alert">
              <p>
                {readsAgain(far)} {t("vaults.sheet_reads_far")}
              </p>
            </div>
            <label className="check">
              <input type="checkbox" checked={agreed} onChange={(e) => setAgreed(e.target.checked)} /> {t("vaults.read_these_blocks_again")}
            </label>
          </>
        )}
        {locked && !watchOnly && <PasswordField id={`${id}-pw`} value={password} onChange={setPassword} />}
        <div className="actions">
          <button type="submit" className="button-secondary" disabled={busy || text.trim() === "" || (far !== null && !agreed) || (locked && !watchOnly && !password)}>
            {t("vaults.import")}
          </button>
        </div>
      </form>
      {result && (
        <p className="notice notice-ok" role="status">
          {t("vaults.imported_as", { role: roleLabel(result.vault.role) })} {result.reads && readsAgain(result.reads)}
        </p>
      )}
      {result && result.shortOf !== null && (
        <div className="notice notice-warn" role="status">
          <p>{t("vaults.sheet_has_a_short_code")}</p>
          <CompareCode value={result.shortOf} />
        </div>
      )}
      <ErrorLine error={error} />
    </Section>
  );
}

/** Why vaults are refused here, in the reader's language. */
function refusalText(info: VaultInfo): string {
  if (info.reason_code !== null && isReason(info.reason_code)) return t(reasonKey(info.reason_code));
  return info.reason ?? "";
}

export function VaultsPage() {
  usePageTitle(t("vaults.vaults"));
  const loaded = useLoaded();
  const info = useQuery({ queryKey: INFO_KEY, queryFn: vaults.info, refetchInterval: VAULT_POLL_MS });
  const locked = loaded?.locked ?? true;
  // While a new recovery vault's sheet is not yet saved or printed, nothing else is offered.
  const [sheetPending, setSheetPending] = useState(false);
  const page = (s: VaultInfo) =>
    !s.available ? (
      <div className="notice notice-warn" role="status">
        <p>
          <strong>{t("vaults.vaults_are_not_available_here")}</strong> {refusalText(s)}
        </p>
      </div>
    ) : (
      <div className="stack">
        <p>{t("vaults.intro")}</p>
        <UncertainNotice info={s} />
        {sheetPending ? null : s.vaults.length === 0 ? (
          <p className="hint">{t("vaults.no_vaults_yet")}</p>
        ) : (
          s.vaults.map((v) => <VaultCard key={v.id} v={v} info={s} locked={locked} />)
        )}
        {s.wallet_kind === "hd" && <CreateVault info={s} locked={locked} onSheetPending={setSheetPending} />}
        {s.wallet_kind === "hd" && !sheetPending && <MyRecoveryKey info={s} locked={locked} />}
        {!sheetPending && <ImportSheet locked={locked} watchOnly={s.wallet_kind === "watchonly"} />}
      </div>
    );
  return (
    <>
      <div className="page-head">
        <h1>{t("vaults.vaults")}</h1>
      </div>
      {info.data === undefined ? (
        <QueryView query={info} what={t("vaults.vaults_lower")}>
          {page}
        </QueryView>
      ) : (
        // What was shown stays when a later answer fails: a new vault's sheet may still have to be saved.
        <>
          <ErrorLine error={info.isError ? errorText(info.error) : null} />
          {page(info.data)}
        </>
      )}
    </>
  );
}
