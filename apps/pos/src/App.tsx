import {
  BLOCK_SECONDS,
  CONFIRMATION_CAVEAT,
  confirmationsText,
  formatLtr,
  type Invoice,
  type Meter,
  type MeterStep,
  meterSteps,
  type Network,
  type StatusTone,
} from "@ltr/sdk";
import {
  Amount,
  CopyButton,
  ErrorMessage,
  Field,
  Figure,
  formatCoins,
  formatDate,
  GROUP_SEPARATOR,
  Hash,
  Icon,
  ICON_STROKE,
  IosInstallHint,
  KeyTagButton,
  Ledger,
  type LedgerRow,
  Loading,
  Logo,
  NamePlate,
  NBSP,
  networkLabel,
  NetworkMark,
  NodeGlyph,
  OfflineBand,
  Panel,
  PwaDock,
  pwaDockText,
  Sheet,
  SkipLink,
  Status,
  type StatusKind,
  type Tone,
  useAnnounce,
  usePwa,
  useTick,
  VisuallyHidden,
} from "@ltr/ui-kit";
import { type CSSProperties, type FormEvent, type ReactNode, useCallback, useEffect, useId, useRef, useState } from "react";
import { charge, connect, invoiceLost, openInvoice, refresh, rememberOpenInvoice, sessionLost, signIn, type Till, unreachable } from "./api";
import { chargeable, DIGITS, type Key, keyFor, press, typedParts } from "./keypad";
import { QrCode } from "./qr";
import { countdown, inBlocks, lostAdvice, viewLost, viewSale } from "./sale";

type Screen =
  | { name: "keypad" }
  | { name: "invoice"; invoice: Invoice }
  /** After a page reload: the invoice the tab was showing, read again. */
  | { name: "reopen"; id: number }
  | { name: "receipt"; invoice: Invoice; printedAt: number };

function message(e: unknown): string {
  return e instanceof Error ? e.message : String(e);
}

/** An amount in a sentence or a control's name: grouped by the kit, the ticker after it. */
function ltr(units: bigint): string {
  return `${formatCoins(units)} LTR`;
}

/** The SDK's status tone as the kit's status word: a filled node once paid, open while waiting. */
function statusKind(tone: StatusTone, status: string): StatusKind {
  if (tone === "ok") return "done";
  return status === "Expired unpaid" ? "failed" : "pending";
}

/** The status split for the result line: the state ("Paid") and what qualifies it ("2 confirmations",
 * "not in a block yet"), at the SDK's own separator, so the text read out stays the SDK's words. */
function statusParts(status: string): { head: string; sep: string; rest: string } {
  for (const sep of [" · ", ", "]) {
    const i = status.indexOf(sep);
    if (i > 0) return { head: status.slice(0, i), sep, rest: status.slice(i + sep.length) };
  }
  return { head: status, sep: "", rest: "" };
}

/**
 * The result of a sale once its code is gone (seen, underpaid, paid, expired, no longer followed): the
 * state large in its status hue with the kit's lamp at size (filled once paid, a ring while pending,
 * crossed when expired), and what qualifies it under it in ink. On the paid plate the lamp gives way
 * to the plate's own mark (`lamp={false}`).
 */
function SaleResult({ kind, tone, status, lamp = true }: { kind: StatusKind; tone: Tone; status: string; lamp?: boolean }) {
  const { head, sep, rest } = statusParts(status);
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
  // The steel rail: the lockup (it draws the name; written once more for assistive technology), the
  // app's name past a seam, and on a test network the kit's network tag. Main has no tag.
  return (
    <div className="shell">
      <SkipLink />
      <header className="topbar no-print">
        <div className="topbar-inner">
          <span className="brand">
            <Logo />
            <VisuallyHidden>Lataris</VisuallyHidden>
            <span className="brand-sub">Point of Sale</span>
          </span>
          <NetworkMark network={network} />
        </div>
      </header>
      {/* Offline the till cannot reach its server: the band says so, and charging waits (Keypad). */}
      <OfflineBand id="offline-note">You are offline. Charging resumes when the connection returns.</OfflineBand>
      <main id="main" className="page pos-page" tabIndex={-1}>
        {children}
      </main>
      <footer className="footer no-print">
        <div className="footer-inner">
          <span>This point of sale can ask for payments and watch them. It cannot spend.</span>
          {/* An installed iPhone or iPad app keeps its own cookies: it signs in once more. */}
          <IosInstallHint>On an iPhone or iPad, tap Share, then Add to Home Screen, and sign in from the new icon.</IosInstallHint>
        </div>
      </footer>
      <PwaDock text={pwaDockText("the point of sale")} />
    </div>
  );
}

