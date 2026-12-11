import {
  Amount,
  CopyButton,
  Digits,
  ErrorMessage,
  Field,
  Hash,
  KeyTagButton,
  LanguageMenu,
  Ledger,
  type LedgerRow,
  Loading,
  Logo,
  NetworkMark,
  Sheet,
  SkipLink,
  Status as StatusWord,
  useAnnounce,
  VisuallyHidden,
} from "@ltr/ui-kit";
import { type CSSProperties, type FormEvent, useCallback, useEffect, useRef, useState } from "react";
import { checkAddress } from "./address";
import { ApiError, api, askingMore, type Claim, type Status, txLink } from "./api";
import { type Texts, textsFor } from "./i18n/text";
import { useTexts } from "./i18n/use";
import { addressFromQuery, type WalletLink, walletLinks } from "./link";
import { expectedHashes, type SolveMessage } from "./pow";

type Phase =
  | { kind: "idle" }
  | { kind: "challenge" }
  | { kind: "solving"; tried: number; expected: number; started: number }
  | { kind: "claiming" }
  | { kind: "claimed"; claim: Claim }
  | { kind: "failed"; title: string; detail?: string };

const POLL_MS = 5_000;

/** The proof of work could not run: this browser cannot run it (`unsupported`), or the worker said why. */
class WorkError extends Error {
  constructor(
    message: string,
    readonly unsupported = false,
  ) {
    super(message);
  }
}

/** Why the faucet's status could not be read: no answer at all, or an answer that was an error (its own
 * words are technical detail after a sentence in the reader's language). Said once each, so the title and
 * the detail never contradict each other. */
function statusFailure(e: unknown, { t }: Texts): { title: string; detail: string } {
  if (e instanceof ApiError && e.reason === "network") {
    return { title: t("status.no_answer_title"), detail: t("status.no_answer_detail") };
  }
  return { title: t("status.error_title"), detail: t("status.error_detail", { error: e instanceof Error ? e.message : String(e) }) };
}

function useStatus(x: Texts) {
  const [status, setStatus] = useState<Status | null>(null);
  const [failure, setFailure] = useState<unknown>(null);
  const load = useCallback(async () => {
    try {
      setStatus(await api.status());
      setFailure(null);
    } catch (e) {
      setFailure(e ?? new Error("?"));
    }
  }, []);
  const error = failure === null ? null : statusFailure(failure, x);
  useEffect(() => {
    void load();
    const t = window.setInterval(() => void load(), 30_000);
    return () => window.clearInterval(t);
  }, [load]);
  return { status, error, reload: load };
}

/** What to say when the faucet refuses or fails, by its reason (bins/ltr-faucet/src/api.rs), in the
 * plain words: what happened, then what to do. The faucet's own English words are shown only as technical
 * detail, after a sentence in the reader's language. */
export function refusal(e: unknown, x: Texts = textsFor("en")): { title: string; detail?: string } {
  const { t } = x;
  if (e instanceof WorkError) return { title: t("refusal.generic_title"), detail: e.unsupported ? t("pow.unsupported") : e.message };
  if (!(e instanceof ApiError)) return { title: t("refusal.generic_title"), detail: String(e) };
  const wait = e.retryAfter !== undefined ? t("refusal.retry", { wait: x.wait(e.retryAfter) }) : "";
  const said = t("refusal.said", { message: x.iso(e.message) });
  switch (e.reason) {
    case "limit_address":
      return { title: t("refusal.limit_address"), detail: wait };
    case "limit_network":
      return { title: t("refusal.limit_network"), detail: wait };
    case "limit_share":
      return { title: t("refusal.limit_share"), detail: wait };
    case "limit_budget":
      return { title: t("refusal.limit_budget"), detail: wait };
    case "rate":
      return { title: t("refusal.rate_title"), detail: `${t("refusal.rate_detail")}${wait ? ` ${wait}` : ""}` };
    case "stamp_expired":
    case "stamp_unknown":
    case "stamp_reused":
      return { title: t("refusal.stamp_old_title"), detail: t("refusal.stamp_old_detail") };
    case "stamp_raised":
      return { title: t("refusal.stamp_raised_title"), detail: t("refusal.stamp_raised_detail") };
    case "stamp_malformed":
    case "stamp_difficulty":
      return { title: t("refusal.stamp_bad_title"), detail: t("refusal.stamp_bad_detail", { message: x.iso(e.message) }) };
    case "busy":
      return { title: t("refusal.busy_title"), detail: t("refusal.busy_detail") };
    case "cross_site":
      return { title: t("refusal.cross_site_title"), detail: t("refusal.cross_site_detail") };
    case "address":
      return { title: t("refusal.address_title"), detail: said };
    case "network":
      return { title: t("refusal.network_title"), detail: t("refusal.network_detail") };
    default:
      return { title: t("refusal.failed_title"), detail: said };
  }
}

