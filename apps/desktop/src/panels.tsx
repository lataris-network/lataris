// The app's own panels besides setup and the programs' plate: help, About, the update notice, the
// preferences, the peer list, payments and testnet mining. Every text is in the catalogue (i18n/en.ts).

import { Amount, Badge, Card, Digits, ErrorMessage, Field, formatDateL, formatRelativeL, Icon, Ledger, type LedgerRow, Table, useAnnounce, useLocale } from "@ltr/ui-kit";
import { type ReactNode, useCallback, useEffect, useRef, useState } from "react";
import { desktop, errorText, type LinkRequest, type Peer, type Preferences, type Status as AppStatus, type UpdateView } from "./api";
import { t as tr } from "./i18n/t";
import {
  forwardingSteps,
  linkProblemText,
  MINE_SHARES,
  miningText,
  nativeText,
  peerClassName,
  peerCounts,
  peerDirection,
  peerTransport,
  pingText,
  standingText,
  testnetServices,
  updateLine,
} from "./model";

/** A moment as the language says how long ago it was, with the exact time (UTC) on hover. */
function Time({ unix }: { unix: number }) {
  const { locale } = useLocale();
  return (
    <time dateTime={new Date(unix * 1000).toISOString()} title={formatDateL(locale, unix)}>
      {formatRelativeL(locale, unix)}
    </time>
  );
}

/** Run an action; its failure is kept as text to show. */
function useAct() {
  const [error, setError] = useState<string | null>(null);
  const act = useCallback(async <T,>(f: () => Promise<T>): Promise<T | undefined> => {
    setError(null);
    try {
      return await f();
    } catch (e) {
      setError(errorText(e));
      return undefined;
    }
  }, []);
  return { error, act };
}

/** Send the tray menu's and the notifications' texts to the app, once the screen is up. */
export function useNativeText(locale: string): void {
  useEffect(() => {
    void desktop.setNativeText(nativeText()).catch(() => {});
  }, [locale]);
}

// ---- Help and About ----

/**
 * The Help menu on the rail: questions and answers, discussions, a bug report prefilled with the
 * version, the system and the network, the diagnostics file, and About. The links are named, never
 * written here: the app makes each address itself.
 */
export function HelpMenu({ onAbout }: { onAbout: () => void }) {
  const box = useRef<HTMLDetailsElement>(null);
  const { error, act } = useAct();
  const [saved, setSaved] = useState<string | null>(null);
  const announce = useAnnounce();
  const close = () => box.current?.removeAttribute("open");
  const link = (request: LinkRequest) => async () => {
    setSaved(null);
    close();
    await act(() => desktop.openLink(request));
  };
  const diagnostics = async () => {
    const path = await act(desktop.saveDiagnostics);
    close();
    if (path) {
      const message = tr("panels.diagnostics_saved", { path });
      setSaved(message);
      announce(message);
    }
  };
  return (
    <>
      <details className="help-menu" ref={box}>
        <summary className="button-secondary">
          {tr("panels.help")}
          <Icon name="disclosure" size={18} />
        </summary>
        <ul className="help-list" aria-label={tr("panels.help_menu")}>
          <li>
            <button type="button" className="button-quiet" onClick={link({ kind: "faq" })}>
              {tr("panels.faq")}
              <Icon name="external" size={16} />
            </button>
          </li>
          <li>
            <button type="button" className="button-quiet" onClick={link({ kind: "discussions" })}>
              {tr("panels.discussions")}
              <Icon name="external" size={16} />
            </button>
          </li>
          <li>
            <button type="button" className="button-quiet" onClick={link({ kind: "report_bug" })}>
              {tr("panels.report_a_bug")}
              <Icon name="external" size={16} />
            </button>
          </li>
          <li>
            <button type="button" className="button-quiet" onClick={() => void diagnostics()}>
              {tr("panels.save_diagnostics")}
            </button>
          </li>
          <li>
            <button
              type="button"
              className="button-quiet"
              onClick={() => {
                close();
                onAbout();
              }}
            >
              {tr("panels.about_menu")}
            </button>
          </li>
        </ul>
      </details>
      {(error || saved) && (
        <div className="help-result">
          {error && <ErrorMessage title={tr("panels.link_failed")} detail={error} />}
          {saved && (
            <p className="notice" role="status">
              {saved}
            </p>
          )}
        </div>
      )}
    </>
  );
}

