import { Amount, Card, Digits, Field, formatNumber, Hash, Ledger, NamePlate, NBSP, Table, useAnnounce } from "@ltr/ui-kit";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { type FormEvent, useId, useState } from "react";
import { type MigrationPlan, type SavingsInfo, type SavingsKind, wallet } from "../api";
import { usePageTitle } from "../layout";
import {
  currentPlan,
  kindLabel,
  type MigrationForm,
  migrationRequest,
  planChanged,
  planSummary,
  runRequest,
  scheduleText,
  type ShownPlan,
  skippedText,
} from "../savings";
import { useLoaded } from "../wallet";
import { AddressBlock, Block, errorText, QueryView, Section } from "./common";
import { formatUri } from "../uri";
import { t as tr } from "../i18n/t";

const TITLE = tr("savings.savings_2");

/** The lock to receive into: there is no address form for it yet, so it is shown as its parts. */
function ReceiveLock({ kinds }: { kinds: SavingsKind[] }) {
  const id = useId();
  const client = useQueryClient();
  const [kind, setKind] = useState<SavingsKind>("hybrid");
  const [error, setError] = useState<string | null>(null);
  const lock = useQuery({ queryKey: ["savings", "lock", kind], queryFn: () => wallet.savingsLock(kind) });
  const fresh = async () => {
    setError(null);
    try {
      client.setQueryData(["savings", "lock", kind], await wallet.savingsLock(kind, true));
      await client.invalidateQueries({ queryKey: ["savings", "info"] });
    } catch (e) {
      setError(errorText(e));
    }
  };
  return (
    <Section title={tr("savings.receive_into_savings")} note={tr("savings.the_same_lock_is_shown_until")}>
      <p>{tr("savings.this_kind_of_lock_has_no")}</p>
      <Field id={`${id}-kind`} label={tr("savings.kind_of_lock")}>
        {(p) => (
          <select {...p} value={kind} onChange={(e) => setKind(e.target.value as SavingsKind)}>
            {kinds.map((k) => (
              <option key={k} value={k}>
                {kindLabel(k)}
              </option>
            ))}
          </select>
        )}
      </Field>
      <QueryView query={lock} what={tr("savings.savings_lock")}>
        {(l) => (
          <>
            {l.address && (
              <AddressBlock
                address={l.address}
                uri={formatUri({ address: l.address })}
                qrLabel={tr("savings.qr_code_of_the_savings_address", { address: l.address })}
                linkLabel={tr("receive.payment_link")}
                copyLink={tr("receive.copy_the_payment_link")}
              />
            )}
            <Ledger
              rows={[
                { label: tr("savings.kind"), value: <span className="ledger-text">{tr("savings.kind_version", { kind: kindLabel(l.kind), version: l.version })}</span> },
                { label: tr("savings.program"), value: <Hash value={l.program} full /> },
                { label: tr("savings.lock_encoding"), value: <Hash value={l.lock} full copy /> },
                { label: tr("savings.key_path"), value: <code>{l.path}</code> },
                ...(l.ml_path ? [{ label: tr("savings.ml_dsa_key_path"), value: <code>{l.ml_path}</code> }] : []),
              ]}
            />
            <div className="actions">
              <button type="button" className="button-quiet" onClick={() => void fresh()}>
                {tr("savings.new_lock")}
              </button>
            </div>
          </>
        )}
      </QueryView>
      {error && (
        <p className="field-error" role="alert">
          {error}
        </p>
      )}
    </Section>
  );
}

function PlanTable({ plan }: { plan: MigrationPlan }) {
  return (
    <Table
      moreLabel={tr("common.more_columns")}
      caption={tr("savings.batches")}
      reflow={false}
      rows={plan.batches.map((b, i) => ({ ...b, n: i + 1 }))}
      rowKey={(b) => String(b.n)}
      columns={[
        { header: tr("savings.batch_2"), rowHeader: true, cell: (b) => b.n },
        { header: tr("savings.coins"), align: "end", cell: (b) => <Digits value={b.count} /> },
        { header: tr("savings.size"), align: "end", hideNarrow: true, cell: (b) => `${formatNumber(b.vsize)}${NBSP}vB` },
        { header: tr("savings.fee_ltr"), align: "end", hideNarrow: true, cell: (b) => <Amount units={b.fee_units} mode="ledger" ticker={false} /> },
        { header: tr("savings.arrives_ltr"), align: "end", cell: (b) => <Amount units={b.output_units} mode="ledger" ticker={false} /> },
        {
          header: tr("savings.when"),
          cell: (b) =>
            b.over_cap ? tr("savings.above_the_fee_cap_over_cap", { over_cap: b.over_cap }) : b.due ? "now" : tr("savings.from_block_v0", { v0: formatNumber(b.not_before) }),
        },
      ]}
    />
  );
}

