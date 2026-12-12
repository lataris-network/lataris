import "./Swap.css";
import {
  amountParts,
  type AmountParts,
  EmptyState,
  ErrorMessage,
  Field,
  formatCoins,
  Icon,
  Loading,
  NBSP,
  Status,
  useAnnounce,
  useTick,
} from "@ltr/ui-kit";
import { useMutation, useQuery, useQueryClient, type UseQueryResult } from "@tanstack/react-query";
import { type FormEvent, type ReactNode, useEffect, useId, useMemo, useRef, useState } from "react";
import { Link, useNavigate } from "react-router";
import { usePageTitle } from "../layout";
import { useLoaded } from "../wallet";
import { errorText } from "./common";
import {
  type Asset,
  assetName,
  bestFirst,
  checkAmount,
  checkBtcAddress,
  checkEthAddress,
  chainName,
  chainOf,
  chosenQuote,
  clock,
  type Direction,
  directionOf,
  DOWNLOAD_URL,
  flipped,
  getAssetOf,
  groupedCoins,
  isBrowserBuild,
  isEvm,
  maxDecimals,
  needsUnlock,
  otherAssetOf,
  outsideLimits,
  type Pair,
  payAssetOf,
  type Quote,
  type Quotes,
  quoteErrorText,
  quoteExpired,
  rateParts,
  reasonText,
  refundAfterHours,
  secondsLeft,
  sellsLtr,
  type SwapInfo,
  swaps,
  useSwapInfo,
} from "./SwapApi";
import { t } from "../i18n/t";

const LTR: Asset = "LTR";
const BTC: Asset = "BTC";

// ---------------------------------------------------------------------------------------------------
// Shared by the swap pages
// ---------------------------------------------------------------------------------------------------

/** Digit groups drawn apart by spacing, as the kit's <Amount> draws them: copying gives the plain number. */
export function Num({ parts }: { parts: AmountParts }) {
  return (
    <span className="num">
      {parts.sign && <span className="num-sign">{parts.sign}</span>}
      {parts.whole.map((g, i) => (
        <span className="g" key={`w${i}`}>
          {g}
        </span>
      ))}
      {parts.fraction.length > 0 && <span className="pt">.</span>}
      {parts.fraction.map((g, i) => (
        <span className="g" key={`f${i}`}>
          {g}
        </span>
      ))}
    </span>
  );
}

/** An amount of LTR or BTC, exact, in the kit's amount markup, with its ticker (named in full on hover). */
export function CoinAmount({
  units,
  asset,
  mode = "prose",
  ticker = true,
}: {
  units: number;
  asset: Asset;
  mode?: "prose" | "ledger";
  ticker?: boolean;
}) {
  return (
    <span className={["amount", mode === "ledger" ? "amount-ledger" : ""].filter(Boolean).join(" ")}>
      <Num parts={amountParts(units, { decimals: mode })} />
      {ticker && (
        <>
          {NBSP}
          <abbr title={assetName(asset)}>{asset}</abbr>
        </>
      )}
    </span>
  );
}

/** A rate, always LTR per 1 of the other asset: `1 BTC = 414 650 LTR`. */
export function Rate({ units, asset = BTC }: { units: number; asset?: Asset }) {
  return (
    <span className="rate">
      1{NBSP}
      <abbr title={assetName(asset)}>{asset}</abbr> = <Num parts={rateParts(units)} />
      {NBSP}
      <abbr title={assetName(LTR)}>{LTR}</abbr>
    </span>
  );
}

/** Swaps cannot be used here: the reason, calmly, and in the browser wallet the way to the app. */
export function SwapsUnavailable({ text, download = false }: { text: string; download?: boolean }) {
  return (
    <EmptyState
      action={
        download ? (
          <a className="button button-quiet" href={DOWNLOAD_URL}>
            {t("swap.get_the_lataris_app")}
          </a>
        ) : undefined
      }
    >
      {text}
    </EmptyState>
  );
}

/** The browser wallet has no swaps: they run in the app. */
export function BrowserOnly() {
  return <SwapsUnavailable text={t("swap.swaps_run_in_the_lataris_app")} download />;
}