/** The update line of the About box. */
function UpdateText({ update }: { update: UpdateView }) {
  const line = updateLine(update);
  switch (line.kind) {
    case "available":
      return <>{tr("panels.version_available", { version: line.version })}</>;
    case "no_keys":
      return <>{tr("panels.update_no_keys")}</>;
    case "off":
      return <>{tr("panels.update_off")}</>;
    case "error":
      return <>{tr("panels.update_failed", { error: line.error })}</>;
    case "current":
      return (
        <>
          {tr("panels.up_to_date")} {tr("panels.last_checked")} <Time unix={line.checkedAt} />
        </>
      );
    case "never":
      return <>{tr("panels.never_checked")}</>;
  }
}

/** About: the version, the system, the programs' versions, where the log is, and the update state. */
export function AboutDialog({ status, open, onClose }: { status: AppStatus; open: boolean; onClose: () => void }) {
  const dialog = useRef<HTMLDialogElement>(null);
  const { error, act } = useAct();
  const [checking, setChecking] = useState(false);
  useEffect(() => {
    const d = dialog.current;
    if (!d) return;
    if (open && !d.open) d.showModal();
    if (!open && d.open) d.close();
  }, [open]);
  const u = status.update;
  const rows: LedgerRow[] = [
    { label: tr("panels.version"), value: status.app.version },
    { label: tr("panels.system"), value: status.app.os },
    { label: tr("panels.node_version"), value: status.versions.node ?? tr("panels.not_known") },
    { label: tr("panels.wallet_version"), value: status.versions.wallet ?? tr("panels.not_known") },
    { label: tr("panels.log_folder"), value: <code className="path">{status.app.log_dir}</code> },
  ];
  return (
    <dialog className="about" ref={dialog} onClose={onClose} aria-labelledby="about-title">
      <div className="about-body">
        <h2 id="about-title">{tr("panels.about_title")}</h2>
        <Ledger rows={rows} />
        <p className="hint">{tr("panels.about_log_hint")}</p>
        <h3 className="context-label">{tr("panels.updates")}</h3>
        <p role="status">
          <UpdateText update={u} />
        </p>
        {error && <ErrorMessage title={tr("panels.not_changed")} detail={error} />}
        <div className="actions">
          {u.keys_built_in && (
            <button
              type="button"
              className="button-secondary"
              disabled={checking || u.checking}
              onClick={async () => {
                setChecking(true);
                await act(desktop.checkUpdatesNow);
                setChecking(false);
              }}
            >
              {checking || u.checking ? tr("panels.checking") : tr("panels.check_now")}
            </button>
          )}
          <button type="button" className="button-quiet" onClick={onClose}>
            {tr("panels.close")}
          </button>
        </div>
      </div>
    </dialog>
  );
}

// ---- Notices on the dashboard ----

/** "Version X is available", with the fixed download page. */
export function UpdateBanner({ update }: { update: UpdateView }) {
  const { error, act } = useAct();
  if (!update.available) return null;
  return (
    <section className="notice notice-info update-banner" aria-labelledby="update-title">
      <p className="notice-head">
        <Icon name="arrow-right" size={18} />
        <strong id="update-title">{tr("panels.version_available", { version: update.available })}</strong>
      </p>
      <p>{tr("panels.update_detail", { url: "lataris.com/download" })}</p>
      <div className="actions">
        <button type="button" className="button-secondary" onClick={() => act(() => desktop.openLink({ kind: "download" }))}>
          {tr("panels.download")}
          <Icon name="external" size={16} />
        </button>
      </div>
      {error && <ErrorMessage title={tr("panels.link_failed")} detail={error} />}
    </section>
  );
}

/** Why the last `lataris:` link did not open the wallet. */
export function LinkNotice({ problem }: { problem: AppStatus["link_problem"] }) {
  const { act } = useAct();
  if (!problem) return null;
  return (
    <section className="notice notice-warn link-notice" aria-labelledby="link-title">
      <p className="notice-head">
        <Icon name="warning" size={18} />
        <strong id="link-title">{tr("panels.link_refused_title")}</strong>
      </p>
      <p>{linkProblemText(problem)}</p>
      <div className="actions">
        <button type="button" className="button-quiet" onClick={() => act(desktop.dismissLinkNotice)}>
          {tr("panels.link_dismiss")}
        </button>
      </div>
    </section>
  );
}

