import { formatLtr, type Invoice, type Meter, meterSteps, type Network, type StatusTone } from "@ltr/sdk";
import {
  Amount,
  CopyButton,
  ErrorMessage,
  Field,
  Figure,
  formatDateL,
  GROUP_SEPARATOR,
  Hash,
  Icon,
  ICON_STROKE,
  IosInstallHint,
  KeyTagButton,
  LanguageMenu,
  Ledger,
  type LedgerRow,
  Loading,
  Logo,
  Ltr,
  NamePlate,
  NetworkMark,
  NodeGlyph,
  OfflineBand,
  Panel,
  parseAmount,
  PwaDock,
  amountErrorText,
  Sheet,
  SkipLink,
  Status,
  type StatusKind,
  type Tone,
  useAnnounce,
  formatCountdown,
  usePwa,
  useTick,
  VisuallyHidden,
} from "@ltr/ui-kit";
import { type CSSProperties, type FormEvent, type ReactNode, useCallback, useEffect, useId, useRef, useState } from "react";
import { charge, connect, describeError, invoiceLost, openInvoice, refresh, rememberOpenInvoice, sessionLost, signIn, type Till, unreachable } from "./api";
import { stepName, type Texts } from "./i18n/text";
import { useTexts } from "./i18n/use";
import { chargeable, DIGITS, type Key, keyFor, press, typedParts } from "./keypad";
import { QrCode } from "./qr";
import { inBlocks, lostAdvice, viewLost, viewSale } from "./sale";

type Screen =
  | { name: "keypad" }
  | { name: "invoice"; invoice: Invoice }
  /** After a page reload: the invoice the tab was showing, read again. */
  | { name: "reopen"; id: number }
  | { name: "receipt"; invoice: Invoice; printedAt: number };

/** The SDK's status tone as the kit's status word: a filled node once paid, open while waiting, crossed when expired. */
function statusKind(tone: StatusTone, expired: boolean): StatusKind {
  if (tone === "ok") return "done";
  return expired ? "failed" : "pending";
}

/**
 * The result of a sale once its code is gone (seen, underpaid, paid, expired, no longer followed): the
 * state large in its status hue with the kit's lamp at size (filled once paid, a ring while pending,
 * crossed when expired), and what qualifies it under it in ink. On the paid plate the lamp gives way
 * to the plate's own mark (`lamp={false}`).
 */
function SaleResult({ kind, tone, parts, lamp = true }: { kind: StatusKind; tone: Tone; parts: { head: string; rest: string }; lamp?: boolean }) {
  const { head, rest } = parts;
  const sep = " · ";
  return (
    <p className={`sale-result status-${tone}`} data-testid="status">
      {lamp && <NodeGlyph kind={kind} />}
      <span className="sale-result-word">{head}</span>
      {rest !== "" && (
        <>
          <span className="visually-hidden">{sep}</span>
          <span className="sale-result-detail">{rest}</span>
        </>
      )}
    </p>
  );
}

function Shell({ network, children }: { network: Network | null; children: ReactNode }) {
  const x = useTexts();
  const { t } = x;
  // The steel rail: the lockup (it draws the name; written once more for assistive technology), the
  // app's name past a seam, and on a test network the kit's network tag. Main has no tag.
  return (
    <div className="shell">
      <SkipLink label={t("shell.skip")} />
      <header className="topbar no-print">
        <div className="topbar-inner">
          <span className="brand">
            <Logo />
            <VisuallyHidden>Lataris</VisuallyHidden>
            <span className="brand-sub">{t("shell.app")}</span>
          </span>
          <NetworkMark network={network} locale={x.locale} />
          <LanguageMenu compact />
        </div>
      </header>
      {/* Offline the till cannot reach its server: the band says so, and charging waits (Keypad). */}
      <OfflineBand id="offline-note">{t("shell.offline")}</OfflineBand>
      <main id="main" className="page pos-page" tabIndex={-1}>
        {children}
      </main>
      <footer className="footer no-print">
        <div className="footer-inner">
          <span>{t("shell.footer")}</span>
          {/* An installed iPhone or iPad app keeps its own cookies: it signs in once more. */}
          <IosInstallHint>{t("shell.ios")}</IosInstallHint>
        </div>
      </footer>
      <PwaDock
        text={{
          updateTitle: t("dock.update_title"),
          updateAction: t("dock.update_action"),
          updateLater: t("dock.update_later"),
          installTitle: t("dock.install_title"),
          installBody: t("dock.install_body"),
          installAction: t("dock.install_action"),
          installLater: t("dock.install_later"),
        }}
      />
    </div>
  );
}