/** The swap page's content once `getswapinfo` says swaps can be used; otherwise why not. */
export function SwapGate({ children }: { children: (info: SwapInfo) => ReactNode }) {
  const browser = isBrowserBuild();
  const info = useSwapInfo();
  if (browser) return <BrowserOnly />;
  if (info.isPending) return <Loading what={t("swap.swaps")} />;
  if (info.isError) return <ErrorMessage title={t("swap.could_not_load_swaps")} detail={errorText(info.error)} />;
  if (!info.data.available) return <SwapsUnavailable text={reasonText(info.data.reason)} />;
  return <>{children(info.data)}</>;
}

/** A link to unlock that brings the person back to `from` afterwards. */
export function UnlockLink({ from, children, className }: { from: string; children: ReactNode; className?: string }) {
  return (
    <Link to="/unlock" state={{ from }} className={className}>
      {children}
    </Link>
  );
}

// ---------------------------------------------------------------------------------------------------
// New swap
// ---------------------------------------------------------------------------------------------------

export function SwapPage() {
  usePageTitle(t("swap.swap"));
  return (
    <div className="swap-page">
      <div className="page-head">
        <h1>{t("swap.swap")}</h1>
      </div>
      <SwapGate>{(info) => <NewSwap info={info} />}</SwapGate>
    </div>
  );
}

function pairName(p: Pair): string {
  switch (p.id) {
    case "btc":
      return t("swap.bitcoin");
    case "eth":
      return t("swap.ethereum");
    case "usdc":
      return t("swap.usdc");
    case "usdt":
      return t("swap.usdt");
  }
}

/** The asset the maker locks, as the steps name it ("the Bitcoin", "the LTR", "the ETH"). */
function lockedName(a: Asset): string {
  return a === BTC ? t("swap.bitcoin") : a;
}

/** The asset of a quote other than LTR (what its rate is per one of). */
function rateAsset(q: Pick<Quote, "pay_asset" | "get_asset">): Asset {
  return q.pay_asset === LTR ? q.get_asset : q.pay_asset;
}

