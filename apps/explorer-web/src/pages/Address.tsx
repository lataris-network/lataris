import { Amount, Digits, Hash, Ledger, NamePlate, Pager } from "@ltr/ui-kit";
import { keepPreviousData, useQuery } from "@tanstack/react-query";
import { Link, useParams, useSearchParams } from "react-router";
import { api, historyCursor } from "../api";
import { rich, TimeText } from "../i18n/parts";
import { useTexts } from "../i18n/use";
import { usePageTitle } from "../layout";
import { QrCode } from "../qr";
import { ExportCsv } from "./ExportCsv";
import { BlockLink, DataTable, Figures, pageParam, QueryView, Section, TxLink } from "./common";

export function AddressPage() {
  const x = useTexts();
  const { t } = x;
  const { address = "" } = useParams();
  const [params] = useSearchParams();
  // The history pages by cursor (the API's `older` and `newer`); `page` in the address is only the number shown.
  const at = historyCursor(params);
  const shown = pageParam(params);
  const data = useQuery({
    queryKey: ["address", address, at === null ? "" : JSON.stringify(at)],
    queryFn: () => api.address(address, at),
    placeholderData: keepPreviousData,
  });
  usePageTitle(t("address.title"));

  return (
    <>
      <div className="page-head">
        <h1>{t("address.title")}</h1>
        {data.data && <span className="label head-tag">{data.data.type === "p2pqh" ? t("address.type_single") : data.data.type === "p2pqms" ? t("address.type_multi") : data.data.type}</span>}
      </div>
      <QueryView query={data} what="address">
        {(a) => (
          <div className="stack">
            {/* The whole address first, in groups of four to be read aloud and compared; then the balance on its
                name plate (1–8) with the address's totals on a sheet beside it (9–12). */}
            <div className="address-head">
              <p className="address-full">
                <Hash value={a.address} full copy group={4} />
              </p>
              <QrCode text={a.address} label={t("address.qr")} />
            </div>
            <div className="grid-12 address-top">
              <div className="col-figure">
                <NamePlate
                  label={t("address.balance")}
                  units={a.balance}
                  source={a.pending_count > 0 ? x.n("address.pending_note", a.pending_count) : t("address.balance_note")}
                />
              </div>
              <div className="col-context address-side">
                <Figures id="address-totals" title={t("address.totals")}>
                  <Ledger
                    rows={[
                      { label: t("address.received"), value: <Amount units={a.received} mode="ledger" /> },
                      { label: t("address.sent"), value: <Amount units={a.sent} mode="ledger" /> },
                      { label: t("col.transactions"), value: <Digits value={a.tx_count} /> },
                      { label: t("address.unspent"), value: <Digits value={a.utxo_count} /> },
                    ]}
                  />
                </Figures>
                {/* docs/EXPLORER.md, "What visitors should know (privacy)". */}
                <p className="marginal privacy-note">
                  {t("address.privacy")}
                </p>
              </div>
            </div>
            {a.pending.length > 0 && (
              <Section
                title={t("tx.unconfirmed")}
                actions={
                  a.pending_count > a.pending.length ? (
                    <p className="section-note">
                      {rich(x, "address.newest_of", { shown: <Digits value={a.pending.length} />, total: <Digits value={a.pending_count} /> })}
                    </p>
                  ) : undefined
                }
              >
                <DataTable
                  caption={t("address.pending_caption")}
                  captionHidden
                  reflow={false}
                  rows={a.pending}
                  rowKey={(r) => r.txid}
                  columns={[
                    { header: t("col.transaction"), rowHeader: true, cell: (r) => <TxLink txid={r.txid} /> },
                    { header: t("col.seen"), hideNarrow: true, cell: (r) => <TimeText x={x} unix={r.time} /> },
                    { header: t("col.change"), align: "end", cell: (r) => <Amount units={r.received - r.sent} signed mode="ledger" ticker={false} /> },
                  ]}
                />
              </Section>
            )}
            <Section title={t("col.transactions")} actions={a.tx_count > 0 ? <ExportCsv key={a.address} address={a.address} total={a.tx_count} /> : undefined}>
              {(() => {
                // The first page has nothing newer; past it, the number carried in the address (kept in range).
                const index = a.newer === null ? 0 : Math.min(Math.max(shown, 1), Math.max(a.pages - 1, 1));
                return (
                  <>
                    <DataTable
                      caption={t("address.txs_caption", { page: x.count(index + 1), pages: x.count(a.pages) })}
                      captionHidden
                      reflow={false}
                      rows={a.txs}
                      rowKey={(r) => r.txid}
                      empty={t("address.no_txs")}
                      columns={[
                        { header: t("col.transaction"), rowHeader: true, cell: (r) => <TxLink txid={r.txid} /> },
                        { header: t("col.block"), hideNarrow: true, cell: (r) => <BlockLink height={r.height} /> },
                        { header: t("col.time"), hideNarrow: true, cell: (r) => <TimeText x={x} unix={r.time} /> },
                        { header: t("col.change"), align: "end", cell: (r) => <Amount units={r.received - r.sent} signed mode="ledger" ticker={false} /> },
                      ]}
                    />
                    {(a.older !== null || a.newer !== null) && (
                      <Pager
                        label={t("pager.tx_pages")}
                        position={t("pager.page_of", { page: x.count(index + 1), pages: x.count(a.pages) })}
                        prevText={t("pager.newer")}
                        nextText={t("pager.older")}
                        prev={a.newer === null ? null : `/address/${a.address}?newer=${a.newer}&page=${index - 1}`}
                        next={a.older === null ? null : `/address/${a.address}?older=${a.older}&page=${index + 1}`}
                        renderLink={(to, text, rel) => (
                          <Link className="button button-quiet" to={to} rel={rel}>
                            {text}
                          </Link>
                        )}
                      />
                    )}
                  </>
                );
              })()}
            </Section>
            {a.utxos.length > 0 && (
              <Section
                title={t("address.unspent")}
                actions={
                  a.utxo_count > a.utxos.length ? (
                    <p className="section-note">
                      {rich(x, "address.first_of", { shown: <Digits value={a.utxos.length} />, total: <Digits value={a.utxo_count} /> })}
                    </p>
                  ) : undefined
                }
              >
                <DataTable
                  caption={t("address.utxo_caption")}
                  captionHidden
                  reflow={false}
                  rows={a.utxos}
                  rowKey={(u) => `${u.txid}:${u.vout}`}
                  columns={[
                    {
                      header: t("col.output"),
                      rowHeader: true,
                      cell: (u) => (
                        <span className="tx-cell">
                          <span>
                            <TxLink txid={u.txid} keep={6} /> #{u.vout}
                          </span>
                          {u.coinbase && <span className="label tx-kind">{t("tx.coinbase")}</span>}
                        </span>
                      ),
                    },
                    { header: t("col.block"), hideNarrow: true, cell: (u) => <BlockLink height={u.height} /> },
                    { header: t("col.value"), align: "end", cell: (u) => <Amount units={u.value} mode="ledger" ticker={false} /> },
                  ]}
                />
              </Section>
            )}
          </div>
        )}
      </QueryView>
    </>
  );
}
