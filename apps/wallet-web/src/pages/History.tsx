import { EmptyState, Field, Icon, Pager, Sheet, useAnnounce } from "@ltr/ui-kit";
import { keepPreviousData, useQuery } from "@tanstack/react-query";
import { type FormEvent, useEffect, useRef, useState } from "react";
import { Link, useSearchParams } from "react-router";
import { searchHistory, wallet } from "../api";
import { csvFileName, csvFileText } from "../health";
import { EMPTY_FORM, type FilterForm, formFromParams, isFiltering, paramsFromForm, toFilter } from "../historyfilter";
import { usePageTitle } from "../layout";
import { useLoaded } from "../wallet";
import { Block, errorText, QueryView } from "./common";
import { HistoryTable } from "./Overview";
import { t } from "../i18n/t";

const PAGE = 25;

/** The whole history as a CSV file, made by the wallet service and saved by this browser only. */
function DownloadCsv({ network }: { network: string }) {
  const announce = useAnnounce();
  const [error, setError] = useState<string | null>(null);
  const download = async () => {
    setError(null);
    try {
      const text = await wallet.exportTransactions();
      const url = URL.createObjectURL(new Blob([csvFileText(text)], { type: "text/csv;charset=utf-8" }));
      const a = document.createElement("a");
      a.href = url;
      a.download = csvFileName(network, new Date());
      a.click();
      // Later, not at once: WebKit reads the data after the click.
      setTimeout(() => URL.revokeObjectURL(url), 60_000);
      announce(t("history.transactions_downloaded"));
    } catch (e) {
      setError(errorText(e));
    }
  };
  return (
    <div className="csv">
      <button type="button" className="button-secondary" onClick={() => void download()}>
        <Icon name="receive" size={18} />
        {t("history.download_as_csv")}
      </button>
      <p className="hint">{t("history.a_spreadsheet_file_of_every")}</p>
      {error && (
        <p className="field-error" role="alert">
          {error}
        </p>
      )}
    </div>
  );
}

/** Search the history: text, direction, dates and amounts (docs/WALLET.md, "Searching the history"). */
function SearchForm({ applied, onSearch }: { applied: FilterForm; onSearch: (f: FilterForm) => void }) {
  const [form, setForm] = useState<FilterForm>(applied);
  const [tried, setTried] = useState(false);
  // The page address is the search that is applied. A change to it that this form did not make (the back
  // button, a link) replaces the fields; one it made itself leaves what was typed since alone.
  const appliedKey = paramsFromForm(applied).toString();
  const mine = useRef(appliedKey);
  useEffect(() => {
    if (appliedKey !== mine.current) {
      mine.current = appliedKey;
      setForm(formFromParams(new URLSearchParams(appliedKey)));
      setTried(false);
    }
  }, [appliedKey]);
  const checked = toFilter(form);
  const errors = checked.ok ? {} : checked.errors;
  const set = (patch: Partial<FilterForm>) => setForm({ ...form, ...patch });
  const submit = (e: FormEvent) => {
    e.preventDefault();
    setTried(true);
    if (checked.ok) {
      mine.current = paramsFromForm(form).toString();
      onSearch(form);
    }
  };
  return (
    <form className="form history-search" role="search" aria-label={t("history.search_the_history")} onSubmit={submit} noValidate>
      <div className="search-grid">
        <Field id="search-text" label={t("history.search")} hint={t("history.a_label_an_address_or_part_of_a_transaction_id")}>
          {(p) => <input {...p} type="search" autoComplete="off" value={form.q} onChange={(e) => set({ q: e.target.value })} />}
        </Field>
        <Field id="search-direction" label={t("history.direction")}>
          {(p) => (
            <select {...p} value={form.dir} onChange={(e) => set({ dir: e.target.value === "in" ? "in" : e.target.value === "out" ? "out" : "" })}>
              <option value="">{t("history.received_and_sent")}</option>
              <option value="in">{t("history.received_only")}</option>
              <option value="out">{t("history.sent_only")}</option>
            </select>
          )}
        </Field>
        <Field id="search-from" label={t("history.from_date")} error={tried ? (errors.from ?? null) : null}>
          {(p) => <input {...p} type="date" value={form.from} onChange={(e) => set({ from: e.target.value })} />}
        </Field>
        <Field id="search-to" label={t("history.to_date")} error={tried ? (errors.to ?? null) : null}>
          {(p) => <input {...p} type="date" value={form.to} onChange={(e) => set({ to: e.target.value })} />}
        </Field>
        <Field id="search-min" label={t("history.at_least_ltr")} error={tried ? (errors.min ?? null) : null}>
          {(p) => <input {...p} type="text" inputMode="decimal" autoComplete="off" value={form.min} onChange={(e) => set({ min: e.target.value })} />}
        </Field>
        <Field id="search-max" label={t("history.at_most_ltr")} error={tried ? (errors.max ?? null) : null}>
          {(p) => <input {...p} type="text" inputMode="decimal" autoComplete="off" value={form.max} onChange={(e) => set({ max: e.target.value })} />}
        </Field>
      </div>
      <div className="actions">
        <button type="submit" className="button-secondary">
          <Icon name="search" size={18} />
          {t("history.search_button")}
        </button>
        {isFiltering(applied) && (
          <button
            type="button"
            className="button-quiet"
            onClick={() => {
              setForm(EMPTY_FORM);
              setTried(false);
              mine.current = "";
              onSearch(EMPTY_FORM);
            }}
          >
            {t("history.clear_the_search")}
          </button>
        )}
      </div>
    </form>
  );
}