// ---- Settings ----

/** One switch of the preferences. */
function Switch({
  id,
  checked,
  disabled,
  label,
  hint,
  onChange,
}: {
  id: string;
  checked: boolean;
  disabled?: boolean;
  label: string;
  hint: ReactNode;
  onChange: (on: boolean) => void;
}) {
  return (
    <label className="check pref" htmlFor={id}>
      <input id={id} type="checkbox" checked={checked} disabled={disabled} onChange={(e) => onChange(e.target.checked)} />
      <span>
        {label}
        <small>{hint}</small>
      </span>
    </label>
  );
}

/** The app's own switches. They apply at once; nothing restarts. */
export function PreferencesCard({ status }: { status: AppStatus }) {
  const { error, act } = useAct();
  const [prefs, setPrefs] = useState<Preferences>(status.preferences);
  // The app's answer is the truth: after a change it is shown, not the guess.
  useEffect(() => setPrefs(status.preferences), [status.preferences]);
  const update = status.update;
  const change = async (patch: Partial<Preferences>) => {
    const saved = await act(() => desktop.setPreferences({ ...prefs, ...patch }));
    if (saved) setPrefs(saved);
  };
  return (
    <Card title={tr("panels.preferences")} id="preferences-title">
      <p className="hint">{tr("panels.preferences_lede")}</p>
      <div className="prefs">
        <Switch
          id="pref-keep"
          checked={prefs.keep_running && status.app.tray}
          disabled={!status.app.tray}
          label={tr("panels.keep_running")}
          hint={status.app.tray ? tr("panels.keep_running_hint") : tr("panels.keep_running_no_tray")}
          onChange={(on) => void change({ keep_running: on })}
        />
        <Switch
          id="pref-login"
          checked={prefs.start_at_login}
          label={tr("panels.start_at_login")}
          hint={tr("panels.start_at_login_hint")}
          onChange={(on) => void change({ start_at_login: on })}
        />
        <Switch
          id="pref-notify"
          checked={prefs.payment_notifications}
          label={tr("panels.payment_notifications")}
          hint={tr("panels.payment_notifications_hint")}
          onChange={(on) => void change({ payment_notifications: on })}
        />
        <Switch
          id="pref-update"
          checked={update.enabled}
          disabled={!update.keys_built_in}
          label={tr("panels.update_check")}
          hint={update.keys_built_in ? tr("panels.update_check_hint") : tr("panels.update_check_no_keys")}
          onChange={(on) => void change({ update_check: on })}
        />
      </div>
      {error && <ErrorMessage title={tr("panels.not_changed")} detail={error} />}
    </Card>
  );
}

/** "Accept incoming connections", in the Settings form, with the steps to forward the port. */
export function AcceptIncoming({ checked, port, onChange }: { checked: boolean; port: number; onChange: (on: boolean) => void }) {
  return (
    <>
      <label className="check incoming-choice">
        <input type="checkbox" checked={checked} onChange={(e) => onChange(e.target.checked)} />
        <span>
          {tr("panels.accept_incoming")}
          <small>{tr("panels.accept_incoming_hint", { port })}</small>
        </span>
      </label>
      {checked && (
        <section className="forwarding" aria-labelledby="forward-title">
          <h3 className="context-label" id="forward-title">
            {tr("panels.forward_title")}
          </h3>
          <ol>
            {forwardingSteps(port).map((step) => (
              <li key={step}>{step}</li>
            ))}
          </ol>
          <p className="hint">{tr("panels.forward_note")}</p>
        </section>
      )}
    </>
  );
}

// ---- The dashboard's panels ----

/** The peers the node is connected to: what kind of address, which way, how it is protected, how fast. */
export function PeersCard({ peers }: { peers: Peer[] }) {
  const counts = peerCounts(peers);
  const rows = peers.map((p, i) => ({ ...p, i }));
  return (
    <Card title={tr("panels.peers_title")} id="peers-card-title">
      {peers.length > 0 && <p className="hint">{tr("panels.peers_counts", { incoming: counts.incoming, outgoing: counts.outgoing })}</p>}
      <Table
        caption={tr("panels.peers_caption")}
        captionHidden
        reflow={false}
        empty={tr("panels.peers_none")}
        rows={rows}
        rowKey={(r) => String(r.i)}
        columns={[
          { header: tr("panels.peer_network"), cell: (r) => peerClassName(r.class), rowHeader: true },
          { header: tr("panels.peer_direction"), cell: (r) => peerDirection(r) },
          { header: tr("panels.peer_transport"), cell: (r) => peerTransport(r.transport), hideNarrow: true },
          { header: tr("panels.peer_ping"), cell: (r) => pingText(r.ping_ms), align: "end" },
        ]}
      />
      <p className="hint">{tr("panels.peers_hint")}</p>
    </Card>
  );
}

