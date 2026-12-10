import { Amount, Digits, formatNumber, NBSP, Hash, Ledger, Loading, NamePlate, Table, Time, usePwa, useTick, Work } from "@ltr/ui-kit";
import { useQuery } from "@tanstack/react-query";
import { useId, useRef } from "react";
import { Link } from "react-router";
import { api, type BlockListItem } from "../api";
import { StripDrawing, StripNote } from "../blockstrip";
import { slotView } from "../connection";
import { usePageTitle } from "../layout";
import { formatRate } from "../insight";
import { overviewLede } from "../network";
import { hashesPerBlock } from "../work";
import { BlockLink, Figures, QueryView, Section } from "./common";

/** How many blocks the strip draws. */
const STRIP_BLOCKS = 60;

/** The blocks the hash rate is estimated over: the mining page's default window, which the API also uses, so the
 * two pages give the same figure (the API answers 30, 120, 500 or 1 000 only). */
const RATE_WINDOW = 120;

export function HomePage() {
  usePageTitle("Overview");
  useTick(15_000);
  const ids = useId();
  const summary = useQuery({ queryKey: ["summary"], queryFn: api.summary });
  const tipHash = summary.data?.tip?.hash;
  // The strip's blocks, the tip's header (its bits give the work per block) and the target spacing.
  const strip = useQuery({ queryKey: ["blocks", "strip", STRIP_BLOCKS], queryFn: () => api.blocks(undefined, STRIP_BLOCKS) });
  const tip = useQuery({
    queryKey: ["block", tipHash ?? "", 0],
    queryFn: () => api.block(tipHash ?? "", 0),
    enabled: tipHash !== undefined,
  });
  const mining = useQuery({ queryKey: ["mining", RATE_WINDOW], queryFn: () => api.mining(RATE_WINDOW) });
  const rate = mining.data?.hashrate;
  // Blocks above the height first shown are new: the strip draws them in, the table marks them.
  const seen = useRef<number | null>(null);
  if (seen.current === null && summary.data?.tip) seen.current = summary.data.tip.height;
  const fresh = (b: BlockListItem) => (seen.current !== null && b.height > seen.current ? "fresh" : undefined);
  const work = tip.data && tip.data.hash === tipHash ? hashesPerBlock(tip.data.bits) : null;
  // Without a connection a slot with nothing yet says it will fill in when the connection returns.
  const { online } = usePwa();
  const stripView = slotView(strip, online);

  return (
    <>
      <div className="page-head overview-head">
        <h1>Overview</h1>
        {summary.data && <p className="lede">{overviewLede(summary.data.network)}</p>}
      </div>
      <QueryView query={summary} what="overview">
        {(s) => (
          <div className="stack">
            {/* At 1024 px and up two stacks: the tip height on its name plate and the strip (columns 1–8), the
                network figures on their sheet and the strip's note (9–12). Below that the stacks dissolve and their
                parts take the order plate, figures, strip, note (app.css). */}
            <div className="grid-12 overview">
              <div className="overview-main">
                <div className="overview-figure">
                  <NamePlate
                    id="tip"
                    label="Tip height"
                    value={s.tip ? <Digits value={s.tip.height} /> : "—"}
                    source={
                      s.tip ? (
                        <>
                          Found <Time unix={s.tip.time} /> ·{" "}
                          <Link to={`/block/${s.tip.hash}`}>
                            <Hash value={s.tip.hash} />
                          </Link>
                        </>
                      ) : (
                        "No blocks yet."
                      )
                    }
                  />
                </div>
                <div className="overview-strip">
                  {strip.data ? (
                    <StripDrawing blocks={strip.data.blocks} freshAbove={seen.current} labelId={`${ids}-label`} summaryId={`${ids}-summary`} />
                  ) : (
                    <div className="sheet strip-wait">
                      {stripView === "waiting" ? (
                        <p className="empty">Recent blocks will appear when the connection returns.</p>
                      ) : strip.isError ? (
                        <p className="empty">Recent blocks could not be loaded.</p>
                      ) : (
                        <Loading what="recent blocks" />
                      )}
                    </div>
                  )}
                </div>
              </div>
              <div className="overview-side">
                <Figures id="network-figures" title="Network figures" className="overview-context">
                  <Ledger
                    rows={[
                      { label: "Supply", value: <Amount units={s.supply} /> },
                      {
                        label: "Difficulty",
                        value: work !== null ? <Work hashes={work} /> : s.difficulty,
                        sub: work !== null ? `difficulty ${s.difficulty}` : undefined,
                      },
                      {
                        // The mining page's estimate, to the same three decimal places (the summary's whole
                        // hashes per second would read "—" on a network under 1 H/s); "—" only with its reason.
                        label: "Hash rate",
                        value: rate ? formatRate(rate.hashes_per_second) : "—",
                        sub: rate
                          ? `estimate over ${formatNumber(rate.blocks)} blocks`
                          : slotView(mining, online) === "waiting"
                            ? "appears when the connection returns"
                            : mining.isError
                            ? "could not be loaded"
                            : mining.isPending
                              ? "loading…"
                              : "not enough blocks yet",
                      },
                      {
                        label: "Mempool",
                        value: (
                          <Link to="/mempool">
                            {formatNumber(s.mempool.count)} {s.mempool.count === 1 ? "tx" : "txs"}
                          </Link>
                        ),
                        sub: s.mempool.count > 0 ? <>{formatNumber(s.mempool.vsize)}{NBSP}vB</> : undefined,
                      },
                    ]}
                  />
                </Figures>
                {strip.data && (
                  <div className="overview-note">
                    <StripNote blocks={strip.data.blocks} targetSpacing={mining.data?.target_spacing ?? null} summaryId={`${ids}-summary`} />
                  </div>
                )}
              </div>
            </div>
            <Section title="Latest blocks" className="latest-blocks" actions={<Link to="/blocks">All blocks</Link>}>
              <Table
                caption="The ten most recent blocks, newest first"
                captionHidden
                reflow={false}
                rows={s.blocks}
                rowKey={(b) => b.hash}
                rowClass={fresh}
                empty="No blocks yet."
                columns={[
                  { header: "Height", rowHeader: true, cell: (b) => <BlockLink height={b.height} hash={b.hash} /> },
                  { header: "Hash", hideNarrow: true, cell: (b) => <Hash value={b.hash} /> },
                  { header: "Mined", cell: (b) => <Time unix={b.time} /> },
                  { header: "Transactions", align: "end", hideNarrow: true, cell: (b) => <Digits value={b.tx_count} /> },
                  { header: "Weight (WU)", align: "end", hideNarrow: true, cell: (b) => <Digits value={b.weight} /> },
                  { header: "Reward (LTR)", align: "end", cell: (b) => <Amount units={b.reward} mode="ledger" ticker={false} /> },
                ]}
              />
            </Section>
          </div>
        )}
      </QueryView>
    </>
  );
}
