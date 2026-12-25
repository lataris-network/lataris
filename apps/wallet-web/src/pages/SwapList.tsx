import { EmptyState, ErrorMessage, Hash, Ledger, Loading, Status, Table, Time } from "@ltr/ui-kit";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link } from "react-router";
import { usePageTitle } from "../layout";
import { useLoaded } from "../wallet";
import { errorText } from "./common";
import { BrowserOnly, CoinAmount, SwapsUnavailable, UnlockLink } from "./Swap";
import { headline, isBrowserBuild, needsUnlock, reasonText, type Restored, stateLamp, type SwapStatus, swaps, useSwapInfo } from "./SwapApi";
import { t } from "../i18n/t";

export function SwapListPage() {
  usePageTitle(t("swap.your_swaps"));
  const browser = isBrowserBuild();
  const info = useSwapInfo();
  const list = useQuery({ queryKey: ["swaps", "list"], queryFn: swaps.list, enabled: !browser, refetchInterval: 10_000 });
  const unavailable = info.data && !info.data.available ? reasonText(info.data.reason) : null;
  let body;
  if (browser) body = <BrowserOnly />;
  // Not available here: say why first; swaps from before stay listed under it.
  else if (unavailable)
    body = (
      <>
        <SwapsUnavailable text={unavailable} />
        {list.data && list.data.length > 0 && <SwapTable rows={list.data} />}
      </>
    );
  else if (list.isPending) body = <Loading what={t("swap.your_swaps_lower")} />;
  else if (list.isError) body = <ErrorMessage title={t("swap.could_not_load_your_swaps")} detail={errorText(list.error)} />;
  else
    body = (
      <>
        {list.data.length === 0 ? (
          <EmptyState
            action={
              <Link className="button button-quiet" to="/swap">
                {t("swap.start_a_swap")}
              </Link>
            }
          >
            {t("swap.no_swaps_yet")}
          </EmptyState>
        ) : (
          <SwapTable rows={list.data} />
        )}
        <RestoreSwaps />
      </>
    );
  return (
    <div className="swap-page">
      <div className="page-head">
        <h1>{t("swap.your_swaps")}</h1>
      </div>
      {body}
    </div>
  );
}

function SwapTable({ rows }: { rows: SwapStatus[] }) {
  return (
    <Table
      moreLabel={t("common.more_columns")}
      caption={t("swap.your_swaps_newest_first")}
      captionHidden
      reflow={false}
      rows={rows}
      rowKey={(s) => s.id}
      columns={[
        {
          header: t("swap.swap"),
          rowHeader: true,
          cell: (s) => <Link to={`/swaps/${s.id}`}>{headline(s)}</Link>,
        },
        {
          header: t("swap.status"),
          cell: (s) => {
            const lamp = stateLamp(s);
            return (
              <Status kind={lamp.kind} tone={lamp.tone}>
                {lamp.text}
              </Status>
            );
          },
        },
        {
          header: t("swap.in_exchange"),
          align: "end",
          hideNarrow: true,
          cell: (s) => <CoinAmount units={s.get_units} asset={s.get_asset} mode="ledger" />,
        },
        {
          header: t("swap.started"),
          hideNarrow: true,
          cell: (s) => (s.created !== null ? <Time unix={s.created} /> : "—"),
        },
      ]}
    />
  );
}

/** Find swaps again from the recovery words (a restored wallet, another device): it reads both chains. */
export function RestoreSwaps() {
  const wallet = useLoaded();
  const client = useQueryClient();
  const note = useSwapInfo().data?.restore_note;
  const restore = useMutation({
    mutationFn: swaps.restore,
    onSuccess: () => {
      void client.invalidateQueries({ queryKey: ["swaps"] });
      void client.invalidateQueries({ queryKey: ["swapinfo"] });
    },
  });
  return (
    <div className="restore-swaps">
      <p className="hint">{t("swap.a_swap_from_before_a_restore_is_found_again")}</p>
      {note && !restore.isSuccess && (
        <p className="attention-detail" role="status">
          {note}
        </p>
      )}
      {wallet?.locked ? (
        <UnlockLink from="/swaps" className="button button-quiet">
          {t("swap.unlock_to_look_for_swaps")}
        </UnlockLink>
      ) : (
        <button type="button" className="button-quiet" onClick={() => restore.mutate()} disabled={restore.isPending}>
          {t("swap.look_for_swaps_in_the_recovery_words")}
        </button>
      )}
      {restore.isPending && (
        <p className="loading" role="status">
          {t("swap.looking_through_both_chains")}
        </p>
      )}
      {restore.isSuccess && <RestoreResult r={restore.data} />}
      {restore.isError && (
        <p className="field-error" role="alert">
          {needsUnlock(restore.error) ? (
            <>
              {t("swap.unlock_the_wallet_first")} <UnlockLink from="/swaps">{t("swap.unlock")}</UnlockLink>
            </>
          ) : (
            errorText(restore.error)
          )}
        </p>
      )}
    </div>
  );
}

function RestoreResult({ r }: { r: Restored }) {
  return (
    <div className="stack-s">
      <p role="status">
        {r.restored === 0 ? t("swap.no_swaps_found") : t("swap.found_swaps", { count: r.restored })}
      </p>
      {r.note !== undefined && <p className="attention-detail">{r.note}</p>}
      {r.deposits.length > 0 && (
        <>
          <Ledger
            label={t("swap.bitcoin_at_swap_addresses")}
            rows={r.deposits.map((d) => ({
              key: d.address,
              label: <Hash value={d.address} />,
              value: <CoinAmount units={d.value_units} asset="BTC" mode="ledger" />,
              sub: d.attached ? t("swap.part_of_a_swap") : t("swap.not_part_of_any_swap"),
            }))}
          />
          <p className="hint">{t("swap.bitcoin_at_an_address_of_no_swap_stays")}</p>
        </>
      )}
    </div>
  );
}