function NewSwap({ info }: { info: SwapInfo }) {
  const ids = useId();
  const wallet = useLoaded();
  const client = useQueryClient();
  const navigate = useNavigate();
  useTick(1000);
  const now = Date.now();

  const [pair, setPair] = useState<Pair["id"]>(() => info.pairs.find((p) => p.available)?.id ?? "btc");
  const [direction, setDirection] = useState<Direction>(() => directionOf(pair, true));
  const [amount, setAmount] = useState("");
  const [asked, setAsked] = useState("");
  const [address, setAddress] = useState("");
  const [addressLeft, setAddressLeft] = useState(false);
  const [chosenUrl, setChosenUrl] = useState<string | null>(null);
  const [tried, setTried] = useState(false);
  const [addOpen, setAddOpen] = useState(false);
  const addressInput = useRef<HTMLInputElement>(null);
  const amountInput = useRef<HTMLInputElement>(null);

  const payAsset = payAssetOf(direction);
  const getAsset = getAssetOf(direction);
  const evm = isEvm(direction);
  const available = payAsset === LTR ? (wallet?.balances.confirmed_units ?? 0) : null;
  const decimals = maxDecimals(payAsset);
  const amountCheck = amount.trim() ? checkAmount(amount, available, decimals) : null;
  // Any amount the wallet can read is worth a quote, even one over the balance: the rate shows while it is fixed.
  const parsed = amount.trim() ? checkAmount(amount, null, decimals) : null;
  const askable = parsed?.ok ? parsed.text : "";

  // Ask the makers once typing pauses.
  useEffect(() => {
    const h = window.setTimeout(() => setAsked(askable), 400);
    return () => window.clearTimeout(h);
  }, [askable]);

  const quotes = useQuery({
    queryKey: ["swapquotes", direction, asked],
    queryFn: () => swaps.quotes(direction, asked),
    enabled: asked !== "",
    staleTime: Infinity,
    gcTime: 0,
    refetchOnWindowFocus: false,
    retry: false,
  });
  const list = useMemo(() => bestFirst(quotes.data?.quotes ?? []), [quotes.data]);
  const chosen = asked !== "" ? chosenQuote(list, chosenUrl) : undefined;
  const leftOf = (q: Quote) => secondsLeft(q.expires_in, quotes.dataUpdatedAt, now);
  const chosenLeft = chosen ? leftOf(chosen) : null;

  // The chosen quote ran out: ask again (no more than every five seconds, so a failing maker is not hammered).
  const lastAsk = Math.max(quotes.dataUpdatedAt, quotes.errorUpdatedAt);
  const { refetch, isFetching } = quotes;
  useEffect(() => {
    if (chosenLeft === 0 && !isFetching && now - lastAsk > 5000) void refetch();
  }, [chosenLeft, isFetching, now, lastAsk, refetch]);

  const addressCheck = evm ? checkEthAddress(address) : direction === "sell_ltr_for_btc" ? checkBtcAddress(address, info.btc_hrp) : null;
  const addressError = addressCheck && !addressCheck.ok && (tried || (addressLeft && address.trim() !== "")) ? addressCheck.error : null;
  const limitError =
    chosen && amountCheck?.ok && outsideLimits(chosen, amountCheck.units)
      ? t("swap.maker_swaps_from_min_to_max", {
          maker: chosen.maker.name,
          min: formatCoins(chosen.min_units),
          max: formatCoins(chosen.max_units),
          asset: payAsset,
        })
      : null;
  const amountError = amountCheck && !amountCheck.ok ? amountCheck.error : tried && !amountCheck ? t("swap.enter_an_amount") : limitError;
  const locked = wallet?.locked ?? info.locked;

  const start = useMutation({
    mutationFn: ({ q, btc, eth }: { q: Quote; btc?: string; eth?: string }) => swaps.start(q, btc, eth),
    onSuccess: (r) => {
      void client.invalidateQueries({ queryKey: ["swaps"] });
      void navigate(`/swaps/${r.id}`);
    },
    onError: (e) => {
      if (quoteExpired(e)) void refetch();
    },
  });

  // Only the key tag starts a swap: Enter in a field does not.
  const begin = () => {
    setTried(true);
    if (!amountCheck?.ok || limitError) {
      amountInput.current?.focus();
      return;
    }
    if (addressCheck && !addressCheck.ok) {
      addressInput.current?.focus();
      return;
    }
    if (!chosen || chosenLeft === 0 || asked !== amountCheck.text) return;
    const to = addressCheck?.ok ? addressCheck.address : undefined;
    start.mutate({ q: chosen, ...(to ? (evm ? { eth: to } : { btc: to }) : {}) });
  };

  const choosePair = (id: Pair["id"]) => {
    setPair(id);
    setDirection(directionOf(id, sellsLtr(direction)));
    setAmount("");
    setAsked("");
    setChosenUrl(null);
    setTried(false);
    setAddress("");
    setAddressLeft(false);
    start.reset();
  };

  const flip = () => {
    setDirection(flipped(direction));
    setAmount(chosen ? chosen.get : "");
    setAsked("");
    setChosenUrl(null);
    setTried(false);
    start.reset();
  };

  const quotesId = `${ids}-q`;
  const addId = `${ids}-add`;
  const payUnitId = `${ids}-pay-unit`;
  const getUnitId = `${ids}-get-unit`;
  const describedBy = (a: string | undefined, b: string) => [a, b].filter(Boolean).join(" ");

  return (
    <div className="swap">
      <div className="swap-main">
        <form className="panel swap-form" onSubmit={(e) => e.preventDefault()} noValidate aria-label={t("swap.what_to_swap")}>
          <fieldset>
            <legend>{t("swap.swap_ltr_with")}</legend>
            <div className="choices pair-choices">
              {info.pairs.map((p) => (
                <label className="choice" key={p.id}>
                  <input
                    type="radio"
                    name={`${ids}-pair`}
                    value={p.id}
                    checked={pair === p.id}
                    disabled={!p.available}
                    onChange={() => choosePair(p.id)}
                  />
                  <span>
                    {pairName(p)}
                    {p.chain === "ethereum" && p.id !== "eth" && <small>{t("swap.on_ethereum")}</small>}
                  </span>
                </label>
              ))}
            </div>
          </fieldset>
          <div className="sides">
            <Field
              id={`${ids}-pay`}
              label={t("swap.you_pay")}
              hint={
                available !== null ? (
                  <>
                    {t("swap.available")} <CoinAmount units={available} asset={LTR} />
                  </>
                ) : evm ? (
                  t("swap.you_send_it_from_any_ethereum_wallet")
                ) : (
                  t("swap.you_send_it_from_any_bitcoin_wallet")
                )
              }
              error={amountError}
            >
              {(p) => (
                <span className="unit-input">
                  <input
                    {...p}
                    ref={amountInput}
                    aria-describedby={describedBy(p["aria-describedby"], payUnitId)}
                    type="text"
                    inputMode="decimal"
                    autoComplete="off"
                    value={amount}
                    onChange={(e) => {
                      setAmount(e.target.value);
                      start.reset();
                    }}
                  />
                  <span className="unit" id={payUnitId}>
                    {payAsset}
                  </span>
                </span>
              )}
            </Field>
            <button
              type="button"
              className="button-secondary flip"
              aria-label={
                evm
                  ? sellsLtr(direction)
                    ? t("swap.swap_the_sides_pay_asset_get_ltr", { asset: otherAssetOf(direction) })
                    : t("swap.swap_the_sides_pay_ltr_get_asset", { asset: otherAssetOf(direction) })
                  : direction === "sell_ltr_for_btc"
                    ? t("swap.swap_the_sides_pay_bitcoin_get_ltr")
                    : t("swap.swap_the_sides_pay_ltr_get_bitcoin")
              }
              onClick={flip}
            >
              <Icon name="transaction" size={20} />
            </button>
            <Field id={`${ids}-get`} label={t("swap.you_get_after_fees")} hint={t("swap.from_the_quote_you_choose_below")}>
              {(p) => (
                <span className="unit-input is-readonly">
                  <input
                    {...p}
                    aria-describedby={describedBy(p["aria-describedby"], getUnitId)}
                    type="text"
                    inputMode="decimal"
                    readOnly
                    value={chosen ? groupedCoins(chosen.get_units) : ""}
                  />
                  <span className="unit" id={getUnitId}>
                    {getAsset}
                  </span>
                </span>
              )}
            </Field>
          </div>
          {evm && (
            <Field
              id={`${ids}-eth`}
              label={t("swap.your_ethereum_address")}
              hint={
                sellsLtr(direction)
                  ? t("swap.the_wallet_sends_the_asset_here_when_the_swap_ends", { asset: otherAssetOf(direction) })
                  : t("swap.a_refund_and_unused_gas_go_here")
              }
              error={addressError}
            >
              {(p) => (
                <input
                  {...p}
                  ref={addressInput}
                  className="mono"
                  type="text"
                  spellCheck={false}
                  autoComplete="off"
                  autoCapitalize="none"
                  value={address}
                  onChange={(e) => setAddress(e.target.value)}
                  onBlur={() => setAddressLeft(true)}
                />
              )}
            </Field>
          )}
          {direction === "sell_ltr_for_btc" && (
            <Field id={`${ids}-btc`} label={t("swap.your_bitcoin_address")} hint={t("swap.the_wallet_sends_the_bitcoin_here")} error={addressError}>
              {(p) => (
                <input
                  {...p}
                  ref={addressInput}
                  className="mono"
                  type="text"
                  spellCheck={false}
                  autoComplete="off"
                  autoCapitalize="none"
                  value={address}
                  onChange={(e) => setAddress(e.target.value)}
                  onBlur={() => setAddressLeft(true)}
                />
              )}
            </Field>
          )}
        </form>

        <section className="quotes" aria-labelledby={quotesId}>
          <div className="block-head">
            <h2 id={quotesId}>{t("swap.quotes")}</h2>
            <div className="block-actions">
              <button
                type="button"
                className="button-quiet"
                aria-expanded={addOpen}
                aria-controls={addOpen ? addId : undefined}
                onClick={() => setAddOpen(!addOpen)}
              >
                {t("swap.add_a_maker")}
              </button>
            </div>
          </div>
          {addOpen && <AddMaker id={addId} info={info} onClose={() => setAddOpen(false)} />}
          <QuoteList
            name={`${ids}-quote`}
            asked={asked}
            quotes={quotes}
            list={list}
            chosen={chosen}
            leftOf={leftOf}
            onChoose={(q) => {
              setChosenUrl(q.maker.url);
              start.reset();
            }}
          />
          <p className="hint quotes-hint">{t("swap.makers_send_signed_quotes")}</p>
          <details className="swap-help">
            <summary>
              <Icon name="disclosure" size={18} />
              {t("swap.what_makers_and_other_wallets_see")}
            </summary>
            <p>{t("swap.other_wallets_will_not_show_the_swap")}</p>
            <p>{t("swap.each_maker_you_ask_sees")}</p>
            {info.encrypted_db && <p>{t("swap.swaps_wait_while_the_wallet_is_locked")}</p>}
          </details>
        </section>
      </div>

      <aside className="swap-side" aria-labelledby={`${ids}-sum`}>
        <section className="panel summary">
          <h2 id={`${ids}-sum`} className="summary-title">
            {chosen ? t("swap.makers_quote", { maker: chosen.maker.name }) : t("swap.how_a_swap_runs")}
          </h2>
          {chosen && <QuoteLedger q={chosen} left={chosenLeft ?? 0} />}
          {start.isError && <StartError error={start.error} />}
          <div className="actions">
            {locked ? (
              <UnlockLink from="/swap" className="button key-tag start">
                {t("swap.unlock_to_start_the_swap")}
              </UnlockLink>
            ) : (
              <button type="button" className="key-tag start" disabled={!chosen || chosenLeft === 0 || start.isPending || isFetching} onClick={begin}>
                {start.isPending ? t("swap.starting_the_swap") : t("swap.start_the_swap")}
              </button>
            )}
          </div>
          {locked && <p className="hint">{t("swap.starting_a_swap_needs_the_wallet_unlocked")}</p>}
          <ol className="how" aria-label={t("swap.how_the_swap_runs")}>
            <li>
              <span className="box-number" aria-hidden="true">
                01
              </span>
              <span>
                {amountCheck?.ok
                  ? t("swap.you_lock_amount", { amount: `${formatCoins(amountCheck.units)}${NBSP}${payAsset}` })
                  : t("swap.you_lock_your_asset", { asset: payAsset })}
              </span>
            </li>
            <li>
              <span className="box-number" aria-hidden="true">
                02
              </span>
              <span>
                {chosen
                  ? t("swap.maker_locks_the_asset", { maker: chosen.maker.name, asset: lockedName(getAsset) })
                  : t("swap.the_maker_locks_the_asset", { asset: lockedName(getAsset) })}
              </span>
            </li>
            <li>
              <span className="box-number" aria-hidden="true">
                03
              </span>
              <span>{t("swap.your_wallet_claims_it")}</span>
            </li>
          </ol>
          <p className="hint">
            {payAsset === LTR
              ? chosen
                ? t("swap.if_maker_never_locks_your_ltr", { maker: chosen.maker.name, count: refundAfterHours(direction) })
                : t("swap.if_the_maker_never_locks_your_ltr", { count: refundAfterHours(direction) })
              : evm
                ? chosen
                  ? t("swap.if_maker_never_locks_your_eth_coins", { maker: chosen.maker.name, asset: payAsset })
                  : t("swap.if_the_maker_never_locks_your_eth_coins", { asset: payAsset })
                : chosen
                  ? t("swap.if_maker_never_locks_your_bitcoin", { maker: chosen.maker.name, count: refundAfterHours(direction) })
                  : t("swap.if_the_maker_never_locks_your_bitcoin", { count: refundAfterHours(direction) })}
          </p>
        </section>
      </aside>
    </div>
  );
}

