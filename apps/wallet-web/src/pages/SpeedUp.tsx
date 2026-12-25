import { Card, Figure, formatFeeRate, useAnnounce } from "@ltr/ui-kit";
import { useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { useNavigate } from "react-router";
import { ApiError, Code, type Created, createCancel, type Decoded, type WalletTx, wallet } from "../api";
import { type DecodedOutput, reviewPayment, signReviewed } from "../review";
import { useLoaded } from "../wallet";
import { errorText, type PaymentLine, PaymentLedger, UnlockFields } from "./common";
import { t } from "../i18n/t";
import { SavingsNotices } from "../savingsNotice";

/**
 * How a waiting transaction can be sped up: a payment this wallet sent (and paid the whole fee of)
 * is replaced; one it received gets a child that pays for both; anything else, not at all.
 */
export function speedUpKind(t: WalletTx): "replace" | "child" | null {
  if (t.status !== "pending" || t.coinbase) return null;
  if (t.sent_units > 0 && t.fee_units !== undefined) return "replace";
  if (t.sent_units === 0 && t.received_units > 0) return "child";
  return null;
}

/** What the person reads when a speed-up or a cancellation comes back signed wrong. */
const signText = () => ({
  incomplete: t("speedup.the_wallet_could_not_sign_every"),
  changed: t("speedup.the_signed_payment_is_not_the_one"),
});

/**
 * Speed up a waiting transaction (review finding R-10). A sent payment is replaced by the same payment at a
 * higher fee (SPEC [POL-6]): the same coins, the same recipients, the extra fee from the change or
 * another confirmed coin. A received one gets a child: a payment of it to this wallet whose fee
 * brings both to the fee rate ([POL-8]).
 */
export function SpeedUp({ tx, kind }: { tx: WalletTx; kind: "replace" | "child" }) {
  const info = useLoaded();
  const client = useQueryClient();
  const announce = useAnnounce();
  const navigate = useNavigate();
  const [offer, setOffer] = useState<{ created: Created; decoded: Decoded; highFee: boolean } | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  // Above the wallet's fee cap (SPEC [WAL-4], docs/WALLET.md "Fee cap"): the service refuses
  // (-50) until a high fee is allowed for this speed-up, as on Send. The tick counts only while
  // its notice is shown.
  const [feeCapError, setFeeCapError] = useState<string | null>(null);
  const [highFee, setHighFee] = useState(false);
  const locked = info?.locked ?? true;
  const rate = Math.ceil((tx.fee_units ?? 0) / Math.max(tx.decoded.vsize, 1));

  const prepare = async () => {
    setBusy(true);
    setError(null);
    const allow = highFee && feeCapError !== null;
    try {
      const created =
        kind === "replace" ? await wallet.createBump(tx.txid, allow) : await wallet.createChild(tx.txid, allow);
      setOffer({ created, decoded: await wallet.decode(created.pslt), highFee: allow });
    } catch (e) {
      if (e instanceof ApiError && e.code === Code.FEE_CAP) {
        setFeeCapError(e.message);
        setHighFee(false);
      } else setError(errorText(e));
    } finally {
      setBusy(false);
    }
  };

  // The new payment in full before it is signed, as this wallet judges its outputs (review.ts): every
  // payment with its address and amount, the change back, the fee; and signing only if the wallet would
  // sign it as it is.
  const review = offer ? reviewPayment(offer.decoded) : null;
  const signable = review?.signable === true;
  const numbered = (list: DecodedOutput[], name: (n: number | null, o: DecodedOutput) => string): PaymentLine[] =>
    list.map((o, i) => ({
      key: `${o.mine ?? "out"}-${i}`,
      label: name(list.length > 1 ? i + 1 : null, o),
      units: o.amount_units,
      address: o.address,
      noAddress: t("speedup.an_unknown_lock"),
    }));
  const paymentLines = review
    ? numbered(review.payments, (n, o) =>
        o.mine === "receive" ? t("speedup.to_your_own_address") : n === null ? t("speedup.pays") : t("speedup.pays_n", { n }),
      )
    : [];
  const changeLines = review ? numbered(review.change, () => t("speedup.change_back_to_you")) : [];

  const replace = async (password?: string) => {
    if (!offer || !signable) return;
    setBusy(true);
    setError(null);
    let relock = false;
    try {
      if (password !== undefined) {
        await wallet.unlock(password, 60);
        relock = true;
      }
      // A high fee allowed for this speed-up is allowed when signing it too, as on Send; what comes back
      // signed must still be the payment reviewed above, as on Send and Cancel.
      const signed = await signReviewed(wallet, offer.created.pslt, offer.decoded, offer.highFee, signText());
      const r = await wallet.broadcast(signed);
      announce(kind === "replace" ? t("speedup.the_payment_was_replaced_with_a") : t("speedup.a_fee_paying_payment_was_added"));
      void navigate(`/tx/${r.txid}`);
    } catch (e) {
      setError(errorText(e));
    } finally {
      if (relock) await wallet.lock().catch(() => undefined);
      void client.invalidateQueries();
      setBusy(false);
    }
  };

  return (
    <Card title={t("speedup.waiting_too_long")}>
      <div className="speedup stack-s">
      {kind === "replace" ? (
        <p>
          {t("speedup.this_payment_pays")}{formatFeeRate(rate * 1000)}{t("speedup.you_can_replace_it_with_the")}
        </p>
      ) : (
        <p>
          {t("speedup.the_sender_chose_a_low_fee")}
        </p>
      )}
      {error && (
        <p className="field-error" role="alert">
          {error}
        </p>
      )}
      {!offer && feeCapError && (
        <div className="notice notice-warn" role="alert">
          <p>
            {feeCapError}{t("speedup.the_cap_guards_against_a_mistyped")}
          </p>
          <label className="check">
            <input type="checkbox" checked={highFee} onChange={(e) => setHighFee(e.target.checked)} />{t("speedup.allow_a_high_fee_for_this")}
          </label>
        </div>
      )}
      {!offer || !review ? (
        <div className="actions">
          <button type="button" className="key-tag" onClick={() => void prepare()} disabled={busy}>
            {busy ? t("speedup.working_out_the_fee") : t("speedup.speed_it_up")}
          </button>
        </div>
      ) : (
        <>
          {review.warnings.length > 0 && (
            <div className="notice notice-warn" role="alert">
              <p>{t("speedup.do_not_sign_this")}</p>
              <ul>
                {review.warnings.map((w) => (
                  <li key={w}>{w}</li>
                ))}
              </ul>
            </div>
          )}
          <SavingsNotices decoded={offer.decoded} />
          {/* What leaves the wallet now is the fee: the figure, in ink (the transaction's own change to the
              balance above is the page's gold figure). */}
          {kind === "replace" ? (
            <Figure label={t("speedup.extra_cost")} units={offer.decoded.fee_units - (tx.fee_units ?? 0)} />
          ) : (
            <Figure
              label={t("speedup.fee_you_pay")}
              units={offer.decoded.fee_units}
              source={formatFeeRate(offer.created.fee_rate * 1000)}
            />
          )}
          <PaymentLedger
            label={t("speedup.the_payment_to_sign")}
            lines={paymentLines}
            rest={changeLines}
            fee={{
              label: kind === "replace" ? t("speedup.new_network_fee") : t("speedup.network_fee"),
              units: offer.decoded.fee_units,
              rate: formatFeeRate(offer.created.fee_rate * 1000),
            }}
          />
          {locked ? (
            <UnlockFields
              busy={busy}
              disabled={!signable}
              error={null}
              duration={false}
              submitText={kind === "replace" ? t("speedup.replace_the_payment") : t("speedup.pay_the_fee")}
              onSubmit={(pw) => void replace(pw)}
            />
          ) : (
            <div className="actions">
              <button type="button" className="key-tag" onClick={() => void replace()} disabled={busy || !signable}>
                {busy ? t("speedup.sending") : kind === "replace" ? t("speedup.replace_the_payment") : t("speedup.pay_the_fee")}
              </button>
            </div>
          )}
        </>
      )}
      </div>
    </Card>
  );
}

/**
 * Cancel a waiting payment this wallet sent: it is replaced by a payment of the same coins to the wallet
 * itself, at a higher fee ([POL-6]), so the recipient is never paid. Nothing is promised: if the first
 * payment reaches a block before the replacement does, it stands. The new payment is shown in full before
 * it is signed, and it is signed only if it pays nobody but this wallet.
 */
export function CancelPayment({ tx }: { tx: WalletTx }) {
  const info = useLoaded();
  const client = useQueryClient();
  const announce = useAnnounce();
  const navigate = useNavigate();
  const [offer, setOffer] = useState<{ created: Created; decoded: Decoded; highFee: boolean } | null>(null);
  const [asked, setAsked] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [feeCapError, setFeeCapError] = useState<string | null>(null);
  const [highFee, setHighFee] = useState(false);
  const locked = info?.locked ?? true;

  const prepare = async () => {
    setBusy(true);
    setError(null);
    const allow = highFee && feeCapError !== null;
    try {
      const created = await createCancel(tx.txid, allow);
      setOffer({ created, decoded: await wallet.decode(created.pslt), highFee: allow });
    } catch (e) {
      if (e instanceof ApiError && e.code === Code.FEE_CAP) {
        setFeeCapError(e.message);
        setHighFee(false);
      } else setError(errorText(e));
    } finally {
      setBusy(false);
    }
  };

  // Everything must come back: an output that leaves the wallet is never what a cancellation is.
  const review = offer ? reviewPayment(offer.decoded) : null;
  const paysOthers = review !== null && review.payments.length > 0;
  const signable = review !== null && review.signable && !paysOthers;
  const back: PaymentLine[] = review
    ? review.change.map((o, i) => ({
        key: `back-${i}`,
        label: t("speedup.back_to_your_wallet"),
        units: o.amount_units,
        address: o.address,
        noAddress: t("speedup.an_unknown_lock"),
      }))
    : [];

  const cancel = async (password?: string) => {
    if (!offer || !signable) return;
    setBusy(true);
    setError(null);
    let relock = false;
    try {
      if (password !== undefined) {
        await wallet.unlock(password, 60);
        relock = true;
      }
      const signed = await signReviewed(wallet, offer.created.pslt, offer.decoded, offer.highFee, signText());
      const r = await wallet.broadcast(signed);
      announce(t("speedup.the_payment_was_cancelled"));
      void navigate(`/tx/${r.txid}`);
    } catch (e) {
      setError(errorText(e));
    } finally {
      if (relock) await wallet.lock().catch(() => undefined);
      void client.invalidateQueries();
      setBusy(false);
    }
  };

  return (
    <Card title={t("speedup.cancel_this_payment")}>
      <div className="speedup stack-s">
        <p>{t("speedup.this_replaces_the_payment_with_one")}</p>
        {!asked && (
          <div className="actions">
            <button type="button" className="button-secondary" onClick={() => setAsked(true)}>
              {t("speedup.cancel_this_payment")}
            </button>
          </div>
        )}
        {asked && (
          <>
            <div className="notice notice-warn" role="note">
              <p>
                <strong>{t("speedup.it_may_not_work")}</strong> {t("speedup.if_the_first_payment_is_added_to")}
              </p>
            </div>
            {error && (
              <p className="field-error" role="alert">
                {error}
              </p>
            )}
            {!offer && feeCapError && (
              <div className="notice notice-warn" role="alert">
                <p>
                  {feeCapError}
                  {t("speedup.the_cap_guards_against_a_mistyped")}
                </p>
                <label className="check">
                  <input type="checkbox" checked={highFee} onChange={(e) => setHighFee(e.target.checked)} />
                  {t("speedup.allow_a_high_fee_for_this")}
                </label>
              </div>
            )}
            {!offer || !review ? (
              <div className="actions">
                <button type="button" className="key-tag" onClick={() => void prepare()} disabled={busy} aria-busy={busy || undefined}>
                  {busy ? t("speedup.working_out_the_fee") : t("speedup.show_me_the_cancellation")}
                </button>
                <button type="button" className="button-quiet" onClick={() => setAsked(false)} disabled={busy}>
                  {t("speedup.keep_the_payment")}
                </button>
              </div>
            ) : (
              <>
                {(review.warnings.length > 0 || paysOthers) && (
                  <div className="notice notice-warn" role="alert">
                    <p>{t("speedup.do_not_sign_this")}</p>
                    <ul>
                      {paysOthers && <li>{t("speedup.this_replacement_would_pay_someone_else")}</li>}
                      {review.warnings.map((w) => (
                        <li key={w}>{w}</li>
                      ))}
                    </ul>
                  </div>
                )}
                <SavingsNotices decoded={offer.decoded} />
                <Figure label={t("speedup.cost_of_cancelling")} units={offer.decoded.fee_units - (tx.fee_units ?? 0)} />
                <PaymentLedger
                  label={t("speedup.the_cancellation_to_sign")}
                  lines={[]}
                  rest={back}
                  fee={{
                    label: t("speedup.new_network_fee"),
                    units: offer.decoded.fee_units,
                    rate: formatFeeRate(offer.created.fee_rate * 1000),
                  }}
                />
                {locked ? (
                  <UnlockFields
                    busy={busy}
                    disabled={!signable}
                    error={null}
                    duration={false}
                    submitText={t("speedup.cancel_the_payment")}
                    onSubmit={(pw) => void cancel(pw)}
                  />
                ) : (
                  <div className="actions">
                    <button type="button" className="key-tag" onClick={() => void cancel()} disabled={busy || !signable}>
                      {busy ? t("speedup.sending") : t("speedup.cancel_the_payment")}
                    </button>
                  </div>
                )}
                <div className="actions">
                  <button type="button" className="button-quiet" onClick={() => setOffer(null)} disabled={busy}>
                    {t("speedup.keep_the_payment")}
                  </button>
                </div>
              </>
            )}
          </>
        )}
      </div>
    </Card>
  );
}
