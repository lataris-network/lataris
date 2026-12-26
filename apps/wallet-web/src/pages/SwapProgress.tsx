import { amountParts, ErrorMessage, formatDate, Hash, Icon, Loading, Status, useTick, VisuallyHidden, withNetworkNames } from "@ltr/ui-kit";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Fragment, type ReactNode, useId, useState } from "react";
import { Link, useLocation, useParams } from "react-router";
import { usePageTitle } from "../layout";
import { QrCode } from "../qr";
import { errorText } from "./common";
import { BrowserOnly, CoinAmount, Num, Rate, SwapsUnavailable, UnlockLink } from "./Swap";
import { ConfirmAmount } from "./SwapConfirm";
import { SweepDeposit } from "./SwapSweep";
import {
  type Asset,
  assetName,
  attentionText,
  bitcoinUri,
  bumpText,
  chainName,
  chainOf,
  confirmationsText,
  type Deposit,
  durationParts,
  durationText,
  hasDepositLeft,
  headline,
  isBrowserBuild,
  isEvm,
  type Leg,
  needsUnlock,
  nextText,
  type Phase,
  rateUnits,
  reasonText,
  secondsLeft,
  stateLamp,
  type StepKind,
  type SwapStatus,
  swaps,
  timeMore,
  track,
  useSwapInfo,
} from "./SwapApi";
import { t } from "../i18n/t";

/** Where a React node goes in a sentence from the catalogue: the placeholder is given this mark, and
 * the sentence is cut there. Private-use characters, never in real text. */
const SLOT_A = "\u{E000}";
const SLOT_B = "\u{E001}";

/** A sentence with up to two nodes put where its placeholders were filled with SLOT_A and SLOT_B. */
function rich(text: string, a: ReactNode, b?: ReactNode): ReactNode {
  return text.split(/([\u{E000}\u{E001}])/u).map((part, i) => (
    <Fragment key={i}>{part === SLOT_A ? a : part === SLOT_B ? b : part}</Fragment>
  ));
}

/** The asset a step names after the maker takes it ("Halden then takes the Bitcoin"). */
function takenName(a: Asset): string {
  return a === "BTC" ? t("swap.bitcoin") : a;
}

export function SwapProgressPage() {
  const { id = "" } = useParams();
  const browser = isBrowserBuild();
  const info = useSwapInfo();
  const swap = useQuery({
    queryKey: ["swaps", "one", id],
    queryFn: () => swaps.get(id),
    enabled: !browser && id !== "",
    refetchInterval: 3000,
  });
  usePageTitle(swap.data ? headline(swap.data) : t("swap.swap"));
  if (browser || swap.isPending || swap.isError) {
    return (
      <div className="swap-page">
        <div className="page-head">
          <h1>{t("swap.swap")}</h1>
        </div>
        {browser ? (
          <BrowserOnly />
        ) : swap.isPending ? (
          <Loading what={t("swap.the_swap")} />
        ) : info.data && !info.data.available ? (
          <SwapsUnavailable text={reasonText(info.data.reason)} />
        ) : (
          <ErrorMessage title={t("swap.could_not_load_the_swap")} detail={errorText(swap.error)} />
        )}
      </div>
    );
  }
  return <SwapRun s={swap.data} readAt={swap.dataUpdatedAt} />;
}

