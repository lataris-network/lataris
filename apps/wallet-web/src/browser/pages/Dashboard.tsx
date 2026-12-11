// The overview (wallet-dashboard and wallet-ready comps): the available balance on its name plate with
// what is pending on the plate's own line, the three actions, the recent activity by day on a recessed
// sheet, the address book beside it (after the activity on a phone) and a Swap card that points to the
// desktop app. An empty wallet's one key tag is "Get test coins".

import { Amount, Card, EmptyState, Hash, Icon, Loading, NamePlate, VisuallyHidden } from "@ltr/ui-kit";
import { useQuery } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { Link, useLocation } from "react-router";
import { type BookEntry, type HistoryTx, wallet, type WalletTx } from "../../api";
import { t } from "../../i18n/t";
import { netUnits, StatusBadge, txKind } from "../../pages/Overview";
import { displayLabel } from "../../text";
import { useLoaded } from "../../wallet";
import { useBrowserTitle, useFocusHeading } from "../BrowserLayout";

/** Set by the end of a create, read once by the overview: "Your wallet is ready". */
let justCreated = false;
export function markJustCreated(): void {
  justCreated = true;
}

/** Set by the end of a restore or a wallet file's import, read once by the overview: "Your wallet is restored". */
let justRestored = false;
export function markJustRestored(): void {
  justRestored = true;
}

const FAUCET = "https://faucet.lataris.com/";
const DOWNLOAD = "https://lataris.com/download";

/** How many names of the address book the overview shows. */
const BOOK_ROWS = 4;
/** How many payments the recent activity shows. */
const ACTIVITY_ROWS = 8;

/** The page's language for dates; English reads day before month, as the comps do. */
const lang = () => {
  const l = document.documentElement.lang || "en";
  return l === "en" ? "en-GB" : l;
};

/** One of this wallet's payments to someone: the output that is neither the change nor the fee. */
function payeeOf(tx: WalletTx): string | null {
  const paid = tx.sent_units - tx.received_units - (tx.fee_units ?? 0);
  const out = tx.decoded.vout.find((o) => o.value_units === paid && o.lock.address);
  return out?.lock.address ?? null;
}

const dayKey = (unix: number) => {
  const d = new Date(unix * 1000);
  return [d.getFullYear(), d.getMonth(), d.getDate()].join(":");
};

/** "Today", "Yesterday", else the date in the page's language. */
function dayLabel(unix: number, now: Date): string {
  const key = dayKey(unix);
  if (key === dayKey(now.getTime() / 1000)) return t("dashboard.today");
  if (key === dayKey(now.getTime() / 1000 - 86400)) return t("dashboard.yesterday");
  const same = new Date(unix * 1000).getFullYear() === now.getFullYear();
  return new Intl.DateTimeFormat(lang(), { day: "numeric", month: "long", ...(same ? {} : { year: "numeric" }) }).format(
    new Date(unix * 1000),
  );
}

const clock = (unix: number) =>
  new Intl.DateTimeFormat(lang(), { hour: "2-digit", minute: "2-digit", hourCycle: "h23" }).format(new Date(unix * 1000));

function ActivityRow({ tx, labels }: { tx: HistoryTx; labels: Map<string, string> }) {
  const net = netUnits(tx);
  // The payee of a payment sent is read from the transaction itself.
  const detail = useQuery({ queryKey: ["tx", tx.txid], queryFn: () => wallet.tx(tx.txid), enabled: net < 0 });
  const payee = net < 0 && detail.data ? payeeOf(detail.data) : null;
  const who = (payee ? labels.get(payee) : undefined) ?? txKind(tx);
  return (
    <li className="activity-row">
      <span className="activity-icon">
        <Icon name={net > 0 ? "receive" : net < 0 ? "send" : "transaction"} size={20} />
      </span>
      <span className="activity-main">
        <Link to={`/tx/${tx.txid}`} className="activity-who">
          {who}
        </Link>
        <span className={"activity-meta" + (payee ? " has-hash" : "")}>
          <time dateTime={new Date(tx.time * 1000).toISOString()}>{clock(tx.time)}</time>
          {payee && (
            <>
              <span className="activity-sep" aria-hidden="true" />
              <Hash value={payee} keep={6} />
            </>
          )}
        </span>
      </span>
      <span className="activity-status">
        <StatusBadge tx={tx} />
      </span>
      <span className="activity-amount">
        <Amount units={net} signed mode="ledger" />
      </span>
    </li>
  );
}