/** Plan (a dry run, the default) and run a migration of every coin to the recommended lock. */
function Migrate({ info, locked, tip }: { info: SavingsInfo; locked: boolean; tip: number | null }) {
  const id = useId();
  const client = useQueryClient();
  const announce = useAnnounce();
  const [feeRate, setFeeRate] = useState("");
  const [batches, setBatches] = useState("1");
  const [spacing, setSpacing] = useState("0");
  const [password, setPassword] = useState("");
  const [shown, setShown] = useState<ShownPlan | null>(null);
  const [result, setResult] = useState<MigrationPlan | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const fields: MigrationForm = { feeRate, batches, spacing };
  const form = migrationRequest(fields);
  // The plan is shown, and can be run, only for the form it was made from: a change to any field puts
  // it away, and so a run always sends the plan on the screen.
  const plan = currentPlan(shown, fields);
  const edit = (set: (v: string) => void) => (v: string) => {
    set(v);
    setShown(null);
  };
  const refresh = () =>
    Promise.all(["savings", "info", "coins", "history"].map((k) => client.invalidateQueries({ queryKey: [k] })));

  const dryRun = async (e: FormEvent) => {
    e.preventDefault();
    setError(null);
    setResult(null);
    setShown(null);
    if ("error" in form) {
      setError(form.error);
      return;
    }
    setBusy(true);
    const asked = form.request;
    try {
      setShown({ plan: await wallet.planMigration(asked), asked, form: fields });
    } catch (err) {
      setShown(null);
      setError(errorText(err));
    } finally {
      setBusy(false);
    }
  };
  const run = async () => {
    if (shown === null || plan === null) return;
    setError(null);
    setBusy(true);
    // A locked wallet is unlocked for this run only, and locked again.
    const unlockHere = locked;
    try {
      if (unlockHere) await wallet.unlock(password, 60);
      const done = await wallet.runMigration(runRequest(shown));
      setResult(done);
      setShown(null);
      announce(tr("savings.migration_v0_sent", { v0: done.sent?.length ?? 0 }));
    } catch (err) {
      // The coins changed since the dry run: nothing was sent, and the plan shown is out of date.
      if (planChanged(err)) {
        setShown(null);
        setError(tr("savings.the_coins_changed_since_this_plan"));
      } else setError(errorText(err));
    } finally {
      if (unlockHere) await wallet.lock().catch(() => undefined);
      setPassword("");
      setBusy(false);
      await refresh();
    }
  };
  const cancel = async () => {
    setError(null);
    try {
      await wallet.cancelMigration();
      await refresh();
    } catch (err) {
      setError(errorText(err));
    }
  };

  const target = info.recommended ?? "hybrid";
  return (
    <Card title={tr("savings.move_coins_into_savings")}>
      <div className="migrate-main stack-s">
      <p>
        {tr("savings.moves_every_spendable_coin_of_this")}{kindLabel(target)}{tr("savings.locks_of_its_own_in_one")}
      </p>
      {info.migration && (
        <div className="notice" role="status">
          <p>{scheduleText(info.migration, tip)}</p>
          <div className="actions">
            <button type="button" className="button-quiet" onClick={() => void cancel()}>
              {tr("savings.cancel_the_migration")}
            </button>
          </div>
        </div>
      )}
      <form className="form" onSubmit={(e) => void dryRun(e)} noValidate>
        <Field id={`${id}-rate`} label={tr("savings.fee_rate_units_per_vbyte")} hint={tr("savings.leave_empty_for_the_node_s")}>
          {(p) => <input {...p} inputMode="numeric" value={feeRate} onChange={(e) => edit(setFeeRate)(e.target.value)} />}
        </Field>
        <Field id={`${id}-batches`} label={tr("savings.batches")} hint={tr("savings.1_sends_everything_at_once")}>
          {(p) => <input {...p} inputMode="numeric" value={batches} onChange={(e) => edit(setBatches)(e.target.value)} />}
        </Field>
        <Field id={`${id}-spacing`} label={tr("savings.blocks_between_batches")} hint={tr("savings.0_every_batch_now")}>
          {(p) => <input {...p} inputMode="numeric" value={spacing} onChange={(e) => edit(setSpacing)(e.target.value)} />}
        </Field>
        <div className="actions">
          <button type="submit" className="button-secondary" disabled={busy}>
            {busy && !plan ? tr("savings.planning") : tr("savings.show_the_plan_dry_run")}
          </button>
        </div>
      </form>
      {error && (
        <p className="field-error" role="alert">
          {error}
        </p>
      )}
      </div>
      {plan && (
        <div className="stack" role="status" aria-label={tr("savings.migration_plan")}>
          <p>
            <strong>{tr("savings.plan")}</strong> {planSummary(plan)}
          </p>
          {plan.batches.length > 0 && <PlanTable plan={plan} />}
          {skippedText(plan).map((t) => (
            <p className="hint" key={t}>
              {t}
            </p>
          ))}
          {plan.batches.length > 0 && plan.privacy && <p className="notice">{plan.privacy}</p>}
          {plan.due_now > 0 && (
            <form
              className="form"
              noValidate
              onSubmit={(e) => {
                e.preventDefault();
                void run();
              }}
            >
              {locked && (
                <Field
                  id={`${id}-pw`}
                  label={tr("savings.wallet_password")}
                  hint={tr("savings.the_wallet_is_unlocked_to_sign")}
                >
                  {(p) => (
                    <input
                      {...p}
                      type="password"
                      autoComplete="current-password"
                      value={password}
                      onChange={(e) => setPassword(e.target.value)}
                    />
                  )}
                </Field>
              )}
              <div className="actions">
                <button type="submit" className="key-tag" disabled={busy || (locked && !password)}>
                  {busy ? tr("savings.sending") : tr("savings.move_now_due_now_v1", { due_now: plan.due_now, v1: plan.due_now === 1 ? tr("savings.batch") : tr("savings.batches_2") })}
                </button>
              </div>
            </form>
          )}
        </div>
      )}
      {result && (
        <div className="notice notice-ok" role="status">
          <p>
            {tr("savings.sent")}{result.sent?.length ?? 0} {result.sent?.length === 1 ? tr("savings.batch") : tr("savings.batches_2")}:{" "}
            <Amount units={result.batches.slice(0, result.due_now).reduce((n, b) => n + b.output_units, 0)} />{tr("savings.on_its_way_to_savings")}
          </p>
          <ul className="plain">
            {(result.sent ?? []).map((txid) => (
              <li key={txid}>
                <Hash value={txid} keep={12} />
              </li>
            ))}
          </ul>
          {result.schedule && <p>{scheduleText(result.schedule, result.tip)}</p>}
        </div>
      )}
    </Card>
  );
}

