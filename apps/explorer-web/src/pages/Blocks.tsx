import { Amount, Digits, Hash, Pager } from "@ltr/ui-kit";
import { keepPreviousData, useQuery } from "@tanstack/react-query";
import { Link, useSearchParams } from "react-router";
import { api, type BlockListItem } from "../api";
import { TimeText } from "../i18n/parts";
import { useTexts } from "../i18n/use";
import { usePageTitle } from "../layout";
import { formatSeconds } from "../insight";
import { formatSpan } from "../strip";
import { BlockLink, DataTable, QueryView } from "./common";

const LIMIT = 20;

export function BlocksPage() {
  const x = useTexts();
  const { t } = x;
  usePageTitle(t("nav.blocks"));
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
        <h1>{t("nav.blocks")}</h1>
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
              <h2 className="folio" id="blocks-range" aria-label={first !== undefined && last !== undefined ? t("blocks.range", { first: x.count(first), last: x.count(last) }) : undefined}>
                {first !== undefined && last !== undefined ? (
                  <>
                    <span aria-hidden="true">
                      <Digits value={first} />
                      <span className="folio-dash">
                        {" "}–{" "}
                      </span>
                      <Digits value={last} />
                    </span>
                  </>
                ) : (
                  t("blocks.none")
                )}
              </h2>
              <DataTable
                caption={t("blocks.caption")}
                captionHidden
                reflow={false}
                rows={page.blocks}
                rowKey={(b) => b.hash}
                empty={t("blocks.empty")}
                columns={[
                  { header: t("col.height"), rowHeader: true, cell: (b) => <BlockLink height={b.height} hash={b.hash} /> },
                  { header: t("col.hash"), hideNarrow: true, cell: (b) => <Hash value={b.hash} /> },
                  { header: t("col.mined"), cell: (b) => <TimeText x={x} unix={b.time} /> },
                  {
                    header: t("col.interval"),
                    align: "end",
                    hideNarrow: true,
                    cell: (b) => {
                      const v = after.get(b.height);
                      // A block may carry a time before its parent's ([BLK-7]): shown as a negative span, not as 0.
                      return v === null || v === undefined ? "—" : v < 0 ? formatSeconds(v, x) : formatSpan(v, x);
                    },
                  },
                  { header: t("col.transactions"), align: "end", hideNarrow: true, cell: (b) => <Digits value={b.tx_count} /> },
                  { header: t("col.size"), align: "end", hideNarrow: true, cell: (b) => x.si(b.size, "B") },
                  { header: t("col.fees"), align: "end", hideNarrow: true, cell: (b) => <Amount units={b.fees} mode="ledger" ticker={false} /> },
                  { header: t("col.reward"), align: "end", cell: (b) => <Amount units={b.reward} mode="ledger" ticker={false} /> },
                ]}
              />
              <Pager
                label={t("blocks.pages")}
                position={t("blocks.up_to", { height: x.count((before ?? top) - 1) })}
                prevText={t("pager.newer")}
                nextText={t("pager.older")}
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