function StartError({ error }: { error: unknown }) {
  if (needsUnlock(error)) {
    return (
      <p className="field-error" role="alert">
        {t("swap.unlock_the_wallet_first")} <UnlockLink from="/swap">{t("swap.unlock")}</UnlockLink>
      </p>
    );
  }
  return (
    <p className="field-error" role="alert">
      {quoteExpired(error) ? t("swap.that_quote_expired_the_wallet_asked_again") : errorText(error)}
    </p>
  );
}

/** The chosen quote: what you pay, both networks' fees, what the maker locks and what you get. */
function QuoteLedger({ q, left }: { q: Quote; left: number }) {
  const payChain = chainOf(q.pay_asset);
  const getChain = chainOf(q.get_asset);
  return (
    <>
      <dl className="ledger">
        <div className="ledger-row">
          <dt>{t("swap.you_pay")}</dt>
          <dd>
            <CoinAmount units={q.pay_units} asset={q.pay_asset} mode="ledger" />
          </dd>
        </div>
        <div className="ledger-row">
          <dt>{t("swap.chain_network_fee", { chain: chainName(payChain) })}</dt>
          <dd>
            <CoinAmount units={q.pay_fee_units} asset={q.pay_asset} mode="ledger" />
          </dd>
        </div>
        <div className="ledger-row">
          <dt>{t("swap.maker_locks", { maker: q.maker.name })}</dt>
          <dd>
            <CoinAmount units={q.maker_locks_units} asset={q.get_asset} mode="ledger" />
          </dd>
        </div>
        <div className="ledger-row">
          <dt>{t("swap.chain_network_fee", { chain: chainName(getChain) })}</dt>
          <dd>
            <CoinAmount units={-q.get_fee_units} asset={q.get_asset} mode="ledger" />
          </dd>
        </div>
        <div className="ledger-row ledger-total">
          <dt>{t("swap.you_get")}</dt>
          <dd>
            <CoinAmount units={q.get_units} asset={q.get_asset} mode="ledger" />
          </dd>
        </div>
        {(q.gas_eth_units ?? 0) > 0 && (
          <div className="ledger-row">
            <dt>{t("swap.gas_on_ethereum")}</dt>
            <dd>
              <CoinAmount units={q.gas_eth_units ?? 0} asset="ETH" mode="ledger" />
            </dd>
          </div>
        )}
      </dl>
      <p className="eff-rate">
        <span className="label">{t("swap.effective_rate")}</span>
        <span className="eff-value">
          <Rate units={q.effective_rate_units} asset={rateAsset(q)} />
        </span>
      </p>
      <p className="hint">
        {t("swap.maker_swaps_from_min_to_max", {
          maker: q.maker.name,
          min: formatCoins(q.min_units),
          max: formatCoins(q.max_units),
          asset: q.pay_asset,
        })}
      </p>
      <p className="quote-clock">
        <Status kind="pending" tone="warn">
          {left > 0 ? t("swap.quote_expires_in_time", { time: clock(left) }) : t("swap.asking_for_a_new_quote")}
        </Status>
      </p>
    </>
  );
}

