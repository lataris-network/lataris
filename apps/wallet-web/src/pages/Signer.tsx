// The offline signer's screens in the Android app (docs/SIGNER.md, "A phone as offline signer"; src/signer.ts): the
// choice of the mode before a wallet is made, its change later (always warned and confirmed), the phone's home page,
// the watch-only export for the computer's camera, and the review and signature of a payment read from the computer.
import { Card, Field, formatFeeRate, formatNumber, formatTime, Hash, Icon, isTestNetwork, Ledger, networkLabel, Panel, passwordInput, Status, useAnnounce } from "@ltr/ui-kit";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { type FormEvent, type ReactNode, useId, useRef, useState } from "react";
import { Link } from "react-router";
import { AnimatedQr } from "../animated-qr";
import { type Decoded, wallet } from "../api";
import { FrameCollector, framesIn } from "../frames";
import { t } from "../i18n/t";
import { usePageTitle } from "../layout";
import { cameraAvailable, QrScanner } from "../scan";
import { useSession } from "../session";
import {
  appError,
  batchSizes,
  batchStarts,
  exportFromPhone,
  fixed8,
  type Mode,
  MODE_QUERY,
  type Refusal,
  RESTORE_WINDOW,
  type ReviewOutput,
  type SignerReview as Review,
  signerBridge,
  signerReview,
  signOnPhone,
  useModeState,
  type WatchExport,
} from "../signer";
import { useLoaded } from "../wallet";
import { SavingsNotices } from "../savingsNotice";
import { BIOMETRIC_QUERY, BiometricUnlockButton } from "./Biometric";
import { errorText, Section, UnlockFields } from "./common";

/** How long the signer unlocks for one signature: the page locks it again once it has signed. */
const SIGN_UNLOCK_SECS = 60;

/** The network's name, for every screen of a review except on main (SIGNER.md, section 2). */
function useNetworkName(): string | null {
  const { state } = useSession();
  const network = state.status === "ready" ? state.network : undefined;
  return isTestNetwork(network) ? networkLabel(network) : null;
}

/** An amount as an exact decimal of LTR with 8 decimals. */
function Ltr({ units, text }: { units?: number; text?: string }) {
  return <span className="amount-exact">{t("signer.amount_ltr", { amount: text ?? fixed8(units ?? 0) })}</span>;
}

/**
 * The mode change, both ways, with what it means said first and a confirmation the person ticks. With a wallet on the
 * phone the mode changes either way only with the wallet's password (`needsPassword`), which the app itself checks:
 * entering the offline signer asks for it too, since leaving it needs it. When the app refuses for want of a password
 * where none was asked (a wallet on another network), the field is shown then.
 */
