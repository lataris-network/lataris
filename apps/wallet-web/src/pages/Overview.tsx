import {
  Amount,
  Card,
  EmptyState,
  formatNumber,
  Icon,
  Ledger,
  NamePlate,
  Sheet,
  Status,
  type StatusKind,
  Table,
  Time,
  type Tone,
  useTick,
} from "@ltr/ui-kit";
import { useQuery } from "@tanstack/react-query";
import { Link, useLocation } from "react-router";
import { type HistoryTx, type WalletHealth, wallet } from "../api";
import { backupText, findingText, healthHeadline, recentReorgs, reorgText } from "../health";
import { usePageTitle } from "../layout";
import { minedCoinsWait, paymentVerified } from "../network";
import { sharedOf } from "../shared";
import { displayLabel } from "../text";
import { useVaultInfo, type VaultAlert, vaultAlerts } from "../vaults";
import { useLoaded } from "../wallet";
import { Block, QueryView } from "./common";
import { GetTestCoins } from "./GetTestCoins";
import { useConnection } from "./NetworkSettings";
import { SwapCard } from "./SwapCard";
import { t as tr } from "../i18n/t";

/** The kit's status glyph for a tone: done, failed, or (anything else) pending. */
export function kindOf(tone: Tone): StatusKind {
  return tone === "ok" ? "done" : tone === "danger" ? "failed" : "pending";
}

/** Whether `tx` brought coins in (a payment received, or a block reward) and its block is not yet verified: in the
 * Android app, no seed node that proved its identity has shown that block (docs/LIGHT.md, "Who it trusts"). */
export function receivedUnverified(tx: HistoryTx, verified: (height: number | undefined) => boolean): boolean {
  return tx.status === "confirmed" && netUnits(tx) > 0 && !verified(tx.height);
}

/** A transaction's state as a word with its glyph: no pill. A payment received that the Android app cannot verify yet
 * reads "Not yet verified" with its confirmations, never as done. */
export function StatusBadge({ tx }: { tx: HistoryTx }) {
  const connection = useConnection();
  if (receivedUnverified(tx, (h) => paymentVerified(connection, h))) {
    return (
      <Status kind="pending">
        {tr("network.not_yet_verified_confirmations", { confirmations: tr("common.n_confirmations", { count: tx.confirmations }) })}
      </Status>
    );
  }
  if (tx.status === "confirmed") {
    return (
      <Status kind="done">
        {tr("common.n_confirmations", { count: tx.confirmations })}
      </Status>
    );
  }
  if (tx.status === "pending") return <Status kind="pending">{tr("overview.pending")}</Status>;
  return <Status kind="failed">{tr("overview.dropped")}</Status>;
}

/** What the recovery key's claim took from a vault of this wallet, when that is all `tx` is to it. */
function claimedUnits(tx: HistoryTx): number | undefined {
  return tx.received_units === 0 && tx.sent_units === 0 ? tx.vault_claim_units : undefined;
}

export function txKind(tx: HistoryTx): string {
  if (claimedUnits(tx) !== undefined) return tr("vaults.state_claimed");
  if (tx.coinbase) return tr("overview.mined");
  const net = tx.received_units - tx.sent_units;
  if (tx.sent_units === 0) return tr("overview.received");
  if (tx.fee_units !== undefined && net + tx.fee_units === 0) return tr("overview.to_yourself");
  return tr("overview.sent");
}

export function netUnits(tx: HistoryTx): number {
  return tx.received_units - tx.sent_units;
}

/** The history as a table on its recessed sheet that stays a table on a phone: there the time moves
 * under the kind. With no payment yet, the empty box sits in the same slot. */