function SwapRun({ s, readAt }: { s: SwapStatus; readAt: number }) {
  useTick(1000);
  const now = Date.now();
  const left = (secs: number) => secondsLeft(secs, readAt, now);
  const { pathname } = useLocation();
  const ids = useId();
  const lamp = stateLamp(s);
  const steps = track(s);
  const finished = s.state === "done" || s.state === "refunded" || s.state === "lost" || s.state === "abandoned";
  const plate = plateOf(s, left);
  const plateId = `${ids}-plate`;
  const claiming = !finished && (s.next === "claim" || s.next === "wait_claim" || s.state === "claiming");
  const unlockNotice = !s.keys_in_memory && !finished;
  const attention = s.attention.filter((a) => !(unlockNotice && a.code === "unlock_needed"));
  const ltrUnits = s.pay_asset === "LTR" ? s.pay_units : s.get_units;
  const btcUnits = s.pay_asset === "LTR" ? s.get_units : s.pay_units;
  const rateAsset = s.pay_asset === "LTR" ? s.get_asset : s.pay_asset;
  const evm = isEvm(s.direction);
  const bumps = s.ltr_fees ?? [];
  return (
    <div className="swap-page">
      <div className="page-head swap-head">
        <h1>{headline(s)}</h1>
        <p className="swap-state">
          <Status kind={lamp.kind} tone={lamp.tone}>
            {lamp.text}
          </Status>
        </p>
      </div>
      {(unlockNotice || attention.length > 0 || s.state === "lost" || s.state === "abandoned") && (
        <div className="swap-notices">
          {unlockNotice && (
            <div className="notice notice-warn" role="status">
              <p>
                {t("swap.unlock_the_wallet_to_continue_this_swap")} <UnlockLink from={pathname}>{t("swap.unlock")}</UnlockLink>
              </p>
            </div>
          )}
          {attention.map((a, i) => (
            <div className="notice notice-warn swap-attention" role="status" key={`${a.code}${i}`}>
              <p>
                <strong>{t("swap.needs_attention")}</strong> {attentionText(a.code, s.maker.name, evm)}
              </p>
              {a.detail && (
                <details>
                  <summary>
                    <Icon name="disclosure" size={18} />
                    {t("swap.details")}
                  </summary>
                  <p className="attention-detail">{withNetworkNames(a.detail)}</p>
                </details>
              )}
            </div>
          ))}
          {s.state === "lost" && (
            <div className="notice notice-warn" role="note">
              <p>{t("swap.the_maker_took_your_coins_and_its_own_back")}</p>
            </div>
          )}
          {s.state === "abandoned" && (
            <div className="notice" role="note">
              <p>{hasDepositLeft(s) ? t("swap.this_swap_stopped_with_coins_at_the_deposit") : t("swap.this_swap_stopped_before_your_coins_were_locked")}</p>
            </div>
          )}
        </div>
      )}
      <div className="swap-run">
        <section className="panel track-plate" aria-labelledby={`${ids}-track`}>
          <h2 id={`${ids}-track`} className="visually-hidden">
            {t("swap.steps")}
          </h2>
          <ol className="track">
            {steps.map((st, i) => (
              <TrackStep key={st.kind} n={i + 1} kind={st.kind} phase={st.phase} s={s} left={left} />
            ))}
          </ol>
        </section>

        <aside className="swap-side refund" {...(plate ? { "aria-labelledby": plateId } : { "aria-label": t("swap.about_this_swap") })}>
          {plate && (
            <div className="figure figure-plate refund-plate">
              <h2 id={plateId} className="figure-heading">
                <span className="figure-label">{plate.label}</span> <span className="figure-value">{plate.value}</span>
              </h2>
              {plate.source && <p className="figure-source">{plate.source}</p>}
            </div>
          )}
          {claiming && (
            <div className="notice keep-open" role="note">
              <p>{t("swap.keep_the_wallet_open_until_the_claim")}</p>
            </div>
          )}
          <dl className="ledger run-ledger">
            <div className="ledger-row">
              <dt>{t("swap.maker")}</dt>
              <dd className="ledger-text">{s.maker.name}</dd>
            </div>
            <div className="ledger-row">
              <dt>{t("swap.rate")}</dt>
              <dd>
                <Rate units={rateUnits(ltrUnits, btcUnits)} asset={rateAsset} />
              </dd>
            </div>
            {s.sweep && (
              <div className="ledger-row">
                <dt>{t("swap.your_ethereum_address")}</dt>
                <dd className="ledger-text">
                  {rich(s.sweep.done ? t("swap.sent_on_to_address", { address: SLOT_A }) : t("swap.sending_on_to_address", { address: SLOT_A }), <Hash value={s.sweep.to} />)}
                </dd>
              </div>
            )}
            <div className="ledger-row">
              <dt>{t("swap.started")}</dt>
              <dd>{s.created !== null ? formatDate(s.created) : "—"}</dd>
            </div>
            {bumps.length > 0 && (
              <div className="ledger-row">
                <dt>{t("swap.fees_raised")}</dt>
                <dd className="ledger-text">
                  <ul className="fee-bumps">
                    {bumps.map((b, i) => (
                      <li key={`${b.txid}${i}`}>
                        {bumpText(b)} <Hash value={b.txid} />
                      </li>
                    ))}
                  </ul>
                </dd>
              </div>
            )}
            {s.restored && (
              <div className="ledger-row">
                <dt>{t("swap.found")}</dt>
                <dd className="ledger-text">{t("swap.in_the_recovery_words")}</dd>
              </div>
            )}
          </dl>
          {!finished && !s.can_confirm && <p className="hint">{t("swap.you_can_close_this_page")}</p>}
          <ConfirmAmount key={s.id} s={s} />
          <SwapActions s={s} />
          <SweepDeposit s={s} />
        </aside>
      </div>
    </div>
  );
}