export function ModeChange({ to, onCancel, needsPassword = false }: { to: Mode; onCancel?: () => void; needsPassword?: boolean }) {
  const bridge = signerBridge();
  const announce = useAnnounce();
  const client = useQueryClient();
  const id = useId();
  const [confirmed, setConfirmed] = useState(false);
  const [password, setPassword] = useState("");
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<string | null>(null);
  const [refused, setRefused] = useState(false);
  if (bridge === null) return null;
  const asksPassword = needsPassword || refused;
  const change = async () => {
    setBusy(true);
    setMessage(null);
    try {
      const a = await bridge.choose(to, confirmed, asksPassword ? password : undefined);
      if (a.outcome === "done") {
        announce(t("signer.changing_mode"));
        void client.invalidateQueries({ queryKey: MODE_QUERY });
        // The wallet service starts again in the other mode: load the page again into it.
        window.location.reload();
        return;
      }
      setPassword("");
      if (a.outcome === "password_refused") setRefused(true);
      setMessage(
        a.outcome === "password_refused"
          ? t("signer.mode_password_refused")
          : a.outcome === "swaps_open"
            ? t("signer.mode_swaps_open")
            : a.outcome === "failed"
              ? t("signer.mode_failed", { detail: a.error ?? "" })
              : a.outcome === "not_confirmed"
                ? t("signer.mode_not_confirmed")
                : null,
      );
    } catch (e) {
      setMessage(t("signer.mode_failed", { detail: e instanceof Error ? e.message : String(e) }));
    }
    setBusy(false);
  };
  return (
    <div className="stack">
      {to === "signer" ? (
        <>
          <p>{t("signer.to_signer_what")}</p>
          <ul>
            <li>{t("signer.to_signer_no_network")}</li>
            <li>{t("signer.to_signer_computer")}</li>
            <li>{t("signer.to_signer_internet_permission")}</li>
          </ul>
          <p className="notice">{t("signer.to_signer_flight_mode")}</p>
        </>
      ) : (
        <>
          <p className="notice notice-warn" role="alert">
            {t("signer.to_online_warning")}
          </p>
          <p>{t("signer.to_online_what")}</p>
        </>
      )}
      <label className="check">
        <input type="checkbox" checked={confirmed} onChange={(e) => setConfirmed(e.target.checked)} disabled={busy} />
        <span>{to === "signer" ? t("signer.confirm_to_signer") : t("signer.confirm_to_online")}</span>
      </label>
      {asksPassword && (
        <Field
          id={`${id}-pw`}
          label={t("common.wallet_password")}
          hint={to === "online" ? t("signer.mode_password_hint") : t("signer.mode_password_hint_to_signer")}
        >
          {(p) => (
            <input
              {...p}
              {...passwordInput("current-password")}
              type="password"
              value={password}
              onChange={(e) => setPassword(e.target.value)}
              disabled={busy}
            />
          )}
        </Field>
      )}
      <div className="actions">
        <button
          type="button"
          className={to === "signer" ? "key-tag" : "button-secondary"}
          onClick={() => void change()}
          disabled={busy || !confirmed || (asksPassword && !password)}
          aria-busy={busy || undefined}
        >
          {busy ? t("signer.changing_mode") : to === "signer" ? t("signer.make_this_phone_an_offline_signer") : t("signer.make_this_phone_online")}
        </button>
        {onCancel && (
          <button type="button" className="button-quiet" onClick={onCancel} disabled={busy}>
            {t("signer.cancel")}
          </button>
        )}
      </div>
      {message && (
        <p className="field-error" role="alert">
          {message}
        </p>
      )}
      {refused && <p className="hint">{t("signer.mode_password_every_wallet")}</p>}
    </div>
  );
}

/** Before a wallet is made, in the app: make this phone an offline signer (route /signer/setup). */
export function SignerSetupPage() {
  usePageTitle(t("signer.offline_signer"));
  return (
    <div className="stack">
      <div className="page-head">
        <h1>{t("signer.make_this_phone_an_offline_signer")}</h1>
        <p className="lede">{t("signer.setup_lede")}</p>
      </div>
      <Panel className="flow-plate">
        <ModeChange to="signer" />
      </Panel>
      <p>
        <Link to="/">{t("signer.back_to_the_start")}</Link>
      </p>
    </div>
  );
}

/** The offline signer with no wallet yet: create or restore one, or go back to an ordinary wallet. */
export function SignerWelcomePage() {
  usePageTitle(t("signer.offline_signer"));
  const [leaving, setLeaving] = useState(false);
  return (
    <div className="stack welcome">
      <div className="page-head">
        <h1>{t("signer.set_up_the_offline_signer")}</h1>
        <p className="lede">{t("signer.welcome_lede")}</p>
      </div>
      <p className="notice">{t("signer.to_signer_flight_mode")}</p>
      <div className="welcome-doors">
        <Panel className="welcome-door">
          <section aria-labelledby="signer-create">
            <h2 id="signer-create">{t("welcome.create_a_new_wallet")}</h2>
            <p>{t("welcome.you_get_24_recovery_words_write")}</p>
            <div className="actions">
              <Link className="button key-tag" to="/create">
                {t("welcome.create_a_wallet")}
              </Link>
            </div>
          </section>
        </Panel>
        <Panel className="welcome-door">
          <section aria-labelledby="signer-restore">
            <h2 id="signer-restore">{t("welcome.restore_a_wallet")}</h2>
            <p>{t("signer.restore_on_signer")}</p>
            <div className="actions">
              <Link className="button button-secondary" to="/restore">
                {t("welcome.restore_from_recovery_words")}
              </Link>
            </div>
          </section>
        </Panel>
      </div>
      <Section title={t("signer.make_this_phone_online")}>
        {leaving ? (
          <ModeChange to="online" onCancel={() => setLeaving(false)} />
        ) : (
          <div className="actions">
            <button type="button" className="button-quiet" onClick={() => setLeaving(true)}>
              {t("signer.make_this_phone_online")}
            </button>
          </div>
        )}
      </Section>
    </div>
  );
}