/** The wallet's newest payments, and on Testnet the faucet and the explorer. */
export function PaymentsCard({ status }: { status: AppStatus }) {
  const { error, act } = useAct();
  const testnet = testnetServices(status.settings?.network);
  const ready = status.phase === "running" && status.wallet_info?.loaded === true;
  const rows: LedgerRow[] = status.payments.map((p) => ({
    key: p.txid,
    label: (
      <span className="payment-label">
        {p.net_units >= 0 ? tr("panels.payment_in") : tr("panels.payment_out")}
        {p.time !== null && (
          <>
            {" · "}
            <Time unix={p.time} />
          </>
        )}
      </span>
    ),
    value: <Amount units={p.net_units} signed />,
    sub: (
      <>
        {standingText(p)}
        {testnet && (
          <>
            {" · "}
            <button type="button" className="link-button" onClick={() => act(() => desktop.openLink({ kind: "explorer_tx", txid: p.txid }))}>
              {tr("panels.view_payment")}
            </button>
          </>
        )}
      </>
    ),
  }));
  return (
    <Card title={tr("panels.payments_title")} id="payments-title">
      {rows.length === 0 ? <p className="empty">{tr("panels.payments_none")}</p> : <Ledger rows={rows} />}
      {testnet && (
        <>
          <div className="actions">
            <button type="button" className="button-secondary" disabled={!ready} onClick={() => act(() => desktop.openLink({ kind: "faucet" }))}>
              {tr("panels.get_test_coins")}
              <Icon name="external" size={16} />
            </button>
            <button type="button" className="button-quiet" disabled={!ready} onClick={() => act(() => desktop.openLink({ kind: "explorer_address" }))}>
              {tr("panels.view_address")}
              <Icon name="external" size={16} />
            </button>
          </div>
          <p className="hint">{tr("panels.test_coins_hint")}</p>
        </>
      )}
      {error && <ErrorMessage title={tr("panels.link_failed")} detail={error} />}
    </Card>
  );
}

/** "Mine testnet coins": start and stop the bundled CPU miner, and how much of the processor it may use. */
export function MiningCard({ status }: { status: AppStatus }) {
  const { error, act } = useAct();
  const m = status.mining;
  const prefs = status.preferences;
  const on = m.state !== "off";
  const ready = status.phase === "running" && status.wallet_info?.loaded === true;
  const rows: LedgerRow[] = [
    { label: tr("panels.mining_state"), value: <Badge tone={m.state === "running" ? "ok" : "muted"}>{miningText(m)}</Badge> },
    { label: tr("panels.mining_threads"), value: <Digits value={m.threads} /> },
  ];
  return (
    <Card title={tr("panels.mining_title")} id="mining-title">
      <p className="hint">{tr("panels.mining_hint")}</p>
      <Ledger rows={rows} />
      <Field id="mine-share" label={tr("panels.mining_share")} hint={tr("panels.mining_share_hint")}>
        {(c) => (
          <select
            {...c}
            value={prefs.mine_percent}
            onChange={(e) => act(() => desktop.setPreferences({ ...prefs, mine_percent: Number(e.target.value) }))}
          >
            {[...new Set<number>([...MINE_SHARES, prefs.mine_percent])]
              .sort((a, b) => a - b)
              .map((s) => (
                <option key={s} value={s}>
                  {tr("panels.mining_share_option", { share: s })}
                </option>
              ))}
          </select>
        )}
      </Field>
      <div className="actions">
        <button type="button" className={on ? "button-secondary" : undefined} disabled={!on && !ready} onClick={() => act(() => desktop.setMining(!on))}>
          {on ? tr("panels.stop_mining") : tr("panels.start_mining")}
        </button>
      </div>
      {m.note && <ErrorMessage title={tr("panels.not_changed")} detail={m.note} />}
      {error && <ErrorMessage title={tr("panels.not_changed")} detail={error} />}
    </Card>
  );
}