function ClaimResult({ claim, status }: { claim: Claim; status: Status | null }) {
  const x = useTexts();
  const { t } = x;
  const explorer = status?.explorer_url ?? null;
  const link = claim.txid ? txLink(explorer, claim.txid) : null;
  const amount = x.iso(x.ltr(claim.amount_units));
  const word = { queued: t("claim.queued"), sending: t("claim.sending"), paid: t("claim.paid") }[claim.status];
  const secs = status?.queue.batch_secs;
  const queued =
    secs === undefined
      ? t("claim.queued_soon")
      : secs === 60
        ? t("claim.queued_minute")
        : secs === 3600
          ? t("claim.queued_hour")
          : t("claim.queued_every", { wait: x.wait(secs) });
  const rows: LedgerRow[] = [
    { label: t("claim.row_claim"), value: `#${claim.id}` },
    { label: t("claim.row_amount"), value: <Amount units={claim.amount_units} mode="ledger" /> },
    { label: t("claim.row_to"), value: <Hash value={claim.address} full group={4} copy /> },
    ...(claim.txid
      ? [
          {
            label: t("claim.row_tx"),
            value: (
              <span className="txid">
                {link ? (
                  <a href={link} rel="noopener noreferrer">
                    <Hash value={claim.txid} full />
                  </a>
                ) : (
                  <Hash value={claim.txid} full />
                )}
                <CopyButton text={claim.txid} label={t("claim.copy_tx")} />
              </span>
            ),
          },
        ]
      : []),
  ];
  return (
    <div className="claim">
      <p className="claim-status">
        <StatusWord kind={claim.status === "paid" ? "done" : "pending"}>{word}</StatusWord>
      </p>
      {claim.status === "paid" ? (
        <p>{t("claim.paid_text", { amount })}</p>
      ) : claim.status === "sending" ? (
        <>
          <p>{t(status?.network === "devnet" ? "claim.sending_text_testnet" : "claim.sending_text", { amount })}</p>
          {status?.queue.last_error && <p className="hint">{status.queue.last_error}</p>}
        </>
      ) : (
        <p>{queued}</p>
      )}
      <Ledger label={t("claim.ledger")} rows={rows} />
      <WalletLinks links={walletLinks(status ?? {})} />
    </div>
  );
}

/** The wallet's links as plates, under a result. */
function WalletLinks({ links }: { links: WalletLink[] }) {
  const { t } = useTexts();
  if (links.length === 0) return null;
  return (
    <div className="actions">
      {links.map((l) => (
        <a key={l.href} className="button button-secondary" href={l.href} rel="noopener noreferrer">
          {t(l.kind === "open" ? "wallet.open" : "wallet.download")}
        </a>
      ))}
    </div>
  );
}