/** Settings' mode section in the app: the mode now, and its change (warned and confirmed). */
export function SignerModeSettings() {
  const state = useModeState();
  const [open, setOpen] = useState(false);
  if (!state) return null;
  const to: Mode = state.mode === "signer" ? "online" : "signer";
  return (
    <Section id="signer-mode" title={t("signer.mode")}>
      <div className="stack">
        <Ledger
          rows={[
            {
              label: t("signer.mode"),
              value: state.mode === "signer" ? t("signer.mode_signer") : t("signer.mode_online"),
            },
          ]}
        />
        {open ? (
          // Settings is shown with a wallet: either way asks for its password.
          <ModeChange to={to} onCancel={() => setOpen(false)} needsPassword />
        ) : (
          <div className="actions">
            <button type="button" className="button-secondary" onClick={() => setOpen(true)}>
              {to === "signer" ? t("signer.make_this_phone_an_offline_signer") : t("signer.make_this_phone_online")}
            </button>
          </div>
        )}
      </div>
    </Section>
  );
}

/** Settings' "Connection" in the offline signer: there is none, and why (the app starts no light client). */
export function SignerConnection() {
  return (
    <Section id="connection" title={t("network.connection")}>
      <div className="stack">
        <Ledger rows={[{ label: t("network.state"), value: <Status kind="pending">{t("network.not_running")}</Status> }]} />
        <p className="hint">{t("signer.to_signer_no_network")}</p>
      </div>
    </Section>
  );
}

/** The signer's home page: what it is, and its two jobs. */
export function SignerHomePage() {
  usePageTitle(t("signer.offline_signer"));
  const info = useLoaded();
  const network = useNetworkName();
  return (
    <div className="stack">
      <div className="page-head">
        <h1>{t("signer.offline_signer")}</h1>
        <p className="lede measure">{t("signer.home_lede")}</p>
      </div>
      <Ledger
        rows={[
          { label: t("signer.network"), value: network ?? networkLabel("main") },
          {
            label: t("signer.wallet"),
            value: <Status kind={info?.locked === false ? "pending" : "done"}>{info?.locked === false ? t("layout.unlocked") : t("layout.locked")}</Status>,
          },
        ]}
      />
      <div className="welcome-doors">
        <Panel className="welcome-door">
          <section aria-labelledby="signer-export">
            <h2 id="signer-export">{t("signer.show_this_wallet_to_your_computer")}</h2>
            <p>{t("signer.export_door")}</p>
            <div className="actions">
              <Link className="button button-secondary" to="/signer/export">
                {t("signer.show_the_export")}
              </Link>
            </div>
          </section>
        </Panel>
        <Panel className="welcome-door">
          <section aria-labelledby="signer-sign">
            <h2 id="signer-sign">{t("signer.sign_a_payment")}</h2>
            <p>{t("signer.sign_door")}</p>
            <div className="actions">
              <Link className="button key-tag" to="/signer/sign">
                {t("signer.read_a_payment")}
              </Link>
            </div>
          </section>
        </Panel>
      </div>
      <p className="hint">{t("signer.to_signer_flight_mode")}</p>
    </div>
  );
}