/** A span of time on the name plate: each figure engraved large, its unit small after it. */
function Duration({ seconds }: { seconds: number }) {
  const unitTitle = { h: t("swap.hours"), min: t("swap.minutes"), s: t("swap.seconds") };
  const unitText = { h: t("swap.unit_h"), min: t("swap.unit_min"), s: t("swap.unit_s") };
  return (
    <>
      {durationParts(seconds).map((p) => (
        <Fragment key={p.unit}>
          <span className="num">{p.value}</span>
          <abbr className="figure-unit" title={unitTitle[p.unit]}>
            {unitText[p.unit]}
          </abbr>
        </Fragment>
      ))}
    </>
  );
}

/** An amount on the name plate. */
function PlateAmount({ units, asset }: { units: number; asset: Asset }) {
  return (
    <>
      <Num parts={amountParts(units)} />
      <abbr className="figure-unit" title={assetName(asset)}>
        {asset}
      </abbr>
    </>
  );
}

/** The view's key figure: the refund countdown while the swap runs, else what is most worth knowing. */
function plateOf(s: SwapStatus, left: (secs: number) => number): { label: string; value: ReactNode; source?: ReactNode } | null {
  const pay = <CoinAmount units={s.pay_units} asset={s.pay_asset} />;
  const ltr = s.pay_asset === "LTR";
  const evm = isEvm(s.direction);
  switch (s.state) {
    case "accepted":
    case "locked":
    case "claiming": {
      if (!s.own_lock?.txid) {
        return {
          label: t("swap.time_left_to_lock"),
          value: <Duration seconds={left(s.fund_by_in)} />,
          source: ltr
            ? t("swap.if_your_ltr_are_not_locked_by_then")
            : evm
              ? t("swap.if_your_coins_are_not_locked_by_then", { asset: s.pay_asset })
              : t("swap.if_your_bitcoin_is_not_locked_by_then"),
        };
      }
      if ((s.state === "claiming" || s.step === 3) && s.claim_window_in !== null) {
        return {
          label: t("swap.time_left_to_claim"),
          value: <Duration seconds={left(s.claim_window_in)} />,
          source: t("swap.your_wallet_claims_by_itself_while_open"),
        };
      }
      const when = formatDate(s.refund_at);
      return {
        label: t("swap.automatic_refund_in"),
        value: <Duration seconds={left(s.refund_in)} />,
        source: rich(
          ltr
            ? t("swap.if_the_swap_stops_your_ltr_come_back", { amount: SLOT_A, when })
            : evm
              ? t("swap.if_the_swap_stops_your_coins_come_back_eth", { amount: SLOT_A, when })
              : t("swap.if_the_swap_stops_your_bitcoin_comes_back", { amount: SLOT_A, when }),
          pay,
        ),
      };
    }
    case "done":
      return {
        label: t("swap.claimed"),
        value: <PlateAmount units={s.get_units} asset={s.get_asset} />,
        source: rich(
          t("swap.paid_to_address_less_the_claim_fee", { address: SLOT_A, chain: chainName(chainOf(s.get_asset)) }),
          <Hash value={s.claim?.to ?? s.payout_address} />,
        ),
      };
    case "refund_pending":
      return s.refund_open
        ? { label: t("swap.refund"), value: <PlateAmount units={s.pay_units} asset={s.pay_asset} />, source: t("swap.the_refund_is_open") }
        : {
            label: t("swap.refund_opens_in"),
            value: <Duration seconds={left(s.refund_in)} />,
            source: rich(
              ltr
                ? t("swap.your_amount_come_back_to_this_wallet", { amount: SLOT_A })
                : evm
                  ? t("swap.your_amount_come_back_to_your_ethereum_address", { amount: SLOT_A })
                  : t("swap.your_amount_come_back_to_the_deposit_address", { amount: SLOT_A }),
              pay,
            ),
          };
    case "refunding":
      return { label: t("swap.coming_back"), value: <PlateAmount units={s.pay_units} asset={s.pay_asset} />, source: t("swap.the_refund_is_in_the_network") };
    case "refunded":
      return {
        label: t("swap.refunded"),
        value: <PlateAmount units={s.pay_units} asset={s.pay_asset} />,
        source: ltr
          ? t("swap.your_coins_came_back_to_this_wallet")
          : evm
            ? t("swap.your_coins_came_back_to_your_ethereum_address")
            : t("swap.your_bitcoin_came_back_to_the_deposit_address"),
      };
    case "lost":
    case "abandoned":
      return null;
  }
}