export function App() {
  const x = useTexts();
  const { t } = x;
  const { status, error: statusError, reload } = useStatus(x);
  const [address, setAddress] = useState("");
  const [addressError, setAddressError] = useState<string | null>(null);
  const [phase, setPhase] = useState<Phase>({ kind: "idle" });
  const worker = useRef<Worker | null>(null);
  const result = useRef<HTMLDivElement>(null);
  const announce = useAnnounce();
  const network = status?.network ?? null;

  // The page's title and its description follow the language.
  useEffect(() => {
    document.title = t("shell.title");
  }, [t]);

  const stopWorker = () => {
    worker.current?.terminate();
    worker.current = null;
  };
  useEffect(() => stopWorker, []);

  // Move focus to the outcome when the request finishes, as a page load would.
  useEffect(() => {
    if (phase.kind === "claimed" || phase.kind === "failed") result.current?.focus();
  }, [phase.kind]);

  // Follow a queued claim until it is paid.
  const claimId = phase.kind === "claimed" && phase.claim.status !== "paid" ? phase.claim.id : null;
  useEffect(() => {
    if (claimId === null) return;
    let last: string | null = null;
    const timer = window.setInterval(async () => {
      try {
        const c = await api.claimStatus(claimId);
        if (c.status === "paid") {
          announce(t("announce.paid", { txid: x.iso(c.txid ?? "") }));
          void reload();
        } else if (c.status === "sending" && last !== "sending") {
          announce(t("announce.sending"));
        }
        last = c.status;
        setPhase((p) => (p.kind === "claimed" && p.claim.id === c.id ? { kind: "claimed", claim: c } : p));
      } catch {
        // Keep the last state; the next poll tries again.
      }
    }, POLL_MS);
    return () => window.clearInterval(timer);
  }, [claimId, announce, reload, t, x]);

  const solve = (challenge: string, addr: string, bits: number) =>
    new Promise<string>((resolve, reject) => {
      const w = new Worker(new URL("./pow.worker.ts", import.meta.url), { type: "module" });
      worker.current = w;
      const expected = expectedHashes(bits);
      setPhase({ kind: "solving", tried: 0, expected, started: Date.now() });
      w.onmessage = (e: MessageEvent<SolveMessage>) => {
        const m = e.data;
        if (m.type === "progress") {
          setPhase((p) => (p.kind === "solving" ? { ...p, tried: m.tried } : p));
        } else if (m.type === "done") {
          stopWorker();
          resolve(m.nonce);
        } else {
          stopWorker();
          reject(new WorkError(m.message));
        }
      };
      w.onerror = (e) => {
        stopWorker();
        reject(new WorkError(e.message, true));
      };
      w.postMessage({ challenge, address: addr, bits });
    });

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (!network) return;
    const check = checkAddress(address, network, x);
    if (!check.ok) {
      setAddressError(check.error);
      document.getElementById("address")?.focus();
      return;
    }
    setAddressError(null);
    const stampAndClaim = async () => {
      setPhase({ kind: "challenge" });
      const c = await api.challenge();
      announce(t("announce.computing"));
      const nonce = await solve(c.challenge, check.address, c.bits);
      setPhase({ kind: "claiming" });
      return api.claim(check.address, c.challenge, nonce);
    };
    try {
      let claim: Claim;
      try {
        claim = await stampAndClaim();
      } catch (err) {
        // The faucet raised its difficulty while this browser worked: once, solve a new
        // challenge at the difficulty now in force.
        if (!(err instanceof ApiError && err.reason === "stamp_raised")) throw err;
        claim = await stampAndClaim();
      }
      announce(claim.status === "queued" ? t("announce.queued") : t("announce.status", { status: t(`claim.${claim.status}`) }));
      setPhase({ kind: "claimed", claim });
      // The address is in the claim now: take it out of the page's link, and so out of the history.
      if (addressFromQuery(window.location.search) !== null) window.history.replaceState(null, "", window.location.pathname);
      void reload();
    } catch (err) {
      stopWorker();
      const r = refusal(err, x);
      announce(r.title);
      setPhase({ kind: "failed", ...r });
    }
  };

  const cancel = () => {
    stopWorker();
    setPhase({ kind: "idle" });
    announce(t("announce.stopped"));
  };

  // An address in the page's link (`?address=`): once the network is known, a valid one fills the field and the
  // claim button takes focus; any other leaves the field empty and says so. It goes nowhere else.
  const linked = useRef(false);
  useEffect(() => {
    if (!network || linked.current) return;
    linked.current = true;
    const given = addressFromQuery(window.location.search);
    if (given === null) return;
    const check = checkAddress(given, network, x);
    if (check.ok) {
      setAddress(check.address);
      document.getElementById("claim")?.focus();
    } else {
      setAddressError(t("addr.link_wrong", { here: x.network(network) }));
    }
  }, [network]); // eslint-disable-line react-hooks/exhaustive-deps -- once, when the network is known

  const busy = phase.kind === "challenge" || phase.kind === "solving" || phase.kind === "claiming";
  // The wallet's links sit under a claim's result; otherwise (idle, working, not sent) in the footer.
  const footerLinks = phase.kind === "claimed" || !status ? [] : walletLinks(status);

  // The steel rail: the lockup (it draws the name; written once more for assistive technology), the
  // app's name past a seam, and the kit's network tag. One task on one plate; the faucet's rules as a
  // ledger on a recessed sheet beside it (under it on a phone).
  return (
    <div className="shell">
      <SkipLink label={t("shell.skip")} />
      <header className="topbar">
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
      <main id="main" className="page" tabIndex={-1}>
        <div className="faucet">
          <section className="panel faucet-plate" aria-labelledby="faucet-title">
            <h1 id="faucet-title">{t("title")}</h1>

            {statusError && !status && (
              <div className="faucet-down">
                <ErrorMessage title={statusError.title} detail={statusError.detail} />
                <KeyTagButton onClick={() => void reload()}>{t("form.try_again")}</KeyTagButton>
              </div>
            )}
            {!status && !statusError && <Loading what="" text={t("shell.loading")} />}

            {status && (
              <form className="form faucet-form" onSubmit={submit} noValidate>
                <Field
                  id="address"
                  label={t("form.address")}
                  hint={t("form.address_hint", { prefix: x.iso(`${status.hrp}1`) })}
                  error={addressError}
                >
                  {(control) => (
                    <input
                      {...control}
                      type="text"
                      name="address"
                      value={address}
                      onChange={(e) => {
                        setAddress(e.target.value);
                        if (addressError) setAddressError(null);
                      }}
                      autoComplete="off"
                      autoCapitalize="none"
                      spellCheck={false}
                      disabled={busy}
                      className="mono"
                    />
                  )}
                </Field>
                <div className="actions">
                  {/* The view's one red key tag. */}
                  <KeyTagButton id="claim" type="submit" disabled={busy} aria-busy={busy || undefined}>
                    {busy ? t("form.working") : t("form.send", { amount: x.iso(x.ltr(status.amount_units)) })}
                  </KeyTagButton>
                  {phase.kind === "solving" && (
                    <button type="button" className="button-secondary" onClick={cancel}>
                      {t("form.stop")}
                    </button>
                  )}
                </div>
                <p className="hint">{t(askingMore(status) ? "form.pow_busy" : "form.pow_small", { hashes: x.hashes(expectedHashes(status.pow_bits)) })}</p>
              </form>
            )}

            {phase.kind !== "idle" && (
              <section className="faucet-progress" aria-labelledby="progress-head">
                <h2 id="progress-head" ref={result} tabIndex={-1}>
                  {phase.kind === "failed" ? t("progress.failed") : phase.kind === "claimed" ? t("progress.claimed") : t("progress.working")}
                </h2>
                {phase.kind === "challenge" && (
                  <p role="status" className="faucet-step">
                    {t("progress.challenge")}
                  </p>
                )}
                {phase.kind === "solving" && <Solving tried={phase.tried} expected={phase.expected} started={phase.started} />}
                {phase.kind === "claiming" && (
                  <p role="status" className="faucet-step">
                    {t("progress.claiming")}
                  </p>
                )}
                {phase.kind === "claimed" && <ClaimResult claim={phase.claim} status={status} />}
                {phase.kind === "failed" && <ErrorMessage title={phase.title} detail={phase.detail} />}
              </section>
            )}
          </section>

          {status && <About status={status} />}
        </div>
      </main>
      {(status?.operator || footerLinks.length > 0) && (
        <footer className="footer">
          <div className="footer-inner">
            {status?.operator && <span>{t("shell.run_by", { operator: x.iso(status.operator) })}</span>}
            {footerLinks.length > 0 && (
              <span className="footer-links">
                {footerLinks.map((l) => (
                  <a key={l.href} className="button button-quiet" href={l.href} rel="noopener noreferrer">
                    {t(l.kind === "open" ? "wallet.open" : "wallet.download")}
                  </a>
                ))}
              </span>
            )}
          </div>
        </footer>
      )}
    </div>
  );
}

