import { Amount, Digits, Hash, Ledger, NamePlate, Pager, Table, Time } from "@ltr/ui-kit";
import { keepPreviousData, useQuery } from "@tanstack/react-query";
import { Link, useParams, useSearchParams } from "react-router";
import { api, historyCursor } from "../api";
import { usePageTitle } from "../layout";
import { QrCode } from "../qr";
import { ExportCsv } from "./ExportCsv";
import { BlockLink, Figures, pageParam, QueryView, Section, TxLink } from "./common";

const TYPES: Record<string, string> = { p2pqh: "single key (ML-DSA-65)", p2pqms: "multisig (ML-DSA-65)" };

const QR_LABEL = "QR code of this address";

export function AddressPage() {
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
  usePageTitle("Address");

  return (
    <>
      <div className="page-head">
        <h1>Address</h1>
        {data.data && <span className="label head-tag">{TYPES[data.data.type] ?? data.data.type}</span>}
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
              <QrCode text={a.address} label={QR_LABEL} />
            </div>
            <div className="grid-12 address-top">
              <div className="col-figure">
                <NamePlate
                  label="Balance"
                  units={a.balance}
                  source={
                    a.pending_count > 0
                      ? `Confirmed only. ${a.pending_count} unconfirmed ${a.pending_count === 1 ? "transaction is" : "transactions are"} listed below.`
                      : "The total of its unspent outputs."
                  }
                />
              </div>
              <div className="col-context address-side">
                <Figures id="address-totals" title="Totals">
                  <Ledger
                    rows={[
                      { label: "Received", value: <Amount units={a.received} mode="ledger" /> },
                      { label: "Sent", value: <Amount units={a.sent} mode="ledger" /> },
                      { label: "Transactions", value: <Digits value={a.tx_count} /> },
                      { label: "Unspent outputs", value: <Digits value={a.utxo_count} /> },
                    ]}
                  />
                </Figures>
                {/* docs/EXPLORER.md, "What visitors should know (privacy)". */}
                <p className="marginal privacy-note">
                  Whoever runs this explorer can see the addresses you look up, with your IP address and the time. To
                  keep your own addresses private, run your own explorer next to your own node.
                </p>
              </div>
            </div>
            {a.pending.length > 0 && (
              <Section
                title="Unconfirmed"
                actions={
                  a.pending_count > a.pending.length ? (
                    <p className="section-note">
                      The newest <Digits value={a.pending.length} /> of <Digits value={a.pending_count} />.
                    </p>
                  ) : undefined
                }
              >
                <Table
                  caption="Mempool transactions touching this address"
                  captionHidden
                  reflow={false}
                  rows={a.pending}
                  rowKey={(t) => t.txid}
                  columns={[
                    { header: "Transaction", rowHeader: true, cell: (t) => <TxLink txid={t.txid} /> },
                    { header: "Seen", hideNarrow: true, cell: (t) => <Time unix={t.time} /> },
                    { header: "Change (LTR)", align: "end", cell: (t) => <Amount units={t.received - t.sent} signed mode="ledger" ticker={false} /> },
                  ]}
                />
              </Section>
            )}
            <Section title="Transactions" actions={a.tx_count > 0 ? <ExportCsv key={a.address} address={a.address} total={a.tx_count} /> : undefined}>
              {(() => {
                // The first page has nothing newer; past it, the number carried in the address (kept in range).
                const index = a.newer === null ? 0 : Math.min(Math.max(shown, 1), Math.max(a.pages - 1, 1));
                return (
                  <>
                    <Table
                      caption={`Confirmed transactions, newest first, page ${index + 1} of ${a.pages}`}
                      captionHidden
                      reflow={false}
                      rows={a.txs}
                      rowKey={(t) => t.txid}
                      empty="No confirmed transactions yet."
                      columns={[
                        { header: "Transaction", rowHeader: true, cell: (t) => <TxLink txid={t.txid} /> },
                        { header: "Block", hideNarrow: true, cell: (t) => <BlockLink height={t.height} /> },
                        { header: "Time", hideNarrow: true, cell: (t) => <Time unix={t.time} /> },
                        { header: "Change (LTR)", align: "end", cell: (t) => <Amount units={t.received - t.sent} signed mode="ledger" ticker={false} /> },
                      ]}
                    />
                    {(a.older !== null || a.newer !== null) && (
                      <Pager
                        label="Transaction pages"
                        position={`Page ${index + 1} of ${a.pages}`}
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
                title="Unspent outputs"
                actions={
                  a.utxo_count > a.utxos.length ? (
                    <p className="section-note">
                      The first <Digits value={a.utxos.length} /> of <Digits value={a.utxo_count} />.
                    </p>
                  ) : undefined
                }
              >
                <Table
                  caption="Unspent outputs of this address"
                  captionHidden
                  reflow={false}
                  rows={a.utxos}
                  rowKey={(u) => `${u.txid}:${u.vout}`}
                  columns={[
                    {
                      header: "Output",
                      rowHeader: true,
                      cell: (u) => (
                        <span className="tx-cell">
                          <span>
                            <TxLink txid={u.txid} keep={6} /> #{u.vout}
                          </span>
                          {u.coinbase && <span className="label tx-kind">coinbase</span>}
                        </span>
                      ),
                    },
                    { header: "Block", hideNarrow: true, cell: (u) => <BlockLink height={u.height} /> },
                    { header: "Value (LTR)", align: "end", cell: (u) => <Amount units={u.value} mode="ledger" ticker={false} /> },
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