function ActivityBlock({ rows, labels, loading }: { rows: HistoryTx[]; labels: Map<string, string>; loading: boolean }) {
  const now = new Date();
  const days: { key: string; label: string; rows: HistoryTx[] }[] = [];
  for (const tx of rows) {
    const key = dayKey(tx.time);
    const last = days[days.length - 1];
    if (last && last.key === key) last.rows.push(tx);
    else days.push({ key, label: dayLabel(tx.time, now), rows: [tx] });
  }
  return (
    <section className="activity-block" aria-labelledby="act-h">
      <div className="block-head">
        <h2 id="act-h">{t("dashboard.recent_activity")}</h2>
        {rows.length > 0 && (
          <div className="block-actions">
            <Link to="/history">{t("dashboard.all_transactions")}</Link>
          </div>
        )}
      </div>
      {rows.length === 0 && loading ? (
        <Loading what={t("dashboard.recent_activity_lower")} />
      ) : rows.length === 0 ? (
        <div className="sheet empty-sheet">
          <EmptyState>{t("dashboard.no_payments_yet_your_test_coins")}</EmptyState>
        </div>
      ) : (
        <div className="sheet activity">
          {days.map((d) => (
            <div key={d.key}>
              <h3 className="activity-day">{d.label}</h3>
              <ul className="activity-list">
                {d.rows.map((tx) => (
                  <ActivityRow key={tx.txid} tx={tx} labels={labels} />
                ))}
              </ul>
            </div>
          ))}
        </div>
      )}
    </section>
  );
}

function AddressBook({ people }: { people: BookEntry[] }) {
  const empty = people.length === 0;
  return (
    <section className="card book" aria-labelledby="book-h">
      <div className="card-head">
        <h2 id="book-h">{t("dashboard.address_book")}</h2>
        <div className="card-actions">
          <Link to="/contacts">{empty ? t("dashboard.open") : t("dashboard.all_addresses")}</Link>
        </div>
      </div>
      {empty ? (
        <EmptyState
          action={
            <Link className="button button-quiet" to="/contacts">
              {t("dashboard.add_an_address")}
            </Link>
          }
        >
          {t("dashboard.people_and_places_you_pay_by")}
        </EmptyState>
      ) : (
        <>
          <ul className="book-list">
            {people.slice(0, BOOK_ROWS).map((p) => {
              const name = displayLabel(p.label) ?? p.address;
              return (
                <li key={p.address}>
                  <span className="book-who">
                    <span className="book-name">{name}</span>
                    <Hash value={p.address} keep={6} />
                  </span>
                  <Link
                    className="button button-quiet book-pay"
                    to={`/send?to=${encodeURIComponent(p.address)}`}
                    aria-label={t("dashboard.pay_name", { name })}
                  >
                    {t("dashboard.pay")}
                  </Link>
                </li>
              );
            })}
          </ul>
          <p className="book-add">
            <Link className="button button-quiet" to="/contacts">
              {t("dashboard.add_an_address")}
            </Link>
          </p>
        </>
      )}
    </section>
  );
}