function Sep() {
  return <span className="track-sep" aria-hidden="true" />;
}

/** A transaction: a Lataris one links to its page in this wallet; a Bitcoin one can be copied. */
function TxRef({ leg }: { leg: Leg }) {
  if (!leg.txid) return null;
  return leg.chain === "lataris" ? (
    <Link to={`/tx/${leg.txid}`}>
      <Hash value={leg.txid} />
    </Link>
  ) : (
    <Hash value={leg.txid} copy />
  );
}

/** Confirmations of a leg in an ink bar, a tick at each one still to come. */
function ConfirmBar({ leg }: { leg: Leg }) {
  const done = Math.min(leg.confirmations, leg.needed);
  const pct = leg.needed > 0 ? (done / leg.needed) * 100 : 100;
  return (
    <span
      className="meter-slot"
      role="meter"
      aria-valuemin={0}
      aria-valuemax={leg.needed}
      aria-valuenow={done}
      aria-label={t("swap.confirmations_on_chain", { chain: chainName(leg.chain) })}
    >
      <span className="meter-fill" style={{ width: `${pct}%` }} />
      {leg.needed <= 12 &&
        Array.from({ length: Math.max(0, leg.needed - 1) }, (_, i) => (
          <span className="meter-tick" key={i} style={{ insetInlineStart: `${((i + 1) / leg.needed) * 100}%` }} />
        ))}
    </span>
  );
}

/** What a leg's transaction has: its confirmations (and the bar while some are missing) and its id. */
function LegMeta({ leg }: { leg: Leg }) {
  if (leg.confirmations >= leg.needed) {
    return (
      <p className="track-meta">
        <Status kind="done">{confirmationsText(leg)}</Status>
        {leg.txid && (
          <>
            <Sep />
            <TxRef leg={leg} />
          </>
        )}
      </p>
    );
  }
  const more = timeMore(leg);
  return (
    <>
      <div className="track-meter">
        <p className="track-meta">
          <Status kind="pending" tone="warn">
            {confirmationsText(leg)}
          </Status>
          {more && (
            <>
              <Sep />
              <span>{more}</span>
            </>
          )}
        </p>
        <ConfirmBar leg={leg} />
      </div>
      {leg.txid && (
        <p className="track-meta">
          <TxRef leg={leg} />
        </p>
      )}
    </>
  );
}

