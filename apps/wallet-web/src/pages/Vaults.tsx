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
  claimText,
  kindLabel,
  type RecoveryKey,
  roleLabel,
  saveFile,
  type SheetReply,
  spendNotes,
  stateLabel,
  termsText,
  type Vault,
  VAULT_INFO_KEY,
  type VaultAction,
  type VaultForm,
  type VaultInfo,
  type VaultPlan,
  type VaultRequest,
  vaultRequest,
  vaults,
  type VaultSpend,
  termsOf,
} from "../vaults";
import { useLoaded } from "../wallet";
import { errorText, QueryView, Section } from "./common";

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

/** A recovery sheet: what it holds, saved as a file or printed. `onKept` is told when it was saved or printed. */
function SheetView({ sheet, onKept }: { sheet: SheetReply; onKept?: () => void }) {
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
          ...(sheet.address ? [{ label: t("vaults.address"), value: <Hash value={sheet.address} full copy /> }] : []),
          ...(sheet.recovery_fingerprint ? [{ label: t("vaults.recovery_key_fingerprint"), value: <code>{sheet.recovery_fingerprint}</code> }] : []),
          { label: t("vaults.checksum"), value: <code>{sheet.checksum}</code> },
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

/** One vault: its terms, its state and what this wallet can do with it now. */
function VaultCard({ v, info, locked }: { v: Vault; info: VaultInfo; locked: boolean }) {
  const id = useId();
  const client = useQueryClient();
  const announce = useAnnounce();
  const [action, setAction] = useState<VaultAction | null>(null);
  const [address, setAddress] = useState("");
  const [password, setPassword] = useState("");
  const [plan, setPlan] = useState<VaultSpend | null>(null);
  const [done, setDone] = useState<VaultSpend | null>(null);
  const [sheet, setSheet] = useState<SheetReply | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  // The sheet of a vault found while the wallet was locked needs the owner's key once.
  const [sheetPassword, setSheetPassword] = useState(false);
  const spacing = info.block_seconds;
  const claim = claimText(v, spacing);

  const choose = async (a: VaultAction) => {
    setAction(a);
    setPlan(null);
    setDone(null);
    setError(null);
    setBusy(true);
    try {
      setPlan(await vaults.planSpend(v.id, a, address));
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  };
  const run = async (e: FormEvent) => {
    e.preventDefault();
    if (action === null) return;
    setError(null);
    setBusy(true);
    try {
      const sent = info.wallet_kind === "watchonly" ? await vaults.spend(v.id, action, address) : await unlocked(locked, password, () => vaults.spend(v.id, action, address));
      setDone(sent);
      setPlan(null);
      announce(sent.complete ? t("vaults.sent") : t("vaults.ready_to_sign"));
    } catch (err) {
      setError(errorText(err));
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
            { label: t("vaults.state"), value: <span className="ledger-text">{stateLabel(v.state)}</span> },
            { label: t("vaults.terms"), value: <span className="ledger-text">{termsText(v, spacing)}</span> },
            { label: t("vaults.in_the_vault"), value: <Amount units={v.total_units} mode="ledger" /> },
            ...(v.pending_units > 0 ? [{ label: t("savings.pending"), value: <Amount units={v.pending_units} mode="ledger" /> }] : []),
            ...(v.address ? [{ label: t("vaults.address"), value: <Hash value={v.address} keep={12} copy /> }] : []),
          ]}
        />
        {claim && <p className="hint">{claim}</p>}
        {v.role === "owner" && v.kind === "recovery" && v.claimable_now_units > 0 && (
          <p className="notice notice-warn" role="status">
            {t("vaults.the_recovery_key_can_claim_now")}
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
          <form className="form" noValidate onSubmit={(e) => void run(e)} aria-label={actionLabel(action)}>
            {action !== "renew" && (
              <Field id={`${id}-to`} label={t("vaults.pay_to")} hint={t("vaults.leave_empty_for_a_new_address")}>
                {(p) => (
                  <input
                    {...p}
                    value={address}
                    autoComplete="off"
                    spellCheck={false}
                    onChange={(e) => {
                      setAddress(e.target.value);
                      setPlan(null);
                    }}
                    onBlur={() => void choose(action)}
                  />
                )}
              </Field>
            )}
            {action === "renew" && <p>{t("vaults.renewing_pays_the_coins_back")}</p>}
            {plan && (
              <Ledger
                rows={[
                  { label: t("vaults.coins"), value: formatNumber(plan.coins) },
                  { label: t("savings.fee_ltr"), value: <Amount units={plan.fee_units} mode="ledger" /> },
                  { label: t("vaults.arrives"), value: <Amount units={plan.amount_units} mode="ledger" /> },
                  { label: t("vaults.pay_to"), value: <Hash value={plan.destination} keep={12} /> },
                ]}
              />
            )}
            {plan && <SpendNotes spend={plan} />}
            {locked && info.wallet_kind !== "watchonly" && <PasswordField id={`${id}-pw`} value={password} onChange={setPassword} />}
            <div className="actions">
              <button type="submit" className="key-tag" disabled={busy || plan === null || (locked && info.wallet_kind !== "watchonly" && !password)}>
                {busy ? t("savings.sending") : info.wallet_kind === "watchonly" ? t("vaults.make_the_transaction_to_sign") : actionLabel(action)}
              </button>
              <button type="button" className="button-quiet" onClick={() => setAction(null)}>
                {t("vaults.cancel")}
              </button>
            </div>
          </form>
        )}
        {done && (
          <div className="notice notice-ok" role="status">
            {done.txid ? (
              <p>
                {t("vaults.sent")} <Hash value={done.txid} keep={12} />
              </p>
            ) : (
              <>
                <p>{t("vaults.sign_this_transaction_in_the_wallet")}</p>
                {done.pslt && <Hash value={done.pslt} keep={16} copy />}
              </>
            )}
            <SpendNotes spend={done} />
          </div>
        )}
        {sheet && <SheetView sheet={sheet} />}
        <ErrorLine error={error} />
      </div>
    </Card>
  );
}

const EMPTY_FORM: VaultForm = { kind: "locked", amount: "", unlockBy: "date", date: "", height: "", delay: "", recoveryKey: "", feeRate: "", label: "" };

/**
 * Make a vault: the terms, a dry run with the fee, a plain warning, then the funding. A recovery vault's sheet must be
 * saved or printed before anything else on the page can be done (`onSheetPending`).
 */
function CreateVault({ info, locked, onSheetPending }: { info: VaultInfo; locked: boolean; onSheetPending: (pending: boolean) => void }) {
  const id = useId();
  const client = useQueryClient();
  const announce = useAnnounce();
  const [form, setForm] = useState<VaultForm>(EMPTY_FORM);
  const [plan, setPlan] = useState<{ plan: VaultPlan; request: VaultRequest } | null>(null);
  const [understood, setUnderstood] = useState(false);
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
      setPlan({ plan: await vaults.plan(asked.request), request: asked.request });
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
      const r = await unlocked(locked, password, () => vaults.create(plan.request));
      setSheetKept(r.sheet === undefined);
      setMade({ txid: r.txid, sheet: r.sheet });
      setPlan(null);
      setForm(EMPTY_FORM);
      announce(t("vaults.vault_made"));
    } catch (err) {
      setError(errorText(err));
    } finally {
      setPassword("");
      setUnderstood(false);
      setBusy(false);
      await Promise.all(["vaults", "info", "history", "coins"].map((k) => client.invalidateQueries({ queryKey: [k] })));
    }
  };

  // The terms in words as they are typed, whatever else the form still lacks.
  const { height, delay } = termsOf(form, tip, spacing, info.max_delay_blocks);
  return (
    <Section title={t("vaults.new_vault")} note={t("vaults.a_vault_is_found_again_from")}>
      {!pending && (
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
                <p className="hint" role="status">
                  {t("vaults.recovery_after_blocks", { blocks: formatNumber(delay), time: approxTime(delay, spacing) })}
                </p>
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
      {plan && !pending && (
        <form className="form" noValidate onSubmit={(e) => void create(e)} aria-label={t("vaults.new_vault")}>
          <Ledger
            rows={[
              { label: t("vaults.in_the_vault"), value: <Amount units={plan.plan.amount_units} mode="ledger" /> },
              { label: t("savings.fee_ltr"), value: <Amount units={plan.plan.fee_units} mode="ledger" /> },
              ...(plan.plan.recovery_fingerprint ? [{ label: t("vaults.recovery_key_fingerprint"), value: <code>{plan.plan.recovery_fingerprint}</code> }] : []),
            ]}
          />
          <div className="notice notice-warn" role="status">
            <p>{plan.request.kind === "locked" ? t("vaults.warning_locked") : t("vaults.warning_recovery")}</p>
          </div>
          <label className="check">
            <input type="checkbox" checked={understood} onChange={(e) => setUnderstood(e.target.checked)} /> {t("vaults.i_understand")}
          </label>
          {locked && <PasswordField id={`${id}-pw`} value={password} onChange={setPassword} />}
          <div className="actions">
            <button type="submit" className="key-tag" disabled={busy || !understood || (locked && !password)}>
              {busy ? t("savings.sending") : t("vaults.make_the_vault")}
            </button>
          </div>
        </form>
      )}
      {made && (
        <div className="notice notice-ok stack-s" role="status">
          <p>
            {t("vaults.vault_made")} <Hash value={made.txid} keep={12} />
          </p>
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

/** This wallet's recovery key, for the owner of a vault this wallet may claim. */
function MyRecoveryKey({ locked }: { locked: boolean }) {
  const id = useId();
  const [key, setKey] = useState<RecoveryKey | null>(null);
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
            { label: t("vaults.recovery_key_fingerprint"), value: <code>{key.fingerprint}</code> },
            { label: t("savings.key_path"), value: <code>{key.path}</code> },
          ]}
        />
      ) : (
        locked && <PasswordField id={`${id}-pw`} value={password} onChange={setPassword} />
      )}
      <div className="actions">
        <button type="button" className="button-secondary" disabled={key === null && locked && !password} onClick={() => void load(false)}>
          {t("vaults.show_my_recovery_key")}
        </button>
        {key && (
          <button type="button" className="button-quiet" onClick={() => void load(true)}>
            {t("vaults.new_key")}
          </button>
        )}
      </div>
      <ErrorLine error={error} />
    </Section>
  );
}