/** What an export holds, to compare on both screens. */
export function WatchSummaryLedger({ summary }: { summary: Omit<WatchExport, "frames"> }) {
  const range = (r: WatchExport["receive"]) =>
    r.from === null || r.to === null ? t("send.none") : t("signer.index_range", { from: formatNumber(r.from), to: formatNumber(r.to) });
  return (
    <Ledger
      rows={[
        { label: t("signer.network"), value: networkLabel(summary.network) },
        { label: t("signer.keys_in_this_export"), value: formatNumber(summary.keys) },
        { label: t("signer.receive_addresses"), value: range(summary.receive) },
        { label: t("signer.change_addresses"), value: range(summary.change) },
        {
          label: t("signer.first_receive_address"),
          value: summary.first_address ? <Hash value={summary.first_address} full group={4} /> : t("send.none"),
        },
      ]}
    />
  );
}

/** The watch-only export: the phone's public keys as an animated QR code for the computer's camera. */
export function SignerExportPage() {
  usePageTitle(t("signer.show_this_wallet_to_your_computer"));
  const id = useId();
  const bridge = signerBridge();
  const state = useModeState();
  const info = useLoaded();
  const client = useQueryClient();
  const [count, setCount] = useState(50);
  const [start, setStart] = useState(0);
  // The smaller code by default: a computer's camera reads 500-byte frames far more often than 1,000-byte ones
  // (docs/KNOWN_ISSUES.md, "Wallet").
  const [frameBytes, setFrameBytes] = useState(500);
  const [shown, setShown] = useState<WatchExport | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  if (bridge === null || !state) return null;
  const sizes = batchSizes(state.max_export);
  const starts = batchStarts(state.signer_keys, count);
  const locked = info?.locked !== false;
  // The phone checks every key it exports against its recovery words (once a process, at an unlock), so the
  // export asks for the wallet's password, and the wallet is locked again once the code is shown.
  const show = async (password?: string) => {
    setBusy(true);
    setError(null);
    setShown(null);
    try {
      setShown(
        await exportFromPhone(
          wallet,
          () => bridge.export({ start, count, frame_bytes: frameBytes }),
          password,
          SIGN_UNLOCK_SECS,
        ),
      );
    } catch (err) {
      setError(errorText(appError(err)));
    } finally {
      void client.invalidateQueries({ queryKey: ["info"] });
      void client.invalidateQueries({ queryKey: BIOMETRIC_QUERY });
      setBusy(false);
    }
  };
  return (
    <div className="stack">
      <div className="page-head">
        <h1>{t("signer.show_this_wallet_to_your_computer")}</h1>
        <p className="lede measure">{t("signer.export_lede")}</p>
      </div>
      <p className="hint">{t("signer.export_public_only", { keys: formatNumber(state.signer_keys) })}</p>
      <div className="form">
        <Field id={`${id}-count`} label={t("signer.keys_per_chain")} hint={t("signer.keys_per_chain_hint")}>
          {(p) => (
            <select
              {...p}
              value={count}
              onChange={(e) => {
                const n = Number(e.target.value);
                setCount(n);
                setStart(0);
              }}
            >
              {sizes.map((n) => (
                <option key={n} value={n}>
                  {formatNumber(n)}
                </option>
              ))}
            </select>
          )}
        </Field>
        <Field id={`${id}-start`} label={t("signer.first_index")} hint={t("signer.first_index_hint")}>
          {(p) => (
            <select {...p} value={start} onChange={(e) => setStart(Number(e.target.value))}>
              {starts.map((s) => (
                <option key={s} value={s}>
                  {t("signer.index_range", { from: formatNumber(s), to: formatNumber(s + count - 1) })}
                </option>
              ))}
            </select>
          )}
        </Field>
        <Field id={`${id}-size`} label={t("signer.code_size")} hint={t("signer.code_size_hint")}>
          {(p) => (
            <select {...p} value={frameBytes} onChange={(e) => setFrameBytes(Number(e.target.value))}>
              {state.frame_sizes.map((b) => (
                <option key={b} value={b}>
                  {b < 1000 ? t("signer.code_small") : b > 1000 ? t("signer.code_large") : t("signer.code_medium")}
                </option>
              ))}
            </select>
          )}
        </Field>
      </div>
      {locked ? (
        <div className="stack">
          <p className="hint">{t("signer.export_unlock_hint")}</p>
          <BiometricUnlockButton secs={SIGN_UNLOCK_SECS} onUnlocked={() => void client.invalidateQueries({ queryKey: ["info"] })} />
          <UnlockFields busy={busy} error={null} duration={false} submitText={t("signer.show_the_export")} onSubmit={(pw) => void show(pw)} />
        </div>
      ) : (
        <div className="actions">
          <button type="button" className="button-secondary" onClick={() => void show()} disabled={busy} aria-busy={busy || undefined}>
            {t("signer.show_the_export")}
          </button>
        </div>
      )}
      {error && (
        <p className="field-error" role="alert">
          {error}
        </p>
      )}
      {shown && (
        <Card title={t("signer.the_export")}>
          <AnimatedQr frames={shown.frames} label={t("signer.the_export_as_an_animated_qr")} />
          <p className="hint">{t("signer.point_the_computer_s_camera")}</p>
          <WatchSummaryLedger summary={shown} />
          <p className="hint">{t("signer.compare_the_first_address")}</p>
        </Card>
      )}
    </div>
  );
}