/** An Ethereum pair: what the swap address needs (the token, and ETH for the amount and the gas), with what has arrived. */
function EvmDepositBlock({ d, timeLeft }: { d: Deposit; timeLeft: number }) {
  const token = d.token_at_least_units !== undefined && d.asset ? (d.asset as Asset) : null;
  return (
    <div className="deposit">
      <div className="qr-sheet">
        <QrCode text={d.address} label={t("swap.qr_code_of_the_deposit_address", { address: d.address })} size={176} />
      </div>
      <div className="deposit-main">
        <p className="hint">{t("swap.swap_address")}</p>
        <p className="deposit-address">
          <Hash value={d.address} full copy group={4} />
        </p>
        <dl className="ledger">
          {token && (
            <>
              <div className="ledger-row">
                <dt>{t("swap.send_at_least")}</dt>
                <dd>
                  <CoinAmount units={d.token_at_least_units ?? 0} asset={token} mode="ledger" />
                </dd>
              </div>
              <div className="ledger-row">
                <dt>{t("swap.received_so_far")}</dt>
                <dd>
                  <CoinAmount units={d.token_received_units ?? 0} asset={token} mode="ledger" />
                </dd>
              </div>
            </>
          )}
          <div className="ledger-row">
            <dt>{token ? t("swap.gas_on_ethereum") : t("swap.send_at_least")}</dt>
            <dd>
              <CoinAmount units={d.at_least_units} asset="ETH" mode="ledger" />
            </dd>
          </div>
          <div className="ledger-row">
            <dt>{t("swap.received_so_far")}</dt>
            <dd>
              <CoinAmount units={d.received_units} asset="ETH" mode="ledger" />
            </dd>
          </div>
          <div className="ledger-row">
            <dt>{t("swap.time_left")}</dt>
            <dd>{durationText(timeLeft)}</dd>
          </div>
        </dl>
      </div>
    </div>
  );
}

/** Selling Bitcoin: where to send it, from any Bitcoin wallet, with what has arrived so far. */
function DepositBlock({ d, timeLeft }: { d: Deposit; timeLeft: number }) {
  return (
    <div className="deposit">
      <div className="qr-sheet">
        <QrCode text={bitcoinUri(d.address, d.at_least)} label={t("swap.qr_code_of_the_deposit_address", { address: d.address })} size={176} />
      </div>
      <div className="deposit-main">
        <p className="deposit-address">
          <Hash value={d.address} full copy group={4} />
        </p>
        <dl className="ledger">
          <div className="ledger-row">
            <dt>{t("swap.send_at_least")}</dt>
            <dd>
              <CoinAmount units={d.at_least_units} asset="BTC" mode="ledger" />
            </dd>
          </div>
          <div className="ledger-row">
            <dt>{t("swap.received_so_far")}</dt>
            <dd>
              <CoinAmount units={d.received_units} asset="BTC" mode="ledger" />
            </dd>
          </div>
          <div className="ledger-row">
            <dt>{t("swap.time_left")}</dt>
            <dd>{durationText(timeLeft)}</dd>
          </div>
        </dl>
      </div>
    </div>
  );
}

const PHASE_WORD = (p: Phase) => (p === "done" ? t("swap.phase_done") : p === "now" ? t("swap.phase_under_way") : t("swap.phase_to_come"));

/** One step of the track: its number on a plate (pressed in when done, ink-edged while under way), what
 * happens, and the leg's confirmations, transaction and time left. */