function SignIn({ onDone }: { onDone: (t: Till) => void }) {
  const x = useTexts();
  const { t } = x;
  const [text, setText] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const submit = async (e: FormEvent) => {
    e.preventDefault();
    setBusy(true);
    setError(null);
    try {
      onDone(await signIn(text));
    } catch (err) {
      setError(sessionLost(err) ? t("signin.refused") : describeError(err, x));
    } finally {
      setBusy(false);
    }
  };
  return (
    <section className="pos-narrow" aria-labelledby="signin-title">
      <h1 id="signin-title">{t("signin.title")}</h1>
      <Panel className="pos-task">
        <p className="pos-lede">{t("signin.lede")}</p>
        <form className="form" onSubmit={submit}>
          <Field id="token" label={t("signin.field")} error={error}>
            {(control) => <input {...control} type="password" autoComplete="off" value={text} onChange={(e) => setText(e.target.value)} />}
          </Field>
          <div className="actions">
            <KeyTagButton type="submit" disabled={busy || text.trim() === ""} aria-busy={busy || undefined}>
              {busy ? t("signin.busy") : t("signin.button")}
            </KeyTagButton>
          </div>
        </form>
      </Panel>
    </section>
  );
}

/** The amount being typed, in the kit's digit groups (spacing, not characters): the page text stays
 * the typed number. Decimals from the fourth on are set smaller, as the kit's large figure sets them. */
function TypedAmount({ text, decimal }: { text: string; decimal: string }) {
  const p = typedParts(text);
  const sep = GROUP_SEPARATOR.trim() !== "" ? GROUP_SEPARATOR : null;
  let place = 0;
  const major: string[] = [];
  const minor: string[] = [];
  for (const g of p.fraction) {
    (place >= 3 ? minor : major).push(g);
    place += g.length;
  }
  const groups = (gs: string[], whole = false) =>
    gs.map((g, i) => (
      <span className="g" key={i}>
        {whole && sep && i > 0 ? sep : null}
        {g}
      </span>
    ));
  return (
    <span className="num" data-testid="amount">
      {groups(p.whole, true)}
      {p.point && <span className="pt">{decimal}</span>}
      {groups(major)}
      {minor.length > 0 && <span className="num-minor">{groups(minor)}</span>}
    </span>
  );
}

/** The delete key's glyph, drawn as the kit's icons are (24 px grid, the kit's 2 px stroke, square caps,
 * mitred joins, currentColor): a tag pointing left with a cross in it. The key's name says what it does. */
function DeleteGlyph() {
  return (
    <svg className="icon" width="32" height="32" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={ICON_STROKE} strokeLinecap="square" strokeLinejoin="miter" aria-hidden="true" focusable="false">
      <path d="M8.5 5.5H20.5V18.5H8.5L2.5 12Z M11.5 9L16.5 15 M16.5 9L11.5 15" />
    </svg>
  );
}

