import { Amount, BoxNumber, Card, CopyButton, ErrorMessage, Field, Figure, Hash, Ledger, Loading, passwordInput, withNetworkNames } from "@ltr/ui-kit";
import type { UseQueryResult } from "@tanstack/react-query";
import { type FormEvent, Fragment, type ReactNode, useId, useState } from "react";
import { ApiError, Code } from "../api";
import { failureText } from "../errorreason";
import { QrCode } from "../qr";
import { inFours } from "../text";
import { t } from "../i18n/t";

/** What to tell people about a failure (the service's own words, with the test network called testnet). */
export function errorText(e: unknown): string {
  if (e instanceof ApiError) {
    // The service names what went wrong (docs/RPC.md, "Error reasons") and the sentence is the reader's language's;
    // only a failure it names no known reason for is shown in the service's own words.
    return failureText(e) ?? (e.code === Code.INSUFFICIENT_FUNDS ? t("common.not_enough_spendable_coins_message", { message: e.message }) : withNetworkNames(e.message));
  }
  return e instanceof Error ? e.message : String(e);
}

export function QueryView<T>({
  query,
  what,
  children,
}: {
  query: UseQueryResult<T>;
  what: string;
  children: (data: T) => ReactNode;
}) {
  if (query.isPending) return <Loading what={what} />;
  if (query.isError) return <ErrorMessage title={t("common.could_not_load_the_what", { what })} detail={errorText(query.error)} />;
  return <>{children(query.data)}</>;
}

/**
 * A code of 40 digits that people compare digit by digit (a shared wallet's fingerprint, a vault's recovery key or check
 * code): ten groups of four of one width, five to a line. The groups stay apart as text too (copied, or read by a screen
 * reader). `large` where it is the one thing to compare, and to read aloud over a call.
 */
export function CompareCode({ value, large = false }: { value: string; large?: boolean }) {
  return (
    <code className={`compare-code${large ? " compare-code-large" : ""}`} dir="ltr">
      {inFours(value).map((group, i) => (
        <Fragment key={i}>
          {i > 0 && " "}
          <span>{group}</span>
        </Fragment>
      ))}
    </code>
  );
}

export const MIN_PASSWORD = 10;

/** A new password, typed twice. */
export function NewPassword({
  value,
  confirm,
  onChange,
  onConfirm,
  errors,
  label = t("common.wallet_password"),
}: {
  value: string;
  confirm: string;
  onChange: (v: string) => void;
  onConfirm: (v: string) => void;
  errors: { password?: string | null; confirm?: string | null };
  label?: string;
}) {
  const id = useId();
  return (
    <>
      <Field
        id={`${id}-pw`}
        label={label}
        hint={t("common.at_least_min_password_characters_it", { MIN_PASSWORD })}
        error={errors.password}
      >
        {(p) => (
          <input {...p} {...passwordInput("new-password")} type="password" value={value} onChange={(e) => onChange(e.target.value)} />
        )}
      </Field>
      <Field id={`${id}-confirm`} label={t("common.type_it_again")} error={errors.confirm}>
        {(p) => (
          <input {...p} {...passwordInput("new-password")} type="password" value={confirm} onChange={(e) => onConfirm(e.target.value)} />
        )}
      </Field>
    </>
  );
}

export function checkNewPassword(pw: string, again: string) {
  return {
    password: pw.length < MIN_PASSWORD ? t("common.use_at_least_min_password_characters", { MIN_PASSWORD }) : null,
    confirm: again !== pw ? t("common.the_two_passwords_are_different") : null,
  };
}

// The wallet service lets a browser unlock for at most five minutes (review finding R-11).
export const UNLOCK_CHOICES = [
  [300, "5 minutes"],
  [120, "2 minutes"],
  [60, "1 minute"],
] as const;

/** Password plus duration; calls `onUnlock(password, seconds)`. `disabled`: nothing to sign that the
 * wallet would sign (a review with warnings), so the form submits nothing. */
export function UnlockFields({
  busy,
  disabled = false,
  error,
  submitText,
  onSubmit,
  duration = true,
}: {
  busy: boolean;
  disabled?: boolean;
  error: string | null;
  submitText: string;
  onSubmit: (password: string, seconds: number) => void;
  duration?: boolean;
}) {
  const id = useId();
  const [password, setPassword] = useState("");
  const [secs, setSecs] = useState<number>(UNLOCK_CHOICES[0][0]);
  const [empty, setEmpty] = useState(false);
  const submit = (e: FormEvent) => {
    e.preventDefault();
    if (disabled) return;
    if (!password) {
      setEmpty(true);
      return;
    }
    onSubmit(password, secs);
  };
  return (
    <form className="form" onSubmit={submit} noValidate>
      <Field id={`${id}-pw`} label={t("common.wallet_password")} error={empty && !password ? t("common.enter_the_password") : error}>
        {(p) => (
          <input
            {...p}
            {...passwordInput("current-password")}
            type="password"
            value={password}
            onChange={(e) => setPassword(e.target.value)}
          />
        )}
      </Field>
      {duration && (
        <Field id={`${id}-for`} label={t("common.stay_unlocked_for")}>
          {(p) => (
            <select {...p} value={secs} onChange={(e) => setSecs(Number(e.target.value))}>
              {UNLOCK_CHOICES.map(([s, text]) => (
                <option key={s} value={s}>
                  {text}
                </option>
              ))}
            </select>
          )}
        </Field>
      )}
      <div className="actions">
        <button type="submit" className="key-tag" disabled={busy || disabled}>
          {busy ? t("common.unlocking") : submitText}
        </button>
      </div>
    </form>
  );
}