/** What a refusal means for the signature: none, or only once the fee is confirmed. */
function refusalHead(r: Refusal, shared: boolean): string {
  if (shared) return r.overridable ? t("shared.refused_unless_overridden") : t("shared.not_signed_because_refused");
  return r.overridable ? t("signer.refused_unless_overridden") : t("signer.refused");
}

/** A refusal in words (SIGNER.md, section 6). */
export function refusalText(r: Refusal, shared = false): string {
  switch (r.reason) {
    case "false_change":
      return shared
        ? t("shared.refusal_false_change", { n: (r.output ?? 0) + 1 })
        : t("signer.refusal_false_change", { n: (r.output ?? 0) + 1 });
    case "outputs_exceed_inputs":
      return shared ? t("shared.refusal_outputs_exceed_inputs") : t("signer.refusal_outputs_exceed_inputs");
    case "unsized_multisig_input":
      return t("signer.refusal_unsized_multisig_input", { n: (r.input ?? 0) + 1 });
    case "fee_rate_above_limit":
      return t("signer.refusal_fee_rate_above_limit", { rate: formatNumber(r.fee_rate ?? 0), limit: formatNumber(1000) });
    case "fee_above_amount_sent":
      return t("signer.refusal_fee_above_amount_sent");
  }
}

/** One output of the review, its whole address (or what it is instead) and its amount. */
function OutputRow({ o, label }: { o: ReviewOutput; label: string }) {
  const out = o.output;
  return (
    <li className="review-output">
      <p className="context-label">
        {label} · {t("signer.output_n", { n: o.index + 1 })}
        {out.key_index !== undefined && <> · {t("signer.index_n", { n: formatNumber(out.key_index) })}</>}
        {out.kind === "p2pqms" && <> · {t("signer.multisig_address")}</>}
      </p>
      {out.address ? (
        <Hash value={out.address} full group={4} />
      ) : out.kind === "data" ? (
        <code className="data-hex">{out.data ?? ""}</code>
      ) : (
        <p>
          {t("signer.no_address_lock")} <code>{out.lock ?? ""}</code>
        </p>
      )}
      <p>
        <Ltr text={out.amount} />
      </p>
    </li>
  );
}