/**
 * The proof of work while it runs, honestly: the work is random, so there is no percentage to show.
 * What is known is how many hashes were tried, how many it takes on average (2^bits, pow.ts), how fast
 * this device tries them, and so how long it takes on average here.
 */
function Solving({ tried, expected, started }: { tried: number; expected: number; started: number }) {
  const x = useTexts();
  const { t } = x;
  const seconds = (Date.now() - started) / 1000;
  // The rate once there is something to measure: the first slice is 65 536 hashes.
  const rate = tried > 0 && seconds > 0.25 ? tried / seconds : null;
  return (
    <div className="solving">
      <p className="faucet-step">{t("pow.computing")}</p>
      <WorkMeter tried={tried} expected={expected} />
      <Ledger
        label={t("pow.label")}
        rows={[
          { label: t("pow.tried"), value: <Digits value={tried} /> },
          { label: t("pow.average"), value: <span className="num">{x.hashes(expected)}</span> },
          { label: t("pow.device"), value: rate !== null ? <span className="num">{x.hashrate(rate)}</span> : "—", sub: rate === null ? t("pow.measuring") : undefined },
          {
            label: t("pow.expected"),
            value: rate !== null ? t("wait.about", { wait: x.wait(expected / rate) }) : "—",
            sub: rate !== null ? t("pow.at_rate") : t("pow.measuring"),
          },
        ]}
      />
      <p className="hint">{t("pow.random")}</p>
    </div>
  );
}