function TrackStep({ n, kind, phase, s, left }: { n: number; kind: StepKind; phase: Phase; s: SwapStatus; left: (secs: number) => number }) {
  const cls = ["track-step", phase === "done" ? "is-done" : phase === "now" ? "is-now" : ""].filter(Boolean).join(" ");
  const maker = s.maker.name;
  const pay = <CoinAmount units={s.pay_units} asset={s.pay_asset} />;
  const get = <CoinAmount units={s.get_units} asset={s.get_asset} />;
  const next = phase === "now" ? nextText(s) : "";
  let title: string;
  let body: ReactNode;
  switch (kind) {
    case "lock": {
      title = t("swap.step_locked");
      const leg = s.own_lock;
      const deposit = phase === "now" && s.next === "send_deposit" && s.deposit;
      body = deposit ? (
        isEvm(s.direction) ? (
          <>
            <p className="track-what">
              {deposit.token_at_least_units !== undefined && deposit.asset
                ? rich(
                    t("swap.send_token_and_gas_to_the_swap_address", { token: SLOT_A, amount: SLOT_B }),
                    <CoinAmount units={deposit.token_at_least_units} asset={deposit.asset as Asset} />,
                    <CoinAmount units={deposit.at_least_units} asset="ETH" />,
                  )
                : rich(t("swap.send_at_least_amount_to_the_swap_address", { amount: SLOT_A }), <CoinAmount units={deposit.at_least_units} asset="ETH" />)}
            </p>
            <EvmDepositBlock d={deposit} timeLeft={left(s.fund_by_in)} />
          </>
        ) : (
          <>
            <p className="track-what">{rich(t("swap.send_at_least_amount_to_this_address", { amount: SLOT_A }), <CoinAmount units={deposit.at_least_units} asset="BTC" />)}</p>
            <DepositBlock d={deposit} timeLeft={left(s.fund_by_in)} />
          </>
        )
      ) : (
        <>
          <p className="track-what">
            {rich(leg?.txid ? t("swap.you_locked_amount_for_maker", { amount: SLOT_A, maker }) : t("swap.your_wallet_locks_amount_for_maker", { amount: SLOT_A, maker }), pay)}
          </p>
          {leg?.txid ? (
            <LegMeta leg={leg} />
          ) : (
            phase === "now" && (
              <p className="track-meta">
                <span>{next}</span>
                <Sep />
                <span>{t("swap.time_left_time", { time: durationText(left(s.fund_by_in)) })}</span>
              </p>
            )
          )}
        </>
      );
      break;
    }
    case "maker": {
      title = t("swap.step_maker_locked");
      const leg = s.maker_lock;
      body = (
        <>
          <p className="track-what">
            {rich(leg?.txid ? t("swap.maker_locked_amount_for_you", { maker, amount: SLOT_A }) : t("swap.maker_locks_amount_for_you", { maker, amount: SLOT_A }), get)}
          </p>
          {leg?.txid ? (
            <LegMeta leg={leg} />
          ) : phase === "now" ? (
            <p className="track-meta">
              {s.lock_by_in > 0 ? t("swap.maker_has_time_left_to_lock", { maker, time: durationText(left(s.lock_by_in)) }) : next}
            </p>
          ) : (
            phase === "next" &&
            s.own_lock && <p className="track-meta">{t("swap.once_your_lock_has_n_confirmations", { count: s.own_lock.needed })}</p>
          )}
        </>
      );
      break;
    }
    case "claim": {
      title = t("swap.step_claimed");
      const leg = s.claim;
      const to = <Hash value={leg?.to ?? s.payout_address} />;
      body = (
        <>
          <p className="track-what">
            {rich(
              phase === "done" ? t("swap.your_wallet_claimed_amount_to_address", { amount: SLOT_A, address: SLOT_B }) : t("swap.your_wallet_claims_amount_to_address", { amount: SLOT_A, address: SLOT_B }),
              get,
              to,
            )}
          </p>
          {leg?.txid ? (
            <LegMeta leg={leg} />
          ) : phase === "now" ? (
            <p className="track-meta">{next}</p>
          ) : s.can_confirm ? (
            <p className="track-meta">{t("swap.next_confirm_the_amount")}</p>
          ) : (
            phase === "next" && (
              <p className="track-meta">
                {t("swap.by_itself_once_makers_lock_has_n_confirmations", {
                  maker,
                  count: s.maker_lock?.needed ?? s.maker_lock_needed,
                  asset: takenName(s.pay_asset),
                })}
              </p>
            )
          )}
        </>
      );
      break;
    }
    case "refund": {
      title = phase === "done" ? t("swap.step_refunded") : t("swap.step_refund");
      const leg = s.refund;
      const ltr = s.pay_asset === "LTR";
      const what =
        phase === "done"
          ? ltr
            ? t("swap.your_amount_came_back_to_this_wallet", { amount: SLOT_A })
            : t("swap.your_amount_came_back_to_the_deposit_address", { amount: SLOT_A })
          : ltr
            ? t("swap.your_amount_come_back_to_this_wallet", { amount: SLOT_A })
            : t("swap.your_amount_come_back_to_the_deposit_address", { amount: SLOT_A });
      body = (
        <>
          <p className="track-what">{rich(what, pay)}</p>
          {leg?.txid ? (
            <LegMeta leg={leg} />
          ) : (
            <p className="track-meta">
              {s.refund_open ? t("swap.the_refund_is_open") : t("swap.the_refund_opens_in_time", { time: durationText(left(s.refund_in)) })}
            </p>
          )}
          {!s.keys_in_memory && !ltr && phase !== "done" && <p className="track-meta">{t("swap.unlock_the_wallet_so_it_can_raise_the_fee")}</p>}
        </>
      );
      break;
    }
  }
  return (
    <li className={cls} aria-current={phase === "now" ? "step" : undefined}>
      <span className="track-n">
        <span className="box-number" aria-hidden="true">
          {String(n).padStart(2, "0")}
        </span>
      </span>
      <div className="track-body">
        <p className="track-title">
          {title}
          <VisuallyHidden>{PHASE_WORD(phase)}</VisuallyHidden>
        </p>
        {body}
      </div>
    </li>
  );
}