function Keypad({ till, onInvoice, start }: { till: Till; onInvoice: (i: Invoice) => void; start: string }) {
  const x = useTexts();
  const { t } = x;
  const [text, setText] = useState(start);
  const [pasteError, setPasteError] = useState<string | null>(null);
  const [note, setNote] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const ask = chargeable(text);
  const amountId = useId();
  // No request leaves without a connection: the key tag waits, and the offline band says why.
  const { online } = usePwa();

  const submit = useCallback(async () => {
    if (!ask.ok || busy || !online) return;
    setBusy(true);
    setError(null);
    try {
      onInvoice(await charge(till, ask.units, note));
    } catch (e) {
      setError(describeError(e, x));
      setBusy(false);
    }
  }, [ask, busy, note, onInvoice, till, online, x]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const target = e.target as HTMLElement | null;
      if (target && (target.tagName === "INPUT" || target.tagName === "TEXTAREA")) return;
      if (e.key === "Enter") {
        if (target?.tagName === "BUTTON") return;
        e.preventDefault();
        void submit();
        return;
      }
      const k = keyFor(e, x.decimal);
      if (k === null) return;
      e.preventDefault();
      setPasteError(null);
      setText((current) => press(current, k));
    };
    // A pasted amount goes through the safe parser: "1,5" is never read as 15, and a text that can be read
    // two ways is refused with the reason, not guessed.
    const onPaste = (e: ClipboardEvent) => {
      const target = e.target as HTMLElement | null;
      if (target && (target.tagName === "INPUT" || target.tagName === "TEXTAREA")) return;
      const pasted = e.clipboardData?.getData("text") ?? "";
      e.preventDefault();
      const r = parseAmount(pasted, x.locale);
      if (r.ok) {
        setPasteError(null);
        setText(r.canonical);
      } else {
        setPasteError(t("keypad.pasted_refused", { reason: amountErrorText(x.locale, r.error, x.decimal) }));
      }
    };
    window.addEventListener("keydown", onKey);
    window.addEventListener("paste", onPaste);
    return () => {
      window.removeEventListener("keydown", onKey);
      window.removeEventListener("paste", onPaste);
    };
  }, [submit, x, t]);

  const key = (k: Key, label: ReactNode, name: string) => (
    <button
      type="button"
      className="key"
      onClick={() => {
        setPasteError(null);
        setText((current) => press(current, k));
      }}
      aria-label={name}
      disabled={busy}
    >
      {label}
    </button>
  );

  // The figure shrinks to fit its column as digits are typed, so nine digits and eight decimals never
  // run off a phone (app.css: --chars).
  const p = typedParts(text);
  const chars = p.whole.join("").length + p.fraction.join("").length * 0.75 + (p.point ? 0.5 : 0) + 1.4;
  const limit = !ask.ok && ask.why !== null ? ask.why : null;
  const why = pasteError ?? (limit ? t(limit.limit === "min" ? "keypad.at_least" : "keypad.at_most", { amount: x.ltr(limit.units) }) : null);

  return (
    <section className="sale" aria-labelledby="keypad-title">
      <h1 id="keypad-title" className="visually-hidden">
        {t("screen.sale")}
      </h1>
      {/* The amount being typed, engraved on the view's name plate; the unit after it, as the kit's
          large amounts carry it. */}
      <div className="sale-figure" style={{ "--chars": chars.toFixed(2) } as CSSProperties}>
        <NamePlate
          label={t("keypad.amount_label")}
          value={
            <>
              <TypedAmount text={text} decimal={x.decimal} />
              <span className="visually-hidden"> </span>
              <abbr className="figure-unit" title="Lataris">
                LTR
              </abbr>
            </>
          }
          source={
            <span className={why ? "sale-why" : undefined} role="status">
              {why ?? t("keypad.hint")}
            </span>
          }
        />
        {/* What a screen reader hears as keys are pressed: the amount alone. */}
        <span className="visually-hidden" id={amountId} aria-live="polite" aria-atomic="true">
          {(text === "" ? "0" : text).replace(".", x.decimal)} LTR
        </span>
      </div>
      {/* The keys: twelve steel plates on the wall, each figure engraved. */}
      <div className="keys" role="group" aria-label={t("keypad.group")} aria-describedby={amountId}>
        {DIGITS.map((d) => key(d, d, d))}
        {key(".", x.decimal, t("keypad.decimal"))}
        {key("0", "0", "0")}
        {key("back", <DeleteGlyph />, t("keypad.delete"))}
      </div>
      <div className="sale-form">
        <Field id="note" label={t("keypad.note_label")}>
          {(control) => (
            <input {...control} type="text" maxLength={256} value={note} onChange={(e) => setNote(e.target.value)} placeholder={t("keypad.note_placeholder")} />
          )}
        </Field>
        {error && <ErrorMessage title={t("keypad.error_title")} detail={error} />}
        <div className="pos-actions">
          {/* The view's one red key tag. */}
          <KeyTagButton
            className="charge"
            onClick={() => void submit()}
            disabled={!ask.ok || busy || !online}
            aria-busy={busy || undefined}
            aria-describedby={online ? undefined : "offline-note"}
          >
            {busy ? t("keypad.busy") : ask.ok ? t("keypad.charge", { amount: x.ltr(ask.units) }) : t("keypad.enter_amount")}
          </KeyTagButton>
          {/* Nothing to clear yet: the space is kept (no shift when it appears) but the control is not shown,
              so an empty sale shows one action, not two dashed outlines. */}
          <button type="button" className={text === "" ? "button-quiet clear-idle" : "button-quiet"} onClick={() => setText("")} disabled={busy || text === ""}>
            {t("keypad.clear")}
          </button>
        </div>
      </div>
    </section>
  );
}