/** Take a vault in from its recovery sheet: as the recovery key's holder, the owner after a restore, or a watch-only wallet. */
function ImportSheet({ locked, watchOnly }: { locked: boolean; watchOnly: boolean }) {
  const id = useId();
  const client = useQueryClient();
  const [text, setText] = useState("");
  const [password, setPassword] = useState("");
  const [result, setResult] = useState<Vault | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const file = async (f: File | undefined) => {
    if (f) setText(await f.text());
  };
  const submit = async (e: FormEvent) => {
    e.preventDefault();
    setError(null);
    setResult(null);
    setBusy(true);
    try {
      const r = await unlocked(locked && !watchOnly, password, () => vaults.importSheet(text));
      setResult(r.vault);
      setText("");
    } catch (err) {
      setError(errorText(err));
    } finally {
      setPassword("");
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
          {(p) => <textarea {...p} rows={5} spellCheck={false} value={text} onChange={(e) => setText(e.target.value)} />}
        </Field>
        {locked && !watchOnly && <PasswordField id={`${id}-pw`} value={password} onChange={setPassword} />}
        <div className="actions">
          <button type="submit" className="button-secondary" disabled={busy || text.trim() === "" || (locked && !watchOnly && !password)}>
            {t("vaults.import")}
          </button>
        </div>
      </form>
      {result && (
        <p className="notice notice-ok" role="status">
          {t("vaults.imported_as", { role: roleLabel(result.role) })}
        </p>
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
  const info = useQuery({ queryKey: INFO_KEY, queryFn: vaults.info });
  const locked = loaded?.locked ?? true;
  // While a new recovery vault's sheet is not yet saved or printed, nothing else is offered.
  const [sheetPending, setSheetPending] = useState(false);
  return (
    <>
      <div className="page-head">
        <h1>{t("vaults.vaults")}</h1>
      </div>
      <QueryView query={info} what={t("vaults.vaults_lower")}>
        {(s) =>
          !s.available ? (
            <div className="notice notice-warn" role="status">
              <p>
                <strong>{t("vaults.vaults_are_not_available_here")}</strong> {refusalText(s)}
              </p>
            </div>
          ) : (
            <div className="stack">
              <p>{t("vaults.intro")}</p>
              {sheetPending ? null : s.vaults.length === 0 ? (
                <p className="hint">{t("vaults.no_vaults_yet")}</p>
              ) : (
                s.vaults.map((v) => <VaultCard key={v.id} v={v} info={s} locked={locked} />)
              )}
              {s.wallet_kind === "hd" && <CreateVault info={s} locked={locked} onSheetPending={setSheetPending} />}
              {s.wallet_kind === "hd" && !sheetPending && <MyRecoveryKey locked={locked} />}
              {!sheetPending && <ImportSheet locked={locked} watchOnly={s.wallet_kind === "watchonly"} />}
            </div>
          )
        }
      </QueryView>
    </>
  );
}
