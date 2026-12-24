// The checkout screen for one invoice: what to pay, how, and where it stands. Presentational: the
// invoice, the seconds left and the language come in as props (App.tsx follows the listener).
import { Amount, Hash, Status } from "@ltr/ui-kit";
import { useEffect, useRef, useState } from "react";
import { describeState, describeUnseen } from "./describe";
import type { Texts } from "./i18n/text";
import { type Invoice, missingUnits, payUri, type Trouble } from "./invoice";
import { clock } from "./countdown";
import { plainAmount } from "./amounts";
import { QrCode } from "./qr";
import { CopyAction } from "./CopyAction";

/** The payment link is used only when it is a `lataris:` link: the page links nowhere else. */
export function walletLink(uri: string): string | null {
  return uri.startsWith("lataris:") ? uri : null;
}

interface Props {
  inv: Invoice;
  /** The seconds left to pay. */
  left: number;
  x: Texts;
  /** The last answer is too old to ask for money with: the code, the address and the link are hidden. */
  stale: boolean;
  trouble: Trouble;
  onCopied: (message: string) => void;
}

export function Checkout({ inv, left, x, stale, trouble, onCopied }: Props) {
  const { t } = x;
  const unseen = trouble === "unseen" ? describeUnseen(inv, x) : null;
  const view = unseen ?? describeState(inv, left, x);
  // The payer asked for the code although a payment seen before has not arrived; asked anew if it happens again.
  const [asked, setAsked] = useState(false);
  const how = useRef<HTMLHeadingElement>(null);
  useEffect(() => {
    if (!inv.dropped) setAsked(false);
  }, [inv.dropped]);
  // The button is gone after the click: the focus moves to the part it opened.
  useEffect(() => {
    if (asked) how.current?.focus();
  }, [asked]);
  return (
    <div className={view.showPay ? "pay pay-open" : "pay pay-closed"}>
      <div className="pay-order">
        <section className="panel pay-plate" aria-labelledby="pay-title">
          <h1 id="pay-title">{inv.shopName ? t("title.shop", { shop: x.iso(inv.shopName) }) : t("title.plain")}</h1>
          <dl className="pay-facts">
            <div>
              {/* "Amount to pay" only while all of it is still to pay. */}
              <dt>{t(view.showPay && inv.receivedUnits === 0n ? "pay.amount" : "pay.amount_order")}</dt>
              <dd className="pay-amount">
                <Amount units={inv.amountUnits} />
              </dd>
            </div>
            {inv.reference && (
              <div>
                <dt>{t("pay.reference")}</dt>
                <dd className="mono pay-reference" dir="ltr">
                  {inv.reference}
                </dd>
              </div>
            )}
          </dl>
          {inv.text && <p className="pay-text" dir="auto">{inv.text}</p>}
          {inv.network !== "main" && inv.network !== "mainnet" && <p className="notice pay-net">{t("net.notice", { network: x.iso(x.network(inv.network)) })}</p>}
        </section>

        <section className="panel pay-plate" aria-labelledby="state-title">
          <h2 id="state-title">{t("state.title")}</h2>
          {/* The live region holds the state only: the countdown is outside it, so it is not read out every second. */}
          <div className="pay-state" role="status" aria-live="polite" aria-atomic="true" data-state={unseen ? "unseen" : inv.state}>
            <p className="pay-state-main">
              <Status kind={view.kind} tone={view.tone}>
                {view.headline}
              </Status>
            </p>
            {view.details.map((d) => (
              <p key={d} className="pay-state-detail">
                {d}
              </p>
            ))}
          </div>
          {trouble !== "none" && !unseen && (
            <p className="hint pay-retry" role="status">
              {t("err.retry")}
            </p>
          )}
          {view.showCountdown && (
            <p className="pay-left">
              <span>{t("state.time_left")}</span> <span className="num pay-clock" dir="ltr">{clock(left)}</span>
            </p>
          )}
          {view.showReturn && inv.returnUrl && (
            <p>
              <a className="button" href={inv.returnUrl} target="_top" rel="noreferrer noopener" referrerPolicy="no-referrer">
                {t("return.link")}
              </a>
            </p>
          )}
        </section>
      </div>

      {view.showPay && (
        <section className="panel pay-plate" aria-labelledby="how-title">
          <h2 id="how-title" ref={how} tabIndex={-1}>
            {t("pay.how")}
          </h2>
          {stale ? (
            <p className="pay-hint">{t("pay.stale")}</p>
          ) : view.askFirst && !asked ? (
            <p>
              <button type="button" className="button button-secondary" onClick={() => setAsked(true)}>
                {t("pay.show")}
              </button>
            </p>
          ) : (
            <PayDetails inv={inv} x={x} onCopied={onCopied} />
          )}
        </section>
      )}
    </div>
  );
}

/** What to pay with: the code, the address, the copy buttons and the wallet link. */
function PayDetails({ inv, x, onCopied }: Pick<Props, "inv" | "x" | "onCopied">) {
  const { t } = x;
  const uri = payUri(inv, plainAmount);
  const link = walletLink(uri);
  return (
    <>
      <p className="pay-hint">{t("pay.qr_hint")}</p>
      {/* First, so that on a phone, where the code cannot be scanned, it is in view without scrolling far. */}
      {link && (
        <p>
          <a className="button pay-go" href={link}>
            {t("pay.open")}
          </a>
        </p>
      )}
      <div className="pay-qr">
        <div className="qr-sheet">
          <QrCode text={uri} label={t("pay.qr_label")} fallback={t("pay.qr_none")} />
        </div>
      </div>
      <div className="pay-address">
        <h3>{t("pay.address")}</h3>
        <p className="pay-address-text" dir="ltr">
          <Hash value={inv.address} full group={4} />
        </p>
        <div className="pay-actions">
          <CopyAction text={inv.address} label={t("pay.copy_address")} done={t("pay.copied")} failed={t("pay.copy_failed")} onSaid={onCopied} />
          <CopyAction text={plainAmount(missingUnits(inv))} label={t("pay.copy_amount")} done={t("pay.copied")} failed={t("pay.copy_failed")} onSaid={onCopied} />
        </div>
      </div>
    </>
  );
}