function SignIn({ onDone }: { onDone: (t: Till) => void }) {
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
      setError(sessionLost(err) ? "That access token was refused." : message(err));
    } finally {
      setBusy(false);
    }
  };
  return (
    <section className="pos-narrow" aria-labelledby="signin-title">
      <h1 id="signin-title">Sign in to this point of sale</h1>
      <Panel className="pos-task">
        <p className="pos-lede">Open the sign-in link you were given, or paste the access token. Each browser needs it once.</p>
        <form className="form" onSubmit={submit}>
          <Field id="token" label="Access token or link" error={error}>
            {(control) => <input {...control} type="password" autoComplete="off" value={text} onChange={(e) => setText(e.target.value)} />}
          </Field>
          <div className="actions">
            <KeyTagButton type="submit" disabled={busy || text.trim() === ""} aria-busy={busy || undefined}>
              {busy ? "Signing in…" : "Sign in"}
            </KeyTagButton>
          </div>
        </form>
      </Panel>
    </section>
  );
}

/** The amount being typed, in the kit's digit groups (spacing, not characters): the page text stays
 * the typed number. Decimals from the fourth on are set smaller, as the kit's large figure sets them. */
function TypedAmount({ text }: { text: string }) {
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
      {p.point && <span className="pt">.</span>}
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
  const [text, setText] = useState(start);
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
      setError(message(e));
      setBusy(false);
    }
  }, [ask, busy, note, onInvoice, till, online]);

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
      const k = keyFor(e);
      if (k === null) return;
      e.preventDefault();
      setText((t) => press(t, k));
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [submit]);

  const key = (k: Key, label: ReactNode, name: string) => (
    <button type="button" className="key" onClick={() => setText((t) => press(t, k))} aria-label={name} disabled={busy}>
      {label}
    </button>
  );

  // The figure shrinks to fit its column as digits are typed, so nine digits and eight decimals never
  // run off a phone (app.css: --chars).
  const p = typedParts(text);
  const chars = p.whole.join("").length + p.fraction.join("").length * 0.75 + (p.point ? 0.5 : 0) + 1.4;
  const why = !ask.ok && ask.why !== null ? ask.why : null;

  return (
    <section className="sale" aria-labelledby="keypad-title">
      <h1 id="keypad-title" className="visually-hidden">
        New sale
      </h1>
      {/* The amount being typed, engraved on the view's name plate; the unit after it, as the kit's
          large amounts carry it. */}
      <div className="sale-figure" style={{ "--chars": chars.toFixed(2) } as CSSProperties}>
        <NamePlate
          label="Amount to charge"
          value={
            <>
              <TypedAmount text={text} />
              <span className="visually-hidden"> </span>
              <abbr className="figure-unit" title="Lataris">
                LTR
              </abbr>
            </>
          }
          source={
            <span className={why ? "sale-why" : undefined} role="status">
              {why ?? "In LTR, up to 8 decimals. Type on the keys or a keyboard."}
            </span>
          }
        />
        {/* What a screen reader hears as keys are pressed: the amount alone. */}
        <span className="visually-hidden" id={amountId} aria-live="polite" aria-atomic="true">
          {text === "" ? "0" : text} LTR
        </span>
      </div>
      {/* The keys: twelve steel plates on the wall, each figure engraved. */}
      <div className="keys" role="group" aria-label="Amount keypad" aria-describedby={amountId}>
        {DIGITS.map((d) => key(d, d, d))}
        {key(".", ".", "Decimal point")}
        {key("0", "0", "0")}
        {key("back", <DeleteGlyph />, "Delete last digit")}
      </div>
      <div className="sale-form">
        <Field id="note" label="Note for the customer (optional)">
          {(control) => (
            <input {...control} type="text" maxLength={256} value={note} onChange={(e) => setNote(e.target.value)} placeholder="Table 4" />
          )}
        </Field>
        {error && <ErrorMessage title="Could not make the payment request" detail={error} />}
        <div className="pos-actions">
          {/* The view's one red key tag. */}
          <KeyTagButton
            className="charge"
            onClick={() => void submit()}
            disabled={!ask.ok || busy || !online}
            aria-busy={busy || undefined}
            aria-describedby={online ? undefined : "offline-note"}
          >
            {busy ? "Making the payment request…" : ask.ok ? `Charge ${ltr(ask.units)}` : "Enter an amount"}
          </KeyTagButton>
          {/* Nothing to clear yet: the space is kept (no shift when it appears) but the control is not shown,
              so an empty sale shows one action, not two dashed outlines. */}
          <button type="button" className={text === "" ? "button-quiet clear-idle" : "button-quiet"} onClick={() => setText("")} disabled={busy || text === ""}>
            Clear
          </button>
        </div>
      </div>
    </section>
  );
}

