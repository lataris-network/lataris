import { Amount, Digits, formatTime, Hash, Ledger, NamePlate, NBSP, Pager, Status } from "@ltr/ui-kit";
import { keepPreviousData, useQuery } from "@tanstack/react-query";
import { Link, useParams, useSearchParams } from "react-router";
import { api } from "../api";
import { rich, TimeText, WorkText } from "../i18n/parts";
import { useTexts } from "../i18n/use";
import { usePageTitle } from "../layout";
import { hashesPerBlock } from "../work";
import { DataTable, Figures, pageParam, QueryView, Section, TxLink, WorkBehindView } from "./common";

export function BlockPage() {
  const x = useTexts();
  const { t } = x;
  const { id = "" } = useParams();
  const [params] = useSearchParams();
  const page = pageParam(params);
  const block = useQuery({
    queryKey: ["block", id, page],
    queryFn: () => api.block(id, page),
    placeholderData: keepPreviousData,
  });
  usePageTitle(block.data ? t("block.title_n", { height: block.data.height }) : t("block.title"));

  return (
    <QueryView query={block} what="block">
      {(b) => {
        const work = hashesPerBlock(b.bits);
        return (
          <div className="stack">
            {/* The height is the view's key figure, on its name plate, set as the page's heading; the neighbours
                beside it as two plates. */}
            <div className="block-top">
              <NamePlate
                as="h1"
                label={t("block.title")}
                value={<Digits value={b.height} />}
                source={
                  rich(x, "block.mined", {
                    when: <TimeText x={x} unix={b.time} />,
                    confirmations: <Status kind="done">{x.n("confirmations", b.confirmations)}</Status>,
                  })
                }
              />
              <nav className="neighbours" aria-label={t("block.neighbours")}>
                {b.previousblockhash ? (
                  <Link className="button button-secondary" to={`/block/${b.previousblockhash}`} rel="prev">
                    {t("block.prev", { height: x.count(b.height - 1) })}
                  </Link>
                ) : (
                  <span className="neighbour-off">{t("block.genesis")}</span>
                )}
                {b.nextblockhash ? (
                  <Link className="button button-secondary" to={`/block/${b.nextblockhash}`} rel="next">
                    {t("block.next", { height: x.count(b.height + 1) })}
                  </Link>
                ) : (
                  <span className="neighbour-off">{t("block.newest")}</span>
                )}
              </nav>
            </div>

            <div className="grid-12 block-details">
              <Figures id="block-header" title={t("block.header")} className="col-figure">
                <Ledger
                  rows={[
                    { label: t("col.hash"), value: <Hash value={b.hash} full copy /> },
                    {
                      label: t("block.previous"),
                      value: b.previousblockhash ? (
                        <Link to={`/block/${b.previousblockhash}`}>
                          <Hash value={b.previousblockhash} full />
                        </Link>
                      ) : (
                        t("block.none_genesis")
                      ),
                    },
                    { label: t("block.merkle"), value: <Hash value={b.merkleroot} full /> },
                    { label: t("block.witness"), value: <Hash value={b.witnessroot} full /> },
                    {
                      label: t("block.time"),
                      value: <time dateTime={new Date(b.time * 1000).toISOString()}>{formatTime(b.time)}</time>,
                    },
                    { label: t("block.version"), value: b.version },
                    { label: t("block.bits"), value: <code>{b.bits}</code> },
                    { label: t("block.nonce"), value: <Digits value={b.nonce} /> },
                    {
                      label: t("col.difficulty"),
                      value: work !== null ? <WorkText x={x} hashes={work} /> : t("home.difficulty_raw", { value: b.difficulty }),
                      sub: work !== null ? t("home.difficulty_raw", { value: b.difficulty }) : undefined,
                    },
                  ]}
                />
              </Figures>
              <Figures
                id="block-contents"
                title={t("block.contents")}
                className="col-context"
                after={
                  <dl className="work-behind">
                    <div className="ledger-row">
                      <dt>{t("block.work_behind")}</dt>
                      <dd>
                        <WorkBehindView work={b.work_behind} />
                      </dd>
                    </div>
                  </dl>
                }
              >
                <Ledger
                  rows={[
                    { label: t("col.transactions"), value: <Digits value={b.tx_count} /> },
                    { label: t("block.signatures"), value: <Digits value={b.sigs} /> },
                    {
                      label: t("col.size"),
                      value: x.si(b.size, "B"),
                      sub: t("unit.bytes", { n: x.count(b.size) }),
                    },
                    { label: t("block.weight"), value: <>{x.count(b.weight)}{NBSP}WU</> },
                    { label: t("block.reward"), value: <Amount units={b.reward} mode="ledger" /> },
                    { label: t("block.fees"), value: <Amount units={b.fees} mode="ledger" /> },
                    ...(b.unclaimed > 0 ? [{ label: t("block.unclaimed"), value: <Amount units={b.unclaimed} mode="ledger" /> }] : []),
                  ]}
                />
              </Figures>
            </div>

            <Section title={t("col.transactions")} className="block-txs">
              <DataTable
                caption={t("block.txs_caption", { height: x.count(b.height), page: x.count(b.page + 1), pages: x.count(b.pages) })}
                captionHidden
                reflow={false}
                rows={b.txs}
                rowKey={(r) => r.txid}
                columns={[
                  {
                    header: t("col.transaction"),
                    rowHeader: true,
                    cell: (r) => (
                      <span className="tx-cell">
                        <TxLink txid={r.txid} />
                        {r.coinbase && <span className="label tx-kind">{t("tx.coinbase")}</span>}
                      </span>
                    ),
                  },
                  {
                    header: t("block.in_out"),
                    hideNarrow: true,
                    cell: (r) => (r.coinbase ? t("block.new_coins", { outputs: r.outputs }) : `${r.inputs} → ${r.outputs}`),
                  },
                  { header: t("col.value_out"), align: "end", cell: (r) => <Amount units={r.value_out} mode="ledger" ticker={false} /> },
                  {
                    header: t("col.fee"),
                    align: "end",
                    hideNarrow: true,
                    cell: (r) => (r.fee === null ? "—" : <Amount units={r.fee} mode="ledger" ticker={false} />),
                  },
                ]}
              />
              {b.pages > 1 && (
                <Pager
                  label={t("pager.tx_pages")}
                  position={t("pager.page_of", { page: x.count(b.page + 1), pages: x.count(b.pages) })}
                  prev={b.page > 0 ? `/block/${b.hash}?page=${b.page - 1}` : null}
                  next={b.page + 1 < b.pages ? `/block/${b.hash}?page=${b.page + 1}` : null}
                  prevText={t("pager.previous")}
                  nextText={t("pager.next")}
                  renderLink={(to, text, rel) => (
                    <Link className="button button-quiet" to={to} rel={rel}>
                      {text}
                    </Link>
                  )}
                />
              )}
            </Section>
          </div>
        );
      }}
    </QueryView>
  );
}