export function HistoryTable({ rows, caption, captionShown = false }: { rows: HistoryTx[]; caption: string; captionShown?: boolean }) {
  if (rows.length === 0) {
    return (
      <Sheet className="empty-sheet">
        <EmptyState
          action={
            <Link className="button button-quiet" to="/receive">
              {tr("overview.receive")}
            </Link>
          }
        >
          {tr("overview.no_payments_yet")}
        </EmptyState>
      </Sheet>
    );
  }
  return (
    <div className="history-table">
      <Table
        moreLabel={tr("common.more_columns")}
        caption={caption}
        captionHidden={!captionShown}
        reflow={false}
        rows={rows}
        rowKey={(t) => t.txid}
        columns={[
          {
            header: tr("overview.transaction"),
            rowHeader: true,
            cell: (t) => (
              <span className="tx-kind">
                <Link to={`/tx/${t.txid}`}>{txKind(t)}</Link>
                {displayLabel(t.label) && <span className="tx-label">{displayLabel(t.label)}</span>}
                <span className="narrow-only">
                  <Time unix={t.time} />
                </span>
              </span>
            ),
          },
          { header: tr("overview.when"), hideNarrow: true, cell: (t) => <Time unix={t.time} /> },
          { header: tr("overview.status"), cell: (t) => <StatusBadge tx={t} /> },
          {
            header: tr("overview.amount_ltr"),
            align: "end",
            // A claim moved coins of a vault, not of the balance: its amount has no sign.
            cell: (t) => <Amount units={claimedUnits(t) ?? netUnits(t)} signed={claimedUnits(t) === undefined} mode="ledger" ticker={false} />,
          },
        ]}
      />
    </div>
  );
}

/** What `getwallethealth` found (docs/WALLET.md, "Wallet health"). Not a guarantee, and it says so. */
function HealthCard({ h }: { h: WalletHealth }) {
  const head = healthHeadline(h);
  const backup = backupText(h.backup);
  // walletd lists a due check of the recovery words among its findings (the same condition as
  // backup.check_due): the backup line is left out then, so the page does not say it twice.
  const backupInFindings = h.backup.has_words && h.backup.check_due;
  return (
    <Card title={tr("overview.wallet_health")} actions={<Link to="/settings">{tr("overview.check_my_paper_copy")}</Link>}>
      <div className="grid-12 health">
        <div className="col-figure health-words">
          <p>
            {head.tone === "ok" ? (
              <>
                <Status kind={kindOf(head.tone)} tone={head.tone}>
                  {tr("overview.nothing_found")}
                </Status>{" "}
                {head.text}
              </>
            ) : (
              // The count is the status ("1 thing needs your attention"), not a second "Needs attention".
              <Status kind={kindOf(head.tone)} tone={head.tone}>
                {head.text}
              </Status>
            )}
          </p>
          {h.findings.length > 0 && (
            <ul aria-label={tr("overview.findings")} className="findings">
              {h.findings.map((f) => (
                <li key={f}>{findingText(f)}</li>
              ))}
            </ul>
          )}
          {!backupInFindings && (
            <p>
              <Status kind={kindOf(backup.tone)} tone={backup.tone}>
                {backup.tone === "ok"
                  ? tr("overview.backup_checked")
                  : backup.tone === "warn"
                    ? tr("overview.check_your_backup")
                    : tr("overview.no_words")}
              </Status>{" "}
              {backup.text}
            </p>
          )}
          <p className="hint">{tr("overview.these_checks_cover_only_what")}</p>
        </div>
        <div className="col-context">
          <Ledger
            label={tr("overview.health_checks")}
            rows={[
              { label: tr("overview.waiting_over_24_hours"), value: formatNumber(h.unconfirmed.over_24h.length) },
              { label: tr("overview.reorganisations_7_days"), value: formatNumber(h.recent_reorgs.length) },
            ]}
          />
        </div>
      </div>
    </Card>
  );
}

/** What the owner of a vault has to know now ([`vaultAlerts`]), each with the way to the vault. */
export function VaultAlerts({ alerts }: { alerts: VaultAlert[] }) {
  return (
    <>
      {alerts.map((a) => (
        <p key={a.id} className="notice notice-warn" role="alert">
          <strong>{a.name}</strong> {a.text} <Link to="/vaults">{tr("vaults.vaults")}</Link>
        </p>
      ))}
    </>
  );
}

