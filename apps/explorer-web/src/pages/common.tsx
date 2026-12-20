import { Digits, EmptyState, ErrorMessage, Hash, Loading, Sheet, Table, usePwa } from "@ltr/ui-kit";
import type { UseQueryResult } from "@tanstack/react-query";
import { type ReactNode, useId } from "react";
import { Link } from "react-router";
import { ApiError, errorText, type WorkBehind } from "../api";
import { slotView } from "../connection";
import { useTexts } from "../i18n/use";
import { formatDuration, formatHashes } from "../insight";

/** Waiting for the connection: nothing received yet, and the explorer cannot be reached. One plain line on
 * the empty slot (the offline band above says why); the page fills in when the connection returns. */
export function Waiting({ what }: { what: What }) {
  const { t } = useTexts();
  return (
    <div className="sheet empty-sheet offline-wait">
      <EmptyState>{t(`what.${what}.waiting`)}</EmptyState>
    </div>
  );
}

/** What a query fetches: its sentences (waiting, loading, failed, and for a lookup, missing) are in the catalogue as
 * `what.<id>.…`, whole, so each language writes them as it wants. */
export type What =
  | "overview"
  | "blocks"
  | "mempool"
  | "block"
  | "transaction"
  | "address"
  | "outputs"
  | "signatures"
  | "supply"
  | "mining"
  | "network"
  | "reorgs";

/** Loading, error and not-found states around a query's data. A lookup that finds nothing is an empty slot with
 * the empty box; a failure is the kit's error plate. Without a connection (../connection.ts) the last data
 * received stays (the layout marks it as not current), and a slot with none says it will appear when the
 * connection returns. */
export function QueryView<T>({
  query,
  what,
  children,
}: {
  query: UseQueryResult<T>;
  what: What;
  children: (data: T) => ReactNode;
}) {
  const { online } = usePwa();
  const { t } = useTexts();
  const view = slotView(query, online);
  if (view === "waiting") return <Waiting what={what} />;
  if (view === "loading") return <Loading what="" text={t(`what.${what}.loading`)} />;
  if (view === "data" && query.data !== undefined) return <>{children(query.data)}</>;
  if (query.isError) {
    const e = query.error;
    if (e instanceof ApiError && (e.status === 404 || e.status === 400)) {
      return (
        <div className="sheet lookup-miss" role="alert">
          <EmptyState>
            <span className="lookup-miss-title">{t(`what.${what}.missing`)}</span>
            <span className="lookup-miss-detail">{errorText(e.message, t)}</span>
          </EmptyState>
        </div>
      );
    }
    return <ErrorMessage title={t(`what.${what}.failed`)} detail={errorText(e.message, t)} />;
  }
  return <Loading what="" text={t(`what.${what}.loading`)} />;
}

/** The kit's table with its "More columns" cue in the reader's language. */
export function DataTable<R>(props: Parameters<typeof Table<R>>[0]) {
  const { t } = useTexts();
  return <Table {...props} moreLabel={props.moreLabel ?? t("table.more")} />;
}

/** A titled block of data on the wall: its heading and actions, then its content (a table brings its own
 * recessed sheet). A named region, so it can be found by its title. */
export function Section({
  title,
  actions,
  className,
  children,
}: {
  title: string;
  actions?: ReactNode;
  className?: string;
  children: ReactNode;
}) {
  const id = `sec-${useId().replace(/:/g, "")}`;
  return (
    <section className={className ? `section ${className}` : "section"} aria-labelledby={id}>
      <div className="section-head">
        <h2 id={id}>{title}</h2>
        {actions && <div className="section-actions">{actions}</div>}
      </div>
      {children}
    </section>
  );
}

/** A group of figures (a ledger) on a recessed sheet, under its engraved name. */
export function Figures({
  id,
  title,
  className,
  children,
  after,
}: {
  id: string;
  title: string;
  className?: string;
  children: ReactNode;
  /** What follows the sheet (a control, a note). */
  after?: ReactNode;
}) {
  return (
    <section className={className ? `figures ${className}` : "figures"} aria-labelledby={id}>
      <h2 className="context-label" id={id}>
        {title}
      </h2>
      <Sheet className="figures-sheet">{children}</Sheet>
      {after}
    </section>
  );
}

export function BlockLink({ height, hash }: { height: number; hash?: string }) {
  return (
    <Link to={`/block/${hash ?? height}`}>
      <Digits value={height} />
    </Link>
  );
}

export function TxLink({ txid, keep = 8 }: { txid: string; keep?: number }) {
  return (
    <Link to={`/tx/${txid}`}>
      <Hash value={txid} keep={keep} />
    </Link>
  );
}

export function AddressLink({ address, full = false }: { address: string; full?: boolean }) {
  return (
    <Link to={`/address/${address}`}>
      <Hash value={address} keep={10} full={full} />
    </Link>
  );
}

/** The work behind a confirmation: hashes, and time at the current rate, with a link to what it means. */
export function WorkBehindView({ work }: { work: WorkBehind | null }) {
  const x = useTexts();
  if (!work) return <>—</>;
  const r = work.at_current_rate;
  const hashes = formatHashes(work.hashes, x);
  return (
    <>
      {r
        ? x.t("work.behind_rate", {
            hashes,
            blocks: x.n("blocks", work.blocks),
            duration: formatDuration(r.seconds, x),
            window: x.n("blocks", r.window),
          })
        : x.t("work.behind", { hashes, blocks: x.n("blocks", work.blocks) })}{" "}
      <Link to="/mining">{x.t("work.how")}</Link>
    </>
  );
}

/** A page number from `?page=` (0-based, default 0). */
export function pageParam(params: URLSearchParams): number {
  const n = Number(params.get("page") ?? "0");
  return Number.isSafeInteger(n) && n >= 0 ? n : 0;
}
