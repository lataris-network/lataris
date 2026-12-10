import { Amount, Card, Field, formatFeeRate, Hash, Icon, Ledger, NamePlate, Panel, Sheet, useAnnounce, withNetworkNames } from "@ltr/ui-kit";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { type FormEvent, useEffect, useRef, useState } from "react";
import { Link, useLocation, useSearchParams } from "react-router";
import { type AddressCheck, checkFor, reusableCheck } from "../addresscheck";
import { parseCoins } from "../amount";
import { ApiError, Code, type Created, type Decoded, type FeeEstimates, type SpendChoices, wallet } from "../api";
import { isUneconomic, spendCost } from "../dust";
import { usePageTitle } from "../layout";
import { reviewPayment } from "../review";
import { useSession } from "../session";
import { spendableUnits } from "../spendable";
import { displayLabel } from "../text";
import { type PaymentRequest, parseUri, uriFromSearch } from "../uri";
import { useLoaded } from "../wallet";
import { type CoinChoice, CoinChooser } from "./Coins";
import { errorText, PaymentLedger, Steps, UnlockFields } from "./common";
import { t as tr } from "../i18n/t";

type Speed = "fast" | "normal" | "slow" | "custom";

interface Draft {
  address: string;
  amount: string;
  feeRate: number;
  label?: string;
  choices?: SpendChoices;
}

interface Review {
  draft: Draft;
  created: Created;
  decoded: Decoded;
}

export function SendPage() {
  usePageTitle(tr("send.send"));
  const [params] = useSearchParams();
  const { search } = useLocation();
  const [review, setReview] = useState<Review | null>(null);
  const [sent, setSent] = useState<{ txid: string; draft: Draft } | null>(null);
  // `?uri=` is read from the raw query (a link's own `&` and `%` escapes intact), before `?to=`,
  // which a link's own parameters could otherwise supply.
  const [draft, setDraft] = useState<Draft>({
    address: uriFromSearch(search) ?? params.get("to") ?? "",
    amount: "",
    feeRate: 0,
  });
  const heading = useRef<HTMLHeadingElement>(null);
  const focusHeading = () => requestAnimationFrame(() => heading.current?.focus());
  const title = sent ? tr("send.payment_sent") : review ? tr("send.check_the_payment") : tr("send.send");
  const step = sent ? 2 : review ? 1 : 0;

  return (
    <div className="stack send">
      <div className="page-head flow-head">
        <h1 ref={heading} tabIndex={-1}>
          {title}
        </h1>
        <Steps label={tr("common.steps")} steps={[tr("send.step_details"), tr("send.step_review"), tr("send.step_sent")]} current={step} />
      </div>
      {sent ? (
        <SentStep
          txid={sent.txid}
          draft={sent.draft}
          onAgain={() => {
            setSent(null);
            setDraft({ address: "", amount: "", feeRate: draft.feeRate });
            focusHeading();
          }}
        />
      ) : review ? (
        <ReviewStep
          review={review}
          onBack={() => {
            setReview(null);
            focusHeading();
          }}
          onSent={(txid) => {
            setSent({ txid, draft: review.draft });
            setReview(null);
            focusHeading();
          }}
        />
      ) : (
        <FormStep
          initial={draft}
          onReview={(r) => {
            setDraft(r.draft);
            setReview(r);
            focusHeading();
          }}
        />
      )}
    </div>
  );
}

const SPEEDS: [Exclude<Speed, "custom">, string][] = [
  ["fast", tr("send.fast")],
  ["normal", tr("send.normal")],
  ["slow", tr("send.slow")],
];

function blocksText(n: number) {
  if (n <= 1) return tr("send.next_block");
  return tr("send.within_about_n_blocks", { n });
}