export function Dashboard() {
  useBrowserTitle(t("dashboard.overview"));
  const heading = useFocusHeading();
  const info = useLoaded();
  const state = useLocation().state as { restored?: boolean } | null;
  // The notice is for the first sight of the overview after a create, not for every visit.
  const [created] = useState(() => justCreated);
  const [restoredHere] = useState(() => justRestored || state?.restored === true);
  useEffect(() => {
    justCreated = false;
    justRestored = false;
  }, []);
  const recent = useQuery({ queryKey: ["history", "recent", "overview"], queryFn: () => wallet.history(ACTIVITY_ROWS, 0) });
  const book = useQuery({ queryKey: ["book"], queryFn: wallet.addressBook });
  const address = useQuery({ queryKey: ["addresses", "current"], queryFn: () => wallet.receiveAddress(), retry: false });
  if (!info) return null;

  const b = info.balances;
  const canSend = b.confirmed_units > 0;
  const rows = recent.data ?? [];
  const people = (book.data ?? []).filter((e) => !e.mine);
  const labels = new Map<string, string>();
  for (const e of book.data ?? []) {
    const name = displayLabel(e.label);
    if (name) labels.set(e.address, name);
  }
  const faucet = address.data ? `${FAUCET}?address=${encodeURIComponent(address.data)}` : FAUCET;
  const empty = info.txcount === 0;

  const coinsText = (
    <>
      {t("dashboard.get_test_coins")}
      <VisuallyHidden>{t("dashboard.opens_in_a_new_tab")}</VisuallyHidden>
    </>
  );
  const coins = canSend ? (
    <a className="button button-secondary" href={faucet} target="_blank" rel="noopener">
      {coinsText}
    </a>
  ) : (
    <a className="button key-tag" href={faucet} target="_blank" rel="noopener">
      {coinsText}
    </a>
  );
  const receive = (
    <Link className="button button-secondary" to="/receive">
      <Icon name="receive" size={18} />
      {t("dashboard.receive")}
    </Link>
  );
  const pending = b.unconfirmed_units !== 0 && (
    <span className="pending-line">
      <span className="pending-label">{t("dashboard.pending")}</span> <Amount units={b.unconfirmed_units} signed />{" "}
      <span className="pending-when">
        {b.unconfirmed_units > 0 ? t("dashboard.arrives_with_the_next_block_in_about") : t("dashboard.confirms_with_the_next_block_in_about")}
      </span>
    </span>
  );

  const actions = canSend ? (
    <div className="actions balance-actions">
      <Link className="button key-tag" to="/send">
        {t("dashboard.send")}
      </Link>
      {receive}
      {coins}
    </div>
  ) : (
    <div className="actions balance-actions">
      {coins}
      {receive}
      <button type="button" className="button-secondary" disabled>
        {t("dashboard.send")}
      </button>
    </div>
  );

  return (
    <>
      <div className="page-head">
        <h1 ref={heading} tabIndex={-1}>
          {t("dashboard.overview")}
        </h1>
      </div>
      <div className="stack overview dash">
        {created && (
          <div className="notice notice-ok ready-note" role="status">
            <p>
              <strong>{t("dashboard.your_wallet_is_ready")}</strong> {t("dashboard.your_recovery_words_are_its_backup")}
            </p>
          </div>
        )}
        {!created && restoredHere && (
          <div className="notice notice-ok ready-note" role="status">
            <p>
              <strong>{t("dashboard.your_wallet_is_restored")}</strong> {t("dashboard.it_is_sealed_in_this_browser")}
            </p>
          </div>
        )}
        <div className="dash-top">
          <div className="balance">
            <NamePlate label={t("dashboard.available")} units={b.confirmed_units} source={pending || undefined} />
            {actions}
            {!canSend && <p className="hint first-hint">{t("dashboard.test_coins_arrive_in_about_a_minute")}</p>}
            {!empty && <ActivityBlock rows={rows} labels={labels} loading={recent.isPending} />}
          </div>
          <div className="dash-side">
            <AddressBook people={people} />
            <Card title={t("dashboard.swap")} id="swap-h">
              <p className="swap-line">{t("dashboard.swaps_run_in_the_lataris_desktop_app")}</p>
              <p className="swap-action">
                <a className="button button-secondary" href={DOWNLOAD} target="_blank" rel="noopener">
                  {t("dashboard.get_the_desktop_app")}
                  <VisuallyHidden>{t("dashboard.opens_in_a_new_tab")}</VisuallyHidden>
                </a>
              </p>
            </Card>
          </div>
        </div>
        {empty && <ActivityBlock rows={rows} labels={labels} loading={recent.isPending} />}
      </div>
    </>
  );
}
