import { Amount, Digits, formatBytes, formatNumber, Hash, Pager, Table, Time } from "@ltr/ui-kit";
import { keepPreviousData, useQuery } from "@tanstack/react-query";
import { Link, useSearchParams } from "react-router";
import { api, type BlockListItem } from "../api";
import { usePageTitle } from "../layout";
import { formatSeconds } from "../insight";
import { formatSpan } from "../strip";
import { BlockLink, QueryView } from "./common";

const LIMIT = 20;

export function BlocksPage() {
  usePageTitle("Blocks");
  const [params] = useSearchParams();
  const raw = params.get("before");
  const before = raw !== null && /^\d+$/.test(raw) ? Number(raw) : undefined;
  const blocks = useQuery({
    queryKey: ["blocks", before],
    queryFn: () => api.blocks(before),
    placeholderData: keepPreviousData,
  });
  const summary = useQuery({ queryKey: ["summary"], queryFn: api.summary });
  const top = (summary.data?.tip?.height ?? 0) + 1;

  return (
    <>
      <div className="page-head">
        <h1>Blocks</h1>
      </div>
      <QueryView query={blocks} what="blocks">
        {(page) => {
          const first = page.blocks[0]?.height;
          const last = page.blocks.at(-1)?.height;
          const newer = before !== undefined && before + LIMIT < top ? `/blocks?before=${before + LIMIT}` : before !== undefined ? "/blocks" : null;
          // The time since the block before, read from the next row down (the oldest row of a page has none).
          const after = new Map<number, number | null>(
            page.blocks.map((b, i) => {
              const older = page.blocks[i + 1] as BlockListItem | undefined;
              return [b.height, older && older.height === b.height - 1 ? b.time - older.time : null];
            }),
          );
          return (
            <section className="blocks-ledger" aria-labelledby="blocks-range">
              {/* The page's range is its heading, set like a ledger's folio: from the newest height to the oldest. */}
              <h2 className="folio" id="blocks-range">
                {first !== undefined && last !== undefined ? (
                  <>
                    <span className="visually-hidden">Blocks </span>
                    <Digits value={first} />
                    <span className="folio-dash" aria-hidden="true">
                      {" "}–{" "}
                    </span>
                    <span className="visually-hidden"> to </span>
                    <Digits value={last} />
                  </>
                ) : (
                  "No blocks"
                )}
              </h2>
              <Table
                caption="Blocks on the active chain, newest first"
                captionHidden
                reflow={false}
                rows={page.blocks}
                rowKey={(b) => b.hash}
                empty="No blocks at these heights."
                columns={[
                  { header: "Height", rowHeader: true, cell: (b) => <BlockLink height={b.height} hash={b.hash} /> },
                  { header: "Hash", hideNarrow: true, cell: (b) => <Hash value={b.hash} /> },
                  { header: "Mined", cell: (b) => <Time unix={b.time} /> },
                  {
                    header: "Interval",
                    align: "end",
                    hideNarrow: true,
                    cell: (b) => {
                      const v = after.get(b.height);
                      // A block may carry a time before its parent's ([BLK-7]): shown as a negative span, not as 0.
                      return v === null || v === undefined ? "—" : v < 0 ? formatSeconds(v) : formatSpan(v);
                    },
                  },
                  { header: "Transactions", align: "end", hideNarrow: true, cell: (b) => <Digits value={b.tx_count} /> },
                  { header: "Size", align: "end", hideNarrow: true, cell: (b) => formatBytes(b.size) },
                  { header: "Fees (LTR)", align: "end", hideNarrow: true, cell: (b) => <Amount units={b.fees} mode="ledger" ticker={false} /> },
                  { header: "Reward (LTR)", align: "end", cell: (b) => <Amount units={b.reward} mode="ledger" ticker={false} /> },
                ]}
              />
              <Pager
                label="Block pages"
                position={`Up to height ${formatNumber((before ?? top) - 1)}`}
                prev={newer}
                next={page.next !== null ? `/blocks?before=${page.next}` : null}
                renderLink={(to, text, rel) => (
                  <Link className="button button-quiet" to={to} rel={rel}>
                    {text}
                  </Link>
                )}
              />
            </section>
          );
        }}
      </QueryView>
    </>
  );
}