/** "about 10 min", "about 1 h": the time the network takes on average to add `blocks` blocks. */
function aboutTime(blocks: number, network: Network): string {
  const seconds = blocks * BLOCK_SECONDS[network];
  if (seconds < 90) return `about${NBSP}${seconds}${NBSP}s`;
  const minutes = Math.round(seconds / 60);
  return minutes < 60 ? `about${NBSP}${minutes}${NBSP}min` : `about${NBSP}${Math.round(minutes / 60)}${NBSP}h`;
}

/** A step's name: "Small payments", "Large amounts"; steps that need the same confirmations on this
 * network are one line, named from them all: "Small and everyday amounts". */
function stepName(stages: MeterStep["stages"]): string {
  if (stages.length === 1 && stages[0] === "small") return "Small payments";
  const words = [...stages];
  const last = words.pop() ?? "";
  const list = words.length > 0 ? `${words.join(", ")} and ${last}` : last;
  return `${list.charAt(0).toUpperCase()}${list.slice(1)} amounts`;
}

/** The confirmation meter (ADR 0011) as the work it stands for: its steps engraved on one rule, each a
 * lamp, filled once the payment has that much of the network's work on top of it. Steps that need the
 * same confirmations on this network are one step (the SDK's meterSteps), so no two lines read the
 * same. Never "final". */
