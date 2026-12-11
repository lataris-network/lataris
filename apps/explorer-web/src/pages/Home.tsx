import { Amount, Digits, Hash, Ledger, Loading, NamePlate, NBSP, usePwa, useTick } from "@ltr/ui-kit";
import { useQuery } from "@tanstack/react-query";
import { useId, useRef } from "react";
import { Link } from "react-router";
import { api, type BlockListItem } from "../api";
import { StripDrawing, StripNote } from "../blockstrip";
import { slotView } from "../connection";
import { rich, TimeText, WorkText } from "../i18n/parts";
import { useTexts } from "../i18n/use";
import { usePageTitle } from "../layout";
import { formatRate } from "../insight";
import { overviewLede } from "../network";
import { hashesPerBlock } from "../work";
import { BlockLink, DataTable, Figures, QueryView, Section } from "./common";

/** How many blocks the strip draws. */
const STRIP_BLOCKS = 60;

/** The blocks the hash rate is estimated over: the mining page's default window, which the API also uses, so the
 * two pages give the same figure (the API answers 30, 120, 500 or 1 000 only). */
const RATE_WINDOW = 120;

export function HomePage() {
  const x = useTexts();
  const { t } = x;
  usePageTitle(t("nav.overview"));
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
        <h1>{t("nav.overview")}</h1>
        {summary.data && <p className="lede">{overviewLede(summary.data.network, x)}</p>}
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
                    label={t("home.tip")}
                    value={s.tip ? <Digits value={s.tip.height} /> : "—"}
                    source={
                      s.tip ? (
                        rich(x, "home.found", {
                          when: <TimeText x={x} unix={s.tip.time} />,
                          hash: (
                            <Link to={`/block/${s.tip.hash}`}>
                              <Hash value={s.tip.hash} />
                            </Link>
                          ),
                        })
                      ) : (
                        t("home.no_blocks")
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
                        <p className="empty">{t("home.strip_waiting")}</p>
                      ) : strip.isError ? (
                        <p className="empty">{t("home.strip_failed")}</p>
                      ) : (
                        <Loading what="" text={t("home.strip_loading")} />
                      )}
                    </div>
                  )}
                </div>
              </div>
              <div className="overview-side">
                <Figures id="network-figures" title={t("home.figures")} className="overview-context">
                  <Ledger
                    rows={[
                      { label: t("home.supply"), value: <Amount units={s.supply} /> },
                      {
                        label: t("col.difficulty"),
                        value: work !== null ? <WorkText x={x} hashes={work} /> : s.difficulty,
                        sub: work !== null ? t("home.difficulty_raw", { value: s.difficulty }) : undefined,
                      },
                      {
                        // The mining page's estimate, to the same three decimal places (the summary's whole
                        // hashes per second would read "—" on a network under 1 H/s); "—" only with its reason.
                        label: t("col.hashrate"),
                        value: rate ? formatRate(rate.hashes_per_second, x) : "—",
                        sub: rate
                          ? t("home.rate_over", { blocks: x.n("blocks", rate.blocks) })
                          : slotView(mining, online) === "waiting"
                            ? t("home.rate_waiting")
                            : mining.isError
                            ? t("home.rate_failed")
                            : mining.isPending
                              ? t("home.rate_loading")
                              : t("home.rate_few"),
                      },
                      {
                        label: t("nav.mempool"),
                        value: <Link to="/mempool">{x.n("txs", s.mempool.count)}</Link>,
                        sub: s.mempool.count > 0 ? <>{x.count(s.mempool.vsize)}{NBSP}vB</> : undefined,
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
            <Section title={t("home.latest")} className="latest-blocks" actions={<Link to="/blocks">{t("home.all_blocks")}</Link>}>
              <DataTable
                caption={t("home.latest_caption")}
                captionHidden
                reflow={false}
                rows={s.blocks}
                rowKey={(b) => b.hash}
                rowClass={fresh}
                empty={t("home.no_blocks")}
                columns={[
                  { header: t("col.height"), rowHeader: true, cell: (b) => <BlockLink height={b.height} hash={b.hash} /> },
                  { header: t("col.hash"), hideNarrow: true, cell: (b) => <Hash value={b.hash} /> },
                  { header: t("col.mined"), cell: (b) => <TimeText x={x} unix={b.time} /> },
                  { header: t("col.transactions"), align: "end", hideNarrow: true, cell: (b) => <Digits value={b.tx_count} /> },
                  { header: t("col.weight"), align: "end", hideNarrow: true, cell: (b) => <Digits value={b.weight} /> },
                  { header: t("col.reward"), align: "end", cell: (b) => <Amount units={b.reward} mode="ledger" ticker={false} /> },
                ]}
              />
            </Section>
          </div>
        )}
      </QueryView>
    </>
  );
}