function FormStep({ initial, onReview }: { initial: Draft; onReview: (r: Review) => void }) {
  const info = useLoaded();
  const { state } = useSession();
  const network = state.status === "ready" ? state.network : "main";
  const fees = useQuery({ queryKey: ["fees"], queryFn: wallet.fees, refetchInterval: 30_000 });
  const book = useQuery({ queryKey: ["book"], queryFn: wallet.addressBook });
  // The same list as the coin chooser's: a chosen savings coin counts towards what can be sent.
  const coinList = useQuery({ queryKey: ["coins"], queryFn: wallet.coins });
  // A payment link given in the page address (`/send?uri=lataris:…`, the last parameter, as written
  // or encoded as a whole) is read like a pasted one.
  const first = parseUri(initial.address, network);
  const [address, setAddress] = useState(first?.ok ? first.request.address : initial.address);
  const [amount, setAmount] = useState(first?.ok ? (first.request.amount ?? initial.amount) : initial.amount);
  const [request, setRequest] = useState<PaymentRequest | null>(first?.ok ? first.request : null);
  const [uriError, setUriError] = useState<string | null>(first && !first.ok ? first.error : null);
  const [speed, setSpeed] = useState<Speed>("normal");
  const [custom, setCustom] = useState("");
  // The wallet's last answer about the address, with the text it was about (see addresscheck.ts).
  const [checked, setChecked] = useState<AddressCheck | null>(null);
  const [tried, setTried] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [coins, setCoins] = useState<CoinChoice>({ inputs: initial.choices?.inputs ?? [], addOthers: initial.choices?.add_inputs ?? false });
  // Explicit, per payment: a payment worth less than spending it costs, and a fee above the cap.
  const [sendDust, setSendDust] = useState(false);
  const [dustRefused, setDustRefused] = useState<string | null>(null);
  const [highFee, setHighFee] = useState(false);
  const [feeCapError, setFeeCapError] = useState<string | null>(null);

  // Check the address with the wallet (network, checksum, label) as it is typed. Each answer keeps the
  // text it was for; one that arrives after the text changed is dropped.
  useEffect(() => {
    const a = address.trim();
    if (!a || uriError) {
      setChecked(null);
      return;
    }
    let live = true;
    const t = setTimeout(() => {
      wallet.validate(a).then(
        (v) => live && setChecked({ for: a, result: v }),
        () => live && setChecked(null),
      );
    }, 250);
    return () => {
      live = false;
      clearTimeout(t);
    };
  }, [address, uriError]);
  // Only a check of the address as it is now counts (for the hint, the error and the payment).
  const current = checkFor(checked, address);

  // A payment link fills the address and amount; one for another network, or one asking for
  // something this wallet does not understand, is refused and fills nothing (SPEC [WAL-8]).
  const onAddress = (text: string) => {
    const uri = parseUri(text, network);
    if (uri === null) {
      setAddress(text);
      setRequest(null);
      setUriError(null);
    } else if (!uri.ok) {
      setAddress(text);
      setRequest(null);
      setUriError(uri.error);
    } else {
      setAddress(uri.request.address);
      if (uri.request.amount) setAmount(uri.request.amount);
      setRequest(uri.request);
      setUriError(null);
    }
  };

  const parsed = parseCoins(amount);
  // Savings coins are outside the ordinary balance ([WAL-12]) and spent when chosen: with coins
  // chosen, the amount is checked against what they (and, if allowed, the other coins) hold.
  const chosen = coins.inputs.length > 0;
  const spendable = spendableUnits(info?.balances.confirmed_units ?? 0, coinList.data, coins.inputs, coins.addOthers);
  const available = spendable ?? info?.balances.confirmed_units ?? 0;
  const amountError = !parsed.ok
    ? parsed.error
    : spendable !== null && parsed.units > BigInt(spendable)
      ? chosen && !coins.addOthers
        ? tr("send.that_is_more_than_the_chosen")
        : tr("send.that_is_more_than_your_available")
      : null;
  const addressError = uriError
    ? uriError
    : !address.trim()
    ? tr("send.enter_the_address_to_pay")
    : current && !current.valid
      ? tr("send.not_a_valid_address_for_this", { error: withNetworkNames(current.error) })
      : null;
  const customRate = Number(custom);
  const rate = (f: FeeEstimates | undefined): number | null =>
    speed === "custom"
      ? Number.isSafeInteger(customRate) && customRate >= 1
        ? customRate
        : null
      : (f?.[speed].fee_rate ?? null);
  const feeRate = rate(fees.data);
  const feeError = feeRate === null ? (speed === "custom" ? tr("send.enter_a_whole_number_of_at") : tr("send.fee_estimates_are_loading")) : null;
  const cap = fees.data?.fee_cap;
  const overCap = feeRate !== null && cap !== undefined && feeRate > cap.max_fee_rate;
  // "Allow a high fee" counts only while its notice is shown, and is cleared by any change to the
  // payment that can change its fee: a tick left from an earlier choice never lifts the cap unseen.
  const capShown = (feeCapError !== null || overCap) && cap !== undefined;
  const clearHighFee = () => {
    setHighFee(false);
    setFeeCapError(null);
  };
  // Spending it later is priced at the node's estimate, or at this payment's own rate if higher.
  const estimate = fees.data?.spend_cost;
  const spendRate = estimate ? Math.max(estimate.fee_rate, feeRate ?? 0) : 0;
  const spendCostUnits = estimate ? spendCost(estimate.input_weight, spendRate) : 0;
  const dust = (parsed.ok && estimate !== undefined && isUneconomic(parsed.units, spendCostUnits)) || dustRefused !== null;
  const dustError = dust && !sendDust ? tr("send.tick_send_it_anyway_to_send") : null;

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    setTried(true);
    if (addressError || amountError || feeError || dustError || !parsed.ok || feeRate === null) return;
    setBusy(true);
    setError(null);
    setFeeCapError(null);
    try {
      // The payment goes to the address in the field now: a check made for an earlier text (typed fast,
      // then submitted before the next check) is not used; the wallet is asked again.
      const a = address.trim();
      const v = reusableCheck(checked, a) ?? (await wallet.validate(a));
      if (!v.valid) {
        setChecked({ for: a, result: v });
        return;
      }
      const choices: SpendChoices = {
        ...(coins.inputs.length > 0 ? { inputs: coins.inputs, add_inputs: coins.addOthers } : {}),
        ...(dust && sendDust ? { allow_uneconomic: true } : {}),
        ...(highFee && capShown ? { allow_high_fee: true } : {}),
      };
      // The address book's label, as shown (displayLabel): on the review and once sent.
      const draft: Draft = { address: v.address, amount: parsed.text, feeRate, label: displayLabel(v.label) ?? undefined, choices };
      const created = await wallet.createPayment(draft.address, draft.amount, feeRate, choices);
      const decoded = await wallet.decode(created.pslt);
      onReview({ draft, created, decoded });
    } catch (err) {
      if (err instanceof ApiError && err.code === Code.FEE_CAP) setFeeCapError(err.message);
      else if (err instanceof ApiError && err.code === Code.UNECONOMIC) setDustRefused(err.message);
      else setError(errorText(err));
    } finally {
      setBusy(false);
    }
  };

  const contacts = (book.data ?? []).filter((c) => !c.mine);
  return (
    <div className="flow">
    <Panel className="flow-plate">
    <form className="form" onSubmit={submit} noValidate>
      <Field
        id="to"
        label={tr("send.pay_to")}
        hint={
          current?.valid
            ? current.mine
              ? tr("send.this_is_one_of_your_own")
              : displayLabel(current.label)
                ? tr("send.label_from_your_address_book", { label: displayLabel(current.label) })
                : tr("send.a_valid_address")
            : tr("send.an_address_or_a_lataris_payment")
        }
        error={tried || uriError || (current && !current.valid) ? addressError : null}
      >
        {(p) => (
          <input
            {...p}
            type="text"
            autoComplete="off"
            autoCapitalize="none"
            spellCheck={false}
            value={address}
            onChange={(e) => onAddress(e.target.value)}
          />
        )}
      </Field>
      {request && (displayLabel(request.label) || displayLabel(request.message) || request.amount) && (
        <div className="notice" role="status">
          <p>
            <strong>{tr("send.from_a_payment_link")}</strong>{tr("send.it_asks_for")}{" "}
            {request.amount ? tr("send.amount_ltr", { amount: request.amount }) : tr("send.no_particular_amount")}{tr("send.to_the_address_above")}
          </p>
          {displayLabel(request.label) && <p>{tr("send.for")}{displayLabel(request.label)}</p>}
          {displayLabel(request.message) && <p>{tr("send.message")}{displayLabel(request.message)}</p>}
          <p className="hint">
            {tr("send.the_link_s_words_come_from")}
          </p>
        </div>
      )}
      {contacts.length > 0 && (
        <Field id="contact" label={tr("send.or_pick_from_your_address_book")}>
          {(p) => (
            <select {...p} value="" onChange={(e) => e.target.value && onAddress(e.target.value)}>
              <option value="">{tr("send.choose_a_contact")}</option>
              {contacts.map((c) => (
                <option key={c.address} value={c.address}>
                  {displayLabel(c.label) ?? c.address}
                </option>
              ))}
            </select>
          )}
        </Field>
      )}
      <Field
        id="amount"
        label={tr("send.amount_ltr_2")}
        hint={
          <>
            {chosen && !coins.addOthers ? tr("send.the_chosen_coins_hold") : tr("send.available")}: <Amount units={available} />
          </>
        }
        error={tried ? amountError : null}
      >
        {(p) => (
          <input
            {...p}
            type="text"
            inputMode="decimal"
            autoComplete="off"
            value={amount}
            onChange={(e) => {
              setAmount(e.target.value);
              setDustRefused(null);
              clearHighFee();
            }}
          />
        )}
      </Field>
      <fieldset aria-describedby="fee-hint">
        <legend>{tr("send.network_fee")}</legend>
        <p className="hint" id="fee-hint">
          {tr("send.a_higher_fee_rate_gets_the")}
          {fees.data && !fees.data.estimated && tr("send.the_node_has_no_fee_history")}
        </p>
        <div className="choices fee-choices">
          {SPEEDS.map(([key, name]) => (
            <label className="choice" key={key}>
              <input
                type="radio"
                name="speed"
                value={key}
                checked={speed === key}
                onChange={() => {
                  setSpeed(key);
                  clearHighFee();
                }}
              />
              <span>
                {name}
                <small>
                  {fees.data ? `${formatFeeRate(fees.data[key].fee_rate * 1000)} · ${blocksText(fees.data[key].blocks)}` : "…"}
                </small>
              </span>
            </label>
          ))}
          <label className="choice">
            <input
              type="radio"
              name="speed"
              value="custom"
              checked={speed === "custom"}
              onChange={() => {
                setSpeed("custom");
                clearHighFee();
              }}
            />
            <span>
              {tr("send.custom")}
              <small>{tr("send.your_own_rate")}</small>
            </span>
          </label>
        </div>
      </fieldset>
      {speed === "custom" && (
        <Field
          id="custom-rate"
          label={tr("send.fee_rate_units_per_vb")}
          hint={overCap && cap ? tr("send.above_this_wallet_s_cap_of", { max_fee_rate: cap.max_fee_rate }) : undefined}
          error={tried ? feeError : null}
        >
          {(p) => (
            <input
              {...p}
              type="number"
              min={1}
              step={1}
              inputMode="numeric"
              value={custom}
              onChange={(e) => {
                setCustom(e.target.value);
                clearHighFee();
              }}
            />
          )}
        </Field>
      )}
      {dust && estimate && (
        <div className="notice notice-warn" role="status">
          <p>
            <strong>{tr("send.this_payment_costs_more_to_use")}</strong>{tr("send.spending_it_later_would_cost_about")}{" "}
            <Amount units={spendCostUnits} />{tr("send.in_fees_at")}{spendRate}{tr("send.units_vb_today_s_estimate_or")}
          </p>
          {dustRefused && <p className="hint">{dustRefused}</p>}
          <label className="check">
            <input
              type="checkbox"
              checked={sendDust}
              onChange={(e) => setSendDust(e.target.checked)}
              aria-invalid={tried && dustError ? true : undefined}
            />{" "}
            {tr("send.send_it_anyway")}
          </label>
          {tried && dustError && <p className="field-error">{dustError}</p>}
        </div>
      )}
      {capShown && cap && (
        <div className="notice notice-warn" role={feeCapError ? "alert" : "status"}>
          <p>
            {feeCapError ??
              tr("send.this_fee_rate_is_above_this", { max_fee_rate: cap.max_fee_rate })}{" "}
            {tr("send.the_cap_at_most")}{cap.max_fee_rate}{tr("send.units_vb_and")}<Amount units={cap.max_fee_units} />{tr("send.in_all_guards_against_a_mistyped")}
          </p>
          <label className="check">
            <input type="checkbox" checked={highFee} onChange={(e) => setHighFee(e.target.checked)} />{tr("send.allow_a_high_fee_for_this")}
          </label>
        </div>
      )}
      <CoinChooser
        choice={coins}
        onChange={(c) => {
          setCoins(c);
          clearHighFee();
        }}
      />
      {error && (
        <p className="field-error" role="alert">
          {error}
        </p>
      )}
      <div className="actions">
        <button type="submit" className="key-tag" disabled={busy} aria-busy={busy || undefined}>
          {busy ? tr("send.preparing") : tr("send.review_payment")}
        </button>
      </div>
    </form>
    </Panel>
    <div className="flow-aside send-context">
      <Sheet>
        <Ledger
          label={tr("send.what_you_can_send")}
          rows={[
            { label: tr("send.available"), value: <Amount units={info?.balances.confirmed_units ?? 0} mode="ledger" /> },
            ...(chosen
              ? [{ label: tr("send.the_chosen_coins_hold"), value: <Amount units={available} mode="ledger" /> }]
              : []),
            { label: tr("overview.pending"), value: <Amount units={info?.balances.unconfirmed_units ?? 0} mode="ledger" /> },
          ]}
        />
      </Sheet>
      <p className="hint">{tr("overview.available_coins_can_be_sent_now")}</p>
    </div>
    </div>
  );
}