function QuoteList({
  name,
  asked,
  quotes,
  list,
  chosen,
  leftOf,
  onChoose,
}: {
  name: string;
  asked: string;
  quotes: UseQueryResult<Quotes>;
  list: Quote[];
  chosen: Quote | undefined;
  leftOf: (q: Quote) => number;
  onChoose: (q: Quote) => void;
}) {
  if (asked === "") return <p className="hint quotes-empty">{t("swap.enter_an_amount_to_see_the_quotes")}</p>;
  if (quotes.isPending) return <Loading what={t("swap.quotes_lower")} />;
  if (quotes.isError && !quotes.data) {
    return (
      <div className="stack-s">
        <ErrorMessage title={t("swap.could_not_ask_the_makers")} detail={errorText(quotes.error)} />
        <button type="button" className="button-secondary" onClick={() => void quotes.refetch()}>
          {t("swap.ask_again")}
        </button>
      </div>
    );
  }
  const errors = quotes.data?.errors ?? [];
  return (
    <>
      {list.length === 0 ? (
        <p className="quotes-empty">{t("swap.no_maker_sent_a_quote_for_this_amount")}</p>
      ) : (
        <fieldset className="quote-list">
          <legend className="visually-hidden">{t("swap.choose_a_quote")}</legend>
          <div className="quote-cols" aria-hidden="true">
            <span />
            <span>{t("swap.maker")}</span>
            <span>{t("swap.rate")}</span>
            <span>{t("swap.after_both_networks_fees")}</span>
            <span>{t("swap.you_get")}</span>
            <span>{t("swap.expires")}</span>
          </div>
          {list.map((q) => {
            const left = leftOf(q);
            return (
              <label className="choice quote" key={q.maker.url}>
                <input type="radio" name={name} checked={chosen?.maker.url === q.maker.url} onChange={() => onChoose(q)} />
                <span className="q-maker">
                  <span className="q-name">{q.maker.name}</span>
                  <span className="q-src">{q.maker.source === "added" ? t("swap.added_by_you") : t("swap.from_the_maker_list")}</span>
                </span>
                <span className="q-rate">
                  <span className="q-k">{t("swap.rate")}</span>
                  <span className="q-v">
                    <Rate units={q.rate_units} asset={rateAsset(q)} />
                  </span>
                </span>
                <span className="q-eff">
                  <span className="q-k">{t("swap.after_fees")}</span>
                  <span className="q-v">
                    <Rate units={q.effective_rate_units} asset={rateAsset(q)} />
                  </span>
                </span>
                <span className="q-get">
                  <span className="q-k">{t("swap.you_get")}</span>
                  <CoinAmount units={q.get_units} asset={q.get_asset} mode="ledger" />
                </span>
                <span className="q-exp">
                  <span className="q-k">{t("swap.expires")}</span>
                  <span className="q-time">{left > 0 ? clock(left) : t("swap.expired")}</span>
                </span>
              </label>
            );
          })}
        </fieldset>
      )}
      {errors.length > 0 && (
        <ul className="quote-errors">
          {errors.map((e, i) => (
            <li key={i}>
              <Status kind="failed" tone="muted">
                {e.maker.name}
              </Status>{" "}
              {t("swap.sent_no_quote_reason", { reason: quoteErrorText(e.error, e.reason, { ...e, asset: quotes.data ? payAssetOf(quotes.data.direction) : "LTR" }) })}
            </li>
          ))}
        </ul>
      )}
    </>
  );
}