/** The confirmation meter (ADR 0011) as the work it stands for: its steps engraved on one rule, each a
 * lamp, filled once the payment has that much of the network's work on top of it. Steps that need the
 * same confirmations on this network are one step (the SDK's meterSteps), so no two lines read the
 * same. Never "final". */
function WorkSteps({ meter, confirmations, network }: { meter: Meter; confirmations: number; network: Network }) {
  const id = useId();
  const x = useTexts();
  const steps = meterSteps(meter);
  return (
    <div className="work-steps">
      <h2 className="label" id={id}>
        {x.t("steps.title")}
      </h2>
      <ol aria-labelledby={id} style={{ "--steps": steps.length } as CSSProperties}>
        {steps.map((s) => {
          const done = confirmations >= s.confirmations;
          const name = stepName(x, s.stages);
          return (
            <li key={name} className={done ? "step step-done" : "step"}>
              <NodeGlyph kind={done ? "done" : "pending"} />
              <span className="step-name">
                {name}
                <span className="visually-hidden"> {done ? x.t("steps.reached") : x.t("steps.not_yet")}</span>
              </span>
              <span className="step-need">
                {x.t("steps.need", { confirmations: x.confirmations(s.confirmations), about: x.about(s.confirmations, network) })}
              </span>
            </li>
          );
        })}
      </ol>
      <p className="hint">{x.t("meter.caveat")}</p>
    </div>
  );
}