/**
 * The hashes tried as an engraved meter: an ink bar in a recessed slot whose scale runs to twice the
 * average, the average engraved at its middle. It measures the work done, not a share of it: the work
 * can end anywhere on the scale or past it (then the bar stays full). The ledger beside it says the same
 * in words, so the meter is hidden from assistive technology.
 */
function WorkMeter({ tried, expected }: { tried: number; expected: number }) {
  const { t } = useTexts();
  const share = expected > 0 ? Math.min(1, tried / (2 * expected)) : 0;
  return (
    <div className="pow-meter" aria-hidden="true">
      <div className="pow-slot">
        <div className="pow-fill" style={{ "--share": share.toFixed(4) } as CSSProperties} />
        <span className="pow-tick" />
      </div>
      <div className="pow-scale">
        <span className="pow-average">{t("pow.meter_average")}</span>
        <span className="pow-end">{t("pow.meter_end")}</span>
      </div>
    </div>
  );
}

/** The faucet's rules and state, from /api/status: real values, or "—" with the reason. */
function About({ status }: { status: Status }) {
  const x = useTexts();
  const { t } = x;
  const l = status.limits;
  const per = x.wait(l.window_secs);
  const rows: LedgerRow[] = [
    { label: t("about.each"), value: <Amount units={status.amount_units} /> },
    { label: t("about.per_address"), value: t("about.per_value", { n: x.count(l.per_address), wait: per }) },
    { label: t("about.per_connection"), value: t("about.per_value", { n: x.count(l.per_network), wait: per }), sub: t("about.by_ip") },
    {
      label: t("about.hour"),
      value: <Amount units={l.claimed_last_hour_units} />,
      sub: t("about.hour_sub", { budget: x.iso(x.ltr(l.hourly_budget_units)) }),
    },
    {
      label: t("about.payouts"),
      value: t("about.payouts_value", { wait: x.wait(status.queue.batch_secs) }),
      sub: t("about.waiting", { n: x.count(status.queue.unpaid) }),
    },
    {
      label: t("about.balance"),
      value: status.wallet.balance_units !== null ? <Amount units={status.wallet.balance_units} /> : "—",
      sub: status.wallet.balance_units !== null ? t("about.confirmed") : t("about.unknown"),
    },
    ...(status.wallet.address ? [{ label: t("about.return"), value: <Hash value={status.wallet.address} copy /> }] : []),
  ];
  return (
    <section className="faucet-rules" aria-labelledby="rules-head">
      <h2 id="rules-head">{t("about.title")}</h2>
      <Sheet className="rules-sheet">
        <Ledger rows={rows} />
      </Sheet>
      {status.queue.last_error && <p className="hint">{status.queue.last_error}</p>}
    </section>
  );
}