function ReviewStep({ review, onBack, onSent }: { review: Review; onBack: () => void; onSent: (txid: string) => void }) {
  const info = useLoaded();
  const client = useQueryClient();
  const announce = useAnnounce();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const { draft, created, decoded } = review;
  // The outputs as this wallet judges them (review.ts): change only where the wallet says so, never the
  // PSLT's own roles; and signing only for a payment it would sign as it is.
  const { payments: payment, change, changeUnits, totalUnits, warnings, signable } = reviewPayment(decoded);
  const locked = info?.locked ?? true;

  const send = async (password?: string) => {
    if (!signable) return;
    setBusy(true);
    setError(null);
    let relock = false;
    try {
      if (password !== undefined) {
        await wallet.unlock(password, 60);
        relock = true;
      }
      // Confirmed on the form: an uneconomic payment pays more fee than it is worth.
      const signed = await wallet.sign(
        created.pslt,
        draft.choices?.allow_uneconomic === true || draft.choices?.allow_high_fee === true,
      );
      if (!signed.complete) throw new Error(tr("send.the_wallet_could_not_sign_every"));
      const r = await wallet.broadcast(signed.pslt);
      announce(tr("send.payment_sent"));
      onSent(r.txid);
    } catch (e) {
      setError(errorText(e));
    } finally {
      if (relock) await wallet.lock().catch(() => undefined);
      void client.invalidateQueries();
      setBusy(false);
    }
  };

  // Every output that leaves the wallet, each with its address in full: what the person checks before
  // signing (R-03). Nothing is folded away.
  // A line paying one of this wallet's own receive addresses says so.
  const lines = payment.map((o, i) => ({
    key: `${i}`,
    label: (
      <>
        {o.mine === "receive"
          ? tr("send.to_your_own_address")
          : payment.length > 1
            ? tr("send.to_n", { n: i + 1 })
            : tr("send.to")}
        {draft.label && o.address === draft.address && " "}
        {draft.label && o.address === draft.address && <strong className="payee-name">{draft.label}</strong>}
      </>
    ),
    units: o.amount_units,
    address: o.address,
    noAddress: tr("send.an_unknown_lock"),
  }));
  return (
    <div className="flow review">
      <div className="stack-s">
        {!decoded.network_matches && (
          <p className="notice notice-warn" role="alert">
            {tr("send.this_payment_is_for_another_network")}
          </p>
        )}
        {warnings.length > 0 && (
          <div className="notice notice-warn" role="alert">
            <p>{tr("send.do_not_send_this_payment")}</p>
            <ul>
              {warnings.map((w) => (
                <li key={w}>{w}</li>
              ))}
            </ul>
          </div>
        )}
        <Card title={tr("send.payment")}>
          <PaymentLedger
            lines={lines}
            fee={{ label: tr("send.network_fee"), units: decoded.fee_units, rate: formatFeeRate(created.fee_rate * 1000) }}
            total={{ label: tr("send.total"), units: totalUnits }}
            figure={{ tone: "plate", sumLabel: tr("send.you_pay") }}
          />
          <Ledger
            rows={[
              {
                label: tr("send.change_back_to_you"),
                value: change.length ? <Amount units={changeUnits} mode="ledger" /> : tr("send.none"),
              },
              {
                label: tr("send.coins_spent"),
                value: `${decoded.inputs.length} ${decoded.inputs.length === 1 ? tr("send.input") : tr("send.inputs")}${draft.choices?.inputs ? tr("send.chosen_by_you") : ""}`,
              },
            ]}
          />
        </Card>
      </div>
      <div className="flow-aside confirm">
        {/* Said before the key tag, where the decision is made: once sent, it cannot be called back. */}
        <p className="notice final-note">
          <Icon name="lock" size={20} />
          <span>{tr("send.a_sent_payment_cannot_be_called")}</span>
        </p>
        {error && (
          <p className="field-error" role="alert">
            {error}
          </p>
        )}
        {locked ? (
          <Card title={tr("send.confirm_with_your_password")}>
            <UnlockFields
              busy={busy}
              disabled={!signable}
              error={null}
              duration={false}
              submitText={tr("send.send_payment")}
              onSubmit={(pw) => void send(pw)}
            />
            <p className="hint">{tr("send.the_wallet_unlocks_only_to_sign")}</p>
          </Card>
        ) : (
          <div className="actions confirm-send">
            <button
              type="button"
              className="key-tag"
              onClick={() => void send()}
              disabled={busy || !signable}
              aria-busy={busy || undefined}
            >
              {busy ? tr("send.sending") : tr("send.send_payment")}
            </button>
          </div>
        )}
        <div className="actions confirm-other">
          <button type="button" className="button-quiet" onClick={onBack} disabled={busy}>
            {tr("send.change_something")}
          </button>
          <Link to="/transfer" state={{ pslt: created.pslt }} className="button button-quiet">
            {tr("send.sign_on_another_device")}
          </Link>
        </div>
      </div>
    </div>
  );
}

