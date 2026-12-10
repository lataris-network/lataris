import {
  Amount,
  Digits,
  formatBytes,
  formatNumber,
  formatTime,
  Hash,
  Ledger,
  NamePlate,
  NBSP,
  Pager,
  Status,
  Table,
  Time,
  Work,
} from "@ltr/ui-kit";
import { keepPreviousData, useQuery } from "@tanstack/react-query";
import { Link, useParams, useSearchParams } from "react-router";
import { api } from "../api";
import { usePageTitle } from "../layout";
import { hashesPerBlock } from "../work";
import { Figures, pageParam, QueryView, Section, TxLink, WorkBehindView } from "./common";

export function BlockPage() {
  const { id = "" } = useParams();
  const [params] = useSearchParams();
  const page = pageParam(params);
  const block = useQuery({
    queryKey: ["block", id, page],
    queryFn: () => api.block(id, page),
    placeholderData: keepPreviousData,
  });
  usePageTitle(block.data ? `Block ${block.data.height}` : "Block");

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
                label="Block"
                value={<Digits value={b.height} />}
                source={
                  <>
                    Mined <Time unix={b.time} /> ·{" "}
                    <Status kind="done">
                      {formatNumber(b.confirmations)} {b.confirmations === 1 ? "confirmation" : "confirmations"}
                    </Status>
                  </>
                }
              />
              <nav className="neighbours" aria-label="Neighbouring blocks">
                {b.previousblockhash ? (
                  <Link className="button button-secondary" to={`/block/${b.previousblockhash}`} rel="prev">
                    ← Block {formatNumber(b.height - 1)}
                  </Link>
                ) : (
                  <span className="neighbour-off">Genesis block</span>
                )}
                {b.nextblockhash ? (
                  <Link className="button button-secondary" to={`/block/${b.nextblockhash}`} rel="next">
                    Block {formatNumber(b.height + 1)} →
                  </Link>
                ) : (
                  <span className="neighbour-off">Newest block</span>
                )}
              </nav>
            </div>

            <div className="grid-12 block-details">
              <Figures id="block-header" title="Header" className="col-figure">
                <Ledger
                  rows={[
                    { label: "Hash", value: <Hash value={b.hash} full copy /> },
                    {
                      label: "Previous block",
                      value: b.previousblockhash ? (
                        <Link to={`/block/${b.previousblockhash}`}>
                          <Hash value={b.previousblockhash} full />
                        </Link>
                      ) : (
                        "None (genesis block)"
                      ),
                    },
                    { label: "Merkle root", value: <Hash value={b.merkleroot} full /> },
                    { label: "Witness root", value: <Hash value={b.witnessroot} full /> },
                    {
                      label: "Time",
                      value: <time dateTime={new Date(b.time * 1000).toISOString()}>{formatTime(b.time)}</time>,
                    },
                    { label: "Version", value: b.version },
                    { label: "Bits", value: <code>{b.bits}</code> },
                    { label: "Nonce", value: <Digits value={b.nonce} /> },
                    {
                      label: "Difficulty",
                      value: work !== null ? <Work hashes={work} /> : `difficulty ${b.difficulty}`,
                      sub: work !== null ? `difficulty ${b.difficulty}` : undefined,
                    },
                  ]}
                />
              </Figures>
              <Figures
                id="block-contents"
                title="Contents"
                className="col-context"
                after={
                  <dl className="work-behind">
                    <div className="ledger-row">
                      <dt>Work behind it</dt>
                      <dd>
                        <WorkBehindView work={b.work_behind} />
                      </dd>
                    </div>
                  </dl>
                }
              >
                <Ledger
                  rows={[
                    { label: "Transactions", value: <Digits value={b.tx_count} /> },
                    { label: "Signatures", value: <Digits value={b.sigs} /> },
                    {
                      label: "Size",
                      value: formatBytes(b.size),
                      sub: (
                        <>
                          {formatNumber(b.size)}
                          {NBSP}bytes
                        </>
                      ),
                    },
                    { label: "Weight", value: <>{formatNumber(b.weight)}{NBSP}WU</> },
                    { label: "Reward", value: <Amount units={b.reward} mode="ledger" /> },
                    { label: "Fees", value: <Amount units={b.fees} mode="ledger" /> },
                    ...(b.unclaimed > 0 ? [{ label: "Left unclaimed", value: <Amount units={b.unclaimed} mode="ledger" /> }] : []),
                  ]}
                />
              </Figures>
            </div>

            <Section title="Transactions" className="block-txs">
              <Table
                caption={`Transactions in block ${b.height}, page ${b.page + 1} of ${b.pages}`}
                captionHidden
                reflow={false}
                rows={b.txs}
                rowKey={(t) => t.txid}
                columns={[
                  {
                    header: "Transaction",
                    rowHeader: true,
                    cell: (t) => (
                      <span className="tx-cell">
                        <TxLink txid={t.txid} />
                        {t.coinbase && <span className="label tx-kind">coinbase</span>}
                      </span>
                    ),
                  },
                  {
                    header: "Inputs → outputs",
                    hideNarrow: true,
                    cell: (t) => (t.coinbase ? `new coins → ${t.outputs}` : `${t.inputs} → ${t.outputs}`),
                  },
                  { header: "Value out (LTR)", align: "end", cell: (t) => <Amount units={t.value_out} mode="ledger" ticker={false} /> },
                  {
                    header: "Fee (LTR)",
                    align: "end",
                    hideNarrow: true,
                    cell: (t) => (t.fee === null ? "—" : <Amount units={t.fee} mode="ledger" ticker={false} />),
                  },
                ]}
              />
              {b.pages > 1 && (
                <Pager
                  label="Transaction pages"
                  position={`Page ${b.page + 1} of ${b.pages}`}
                  prev={b.page > 0 ? `/block/${b.hash}?page=${b.page - 1}` : null}
                  next={b.page + 1 < b.pages ? `/block/${b.hash}?page=${b.page + 1}` : null}
                  prevText="Previous"
                  nextText="Next"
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