function InvoiceView({
  till,
  start,
  onDone,
  onReceipt,
  onCharge,
  onSessionLost,
}: {
  till: Till;
  start: Invoice;
  onDone: () => void;
  onReceipt: (i: Invoice) => void;
  onCharge: (units: bigint) => void;
  onSessionLost: () => void;
}) {
  const [invoice, setInvoice] = useState(start);
  const [error, setError] = useState<string | null>(null);
  const [checking, setChecking] = useState(false);
  /** The till can no longer follow this invoice (the POS server restarted): stop, and say so. */
  const [lost, setLost] = useState(false);
  const announce = useAnnounce();
  const x = useTexts();
  const { t } = x;
  const network = till.session.network;
  const view = lost ? viewLost(invoice, x) : viewSale(invoice, network, x);
  useTick(1_000);
  const last = useRef(view.status);

  useEffect(() => {
    if (last.current !== view.status) {
      last.current = view.status;
      announce(view.status);
    }
  }, [announce, view.status]);

  useEffect(() => {
    if (view.pollMs === null) return;
    const ac = new AbortController();
    const t = window.setTimeout(() => {
      refresh(till, invoice.id, ac.signal)
        .then((i) => {
          setInvoice(i);
          setError(null);
        })
        .catch((e: unknown) => {
          if (ac.signal.aborted) return;
          if (invoiceLost(e)) {
            setError(null);
            setLost(true);
            return;
          }
          if (sessionLost(e)) onSessionLost();
          else setError(describeError(e, x));
          // Keep polling: a restarted wallet service comes back.
          setInvoice((i) => ({ ...i }));
        });
    }, view.pollMs);
    return () => {
      window.clearTimeout(t);
      ac.abort();
    };
  }, [invoice, till, view.pollMs, onSessionLost, x]);

  // Read the invoice again first: a payment sent just before the expiry may have arrived since the
  // last poll, and then the customer must not be asked to pay twice.
  const chargeAgain = async () => {
    setChecking(true);
    try {
      const fresh = await refresh(till, invoice.id);
      setError(null);
      if (viewSale(fresh, network, x).chargeAgain) onCharge(fresh.amount);
      else setInvoice(fresh);
    } catch (e) {
      if (invoiceLost(e)) {
        setError(null);
        setLost(true);
      } else if (sessionLost(e)) onSessionLost();
      else setError(describeError(e, x));
    } finally {
      setChecking(false);
    }
  };

  const rows: LedgerRow[] = [
    { label: t("invoice.request"), value: `#${invoice.id}` },
    { label: t("invoice.asked"), value: <Amount units={invoice.amount} mode="ledger" /> },
    // Once it is no longer followed, the last amounts seen may be out of date: not shown.
    ...(lost
      ? []
      : [
          { label: t("invoice.received"), value: <Amount units={inBlocks(invoice)} mode="ledger" /> },
          ...(invoice.unconfirmed > 0n ? [{ label: t("invoice.unconfirmed"), value: <Amount units={invoice.unconfirmed} mode="ledger" /> }] : []),
        ]),
    { label: t("invoice.address"), value: <Hash value={invoice.address} copy /> },
  ];

  // Waiting: the amount on its name plate, the code on white paper in its recessed slot, the request's
  // ledger. Once the code is gone (seen, underpaid, expired, no longer followed) the result stands on a
  // raised plate in the code's place. Paid is the moment of the screen: one ink plate across the page
  // that locks into place, readable across the counter. An expired or unfollowed request is no longer
  // "to pay", and offers no payment link.
  const ended = !view.showQr;
  const paid = view.receipt;
  const closed = lost || invoice.status === "expired";
  const kind = statusKind(view.tone, !lost && invoice.status === "expired");
  const advice = (
    <p className="invoice-advice" data-testid="advice">
      {view.advice}
    </p>
  );
  const figure = {
    as: "h1" as const,
    label: !closed && (invoice.status === "unpaid" || invoice.status === "pending") ? t("invoice.to_pay") : t("invoice.asked"),
    units: invoice.amount,
    source: invoice.label ? t("invoice.source_label", { id: invoice.id, label: invoice.label }) : t("invoice.source", { id: invoice.id }),
  };
  const ems = { "--ems": figureEms(invoice.amount).toFixed(2) } as CSSProperties;

  // One red key tag at most: the next step when there is one (a receipt, the rest, charging again; a new
  // sale once the request can no longer be followed). Leaving the screen is otherwise a plate.
  const actions = (
    <div className="invoice-actions">
      <div className="actions">
        {view.receipt && <KeyTagButton onClick={() => onReceipt(invoice)}>{t("invoice.receipt")}</KeyTagButton>}
        {view.rest !== null && (
          <KeyTagButton onClick={() => onCharge(view.rest ?? 0n)}>{t("invoice.rest", { amount: x.ltr(view.rest) })}</KeyTagButton>
        )}
        {view.chargeAgain && (
          <KeyTagButton onClick={() => void chargeAgain()} disabled={checking} aria-busy={checking || undefined}>
            {checking ? t("invoice.checking") : t("invoice.again", { amount: x.ltr(invoice.amount) })}
          </KeyTagButton>
        )}
        <button type="button" className={lost ? "button-primary" : "button-secondary"} onClick={onDone}>
          {lost || view.receipt || invoice.status === "expired" ? t("invoice.new_sale") : t("invoice.cancel")}
        </button>
      </div>
      {!lost && !view.receipt && invoice.status !== "expired" && (
        <p className="hint">{t("invoice.cancel_hint")}</p>
      )}
    </div>
  );
  const context = (
    <div className="invoice-context">
      {!ended && advice}
      {error && <ErrorMessage title={t("invoice.refresh_failed")} detail={t("invoice.refresh_detail", { error })} />}
      <Sheet className="invoice-ledger">
        <Ledger label={t("invoice.ledger")} rows={rows} />
      </Sheet>
      {view.showQr && (
        <p className="pos-link">
          <span className="label">{t("invoice.link")}</span>
          <span className="pos-link-row">
            <code>{invoice.uri}</code> <CopyButton text={invoice.uri} label={t("invoice.link_copy")} />
          </span>
        </p>
      )}
    </div>
  );
  const note = (
    <p className="hint qr-note" data-testid="qr-note">
      {view.qrNote}
    </p>
  );

  if (paid) {
    return (
      <section className="invoice invoice-paid">
        <div className="paid-plate" style={ems}>
          <div className="paid-head">
            <span className="paid-mark" aria-hidden="true">
              <Icon name="check" size={32} />
            </span>
            <SaleResult kind={kind} tone={view.tone} parts={view.parts} lamp={false} />
          </div>
          <Figure {...figure} />
        </div>
        {actions}
        <div className="invoice-outcome">
          {advice}
          {view.meter && <WorkSteps meter={view.meter} confirmations={invoice.confirmations} network={network} />}
          {note}
        </div>
        {context}
      </section>
    );
  }

  return (
    <section className={ended ? "invoice invoice-ended" : "invoice invoice-waiting"}>
      <div className="invoice-head" style={ems}>
        <NamePlate {...figure} />
        {!ended && (
          <p className="invoice-status" data-testid="status">
            <Status kind={kind} tone={view.tone}>
              {view.status}
            </Status>
          </p>
        )}
      </div>
      {ended ? (
        <>
          <Panel className="invoice-outcome result-plate">
            <SaleResult kind={kind} tone={view.tone} parts={view.parts} />
            {advice}
            {view.meter && <WorkSteps meter={view.meter} confirmations={invoice.confirmations} network={network} />}
            {note}
          </Panel>
          {actions}
          {context}
        </>
      ) : (
        <>
          <div className="invoice-qr">
            <figure className="qr-sheet">
              <figcaption className="qr-caption">{t("qr.caption")}</figcaption>
              <div className="qr-paper">
                <QrCode text={invoice.uri} label={t("qr.label", { amount: x.ltr(invoice.amount) })} tooLong={t("qr.too_long")} size={384} />
              </div>
              <p className="qr-expiry">
                {t("qr.expires", { time: "\u0000" }).split("\u0000").flatMap((part, i) => (i === 0 ? [part] : [<Ltr key="c"><span data-testid="countdown">{formatCountdown(invoice.expires - Date.now() / 1000)}</span></Ltr>, part]))}
              </p>
            </figure>
          </div>
          {context}
          {actions}
        </>
      )}
    </section>
  );
}