function SentStep({ txid, draft, onAgain }: { txid: string; draft: Draft; onAgain: () => void }) {
  const client = useQueryClient();
  const [label, setLabel] = useState("");
  const [saved, setSaved] = useState(false);
  const save = async (e: FormEvent) => {
    e.preventDefault();
    if (!label.trim()) return;
    await wallet.setLabel(draft.address, label.trim());
    await client.invalidateQueries({ queryKey: ["book"] });
    setSaved(true);
  };
  // The amount as it was typed and sent, drawn on the name plate.
  const amount = parseCoins(draft.amount);
  return (
    <div className="flow sent">
      {/* The payment, locked into place: a closed plate that offers no way back (it has none). */}
      <Panel className="sent-plate">
        <div className="sent-head">
          <span className="sent-lock" aria-hidden="true">
            <Icon name="lock" size={24} />
          </span>
          <p className="sent-words" role="status">
            {draft.amount}{tr("send.ltr_is_on_its_way_it")}
          </p>
        </div>
        {amount.ok && <NamePlate label={tr("overview.sent")} units={amount.units} />}
        <Ledger
          rows={[
            {
              key: "to",
              label: draft.label ? (
                <>
                  {tr("send.to")} <strong className="payee-name">{draft.label}</strong>
                </>
              ) : (
                tr("send.to")
              ),
              value: <Hash value={draft.address} full group={4} />,
            },
            {
              key: "tx",
              label: tr("overview.transaction"),
              value: (
                <Link to={`/tx/${txid}`} className="mono-link">
                  <Hash value={txid} keep={10} />
                </Link>
              ),
            },
          ]}
        />
      </Panel>
      <div className="flow-aside stack-s">
        {!draft.label && !saved && (
          <form className="form" onSubmit={(e) => void save(e)} noValidate>
            <Field id="save-label" label={tr("send.save_the_address_to_your_address")}>
              {(p) => <input {...p} type="text" value={label} onChange={(e) => setLabel(e.target.value)} />}
            </Field>
            <div className="actions">
              <button type="submit" className="button-secondary" disabled={!label.trim()}>
                {tr("send.save_contact")}
              </button>
            </div>
          </form>
        )}
        {saved && <p role="status">{tr("send.saved_to_your_address_book")}</p>}
        <div className="actions">
          <button type="button" className="key-tag" onClick={onAgain}>
            {tr("send.send_another_payment")}
          </button>
          <Link to="/history" className="button button-quiet">
            {tr("send.see_your_history")}
          </Link>
        </div>
      </div>
    </div>
  );
}