export function HistoryPage() {
  usePageTitle(t("history.history"));
  const [params, setParams] = useSearchParams();
  const raw = Number(params.get("page") ?? "0");
  const page = Number.isSafeInteger(raw) && raw >= 0 ? raw : 0;
  const info = useLoaded();
  const applied = formFromParams(params);
  const filtering = isFiltering(applied);
  const parsed = toFilter(applied);
  // Without a search the page count is the wallet's transaction count; with one, the page asks for one
  // row more than it shows, which is how it knows there is a next page.
  const rows = useQuery({
    queryKey: ["history", page, filtering ? paramsFromForm(applied).toString() : ""],
    queryFn: () => (filtering && parsed.ok ? searchHistory(PAGE + 1, page * PAGE, parsed.filter) : wallet.history(PAGE, page * PAGE)),
    placeholderData: keepPreviousData,
  });
  const pages = Math.max(1, Math.ceil((info?.txcount ?? 0) / PAGE));
  const hasNext = filtering ? (rows.data?.length ?? 0) > PAGE : page + 1 < pages;
  const link = (n: number) => {
    const q = paramsFromForm(applied);
    if (n > 0) q.set("page", String(n));
    const text = q.toString();
    return text ? `/history?${text}` : "/history";
  };
  const search = (f: FilterForm) => setParams(paramsFromForm(f));
  return (
    <>
      <div className="page-head">
        <h1>{t("history.history")}</h1>
      </div>
      <div className="stack history">
        <SearchForm applied={applied} onSearch={search} />
        <Block id="history-transactions" title={t("history.transactions")}>
          <QueryView query={rows} what={t("history.history_2")}>
            {(all) => {
              const shown = filtering ? all.slice(0, PAGE) : all;
              if (filtering && shown.length === 0) {
                return (
                  <Sheet className="empty-sheet">
                    <EmptyState lattice={false}>{page > 0 ? t("history.nothing_on_this_page_of_the_search") : t("history.no_transaction_matches_the_search")}</EmptyState>
                  </Sheet>
                );
              }
              return (
                <>
                  {filtering && (
                    <p className="hint" role="status">
                      {t("history.n_transactions_match_on_this_page", { count: shown.length })}
                    </p>
                  )}
                  <HistoryTable
                    rows={shown}
                    caption={
                      filtering
                        ? t("history.transactions_that_match_page_v0", { v0: page + 1 })
                        : t("history.transactions_newest_first_page_v0_of", { v0: page + 1, pages })
                    }
                  />
                </>
              );
            }}
          </QueryView>
          {(page > 0 || hasNext) && (filtering || pages > 1) && (
            <Pager
              label={t("history.history_pages")}
              position={filtering ? t("history.page_v0", { v0: page + 1 }) : t("history.page_v0_of_pages", { v0: page + 1, pages })}
              prev={page > 0 ? link(page - 1) : null}
              next={hasNext ? link(page + 1) : null}
              renderLink={(to, text, rel) => (
                <Link className="button button-quiet" to={to} rel={rel}>
                  {text}
                </Link>
              )}
            />
          )}
        </Block>
        {info && <DownloadCsv network={info.network} />}
      </div>
    </>
  );
}