/** How wide an amount on the kit's large figure is, in em: its whole digits and their group gaps, the
 * point and three decimals at full size, then five smaller decimals and the unit. The figure is set no
 * larger than its plate can hold (app.css, --ems), so the whole supply fits a phone. */
function figureEms(units: bigint): number {
  const whole = (units / 100_000_000n).toString().length;
  return 0.6 * whole + 0.22 * Math.floor((whole - 1) / 3) + 4.9;
}

function Receipt({ invoice, network, printedAt, onDone }: { invoice: Invoice; network: Network; printedAt: number; onDone: () => void }) {
  const x = useTexts();
  const { t } = x;
  const view = viewSale(invoice, network, x);
  return (
    <section className="receipt-page" aria-labelledby="receipt-title">
      {/* A plain slip of white paper with black ink, on screen as when printed. */}
      <div className="receipt scheme-light">
        <div className="receipt-head">
          <h1 id="receipt-title">{t("receipt.title")}</h1>
          <Logo size={18} />
        </div>
        <Ledger
          label={t("receipt.title")}
          rows={[
            { label: t("receipt.request"), value: `#${invoice.id}` },
            ...(invoice.label ? [{ label: t("receipt.for"), value: invoice.label }] : []),
            // Only what is in blocks: a payment only seen may still be replaced.
            { label: t("receipt.received"), value: <Amount units={inBlocks(invoice)} mode="ledger" /> },
            ...(invoice.unconfirmed > 0n ? [{ label: t("receipt.unconfirmed"), value: <Amount units={invoice.unconfirmed} mode="ledger" /> }] : []),
            { label: t("receipt.status"), value: view.status },
            { label: t("receipt.printed"), value: <Ltr>{formatDateL(x.locale, Math.floor(printedAt / 1000))}</Ltr> },
            // As people know it: Testnet for the public test network (identifier devnet).
            { label: t("receipt.network"), value: x.network(network) },
            { label: t("receipt.paid_to"), value: <Hash value={invoice.address} full group={4} /> },
            {
              label: t("receipt.transaction", { count: invoice.txids.length }),
              value: (
                <ul className="txids">
                  {invoice.txids.map((t) => (
                    <li key={t}>
                      <Hash value={t} full />
                    </li>
                  ))}
                </ul>
              ),
            },
          ]}
          total={{ label: t("receipt.total"), value: <Amount units={invoice.amount} mode="ledger" /> }}
        />
      </div>
      <div className="receipt-side">
        <div className="actions no-print">
          <KeyTagButton onClick={() => window.print()}>{t("receipt.print")}</KeyTagButton>
          <button type="button" className="button-secondary" onClick={onDone}>
            {t("receipt.new_sale")}
          </button>
        </div>
        <p className="marginal receipt-note">{t("meter.caveat")}</p>
      </div>
    </section>
  );
}