/** The review of a payment before the phone signs it: everything SIGNER.md section 6 lists, on the phone's own screen. */
export function SignerReview({ decoded, network, shared = false }: { decoded: Decoded; network: string | null; shared?: boolean }) {
  const r = signerReview(decoded);
  const list = (label: string, outs: ReviewOutput[]): ReactNode =>
    outs.map((o) => <OutputRow key={o.index} o={o} label={label} />);
  return (
    <div className="stack">
      {network && (
        <p className="notice" role="status">
          {t("signer.network_of_this_payment", { network })}
        </p>
      )}
      {!decoded.network_matches && (
        <p className="notice notice-warn" role="alert">
          {t("transfer.this_payment_is_for_another_network")}
        </p>
      )}
      {r.refusal && (
        <div className="notice notice-warn" role="alert">
          <p>
            <strong>{refusalHead(r.refusal, shared)}</strong>
          </p>
          <p>{refusalText(r.refusal, shared)}</p>
        </div>
      )}
      <SavingsNotices decoded={decoded} />
      <section aria-labelledby="signer-leaving">
        <h3 id="signer-leaving">{t("signer.leaves_the_wallet")}</h3>
        {r.leaving.length === 0 ? <p>{t("signer.nothing_leaves")}</p> : <ul className="review-outputs">{list(t("transfer.pays"), r.leaving)}</ul>}
      </section>
      {(r.change.length > 0 || r.toSelf.length > 0) && (
        <section aria-labelledby="signer-own">
          <h3 id="signer-own">{t("signer.back_to_this_wallet")}</h3>
          <ul className="review-outputs">
            {list(t("transfer.change_to_this_wallet"), r.change)}
            {list(t("transfer.to_this_wallet"), r.toSelf)}
          </ul>
          {/* A shared wallet is restored from its setup file, which holds every address it has. */}
          {(shared ? [] : r.farOwn).map((o) => (
            <p key={o.index} className="notice notice-warn" role="alert">
              {t("signer.far_index", {
                n: o.index + 1,
                index: formatNumber(o.output.key_index ?? 0),
                window: formatNumber(RESTORE_WINDOW),
              })}
            </p>
          ))}
        </section>
      )}
      {r.data.length > 0 && (
        <section aria-labelledby="signer-data">
          <h3 id="signer-data">{t("signer.data")}</h3>
          <ul className="review-outputs">{list(t("signer.data_output"), r.data)}</ul>
        </section>
      )}
      <Ledger
        rows={[
          { label: t("signer.amount_leaving"), value: <Ltr units={r.leavingUnits} /> },
          { label: t("transfer.network_fee"), value: <Ltr text={decoded.fee} /> },
          { label: t("signer.fee_rate"), value: r.feeRate === null ? t("signer.unknown") : formatFeeRate(r.feeRate * 1000) },
          { label: t("send.coins_spent"), value: formatNumber(decoded.inputs.length) },
        ]}
      />
      {r.foreignInputs > 0 && <p className="hint">{t("signer.foreign_inputs", { n: formatNumber(r.foreignInputs) })}</p>}
      {(r.lockedUntil !== null || r.relative.length > 0) && (
        <section aria-labelledby="signer-delays">
          <h3 id="signer-delays">{t("signer.delays")}</h3>
          <ul>
            {r.lockedUntil !== null && <li>{t("signer.not_valid_before", { time: formatTime(r.lockedUntil) })}</li>}
            {r.relative.map(({ input, lock }) => (
              <li key={input}>
                {lock.kind === "blocks"
                  ? t("signer.relative_lock_blocks", { n: input + 1, blocks: formatNumber(lock.blocks) })
                  : t("signer.relative_lock_time", { n: input + 1, minutes: formatNumber(Math.ceil(lock.seconds / 60)) })}
              </li>
            ))}
          </ul>
        </section>
      )}
    </div>
  );
}

/**
 * What the review offers for signing: nothing when it is refused for good; for a fee over the limits, a separate
 * tick and a separate, secondary button ("Sign with this fee") that stays disabled until it is ticked; otherwise the
 * ordinary button. Locked, the button is the unlock's (password, or biometric unlock first).
 */