/** Add a maker by its address (and a name to show), or remove one added before. */
function AddMaker({ id, info, onClose }: { id: string; info: SwapInfo; onClose: () => void }) {
  const client = useQueryClient();
  const announce = useAnnounce();
  const [url, setUrl] = useState("");
  const [name, setName] = useState("");
  const [tried, setTried] = useState(false);
  const refresh = () => {
    void client.invalidateQueries({ queryKey: ["swapinfo"] });
    void client.invalidateQueries({ queryKey: ["swapquotes"] });
  };
  const add = useMutation({
    mutationFn: () => swaps.addMaker(url.trim(), name.trim() || undefined),
    onSuccess: (m) => {
      refresh();
      announce(t("swap.maker_added", { maker: m.name }));
      setUrl("");
      setName("");
      setTried(false);
      onClose();
    },
  });
  const remove = useMutation({
    mutationFn: (u: string) => swaps.removeMaker(u),
    onSuccess: () => {
      refresh();
      announce(t("swap.maker_removed"));
    },
  });
  const urlOk = /^https?:\/\/\S+$/i.test(url.trim());
  const submit = (e: FormEvent) => {
    e.preventDefault();
    setTried(true);
    if (urlOk) add.mutate();
  };
  const added = info.makers.filter((m) => m.source === "added");
  return (
    <div className="panel add-maker" id={id}>
      <form className="form" onSubmit={submit} noValidate>
        <Field
          id={`${id}-url`}
          label={t("swap.the_makers_address")}
          hint={t("swap.the_makers_address_hint")}
          error={tried && !urlOk ? t("swap.enter_the_makers_address") : add.isError ? errorText(add.error) : null}
        >
          {(p) => (
            <input
              {...p}
              type="url"
              inputMode="url"
              autoComplete="off"
              spellCheck={false}
              value={url}
              onChange={(e) => setUrl(e.target.value)}
            />
          )}
        </Field>
        <Field id={`${id}-name`} label={t("swap.name_optional")} hint={t("swap.the_name_the_quotes_show")}>
          {(p) => <input {...p} type="text" autoComplete="off" value={name} onChange={(e) => setName(e.target.value)} />}
        </Field>
        <div className="actions">
          <button type="submit" className="button-secondary" disabled={add.isPending}>
            {t("swap.add_the_maker")}
          </button>
          <button type="button" className="button-quiet" onClick={onClose}>
            {t("swap.close")}
          </button>
        </div>
      </form>
      {added.length > 0 && (
        <div className="added-makers">
          <p className="context-label">{t("swap.makers_you_added")}</p>
          <ul className="plain">
            {added.map((m) => (
              <li key={m.url}>
                <span className="added-who">
                  <span className="q-name">{m.name}</span>
                  <code className="wrap">{m.url}</code>
                </span>
                <button
                  type="button"
                  className="button-quiet"
                  aria-label={t("swap.remove_maker", { maker: m.name })}
                  disabled={remove.isPending}
                  onClick={() => remove.mutate(m.url)}
                >
                  {t("swap.remove")}
                </button>
              </li>
            ))}
          </ul>
          {remove.isError && (
            <p className="field-error" role="alert">
              {errorText(remove.error)}
            </p>
          )}
        </div>
      )}
    </div>
  );
}