/**
 * A titled plate of options or a task (the kit's Card): its content, and an optional note that sits
 * beside the content when the plate is wide enough (a container query, app.css) and under it otherwise.
 */
export function Section({
  title,
  id,
  actions,
  note,
  children,
}: {
  title: string;
  id?: string;
  actions?: ReactNode;
  note?: ReactNode;
  children: ReactNode;
}) {
  return (
    <Card title={title} id={id} actions={actions}>
      <div className="section-body">
        <div className={note ? "section-grid" : undefined}>
          <div className="section-main">{children}</div>
          {note && <div className="section-note marginal">{note}</div>}
        </div>
      </div>
    </Card>
  );
}

/**
 * A titled block of data on the wall, with no plate of its own: its heading (and any actions at the
 * right), then the content, usually a table on its recessed sheet. A named region, like a Card.
 */
export function Block({
  title,
  id,
  actions,
  children,
  className,
}: {
  title: string;
  id: string;
  actions?: ReactNode;
  children: ReactNode;
  className?: string;
}) {
  return (
    <section className={["block", className].filter(Boolean).join(" ")} aria-labelledby={id}>
      <div className="block-head">
        <h2 id={id}>{title}</h2>
        {actions && <div className="block-actions">{actions}</div>}
      </div>
      {children}
    </section>
  );
}

/**
 * Where a flow stands: its steps in order, each with its box number, the current one marked
 * (`aria-current="step"`) and the ones before it done.
 */
export function Steps({ label, steps, current }: { label: string; steps: string[]; current: number }) {
  return (
    <ol className="steps" aria-label={label}>
      {steps.map((s, i) => (
        <li
          key={s}
          aria-current={i === current ? "step" : undefined}
          className={i < current ? "step-done" : i === current ? "step-now" : undefined}
        >
          <BoxNumber value={String(i + 1).padStart(2, "0")} />
          <span>{s}</span>
        </li>
      ))}
    </ol>
  );
}

/** One line of a payment: who or what it pays, the amount, and the address in full. */
export interface PaymentLine {
  key: string;
  label: ReactNode;
  units: number;
  address: string | null;
  /** Shown instead of an address that is null. */
  noAddress?: string;
}

/**
 * A payment as the person checks it before signing (review finding R-03). The amount leaving
 * the wallet is the figure, with the payee and the address in full (grouped by four) under it; with
 * several payees the figure is their sum and each one is a line with its amount and full address. Then
 * any other output (`rest`), the fee with its rate, and the total under a double rule. Nothing is folded
 * away.
 */
export function PaymentLedger({
  lines,
  rest = [],
  fee,
  total,
  label,
  figure,
}: {
  /** The outputs that leave the wallet. */
  lines: PaymentLine[];
  /** Outputs that come back to this wallet, or that it cannot check: ledger lines, never the figure. */
  rest?: PaymentLine[];
  fee?: { label: string; units: number; rate?: ReactNode };
  total?: { label: string; units: number };
  label?: string;
  /** Show the amount leaving as the figure (on a name plate with `tone: "plate"`: the view's key figure);
   * `sumLabel` names it when there are several payees. */
  figure?: { tone: "ink" | "plate"; sumLabel: string };
}) {
  const head = figure && lines.length > 0;
  const single = head && lines.length === 1 ? lines[0] : null;
  const rows = single ? rest : [...lines, ...rest];
  const addressOf = (l: PaymentLine) => (l.address ? <Hash value={l.address} full group={4} /> : l.noAddress);
  return (
    <div className="payment" aria-label={label} role={label ? "group" : undefined}>
      {head && (
        <div className="payment-head">
          <Figure
            tone={figure.tone}
            label={figure.sumLabel}
            units={single ? single.units : lines.reduce((s, l) => s + l.units, 0)}
          />
          {single && (
            <p className="payee-address payee-main">
              <span className="payee-to">{single.label}</span> {addressOf(single)}
            </p>
          )}
        </div>
      )}
      {rows.length > 0 && (
        <dl className="ledger payment-ledger">
          {rows.map((l) => (
            <div className="ledger-row payee" key={l.key}>
              <dt>{l.label}</dt>
              <dd className="payee-amount">
                <Amount units={l.units} mode="ledger" />
              </dd>
              <dd className="payee-address">{addressOf(l)}</dd>
            </div>
          ))}
        </dl>
      )}
      {(fee || total) && (
        <Ledger
          rows={fee ? [{ label: fee.label, value: <Amount units={fee.units} mode="ledger" />, sub: fee.rate }] : []}
          total={total && { label: total.label, value: <Amount units={total.units} mode="ledger" /> }}
        />
      )}
    </div>
  );
}

/**
 * An address to be paid (Receive, a payment request): the QR code on its white paper in a recessed slot
 * and, beside it from 768 px (under it on a phone, where the screen is held up to the payer), the address
 * in full and large, grouped by four, with its copy control; then `children` (the optional fields, which
 * change the code in place); then the payment link.
 */
export function AddressBlock({
  address,
  uri,
  qrLabel,
  linkLabel,
  copyLink,
  children,
}: {
  address: string;
  uri: string;
  qrLabel: string;
  linkLabel: string;
  copyLink: string;
  children?: ReactNode;
}) {
  return (
    <div className="address-block">
      <div className="qr-sheet">
        <QrCode text={uri} label={qrLabel} />
      </div>
      <div className="address-main">
        <p className="address-big">
          <Hash value={address} full copy group={4} />
        </p>
        {children && <div className="stack-s">{children}</div>}
        <div className="payment-link">
          <p className="label">{linkLabel}</p>
          <p className="payment-link-row">
            <code className="wrap">{uri}</code> <CopyButton text={uri} label={copyLink} />
          </p>
        </div>
      </div>
    </div>
  );
}