/** Cancel (before it is too late) and Refund now (once the refund is open): quiet, the swap runs by itself. */
function SwapActions({ s }: { s: SwapStatus }) {
  const client = useQueryClient();
  const ids = useId();
  const { pathname } = useLocation();
  const [confirming, setConfirming] = useState(false);
  const refresh = () => void client.invalidateQueries({ queryKey: ["swaps"] });
  const cancel = useMutation({
    mutationFn: () => swaps.cancel(s.id),
    onSuccess: () => {
      setConfirming(false);
      refresh();
    },
  });
  const refund = useMutation({ mutationFn: () => swaps.refund(s.id), onSuccess: refresh });
  const withdraw = useMutation({ mutationFn: () => swaps.withdraw(s.id), onSuccess: refresh });
  if (!s.can_cancel && !s.can_refund_now && !s.can_withdraw) return null;
  const failure = cancel.error ?? refund.error ?? withdraw.error;
  return (
    <div className="swap-actions">
      {s.can_withdraw && (
        <div className="stack-s">
          <p className="hint">{t("swap.attention_owed")}</p>
          <button type="button" className="button-secondary" onClick={() => withdraw.mutate()} disabled={withdraw.isPending}>
            {t("swap.withdraw_now")}
          </button>
        </div>
      )}
      {s.can_refund_now && (
        <div className="stack-s">
          <p className="hint">{t("swap.the_refund_is_open_send_it_now")}</p>
          <button type="button" className="button-secondary" onClick={() => refund.mutate()} disabled={refund.isPending}>
            {refund.isPending ? t("swap.sending_the_refund") : t("swap.refund_now")}
          </button>
        </div>
      )}
      {s.can_cancel && !confirming && (
        <button type="button" className="button-quiet" onClick={() => setConfirming(true)}>
          {t("swap.cancel_this_swap")}
        </button>
      )}
      {s.can_cancel && confirming && (
        <div className="notice cancel-confirm" role="group" aria-labelledby={`${ids}-q`}>
          <p id={`${ids}-q`}>
            {s.own_lock?.txid
              ? rich(t("swap.cancel_this_swap_your_amount_come_back", { amount: SLOT_A }), <CoinAmount units={s.pay_units} asset={s.pay_asset} />)
              : t("swap.cancel_this_swap_nothing_is_locked_yet")}
          </p>
          <div className="actions">
            <button type="button" className="button-danger" onClick={() => cancel.mutate()} disabled={cancel.isPending}>
              {t("swap.cancel_the_swap")}
            </button>
            <button type="button" className="button-quiet" onClick={() => setConfirming(false)} autoFocus>
              {t("swap.keep_the_swap")}
            </button>
          </div>
        </div>
      )}
      {failure && (
        <p className="field-error" role="alert">
          {needsUnlock(failure) ? (
            <>
              {t("swap.unlock_the_wallet_first")} <UnlockLink from={pathname}>{t("swap.unlock")}</UnlockLink>
            </>
          ) : (
            errorText(failure)
          )}
        </p>
      )}
    </div>
  );
}