export function SignControls({
  review,
  locked,
  override,
  onOverride,
  busy,
  error,
  onUnlocked,
  onSign,
}: {
  review: Review;
  locked: boolean;
  override: boolean;
  onOverride: (on: boolean) => void;
  busy: boolean;
  error: string | null;
  onUnlocked: () => void;
  onSign: (password?: string) => void;
}) {
  const needsOverride = review.refusal?.overridable === true;
  const maySign = review.signable && (!needsOverride || override);
  const submitText = needsOverride ? t("signer.sign_with_this_fee") : t("signer.sign");
  return (
    <>
      {needsOverride && review.signable && (
        <label className="check">
          <input type="checkbox" checked={override} onChange={(e) => onOverride(e.target.checked)} disabled={busy} />
          <span>{t("signer.override_fee")}</span>
        </label>
      )}
      {error && (
        <p className="field-error" role="alert">
          {error}
        </p>
      )}
      {review.signable &&
        (locked ? (
          <div className="stack">
            <BiometricUnlockButton secs={SIGN_UNLOCK_SECS} onUnlocked={onUnlocked} />
            <UnlockFields busy={busy} disabled={!maySign} error={null} duration={false} submitText={submitText} onSubmit={(pw) => onSign(pw)} />
          </div>
        ) : (
          <div className="actions">
            <button
              type="button"
              className={needsOverride ? "button-secondary" : "key-tag"}
              onClick={() => onSign()}
              disabled={busy || !maySign}
              aria-busy={busy || undefined}
            >
              {submitText}
            </button>
          </div>
        ))}
    </>
  );
}