function WorkSteps({ meter, confirmations, network }: { meter: Meter; confirmations: number; network: Network }) {
  const id = useId();
  const steps = meterSteps(meter);
  return (
    <div className="work-steps">
      <h2 className="label" id={id}>
        Confirmations
      </h2>
      <ol aria-labelledby={id} style={{ "--steps": steps.length } as CSSProperties}>
        {steps.map((s) => {
          const done = confirmations >= s.confirmations;
          const name = stepName(s.stages);
          return (
            <li key={name} className={done ? "step step-done" : "step"}>
              <NodeGlyph kind={done ? "done" : "pending"} />
              <span className="step-name">
                {name}
                <span className="visually-hidden">{done ? ": reached." : ": not yet."}</span>
              </span>
              <span className="step-need">
                {confirmationsText(s.confirmations)}, {aboutTime(s.confirmations, network)}
              </span>
            </li>
          );
        })}
      </ol>
      <p className="hint">{CONFIRMATION_CAVEAT}</p>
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
  const network = till.session.network;
  const view = lost ? viewLost(invoice) : viewSale(invoice, network);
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
          else setError(message(e));
          // Keep polling: a restarted wallet service comes back.
          setInvoice((i) => ({ ...i }));
        });
    }, view.pollMs);
    return () => {
      window.clearTimeout(t);
      ac.abort();
    };
  }, [invoice, till, view.pollMs, onSessionLost]);

  // Read the invoice again first: a payment sent just before the expiry may have arrived since the
  // last poll, and then the customer must not be asked to pay twice.
  const chargeAgain = async () => {
    setChecking(true);
    try {
      const fresh = await refresh(till, invoice.id);
      setError(null);
      if (viewSale(fresh, network).chargeAgain) onCharge(fresh.amount);
      else setInvoice(fresh);
    } catch (e) {
      if (invoiceLost(e)) {
        setError(null);
        setLost(true);
      } else if (sessionLost(e)) onSessionLost();
      else setError(message(e));
    } finally {
      setChecking(false);
    }
  };

  const rows: LedgerRow[] = [
    { label: "Payment request", value: `#${invoice.id}` },
    { label: "Asked", value: <Amount units={invoice.amount} mode="ledger" /> },
    // Once it is no longer followed, the last amounts seen may be out of date: not shown.
    ...(lost
      ? []
      : [
          { label: "Received in blocks", value: <Amount units={inBlocks(invoice)} mode="ledger" /> },
          ...(invoice.unconfirmed > 0n ? [{ label: "Not in a block yet", value: <Amount units={invoice.unconfirmed} mode="ledger" /> }] : []),
        ]),
    { label: "Address", value: <Hash value={invoice.address} copy /> },
  ];

  // Waiting: the amount on its name plate, the code on white paper in its recessed slot, the request's
  // ledger. Once the code is gone (seen, underpaid, expired, no longer followed) the result stands on a
  // raised plate in the code's place. Paid is the moment of the screen: one ink plate across the page
  // that locks into place, readable across the counter. An expired or unfollowed request is no longer
  // "to pay", and offers no payment link.
  const ended = !view.showQr;
  const paid = view.receipt;
  const closed = lost || invoice.status === "expired";
  const kind = statusKind(view.tone, view.status);
  const advice = (
    <p className="invoice-advice" data-testid="advice">
      {view.advice}
    </p>
  );
  const figure = {
    as: "h1" as const,
    label: !closed && (invoice.status === "unpaid" || invoice.status === "pending") ? "To pay" : "Asked",
    units: invoice.amount,
    source: invoice.label ? `Payment request #${invoice.id} · ${invoice.label}` : `Payment request #${invoice.id}`,
  };
  const ems = { "--ems": figureEms(invoice.amount).toFixed(2) } as CSSProperties;

  // One red key tag at most: the next step when there is one (a receipt, the rest, charging again; a new
  // sale once the request can no longer be followed). Leaving the screen is otherwise a plate.
  const actions = (
    <div className="invoice-actions">
      <div className="actions">
        {view.receipt && <KeyTagButton onClick={() => onReceipt(invoice)}>Receipt</KeyTagButton>}
        {view.rest !== null && (
          <KeyTagButton onClick={() => onCharge(view.rest ?? 0n)}>Ask for the rest ({ltr(view.rest)})</KeyTagButton>
        )}
        {view.chargeAgain && (
          <KeyTagButton onClick={() => void chargeAgain()} disabled={checking} aria-busy={checking || undefined}>
            {checking ? "Checking for a late payment…" : `Charge ${ltr(invoice.amount)} again`}
          </KeyTagButton>
        )}
        <button type="button" className={lost ? "button-primary" : "button-secondary"} onClick={onDone}>
          {lost || view.receipt || invoice.status === "expired" ? "New sale" : "Cancel"}
        </button>
      </div>
      {!lost && !view.receipt && invoice.status !== "expired" && (
        <p className="hint">Cancel only closes this screen. A payment to this request still reaches the wallet.</p>
      )}
    </div>
  );
  const context = (
    <div className="invoice-context">
      {!ended && advice}
      {error && <ErrorMessage title="Could not refresh the status" detail={`${error}. Trying again.`} />}
      <Sheet className="invoice-ledger">
        <Ledger label="This payment request" rows={rows} />
      </Sheet>
      {view.showQr && (
        <p className="pos-link">
          <span className="label">Payment link</span>
          <span className="pos-link-row">
            <code>{invoice.uri}</code> <CopyButton text={invoice.uri} label="Copy the payment link" />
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
            <SaleResult kind={kind} tone={view.tone} status={view.status} lamp={false} />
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
            <SaleResult kind={kind} tone={view.tone} status={view.status} />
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
              <figcaption className="qr-caption">Scan with a Lataris wallet</figcaption>
              <div className="qr-paper">
                <QrCode text={invoice.uri} label={`Payment code for ${ltr(invoice.amount)}`} size={384} />
              </div>
              <p className="qr-expiry">
                Expires in <span data-testid="countdown">{countdown(invoice.expires, Date.now() / 1000)}</span>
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
  const view = viewSale(invoice, network);
  return (
    <section className="receipt-page" aria-labelledby="receipt-title">
      {/* A plain slip of white paper with black ink, on screen as when printed. */}
      <div className="receipt scheme-light">
        <div className="receipt-head">
          <h1 id="receipt-title">Receipt</h1>
          <Logo size={18} />
        </div>
        <Ledger
          label="Receipt"
          rows={[
            { label: "Payment request", value: `#${invoice.id}` },
            ...(invoice.label ? [{ label: "For", value: invoice.label }] : []),
            // Only what is in blocks: a payment only seen may still be replaced.
            { label: "Received in blocks", value: <Amount units={inBlocks(invoice)} mode="ledger" /> },
            ...(invoice.unconfirmed > 0n ? [{ label: "Seen, not in a block yet", value: <Amount units={invoice.unconfirmed} mode="ledger" /> }] : []),
            { label: "Status when printed", value: view.status },
            { label: "Printed", value: formatDate(Math.floor(printedAt / 1000)) },
            // As people know it: Testnet for the public test network (identifier devnet).
            { label: "Network", value: networkLabel(network) },
            { label: "Paid to", value: <Hash value={invoice.address} full group={4} /> },
            {
              label: invoice.txids.length === 1 ? "Transaction" : "Transactions",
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
          total={{ label: "Amount", value: <Amount units={invoice.amount} mode="ledger" /> }}
        />
      </div>
      <div className="receipt-side">
        <div className="actions no-print">
          <KeyTagButton onClick={() => window.print()}>Print</KeyTagButton>
          <button type="button" className="button-secondary" onClick={onDone}>
            New sale
          </button>
        </div>
        <p className="marginal receipt-note">{CONFIRMATION_CAVEAT}</p>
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
        else setState({ kind: "error", text: message(e) });
      });
    return () => ac.abort();
  }, [till, id, onInvoice, onSessionLost, tries]);
  if (state.kind === "loading") return <Loading what={`payment request #${id}`} />;
  return (
    <section className="pos-narrow reopen" aria-labelledby="reopen-title">
      <h1 id="reopen-title">Payment request #{id}</h1>
      {state.kind === "lost" ? (
        <Panel className="result-plate">
          <SaleResult kind="pending" tone="warn" status="No longer followed" />
          <p className="invoice-advice" data-testid="advice">
            {lostAdvice(id)}
          </p>
        </Panel>
      ) : (
        <ErrorMessage title="Could not load the payment request" detail={state.text} />
      )}
      <div className="actions">
        {state.kind === "error" && <KeyTagButton onClick={() => setTries((n) => n + 1)}>Try again</KeyTagButton>}
        <button type="button" className={state.kind === "lost" ? "button-primary" : "button-secondary"} onClick={onDone}>
          New sale
        </button>
      </div>
    </section>
  );
}

export function App() {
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
      .catch((e: unknown) => setError(unreachable(e)));
  }, []);

  useEffect(reconnect, [reconnect]);

  // A till that could not reach its server because it was offline tries again when the connection returns.
  const { online } = usePwa();
  const wasOnline = useRef(online);
  useEffect(() => {
    if (online && !wasOnline.current && error !== null) reconnect();
    wasOnline.current = online;
  }, [online, error, reconnect]);

  useEffect(() => {
    const titles = { keypad: "New sale", invoice: "Waiting for payment", reopen: "Waiting for payment", receipt: "Receipt" } as const;
    document.title = `${titles[screen.name]} · Lataris Point of Sale`;
  }, [screen.name]);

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
        <h1 id="down-title">The point of sale cannot reach its server</h1>
        {/* The heading says what is wrong; the error, why (the server's own reason), and what to do. */}
        <ErrorMessage title={error} detail="It may still be starting. Try again in a minute." />
        <div className="actions">
          <KeyTagButton
            onClick={() => {
              setTries((n) => n + 1);
              reconnect();
            }}
          >
            Try again
          </KeyTagButton>
        </div>
      </section>
    );
  } else if (till === undefined) {
    body = <Loading what="the point of sale" />;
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