/** After a reload: read the invoice the tab was showing again, or say that it cannot be followed. */
function Reopen({
  till,
  id,
  onInvoice,
  onDone,
  onSessionLost,
}: {
  till: Till;
  id: number;
  onInvoice: (i: Invoice) => void;
  onDone: () => void;
  onSessionLost: () => void;
}) {
  const x = useTexts();
  const { t } = x;
  const [state, setState] = useState<{ kind: "loading" } | { kind: "lost" } | { kind: "error"; text: string }>({ kind: "loading" });
  const [tries, setTries] = useState(0);
  useEffect(() => {
    const ac = new AbortController();
    setState({ kind: "loading" });
    refresh(till, id, ac.signal)
      .then(onInvoice)
      .catch((e: unknown) => {
        if (ac.signal.aborted) return;
        if (invoiceLost(e)) setState({ kind: "lost" });
        else if (sessionLost(e)) onSessionLost();
        else setState({ kind: "error", text: describeError(e, x) });
      });
    return () => ac.abort();
  }, [till, id, onInvoice, onSessionLost, tries, x]);
  if (state.kind === "loading") return <Loading what="" text={t("reopen.loading", { id })} />;
  return (
    <section className="pos-narrow reopen" aria-labelledby="reopen-title">
      <h1 id="reopen-title">{t("reopen.title", { id })}</h1>
      {state.kind === "lost" ? (
        <Panel className="result-plate">
          <SaleResult kind="pending" tone="warn" parts={{ head: t("status.lost"), rest: "" }} />
          <p className="invoice-advice" data-testid="advice">
            {lostAdvice(id, x)}
          </p>
        </Panel>
      ) : (
        <ErrorMessage title={t("reopen.error")} detail={state.text} />
      )}
      <div className="actions">
        {state.kind === "error" && <KeyTagButton onClick={() => setTries((n) => n + 1)}>{t("reopen.try_again")}</KeyTagButton>}
        <button type="button" className={state.kind === "lost" ? "button-primary" : "button-secondary"} onClick={onDone}>
          {t("invoice.new_sale")}
        </button>
      </div>
    </section>
  );
}