export function SavingsPage() {
  usePageTitle(tr("savings.savings_2"));
  const loaded = useLoaded();
  const info = useQuery({ queryKey: ["savings", "info"], queryFn: wallet.savingsInfo });
  return (
    <>
      <div className="page-head">
        <h1>{TITLE}</h1>
      </div>
      <QueryView query={info} what={tr("savings.savings")}>
        {(s) =>
          !s.available ? (
            <div className="notice notice-warn" role="status">
              <p>
                <strong>{tr("savings.savings_are_not_available_here")}</strong>{" "}
                {loaded?.kind === "watchonly" ? tr("savings.a_watch_only_wallet_has_no") : tr("savings.they_are_not_active_on_this")}
              </p>
            </div>
          ) : (
            <div className="stack">
              {/* The savings balance is this view's key figure, on its name plate; the balances as a ledger
                  beside it, as on the overview. */}
              <div className="overview-top">
                <div className="balance">
                  <NamePlate
                    label={tr("savings.available")}
                    units={s.balances.confirmed_units}
                    source={tr("savings.savings_coins_are_kept_apart_the")}
                  />
                </div>
                <section className="balances" aria-labelledby="savings-balances">
                  <h2 className="context-label" id="savings-balances">
                    {tr("savings.savings_balances")}
                  </h2>
                  <Ledger
                    rows={[
                      { label: tr("savings.available"), value: <Amount units={s.balances.confirmed_units} mode="ledger" /> },
                      { label: tr("savings.pending"), value: <Amount units={s.balances.unconfirmed_units} mode="ledger" /> },
                      { label: tr("savings.maturing"), value: <Amount units={s.balances.immature_units} mode="ledger" /> },
                    ]}
                    total={{ label: tr("savings.total"), value: <Amount units={s.balances.total_units} mode="ledger" /> }}
                  />
                </section>
              </div>
              <ReceiveLock kinds={s.kinds} />
              <Migrate info={s} locked={loaded?.locked ?? true} tip={loaded?.synced_height ?? null} />
              {s.locks.length > 0 && (
                <Block id="savings-locks" title={tr("savings.savings_locks_used")}>
                  <Table
                    moreLabel={tr("common.more_columns")}
                    caption={tr("savings.savings_locks_this_wallet_has_handed")}
                    captionHidden
                    reflow={false}
                    rows={s.locks}
                    rowKey={(l) => l.path}
                    columns={[
                      { header: tr("savings.key_path"), rowHeader: true, cell: (l) => <code>{l.path}</code> },
                      { header: tr("savings.kind"), hideNarrow: true, cell: (l) => kindLabel(l.kind) },
                      { header: tr("savings.received_ltr"), align: "end", cell: (l) => <Amount units={l.received_units} mode="ledger" ticker={false} /> },
                      { header: tr("savings.payments"), align: "end", hideNarrow: true, cell: (l) => <Digits value={l.tx_count} /> },
                    ]}
                  />
                </Block>
              )}
            </div>
          )
        }
      </QueryView>
    </>
  );
}
