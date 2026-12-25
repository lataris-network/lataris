import { Amount, Card, Field, formatFeeRate, Hash, Icon, Ledger, NamePlate, Panel, Sheet, useAnnounce, withNetworkNames } from "@ltr/ui-kit";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { type FormEvent, useEffect, useRef, useState } from "react";
import { Link, useLocation, useSearchParams } from "react-router";
import { can } from "../backend";
import { type AddressCheck, checkFor, reusableCheck } from "../addresscheck";
import { parseCoins, unitsToCoins } from "../amount";
import {
  ApiError,
  Code,
  type Created,
  createPayments,
  createSendAll,
  type Decoded,
  type FeeEstimates,
  pastRecipients,
  type SpendChoices,
  wallet,
} from "../api";
import { isUneconomic, spendCost } from "../dust";
import { usePageTitle } from "../layout";
import { type AddressWarning, warningsFor } from "../lookalike";
import { minedCoinsWait } from "../network";
import { addressKey, duplicateError, duplicateOf, MAX_RECIPIENTS, outputsOf, type Recipient, totalUnits } from "../recipients";
import { reviewPayment, samePayment } from "../review";
import { cameraAvailable, QrScanner } from "../scan";
import { useSession } from "../session";
import { spendableUnits } from "../spendable";
import { PHONE_SIGNER_OFFERED } from "../signer";
import { displayLabel } from "../text";
import { type PaymentRequest, parseUri, uriFromSearch } from "../uri";
import { isShared } from "../shared";
import { useLoaded } from "../wallet";
import { SharedSendControls } from "./SharedPay";
import { type CoinChoice, CoinChooser } from "./Coins";
import { errorText, PaymentLedger, Steps, UnlockFields } from "./common";
import { t as tr } from "../i18n/t";
import { SavingsNotices } from "../savingsNotice";

type Speed = "fast" | "normal" | "slow" | "custom";

interface Draft {
  /** The first recipient (the one a payment link or the address book fills). */
  address: string;
  amount: string;
  feeRate: number;
  label?: string;
  choices?: SpendChoices;
  /** Everything the wallet can spend goes to `address`, the fee taken from it. */
  sendAll?: boolean;
  /** The recipients after the first, as typed. */
  more?: Recipient[];
  /** The names the address book gives the addresses of this payment, as shown. */
  names?: Record<string, string>;
}

interface Review {
  draft: Draft;
  created: Created;
  decoded: Decoded;
}

/** A recipient row with the address the wallet wrote for it. */
interface PaymentOutputRow {
  row: Recipient;
  address: string;
}