export function OverviewPage() {
  usePageTitle(tr("overview.overview"));
  useTick(15_000);
  const info = useLoaded();
  const restored = (useLocation().state as { restored?: boolean } | null)?.restored;
  const recent = useQuery({ queryKey: ["history", "recent"], queryFn: () => wallet.history(5, 0) });
  const health = useQuery({ queryKey: ["health"], queryFn: () => wallet.health() });
  const events = useQuery({ queryKey: ["events"], queryFn: () => wallet.events(20) });
  const vaultInfo = useVaultInfo();
  const reorgs = recentReorgs(events.data ?? [], Date.now() / 1000);
  if (!info) return null;
  const b = info.balances;
  const scanning =
    info.node_height !== null && (info.synced_height === null || info.synced_height < info.node_height);
  return (
    <>
      <div className="page-head">
        <h1>{tr("overview.overview")}</h1>
      </div>
      <div className="stack overview">
        {restored && (
          <p className="notice notice-ok" role="status">
            {tr("overview.wallet_restored_it_is_locked_it")}
          </p>
        )}
        {scanning && (
          <p className="notice" role="status">
            {tr("overview.catching_up_with_the_chain_block")}
            {formatNumber(info.synced_height ?? 0)}
            {tr("overview.of")} {formatNumber(info.node_height ?? 0)}
            {tr("overview.balances_are_complete_when_it_is")}
          </p>
        )}
        <VaultAlerts alerts={vaultAlerts(vaultInfo.data)} />
        {sharedOf(info)?.setup_saved === false && (
          <div className="notice notice-warn">
            <p>
              {tr("shared.setup_file_not_saved")} <Link to="/shared/setup-file">{tr("shared.save_the_setup_file")}</Link>
            </p>
          </div>
        )}
        {reorgs.map((e) => (
          <div key={e.id} className="notice notice-warn" role="alert">
            <p>
              {reorgText(e)} (<Time unix={e.time} />)
            </p>
            <ul>
              {e.txs.map((t) => (
                <li key={t.txid}>
                  <Link to={`/tx/${t.txid}`}>
                    {tr("overview.transaction_once_in_block")}
                    {formatNumber(t.height_before)}
                  </Link>
                </li>
              ))}
            </ul>
          </div>
        ))}
        {info.gap_exceeded && (
          <p className="notice notice-warn">
            {tr("overview.payments_may_have_arrived_at_addresses")} <Link to="/unlock">{tr("overview.unlock")}</Link>
            {tr("overview.to_look_for_them")}
          </p>
        )}
        {/* The available balance is the view's key figure, on its name plate, with the one key tag (Send)
            and a plate (Receive) under it; the balances as one ledger beside it. */}
        <div className="overview-top">
          <div className="balance">
            <NamePlate label={tr("overview.available")} units={b.confirmed_units} />
            <div className="actions balance-actions">
              <Link className="button key-tag" to="/send">
                {tr("overview.send")}
              </Link>
              <Link className="button button-secondary" to="/receive">
                <Icon name="receive" size={18} />
                {tr("overview.receive")}
              </Link>
              <GetTestCoins />
            </div>
          </div>
          <section className="balances" aria-labelledby="balances">
            <h2 className="visually-hidden" id="balances">
              {tr("overview.balances")}
            </h2>
            <Ledger
              rows={[
                { label: tr("overview.available"), value: <Amount units={b.confirmed_units} mode="ledger" /> },
                { label: tr("overview.pending"), value: <Amount units={b.unconfirmed_units} mode="ledger" /> },
                { label: tr("overview.maturing"), value: <Amount units={b.immature_units} mode="ledger" /> },
              ]}
              total={{ label: tr("overview.total"), value: <Amount units={b.total_units} mode="ledger" /> }}
            />
            <p className="hint">{tr("overview.available_coins_can_be_sent_now", { blocks: minedCoinsWait(info.network) })}</p>
          </section>
        </div>
        <Block
          id="recent"
          title={tr("overview.recent_transactions")}
          actions={<Link to="/history">{tr("overview.all_transactions")}</Link>}
        >
          <QueryView query={recent} what={tr("overview.transactions")}>
            {(rows) => <HistoryTable rows={rows} caption={tr("overview.the_five_most_recent_transactions")} />}
          </QueryView>
        </Block>
        <SwapCard />
        <QueryView query={health} what={tr("overview.wallet_health_2")}>
          {(h) => <HealthCard h={h} />}
        </QueryView>
      </div>
    </>
  );
}