/** Read a payment from the computer, review it, sign it after an unlock, and show the signed payment. */
export function SignerSignPage() {
  usePageTitle(t("signer.sign_a_payment"));
  const id = useId();
  const info = useLoaded();
  const client = useQueryClient();
  const announce = useAnnounce();
  const network = useNetworkName();
  const state = useModeState();
  const collector = useRef(new FrameCollector());
  const [progress, setProgress] = useState<{ read: number; total: number | null }>({ read: 0, total: null });
  const [scanning, setScanning] = useState(false);
  const [pasted, setPasted] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [read, setRead] = useState<{ pslt: string; decoded: Decoded } | null>(null);
  const [override, setOverride] = useState(false);
  const [busy, setBusy] = useState(false);
  const [signed, setSigned] = useState<string | null>(null);
  const frameBytes = state?.frame_sizes.includes(500) ? 500 : undefined;
  const signedFrames = useQuery({
    queryKey: ["signer", "signed-frames", signed, frameBytes],
    queryFn: () => wallet.psltFrames(signed ?? "", frameBytes),
    enabled: signed !== null,
  });

  const finish = async (pslt: string) => {
    const decoded = await wallet.decode(pslt);
    setRead({ pslt, decoded });
    setOverride(false);
    setScanning(false);
    announce(t("transfer.payment_read"));
  };
  const restart = () => {
    collector.current = new FrameCollector();
    setProgress({ read: 0, total: null });
    setRead(null);
    setSigned(null);
    setError(null);
  };
  const onFrame = (text: string) => {
    const c = collector.current;
    try {
      if (c.add(text) === "duplicate") return;
    } catch (e) {
      setError(errorText(e));
      return;
    }
    setError(null);
    setProgress({ read: c.read, total: c.total });
    if (c.complete()) {
      wallet
        .psltFromFrames(c.frames())
        .then((r) => finish(r.pslt))
        .catch((e: unknown) => {
          restart();
          setError(errorText(e));
        });
    }
  };
  const submitPaste = async (e: FormEvent) => {
    e.preventDefault();
    restart();
    try {
      const frames = framesIn(pasted);
      const pslt = frames ? (await wallet.psltFromFrames(frames)).pslt : pasted.trim();
      await finish(pslt);
      setPasted("");
    } catch (err) {
      setError(errorText(err));
    }
  };

  const review = read ? signerReview(read.decoded) : null;
  const locked = info?.locked ?? true;
  const needsOverride = review?.refusal?.overridable === true;
  const maySign = review !== null && review.signable && (!needsOverride || override);

  const sign = async (password?: string) => {
    if (!read || !maySign) return;
    setBusy(true);
    setError(null);
    try {
      // Shown while locked, the review judged the outputs by the wallet's database alone: read again with the keys
      // at hand, it must say the same of every input and output, or nothing is signed; what comes back signed is
      // shown only if it is the payment that was reviewed; the wallet is locked again (src/signer.ts).
      setSigned(await signOnPhone(wallet, read, needsOverride && override, password, SIGN_UNLOCK_SECS));
      announce(t("signer.signed"));
    } catch (e) {
      setError(errorText(e));
    } finally {
      void client.invalidateQueries({ queryKey: ["info"] });
      void client.invalidateQueries({ queryKey: BIOMETRIC_QUERY });
      setBusy(false);
    }
  };

  return (
    <div className="stack">
      <div className="page-head">
        <h1>{t("signer.sign_a_payment")}</h1>
        <p className="lede measure">{t("signer.sign_lede")}</p>
      </div>
      {network && <p className="notice">{t("signer.network_of_this_payment", { network })}</p>}
      {!read && (
        <>
          {cameraAvailable() && (
            <div className="actions">
              <button
                type="button"
                className="button-secondary"
                onClick={() => {
                  if (!scanning) restart();
                  setScanning(!scanning);
                }}
              >
                {scanning ? t("transfer.stop_the_camera") : t("transfer.read_with_the_camera")}
              </button>
            </div>
          )}
          {scanning && <QrScanner onText={onFrame} label={t("transfer.camera_view_for_reading_the_animated")} />}
          <p aria-live="polite" role="status">
            {progress.total !== null ? t("transfer.read_read_of_total_frames", { read: progress.read, count: progress.total }) : ""}
          </p>
          <form className="form" onSubmit={(e) => void submitPaste(e)} noValidate>
            <Field id={`${id}-paste`} label={t("transfer.or_paste_the_frames_or_the")} hint={t("transfer.the_frames_ltrp_one_per_line")} error={error}>
              {(p) => <textarea {...p} rows={4} autoComplete="off" spellCheck={false} value={pasted} onChange={(e) => setPasted(e.target.value)} />}
            </Field>
            <div className="actions">
              <button type="submit" className="button-secondary" disabled={!pasted.trim()}>
                {t("transfer.read_the_payment")}
              </button>
            </div>
          </form>
        </>
      )}
      {read && review && !signed && (
        <Card title={t("signer.check_before_you_sign")}>
          <SignerReview decoded={read.decoded} network={network} />
          {read.decoded.complete && <p className="notice">{t("signer.already_signed")}</p>}
          <SignControls
            review={review}
            locked={locked}
            override={override}
            onOverride={setOverride}
            busy={busy}
            error={error}
            onUnlocked={() => void client.invalidateQueries({ queryKey: ["info"] })}
            onSign={(pw) => void sign(pw)}
          />
          <div className="actions">
            <button type="button" className="button-quiet" onClick={restart} disabled={busy}>
              {t("signer.read_another_payment")}
            </button>
          </div>
        </Card>
      )}
      {signed && (
        <Card title={t("signer.the_signed_payment")}>
          <p role="status">
            <Icon name="lock" size={18} /> {t("signer.signed_and_locked")}
          </p>
          {signedFrames.data && <AnimatedQr frames={signedFrames.data.frames} label={t("signer.the_signed_payment_as_an_animated_qr")} />}
          {signedFrames.isError && (
            <p className="field-error" role="alert">
              {errorText(signedFrames.error)}
            </p>
          )}
          <p className="hint">{t("signer.point_the_computer_s_camera_signed")}</p>
          <div className="actions">
            <button type="button" className="button-quiet" onClick={restart}>
              {t("signer.read_another_payment")}
            </button>
          </div>
        </Card>
      )}
    </div>
  );
}