export function SendPage() {
  usePageTitle(tr("send.send"));
  const [params] = useSearchParams();
  const { search } = useLocation();
  const [review, setReview] = useState<Review | null>(null);
  const [sent, setSent] = useState<{ txid: string; draft: Draft; decoded: Decoded } | null>(null);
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
          decoded={sent.decoded}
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
            setSent({ txid, draft: review.draft, decoded: review.decoded });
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
  return tr("send.within_about_n_blocks", { count: n });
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
  // Everything to one address (the fee comes out of it), or more recipients after the first.
  const [sendAll, setSendAll] = useState(initial.sendAll === true);
  const [more, setMore] = useState<Recipient[]>(initial.more ?? []);
  const nextId = useRef((initial.more ?? []).reduce((n, r) => Math.max(n, r.id), 0) + 1);
  const [rowErrors, setRowErrors] = useState<Record<number, string>>({});
  const [scanning, setScanning] = useState(false);
  // Where focus goes after the recipients change: a new row's address, or the button that adds one.
  const [focusId, setFocusId] = useState<string | null>(null);
  useEffect(() => {
    if (focusId !== null) {
      document.getElementById(focusId)?.focus();
      setFocusId(null);
    }
  }, [focusId]);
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
  // The payment's total across every recipient is what the coins must cover.
  const allRows: Recipient[] = [{ id: 0, address, amount }, ...more];
  const total = totalUnits(allRows);
  const duplicates = duplicateOf(allRows);
  const tooMuch = !sendAll && total !== null && spendable !== null && total > BigInt(spendable);
  const amountError = sendAll
    ? null
    : !parsed.ok
      ? parsed.error
      : tooMuch
        ? chosen && !coins.addOthers
          ? tr("send.that_is_more_than_the_chosen")
          : more.length > 0
            ? tr("send.the_recipients_together_are_more_than")
            : tr("send.that_is_more_than_your_available")
        : null;
  const rowAmountError = (r: Recipient): string | null => {
    const p = parseCoins(r.amount);
    return p.ok ? null : p.error;
  };
  const rowAddressError = (r: Recipient, i: number): string | null => {
    if (!r.address.trim()) return tr("send.enter_the_address_to_pay");
    const dup = duplicates[i + 1];
    if (dup !== null && dup !== undefined) return duplicateError(dup);
    return rowErrors[r.id] ?? null;
  };
  const rowsWrong = more.some((r, i) => rowAmountError(r) !== null || rowAddressError(r, i) !== null);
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
  const dust =
    (estimate !== undefined &&
      !sendAll &&
      allRows.some((r) => {
        const p = parseCoins(r.amount);
        return p.ok && isUneconomic(p.units, spendCostUnits);
      })) ||
    dustRefused !== null;
  const dustError = dust && !sendDust ? tr("send.tick_send_it_anyway_to_send") : null;

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    setTried(true);
    if (addressError || amountError || feeError || dustError || rowsWrong || feeRate === null) return;
    if (!sendAll && !parsed.ok) return;
    setBusy(true);
    setError(null);
    setFeeCapError(null);
    setRowErrors({});
    try {
      // The payment goes to the address in the field now: a check made for an earlier text (typed fast,
      // then submitted before the next check) is not used; the wallet is asked again.
      const a = address.trim();
      const v = reusableCheck(checked, a) ?? (await wallet.validate(a));
      if (!v.valid) {
        setChecked({ for: a, result: v });
        return;
      }
      // The other recipients' addresses, each checked by the wallet as the first is.
      const names: Record<string, string> = {};
      const firstName = displayLabel(v.label);
      if (firstName) names[v.address] = firstName;
      const extras: PaymentOutputRow[] = [];
      const wrong: Record<number, string> = {};
      for (const r of more) {
        const x = await wallet.validate(r.address.trim());
        if (!x.valid) {
          wrong[r.id] = tr("send.not_a_valid_address_for_this", { error: withNetworkNames(x.error) });
          continue;
        }
        const name = displayLabel(x.label);
        if (name) names[x.address] = name;
        extras.push({ row: r, address: x.address });
      }
      if (Object.keys(wrong).length > 0) {
        setRowErrors(wrong);
        return;
      }
      // The wallet writes an address one way: a second row spelled another way (upper case) is the same.
      const seen = new Set<string>([addressKey(v.address)]);
      for (const x of extras) {
        if (seen.has(addressKey(x.address))) {
          setRowErrors({ [x.row.id]: tr("send.this_address_is_already_in_the_payment") });
          return;
        }
        seen.add(addressKey(x.address));
      }
      const choices: SpendChoices = {
        ...(coins.inputs.length > 0 ? { inputs: coins.inputs, add_inputs: coins.addOthers } : {}),
        ...(dust && sendDust ? { allow_uneconomic: true } : {}),
        ...(highFee && capShown ? { allow_high_fee: true } : {}),
      };
      // The address book's label, as shown (displayLabel): on the review and once sent.
      const draft: Draft = {
        address: v.address,
        amount: parsed.ok ? parsed.text : "",
        feeRate,
        label: firstName ?? undefined,
        choices,
        sendAll,
        more,
        names,
      };
      const created = sendAll
        ? await createSendAll(draft.address, feeRate, choices)
        : more.length === 0
          ? await wallet.createPayment(draft.address, draft.amount, feeRate, choices)
          : await createPayments(
              outputsOf([{ id: 0, address: v.address, amount }, ...extras.map((x) => ({ ...x.row, address: x.address }))]),
              feeRate,
              choices,
            );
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
      {cameraAvailable() && (
        <div className="actions scan-actions">
          <button type="button" className="button-secondary" aria-pressed={scanning} onClick={() => setScanning(!scanning)}>
            {scanning ? tr("send.stop_the_camera") : tr("send.scan_a_qr_code")}
          </button>
        </div>
      )}
      {scanning && (
        <QrScanner
          label={tr("send.camera_view_for_reading_an_address")}
          onText={(text) => {
            onAddress(text.trim());
            setScanning(false);
          }}
        />
      )}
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
          sendAll ? (
            tr("send.everything_available_less_the_network_fee")
          ) : (
            <>
              {chosen && !coins.addOthers ? tr("send.the_chosen_coins_hold") : tr("send.available")}: <Amount units={available} />
            </>
          )
        }
        error={tried ? amountError : null}
      >
        {(p) => (
          <input
            {...p}
            type="text"
            inputMode="decimal"
            autoComplete="off"
            disabled={sendAll}
            value={sendAll ? "" : amount}
            onChange={(e) => {
              setAmount(e.target.value);
              setDustRefused(null);
              clearHighFee();
            }}
          />
        )}
      </Field>
      <label className="check">
        <input
          type="checkbox"
          checked={sendAll}
          disabled={more.length > 0}
          onChange={(e) => {
            setSendAll(e.target.checked);
            setDustRefused(null);
            setSendDust(false);
            clearHighFee();
          }}
        />{" "}
        <span>{tr("send.send_everything")}</span>
      </label>
      {sendAll && <p className="hint">{tr("send.the_fee_is_taken_from_the_amount")}</p>}
      {more.map((r, i) => (
        <fieldset className="recipient" key={r.id}>
          <legend>{tr("send.recipient_n", { n: i + 2 })}</legend>
          <Field id={`to-${r.id}`} label={tr("send.address_of_recipient_n", { n: i + 2 })} error={tried || rowErrors[r.id] ? rowAddressError(r, i) : null}>
            {(p) => (
              <input
                {...p}
                type="text"
                autoComplete="off"
                autoCapitalize="none"
                spellCheck={false}
                value={r.address}
                onChange={(e) => {
                  setMore(more.map((x) => (x.id === r.id ? { ...x, address: e.target.value } : x)));
                  setRowErrors({});
                }}
              />
            )}
          </Field>
          <Field id={`amount-${r.id}`} label={tr("send.amount_of_recipient_n", { n: i + 2 })} error={tried ? rowAmountError(r) : null}>
            {(p) => (
              <input
                {...p}
                type="text"
                inputMode="decimal"
                autoComplete="off"
                value={r.amount}
                onChange={(e) => {
                  setMore(more.map((x) => (x.id === r.id ? { ...x, amount: e.target.value } : x)));
                  setDustRefused(null);
                  clearHighFee();
                }}
              />
            )}
          </Field>
          <div className="actions">
            <button
              type="button"
              className="button-quiet"
              onClick={() => {
                setMore(more.filter((x) => x.id !== r.id));
                setRowErrors({});
                clearHighFee();
                setFocusId("add-recipient");
              }}
            >
              {tr("send.remove_recipient_n", { n: i + 2 })}
            </button>
          </div>
        </fieldset>
      ))}
      <div className="actions">
        <button
          type="button"
          id="add-recipient"
          className="button-secondary"
          disabled={sendAll || more.length + 1 >= MAX_RECIPIENTS}
          onClick={() => {
            const id = nextId.current++;
            setMore([...more, { id, address: "", amount: "" }]);
            clearHighFee();
            setFocusId(`to-${id}`);
          }}
        >
          {tr("send.add_another_recipient")}
        </button>
      </div>
      {more.length > 0 && total !== null && (
        <p className="hint" role="status">
          {tr("send.n_recipients_x_ltr_in_all", { count: more.length + 1, amount: unitsToCoins(total) })}
        </p>
      )}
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
      {can("choose_coins") && (
        <CoinChooser
          choice={coins}
          onChange={(c) => {
            setCoins(c);
            clearHighFee();
          }}
        />
      )}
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
      <p className="hint">{tr("overview.available_coins_can_be_sent_now", { blocks: minedCoinsWait(network) })}</p>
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
  const { payments: payment, change, changeUnits, totalUnits: leaves, warnings, signable } = reviewPayment(decoded);
  const locked = info?.locked ?? true;
  // A watch-only wallet's payment is shown to its offline phone, where a phone signer is offered (signer.ts).
  const toPhone = PHONE_SIGNER_OFFERED && info?.kind === "watchonly";
  // A shared wallet's payment is signed by this device and passed on to the next cosigner (pages/SharedPay.tsx).
  const shared = isShared(info);
  // There a fee above the limits, which the person may confirm, is said beside its tick.
  const feeOnly = shared && decoded.refusal?.overridable === true;
  // Who is paid, judged from the outputs of the PSLT that will be signed (never from what was typed): an
  // address that looks like one already known, and one never paid. Known: the address book, and every
  // address this wallet has paid. The wallet's own addresses are neither.
  const book = useQuery({ queryKey: ["book"], queryFn: wallet.addressBook });
  const past = useQuery({ queryKey: ["recipients"], queryFn: pastRecipients });
  const judged = !book.isPending && !past.isPending;
  const contacts = (book.data ?? []).filter((c) => !c.mine);
  const known = [...contacts.map((c) => c.address), ...(past.data ?? [])];
  const outgoing = payment.filter((o) => o.mine === null || o.mine === undefined).flatMap((o) => (o.address ? [o.address] : []));
  const flagged: AddressWarning[] = judged ? warningsFor(outgoing, known) : [];
  const lookalikes = flagged.filter((w) => w.lookalikeOf !== null);
  const newcomers = flagged.filter((w) => w.lookalikeOf === null);
  const nameOf = (address: string): string | undefined =>
    draft.names?.[address] ?? displayLabel(contacts.find((c) => c.address === address)?.label) ?? undefined;
  const [compared, setCompared] = useState(false);
  const mayGo = signable && judged && (lookalikes.length === 0 || compared);

  const send = async (password?: string) => {
    if (!mayGo) return;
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
      // What came back signed is read again, and goes out only if it is the payment that was checked.
      if (!samePayment(decoded, await wallet.decode(signed.pslt))) throw new Error(tr("send.the_signed_payment_is_not_the_one"));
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
        {o.address && nameOf(o.address) && " "}
        {o.address && nameOf(o.address) && <strong className="payee-name">{nameOf(o.address)}</strong>}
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
        {warnings.length > 0 && !feeOnly && (
          <div className="notice notice-warn" role="alert">
            <p>{tr("send.do_not_send_this_payment")}</p>
            <ul>
              {warnings.map((w) => (
                <li key={w}>{w}</li>
              ))}
            </ul>
          </div>
        )}
        <SavingsNotices decoded={decoded} />
        {lookalikes.map((w) => (
          <div className="notice notice-warn" role="alert" key={w.address}>
            <p>
              <strong>{tr("send.this_address_looks_like_one_you_know")}</strong> {tr("send.but_it_is_not_the_same_address")}
            </p>
            <p className="look-pair">
              <span>{tr("send.you_are_paying")}</span> <Hash value={w.address} full group={4} />
            </p>
            <p className="look-pair">
              <span>{nameOf(w.lookalikeOf ?? "") ?? tr("send.the_address_you_know")}</span> <Hash value={w.lookalikeOf ?? ""} full group={4} />
            </p>
          </div>
        ))}
        {newcomers.length > 0 && (
          <p className="notice" role="status">
            {tr("send.you_have_not_paid_addresses_before", { count: newcomers.length })}
          </p>
        )}
        <Card title={tr("send.payment")}>
          <PaymentLedger
            lines={lines}
            fee={{ label: tr("send.network_fee"), units: decoded.fee_units, rate: formatFeeRate(created.fee_rate * 1000) }}
            total={{ label: tr("send.total"), units: leaves }}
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
                value: `${tr("common.n_inputs", { count: decoded.inputs.length })}${draft.choices?.inputs ? tr("send.chosen_by_you") : ""}`,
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
        {lookalikes.length > 0 && (
          <label className="check">
            <input type="checkbox" checked={compared} onChange={(e) => setCompared(e.target.checked)} />
            <span>{tr("send.i_have_compared_every_character")}</span>
          </label>
        )}
        {shared ? (
          <SharedSendControls
            pslt={created.pslt}
            decoded={decoded}
            mayGo={judged && (lookalikes.length === 0 || compared)}
            feeConfirmed={draft.choices?.allow_uneconomic === true || draft.choices?.allow_high_fee === true}
            onSent={onSent}
          />
        ) : toPhone ? (
          // A watch-only wallet holds no key: the offline phone signs (docs/SIGNER.md, "A phone as offline signer").
          <Card title={tr("send.sign_on_your_offline_phone")}>
            <p>{tr("send.watch_only_signs_elsewhere")}</p>
            <div className="actions confirm-send">
              <ShowToPhone mayGo={mayGo} pslt={created.pslt} />
            </div>
          </Card>
        ) : locked ? (
          <Card title={tr("send.confirm_with_your_password")}>
            <UnlockFields
              busy={busy}
              disabled={!mayGo}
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
              disabled={busy || !mayGo}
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
          {can("transfer") && !toPhone && !shared && (
            <Link to="/transfer" state={{ pslt: created.pslt }} className="button button-quiet">
              {tr("send.sign_on_another_device")}
            </Link>
          )}
        </div>
      </div>
    </div>
  );
}

function SentStep({ txid, draft, decoded, onAgain }: { txid: string; draft: Draft; decoded: Decoded; onAgain: () => void }) {
  const client = useQueryClient();
  const [label, setLabel] = useState("");
  const [saved, setSaved] = useState(false);
  // What was paid is read from the payment that was signed (its decode), not from what was typed: the
  // outputs that left the wallet, their sum, and each address in full.
  const { payments, paymentUnits } = reviewPayment(decoded);
  const single = payments.length === 1 ? payments[0] : undefined;
  const savable = single?.address ?? null;
  const save = async (e: FormEvent) => {
    e.preventDefault();
    if (!label.trim() || !savable) return;
    await wallet.setLabel(savable, label.trim());
    await client.invalidateQueries({ queryKey: ["book"] });
    setSaved(true);
  };
  const shown = unitsToCoins(BigInt(paymentUnits));
  const named = (address: string | null) => (address ? (draft.names?.[address] ?? (address === draft.address ? draft.label : undefined)) : undefined);
  return (
    <div className="flow sent">
      {/* The payment, locked into place: a closed plate that offers no way back (it has none). */}
      <Panel className="sent-plate">
        <div className="sent-head">
          <span className="sent-lock" aria-hidden="true">
            <Icon name="lock" size={24} />
          </span>
          <p className="sent-words" role="status">
            {shown}{tr("send.ltr_is_on_its_way_it")}
          </p>
        </div>
        <NamePlate label={tr("overview.sent")} units={paymentUnits} />
        <Ledger
          rows={[
            ...payments.map((o, i) => ({
              key: `to-${i}`,
              label: named(o.address) ? (
                <>
                  {payments.length > 1 ? tr("send.to_n", { n: i + 1 }) : tr("send.to")} <strong className="payee-name">{named(o.address)}</strong>
                </>
              ) : payments.length > 1 ? (
                tr("send.to_n", { n: i + 1 })
              ) : (
                tr("send.to")
              ),
              value: o.address ? <Hash value={o.address} full group={4} /> : tr("send.an_unknown_lock"),
            })),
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
        {savable && !named(savable) && !saved && (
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

/**
 * A watch-only wallet's way to its offline phone: the PSLT goes to Transfer only when the review lets the payment go
 * (`mayGo`: the wallet would sign it, and any look-alike address was compared character by character). Until then
 * it is a disabled button, as the signing wallet's "Send" is.
 */
export function ShowToPhone({ mayGo, pslt }: { mayGo: boolean; pslt: string }) {
  if (!mayGo) {
    return (
      <button type="button" className="button key-tag" disabled aria-disabled="true">
        {tr("send.show_it_to_your_phone")}
      </button>
    );
  }
  return (
    <Link to="/transfer" state={{ pslt }} className="button key-tag">
      {tr("send.show_it_to_your_phone")}
    </Link>
  );
}
