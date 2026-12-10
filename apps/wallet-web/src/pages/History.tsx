import { Icon, Pager, useAnnounce } from "@ltr/ui-kit";
import { keepPreviousData, useQuery } from "@tanstack/react-query";
import { useState } from "react";
import { Link, useSearchParams } from "react-router";
import { wallet } from "../api";
import { csvFileName, csvFileText } from "../health";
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
      URL.revokeObjectURL(url);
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

export function HistoryPage() {
  usePageTitle(t("history.history"));
  const [params] = useSearchParams();
  const raw = Number(params.get("page") ?? "0");
  const page = Number.isSafeInteger(raw) && raw >= 0 ? raw : 0;
  const info = useLoaded();
  const rows = useQuery({
    queryKey: ["history", page],
    queryFn: () => wallet.history(PAGE, page * PAGE),
    placeholderData: keepPreviousData,
  });
  const pages = Math.max(1, Math.ceil((info?.txcount ?? 0) / PAGE));
  return (
    <>
      <div className="page-head">
        <h1>{t("history.history")}</h1>
      </div>
      <div className="stack history">
        <Block id="history-transactions" title={t("history.transactions")}>
          <QueryView query={rows} what={t("history.history_2")}>
            {(r) => <HistoryTable rows={r} caption={t("history.transactions_newest_first_page_v0_of", { v0: page + 1, pages })} />}
          </QueryView>
          {pages > 1 && (
            <Pager
              label={t("history.history_pages")}
              position={t("history.page_v0_of_pages", { v0: page + 1, pages })}
              prev={page > 0 ? `/history?page=${page - 1}` : null}
              next={page + 1 < pages ? `/history?page=${page + 1}` : null}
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