export function App() {
  const x = useTexts();
  const { t } = x;
  const [till, setTill] = useState<Till | null | undefined>(undefined);
  const [error, setError] = useState<string | null>(null);
  // A reload while an invoice is on screen reopens it: the sale may still be paid.
  const [screen, setScreen] = useState<Screen>(() => {
    const id = openInvoice();
    return id === null ? { name: "keypad" } : { name: "reopen", id };
  });
  const [preset, setPreset] = useState("");
  const [, setTries] = useState(0);

  const reconnect = useCallback(() => {
    setError(null);
    connect()
      .then(setTill)
      .catch((e: unknown) => setError(unreachable(e, x)));
  }, [x]);

  useEffect(reconnect, [reconnect]);

  // A till that could not reach its server because it was offline tries again when the connection returns.
  const { online } = usePwa();
  const wasOnline = useRef(online);
  useEffect(() => {
    if (online && !wasOnline.current && error !== null) reconnect();
    wasOnline.current = online;
  }, [online, error, reconnect]);

  useEffect(() => {
    const titles = { keypad: "screen.sale", invoice: "screen.waiting", reopen: "screen.waiting", receipt: "screen.receipt" } as const;
    document.title = t("shell.title", { screen: t(titles[screen.name]) });
  }, [screen.name, t]);

  const openId = screen.name === "invoice" ? screen.invoice.id : null;
  useEffect(() => {
    if (screen.name !== "reopen") rememberOpenInvoice(openId);
  }, [screen.name, openId]);

  const showInvoice = useCallback((invoice: Invoice) => setScreen({ name: "invoice", invoice }), []);
  const newSale = useCallback(() => {
    setPreset("");
    setScreen({ name: "keypad" });
  }, []);

  const network = till?.session.network ?? null;
  let body: ReactNode;
  if (error) {
    body = (
      <section className="pos-narrow pos-down" aria-labelledby="down-title">
        <h1 id="down-title">{t("down.title")}</h1>
        {/* The heading says what is wrong; the error, why (the server's own reason), and what to do. */}
        <ErrorMessage title={error} detail={t("down.detail")} />
        <div className="actions">
          <KeyTagButton
            onClick={() => {
              setTries((n) => n + 1);
              reconnect();
            }}
          >
            {t("down.try_again")}
          </KeyTagButton>
        </div>
      </section>
    );
  } else if (till === undefined) {
    body = <Loading what="" text={t("shell.loading")} />;
  } else if (till === null) {
    body = <SignIn onDone={setTill} />;
  } else if (screen.name === "keypad") {
    body = (
      <Keypad
        key={preset}
        till={till}
        start={preset}
        onInvoice={showInvoice}
      />
    );
  } else if (screen.name === "reopen") {
    body = <Reopen till={till} id={screen.id} onInvoice={showInvoice} onDone={newSale} onSessionLost={reconnect} />;
  } else if (screen.name === "invoice") {
    body = (
      <InvoiceView
        key={screen.invoice.id}
        till={till}
        start={screen.invoice}
        onDone={newSale}
        onReceipt={(invoice) => setScreen({ name: "receipt", invoice, printedAt: Date.now() })}
        onCharge={(units) => {
          setPreset(formatLtr(units));
          setScreen({ name: "keypad" });
        }}
        onSessionLost={reconnect}
      />
    );
  } else {
    body = (
      <Receipt
        invoice={screen.invoice}
        network={till.session.network}
        printedAt={screen.printedAt}
        onDone={() => {
          setPreset("");
          setScreen({ name: "keypad" });
        }}
      />
    );
  }
  return <Shell network={network}>{body}</Shell>;
}
