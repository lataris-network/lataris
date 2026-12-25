import {
  Amount,
  Badge,
  Card,
  Digits,
  EmptyState,
  ErrorMessage,
  Field,
  Hash,
  Icon,
  Ledger,
  type LedgerRow,
  LanguageMenu,
  Logo,
  NamePlate,
  NetworkMark,
  NodeGlyph,
  Panel,
  secretInput,
  SkipLink,
  Status,
  type StatusKind,
  TableWrap,
  type Tone,
  useAnnounce,
  useLocale,
  VisuallyHidden,
} from "@ltr/ui-kit";
import { type ChangeEvent, type FormEvent, type ReactNode, useCallback, useEffect, useRef, useState } from "react";
// The web wallet's animated QR code (SPEC [WAL-10]), shared rather than copied.
import { AnimatedQr } from "../../wallet-web/src/animated-qr";
import { type Defaults, desktop, errorText, type Imported, type LogLine, type Settings, type Signed, type Status as AppStatus } from "./api";
import {
  addSample,
  advice,
  appendLogs,
  backupReminder,
  checkSetup,
  choiceFromForm,
  durationRange,
  hasErrors,
  initialForm,
  joinPath,
  pathStyleOf,
  pickedFolder,
  problemIsSettings,
  problemTitle,
  swapEthServersText,
  swapServersText,
  keepsSavedPassword,
  LOCAL_DEVNET_PEER,
  MAIN_PEER_EXAMPLE,
  type LogFilter,
  modes,
  minPruneMib,
  type NetworkOption,
  networks,
  networkName,
  outputVerdict,
  p2pPort,
  phases,
  percent,
  plainHttpOverNetwork,
  remoteWarning,
  reviewProblems,
  type Sample,
  type SavedRemote,
  type SetupForm,
  sourceNames,
  blocksPerMinute,
  syncEstimate,
  syncState,
  syncTarget,
  updateForm,
  watchOnlyWallet,
} from "./model";
import { num, sentences, t as tr } from "./i18n/t";
import { rich } from "./i18n/rich";
import {
  AboutDialog,
  AcceptIncoming,
  HelpMenu,
  LinkNotice,
  MiningCard,
  PaymentsCard,
  PeersCard,
  PreferencesCard,
  TorNotice,
  torRows,
  UpdateBanner,
  useNativeText,
  UseTor,
} from "./panels";

const LOG_LINES = 1_500;
/** Lines of earlier runs read back from the log files. */
const HISTORY_LINES = 300;
/**
 * Whether the watch-only card takes an offline phone's frames. Off, as the released Android app offers no signer
 * (docs/KNOWN_ISSUES.md, "The offline phone signer is not in the released apps"); a key bundle file is taken as before.
 */
const PHONE_SIGNER_OFFERED: boolean = false;

/** The largest file read in as an PSLT, frames or a watch-key bundle. */
const MAX_FILE_BYTES = 64 << 20;
/** Blocks a pruned node always keeps (latarisd's MIN_BLOCKS_TO_KEEP). */
const PRUNE_KEEPS_BLOCKS = 2_880;
/** Whether this screen runs inside the app (Tauri's bridge is there) or was opened in a web browser. */
const IN_APP = typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

function usePoll<T>(fn: () => Promise<T>, ms: number): { data: T | undefined; error: string | null } {
  const [data, setData] = useState<T>();
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    let live = true;
    const run = () =>
      fn().then(
        (d) => {
          if (live) {
            setData(d);
            setError(null);
          }
        },
        (e: unknown) => live && setError(errorText(e)),
      );
    void run();
    const t = window.setInterval(run, ms);
    return () => {
      live = false;
      window.clearInterval(t);
    };
  }, [fn, ms]);
  return { data, error };
}

/** A file chosen in an `<input type="file">`, as text (the app has no file-system access of its own). */
async function readFile(e: ChangeEvent<HTMLInputElement>): Promise<{ name: string; text: string } | null> {
  const f = e.target.files?.[0];
  // Cleared, so choosing the same file again reads it again.
  e.target.value = "";
  if (!f) return null;
  if (f.size > MAX_FILE_BYTES) throw new Error(tr("app.name_is_larger_than_64_mib", { name: f.name }));
  return { name: f.name, text: await f.text() };
}

/** A file path that breaks only after a slash where the line is too short for it (then anywhere). */
function Path({ value }: { value: string }) {
  // Split after each separator (/ or \\), so a Windows path wraps where a Unix one does, and keep the separators.
  const parts = value.split(/(?<=[\\/])/);
  return (
    <code className="path" dir="ltr">
      {parts.map((p, i) => (
        <span key={i}>
          {i > 0 && <wbr />}
          {p}
        </span>
      ))}
    </code>
  );
}

/** The kit's status glyph for a tone: filled (ok), crossed (danger), open (anything still going). */
function kindOf(tone: Tone): StatusKind {
  return tone === "ok" ? "done" : tone === "danger" ? "failed" : "pending";
}

/** The box number of a setup plate: "01", "02", … in the order the plates stand. */
function plateNumbers(): () => string {
  let n = 0;
  return () => String(++n).padStart(2, "0");
}

/** How the app runs, engraved on the header rail after the network tag: full, pruned, remote, watch-only, cold. */
function modeName(s: Settings | null): string | null {
  if (!s) return null;
  const mode = s.mode ?? "local";
  const base =
    mode === "cold"
      ? tr("app.offline_signer")
      : mode === "remote"
        ? tr("app.remote_node")
        : s.prune_mib > 0
          ? tr("app.pruned_node")
          : tr("app.full_node");
  return s.watch_only && mode !== "cold" ? `${base} · ${tr("app.watch_only")}` : base;
}

export function App() {
  const { data: status, error } = usePoll(desktop.status, 1_000);
  const [editing, setEditing] = useState(false);
  const [about, setAbout] = useState(false);
  const { locale } = useLocale();
  useNativeText(locale);
  const announce = useAnnounce();
  const main = useRef<HTMLElement>(null);
  const phase = status?.phase;
  const prev = useRef(phase);
  useEffect(() => {
    if (phase && prev.current !== phase) announce(phases()[phase].label);
    prev.current = phase;
    // The announcement is made in the language it was made in: a later language change is not a new phase.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [phase, announce]);

  const network = status?.settings?.network;
  const setup = !!status && (status.phase === "setup" || editing);
  // Settings and the status screen replace each other without a page load: focus goes to the new content.
  const shown = useRef(setup);
  useEffect(() => {
    if (shown.current !== setup) main.current?.focus();
    shown.current = setup;
  }, [setup]);

  // Outside the app the exception is a developer's detail: it goes to the console, the screen says where to open it.
  useEffect(() => {
    if (error && !IN_APP) console.error(error);
  }, [error]);

  const mode = modeName(status?.settings ?? null);
  return (
    <div className="shell">
      <SkipLink label={tr("app.skip_to_content")} />
      {/* The steel rail: the lockup (it draws the name, written once more for assistive technology), the
          app's name past a seam, the network tag on a test network, how the app runs, and at the right
          the phase on an engraved plate and Settings. */}
      <header className="topbar desk-rail">
        <div className="topbar-inner">
          <span className="brand">
            <Logo />
            <VisuallyHidden>{tr("app.lataris")}</VisuallyHidden>
            <span className="brand-sub">{tr("app.desktop")}</span>
          </span>
          <NetworkMark network={network} />
          {mode && <span className="rail-mode">{mode}</span>}
          {status && (
            <span className="topbar-end">
              <Badge tone={phases()[status.phase].tone}>{phases()[status.phase].label}</Badge>
              <HelpMenu onAbout={() => setAbout(true)} />
              {!setup && (
                <button type="button" className="button-secondary" onClick={() => setEditing(true)} disabled={status.phase === "stopping"}>
                  <Icon name="settings" size={18} />
                  {tr("app.settings")}
                </button>
              )}
            </span>
          )}
        </div>
      </header>
      <main id="main" className="page" tabIndex={-1} ref={main}>
        {error && !status && (
          <ErrorMessage
            title={tr("app.this_screen_runs_inside_the_lataris")}
            detail={IN_APP ? tr("app.it_could_not_reach_the_app", { error }) : tr("app.open_it_from_the_desktop_app")}
          />
        )}
        {status && setup ? (
          <Setup status={status} onDone={() => setEditing(false)} onCancel={status.settings ? () => setEditing(false) : undefined} />
        ) : (
          status && <Dashboard status={status} />
        )}
      </main>
      {status && <AboutDialog status={status} open={about} onClose={() => setAbout(false)} />}
    </div>
  );
}

function RemoteWarning() {
  return (
    <div className="notice notice-warn remote-warning">
      <p className="notice-head">
        <Icon name="warning" size={18} />
        <strong>{tr("app.what_a_node_on_another_computer")}</strong>
      </p>
      <ul>
        {remoteWarning().map((w) => (
          <li key={w}>{w}</li>
        ))}
      </ul>
    </div>
  );
}

/**
 * A remote node on another computer is reached over plain HTTP: said where the node is chosen and while it
 * is used (`plainHttpOverNetwork`). Not a live region: it comes and goes as the address is typed.
 */
function PlainHttpWarning({ host }: { host: string }) {
  return (
    <div className="notice notice-warn plain-http-warning" role="note">
      <p className="notice-head">
        <Icon name="warning" size={18} />
        <strong>{tr("app.the_connection_to_host_is_not", { host })}</strong>
      </p>
      <p>{tr("app.the_wallet_reaches_that_node_over")}</p>
    </div>
  );
}

/** A set of radio choices as a ruled list or ruled columns (the kit's `.choices`). */
function Choices({
  legend,
  stacked,
  error,
  children,
  after,
}: {
  legend: string;
  stacked?: boolean;
  error?: string;
  children: ReactNode;
  /** More of the same group, after the choices (a disclosure of further ones). */
  after?: ReactNode;
}) {
  return (
    <fieldset>
      <legend>{legend}</legend>
      <div className={stacked ? "choices choices-stacked" : "choices"}>{children}</div>
      {after}
      {error && (
        <p className="field-error" role="alert">
          <NodeGlyph kind="failed" />
          {error}
        </p>
      )}
    </fieldset>
  );
}

export function Setup({ status, onDone, onCancel }: { status: AppStatus; onDone: () => void; onCancel?: () => void }) {
  const d: Defaults = status.defaults;
  const current = status.settings;
  const [form, setForm] = useState<SetupForm>(() => initialForm(current, d));
  const [submitted, setSubmitted] = useState(false);
  const [saveError, setSaveError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [tries, setTries] = useState(0);
  const [typing, setTyping] = useState(false);
  const formRef = useRef<HTMLFormElement>(null);
  // The settings file is there and cannot be read: the form starts from the defaults.
  const unreadable = status.problem?.kind === "settings" && !current;
  const saved: SavedRemote = { remote: current?.remote, passwordSaved: status.remote_password_saved };
  const style = pathStyleOf(status.app.os);
  const errors = checkSetup(form, d, status.prune_supported, saved, style);
  const shown = submitted ? errors : {};
  const min = minPruneMib(form.network, d);
  const set = (patch: Partial<SetupForm>) => setForm(updateForm(form, patch, current?.mode === "remote" ? current.remote : undefined));

  // After a refused submit, focus the first field with an error (its message is read with it).
  useEffect(() => {
    if (tries === 0) return;
    const first = formRef.current?.querySelector<HTMLElement>('[aria-invalid="true"], fieldset:has(.field-error) input');
    first?.focus();
  }, [tries]);

  async function submit(e: FormEvent) {
    e.preventDefault();
    setSubmitted(true);
    if (hasErrors(errors)) {
      setTries((n) => n + 1);
      return;
    }
    setBusy(true);
    setSaveError(null);
    try {
      await desktop.configure(choiceFromForm(form));
      onDone();
    } catch (err) {
      setSaveError(errorText(err));
    } finally {
      setBusy(false);
    }
  }

  const walletFolder = form.watchOnly ? "watch-only" : "wallet";
  // The folders the node and the wallet will really use, under the folder as it stands in the form.
  const base = form.datadir.trim() || tr("model.folder_placeholder");
  const nodeDir = joinPath(style, base, form.network);
  const walletDir = joinPath(style, base, form.network, walletFolder);
  const usingDefault = form.datadir.trim() === d.datadir;
  /** The system's folder dialog; the root of a disk gets a folder of its own under it. */
  async function pickFolder() {
    setSaveError(null);
    try {
      const chosen = await desktop.chooseDataFolder();
      if (chosen) set({ datadir: pickedFolder(style, chosen) });
    } catch (err) {
      setSaveError(errorText(err));
    }
  }
  const developerNetwork = networks().some((n) => n.developer && n.id === form.network);
  const networkChoice = (n: NetworkOption) => (
    <label className="choice" key={n.id} aria-disabled={!n.enabled || undefined}>
      <input
        type="radio"
        name="network"
        value={n.id}
        checked={form.network === n.id}
        disabled={!n.enabled}
        onChange={() => set({ network: n.id })}
      />
      <span>
        {n.name}
        <small>{n.detail}</small>
      </span>
    </label>
  );
  // One task per plate, each with its box number in the order the plates stand.
  const plate = plateNumbers();
  return (
    <div className="setup">
      <div className="page-head">
        <h1>{current ? tr("app.settings") : tr("app.set_up_lataris")}</h1>
        <p className="lede">{tr("app.the_app_runs_a_lataris_node")}</p>
      </div>
      <div className="setup-flow">
        <form className="form setup-form" onSubmit={submit} noValidate ref={formRef}>
          {unreadable && <ErrorMessage title={tr("app.the_saved_settings_could_not_be")} detail={status.problem?.message} />}
          {unreadable && <p className="notice">{tr("app.tor_may_have_been_on", { use_tor: tr("panels.use_tor") })}</p>}
          <Panel number={plate()} className="setup-plate">
            <Choices legend={tr("app.how_the_app_runs")} stacked error={shown.mode}>
              {modes().map((m) => (
                <label className="choice" key={m.id}>
                  <input type="radio" name="mode" value={m.id} checked={form.mode === m.id} onChange={() => set({ mode: m.id })} />
                  <span>
                    {m.name}
                    <small>{m.detail}</small>
                  </span>
                </label>
              ))}
            </Choices>
          </Panel>
          <Panel number={plate()} className="setup-plate">
            {/* Main first (a new install's), then Testnet; regtest, a developer's network, under "Developer"
                (open when it is the one chosen). */}
            <Choices
              legend={tr("app.network")}
              error={shown.network}
              after={
                <details className="disclosure network-developer" open={developerNetwork || undefined}>
                  <summary>
                    {tr("app.developer")}
                    <Icon name="disclosure" size={18} />
                  </summary>
                  <p className="hint">{tr("app.networks_for_developing_and_testing_main")}</p>
                  <div className="choices">{networks().filter((n) => n.developer).map(networkChoice)}</div>
                </details>
              }
            >
              {networks().filter((n) => !n.developer).map(networkChoice)}
            </Choices>
          </Panel>
          <Panel number={plate()} className="setup-plate plate-lead">
            <div className="field data-folder" role="group" aria-labelledby="datadir-title">
              <p className="field-label" id="datadir-title">
                {tr("app.data_directory")}
              </p>
              <p className="data-folder-line" id="datadir-line">
                {rich("app.data_folder_is", { path: <Path value={base} /> })}
              </p>
              <div className="actions data-folder-actions">
                <button type="button" className="button-secondary" onClick={() => void pickFolder()} aria-describedby="datadir-line">
                  {tr("app.change_folder")}
                </button>
                {!usingDefault && (
                  <button type="button" className="button-quiet" onClick={() => set({ datadir: d.datadir })}>
                    {tr("app.use_default_folder")}
                  </button>
                )}
              </div>
              <p className="hint" id="datadir-hint">
                {form.mode === "local"
                  ? rich("app.the_node_keeps_its_data_in", { nodeDir: <Path value={nodeDir} />, walletDir: <Path value={walletDir} /> })
                  : rich("app.the_wallet_is_kept_in_folder", { walletDir: <Path value={walletDir} /> })}
              </p>
              <details className="disclosure data-folder-typed" open={typing || Boolean(shown.datadir) || undefined} onToggle={(e) => setTyping(e.currentTarget.open)}>
                <summary>
                  {tr("app.type_a_path_instead")}
                  <Icon name="disclosure" size={18} />
                </summary>
                <Field id="datadir" label={tr("app.data_directory")} error={shown.datadir}>
                  {(c) => (
                    <input
                      {...c}
                      type="text"
                      className="path-input"
                      dir="ltr"
                      spellCheck={false}
                      autoComplete="off"
                      value={form.datadir}
                      onChange={(e) => set({ datadir: e.target.value })}
                    />
                  )}
                </Field>
              </details>
            </div>
            {form.mode !== "cold" && (
              <label className="check watch-only-choice">
                <input type="checkbox" checked={form.watchOnly} onChange={(e) => set({ watchOnly: e.target.checked })} />
                <span>
                  {tr("app.watch_only_wallet")}
                  <small>{rich("app.watch_only_hint", { path: <Path value={joinPath(style, base, form.network, "watch-only")} /> })}</small>
                </span>
              </label>
            )}
          </Panel>
          {form.mode === "local" && (
            <>
              <Panel number={plate()} className="setup-plate plate-lead">
                <Field
                  id="peers"
                  label={tr("app.peers_optional")}
                  hint={
                    form.network === "regtest"
                      ? tr("app.a_regtest_node_usually_runs_alone")
                      : form.network === "main"
                        ? tr("app.the_node_finds_main_peers_on", { example: MAIN_PEER_EXAMPLE })
                        : tr("app.the_node_finds_testnet_peers_on", { LOCAL_DEVNET_PEER })
                  }
                  error={shown.peers}
                >
                  {(c) => (
                    <input
                      {...c}
                      type="text"
                      className="path-input"
                      spellCheck={false}
                      autoComplete="off"
                      placeholder={form.network === "devnet" ? LOCAL_DEVNET_PEER : ""}
                      value={form.peers}
                      onChange={(e) => set({ peers: e.target.value })}
                    />
                  )}
                </Field>
              </Panel>
              <Panel number={plate()} className="setup-plate plate-check">
                <AcceptIncoming
                  checked={form.acceptIncoming}
                  port={p2pPort(form.network)}
                  tor={form.tor}
                  onion={current?.tor?.control !== undefined}
                  onChange={(on) => set({ acceptIncoming: on })}
                />
              </Panel>
              <Panel number={plate()} className="setup-plate">
                <Choices legend={tr("app.storage")}>
                  <label className="choice">
                    <input type="radio" name="storage" checked={!form.pruned} onChange={() => set({ pruned: false })} />
                    <span>
                      {tr("app.full_node")}
                      <small>{tr("app.keeps_every_block")}</small>
                    </span>
                  </label>
                  <label className="choice" aria-disabled={status.prune_supported === false || undefined}>
                    <input
                      type="radio"
                      name="storage"
                      checked={form.pruned}
                      disabled={status.prune_supported === false}
                      onChange={() => set({ pruned: true })}
                    />
                    <span>
                      {tr("app.pruned_node")}
                      <small>
                        {status.prune_supported === false
                          ? tr("app.this_latarisd_has_no_prune_option")
                          : tr("app.deletes_old_blocks_above_a_size", { v0: num(PRUNE_KEEPS_BLOCKS), count: PRUNE_KEEPS_BLOCKS })}
                      </small>
                    </span>
                  </label>
                </Choices>
                {form.pruned && (
                  <Field
                    id="prune"
                    label={tr("app.keep_at_most_mib_of_blocks")}
                    hint={tr("app.at_least_v0_mib_on_network", { v0: num(min), network: networkName(form.network) })}
                    error={shown.prune}
                  >
                    {(c) => <input {...c} type="text" inputMode="numeric" value={form.pruneMib} onChange={(e) => set({ pruneMib: e.target.value })} />}
                  </Field>
                )}
              </Panel>
            </>
          )}
          {form.mode === "remote" && <RemoteFields form={form} set={set} shown={shown} saved={saved} numbers={[plate(), plate()]} />}
          {form.mode !== "cold" && (
            <Panel number={plate()} className="setup-plate plate-lead">
              <Field id="swap-servers" label={tr("app.swap_servers")} hint={tr("app.swap_servers_hint")} error={shown.swap}>
                {(c) => (
                  <input
                    {...c}
                    type="text"
                    className="path-input"
                    spellCheck={false}
                    autoComplete="off"
                    value={swapServersText(form, d)}
                    onChange={(e) => set({ swapEsplora: e.target.value })}
                  />
                )}
              </Field>
              <div className="actions">
                <button type="button" className="button-quiet" onClick={() => set({ swapEsplora: null })} disabled={form.swapEsplora === null}>
                  {tr("app.restore_defaults")}
                </button>
              </div>
            </Panel>
          )}
          {form.mode !== "cold" && (
            <Panel number={plate()} className="setup-plate plate-lead">
              <Field id="swap-eth-servers" label={tr("app.swap_eth_servers")} hint={tr("app.swap_eth_servers_hint")} error={shown.swapEth}>
                {(c) => (
                  <input
                    {...c}
                    type="text"
                    className="path-input"
                    spellCheck={false}
                    autoComplete="off"
                    value={swapEthServersText(form, d)}
                    onChange={(e) => set({ swapEthRpc: e.target.value })}
                  />
                )}
              </Field>
              <div className="actions">
                <button type="button" className="button-quiet" onClick={() => set({ swapEthRpc: null })} disabled={form.swapEthRpc === null}>
                  {tr("app.restore_defaults")}
                </button>
              </div>
            </Panel>
          )}
          <Panel number={plate()} className="setup-plate plate-check">
            <UseTor checked={form.tor} address={form.torAddress} remote={form.mode === "remote"} error={shown.tor} onChange={(tor) => set({ tor })} onAddress={(torAddress) => set({ torAddress })} />
          </Panel>
          {form.mode === "cold" && (
            <p className="notice mode-note">
              <Icon name="lock" size={18} />
              <span>{rich("app.cold_mode_note", { path: <Path value={joinPath(style, base, form.network, "wallet")} /> })}</span>
            </p>
          )}
          {saveError && <ErrorMessage title={tr("app.not_saved")} detail={saveError} />}
          <div className="actions form-actions">
            <button type="submit" disabled={busy} aria-busy={busy || undefined}>
              {current ? tr("app.save_and_restart") : tr("app.start")}
            </button>
            {onCancel && (
              <button type="button" className="button-quiet" onClick={onCancel}>
                {tr("app.cancel")}
              </button>
            )}
          </div>
        </form>
        <aside className="setup-aside">
          <div className="language-setting">
            <LanguageMenu />
            <p className="hint">{tr("panels.language_hint")}</p>
          </div>
          {current && <PreferencesCard status={status} />}
          <p className="hint">{rich("app.settings_saved_in", { path: <Path value={d.settings_file} /> })}</p>
        </aside>
      </div>
    </div>
  );
}

function RemoteFields({
  form,
  set,
  shown,
  saved,
  numbers,
}: {
  form: SetupForm;
  set: (p: Partial<SetupForm>) => void;
  shown: ReturnType<typeof checkSetup>;
  saved: SavedRemote;
  /** Its two plates' numbers: counted by the form, which stands them among its own. */
  numbers: [string, string];
}) {
  const keeps = keepsSavedPassword(form, saved.remote, saved.passwordSaved);
  return (
    <>
      <Panel number={numbers[0]} className="setup-plate plate-open">
        <RemoteWarning />
        <div className="plate-fields">
          <Field id="remote-host" label={tr("app.the_node_s_address")} hint={tr("app.an_ip_address_or_host_name")} error={shown.remoteHost}>
            {(c) => (
              <input {...c} type="text" className="path-input" spellCheck={false} autoComplete="off" value={form.remoteHost} onChange={(e) => set({ remoteHost: e.target.value })} />
            )}
          </Field>
          <Field
            id="remote-port"
            label={tr("app.its_rpc_port")}
            hint={form.network === "main" ? tr("app.the_node_s_rpcport_main_s") : tr("app.the_node_s_rpcport_testnet_s")}
            error={shown.remotePort}
          >
            {(c) => (
              <input {...c} type="text" inputMode="numeric" autoComplete="off" value={form.remotePort} onChange={(e) => set({ remotePort: e.target.value })} />
            )}
          </Field>
        </div>
        {plainHttpOverNetwork(form.remoteHost) && <PlainHttpWarning host={form.remoteHost.trim()} />}
      </Panel>
      <Panel number={numbers[1]} className="setup-plate">
        <Choices legend={tr("app.how_the_wallet_signs_in_to")}>
          <label className="choice">
            <input type="radio" name="remote-auth" checked={form.remoteAuth === "password"} onChange={() => set({ remoteAuth: "password" })} />
            <span>
              {tr("app.rpc_user_and_password")}
              <small>{tr("app.the_node_s_rpcuser_and_rpcpassword")}</small>
            </span>
          </label>
          <label className="choice">
            <input type="radio" name="remote-auth" checked={form.remoteAuth === "cookie"} onChange={() => set({ remoteAuth: "cookie" })} />
            <span>
              {tr("app.cookie_file")}
              <small>{tr("app.a_copy_of_the_node_s")}</small>
            </span>
          </label>
        </Choices>
        <div className="plate-fields">
          {form.remoteAuth === "cookie" ? (
            <Field id="remote-cookie" label={tr("app.cookie_file")} hint={tr("app.a_full_path_starting_with_or")} error={shown.remoteCookie}>
              {(c) => (
                <input {...c} type="text" className="path-input" spellCheck={false} autoComplete="off" value={form.remoteCookie} onChange={(e) => set({ remoteCookie: e.target.value })} />
              )}
            </Field>
          ) : (
            <>
              <Field id="remote-user" label={tr("app.rpc_user")} error={shown.remoteUser}>
                {(c) => (
                  <input {...c} type="text" spellCheck={false} autoComplete="off" value={form.remoteUser} onChange={(e) => set({ remoteUser: e.target.value })} />
                )}
              </Field>
              <Field
                id="remote-password"
                label={tr("app.rpc_password")}
                hint={keeps ? tr("app.a_password_is_saved_for_this") : tr("app.saved_in_the_settings_file_readable")}
                error={shown.remotePassword}
              >
                {(c) => (
                  <input {...c} {...secretInput} type="password" value={form.remotePassword} onChange={(e) => set({ remotePassword: e.target.value })} />
                )}
              </Field>
            </>
          )}
        </div>
      </Panel>
      <fieldset className="understood">
        <label className="check">
          <input
            type="checkbox"
            checked={form.remoteUnderstood}
            aria-invalid={shown.remoteUnderstood ? true : undefined}
            aria-describedby={shown.remoteUnderstood ? "remote-understood-error" : undefined}
            onChange={(e) => set({ remoteUnderstood: e.target.checked })}
          />
          <span>{tr("app.i_have_read_what_that_node")}</span>
        </label>
        {shown.remoteUnderstood && (
          <p className="field-error" id="remote-understood-error" role="alert">
            <NodeGlyph kind="failed" />
            {shown.remoteUnderstood}
          </p>
        )}
      </fieldset>
    </>
  );
}

function useAct() {
  const [actionError, setActionError] = useState<string | null>(null);
  const act = useCallback(async (f: () => Promise<unknown>) => {
    setActionError(null);
    try {
      await f();
      return true;
    } catch (e) {
      setActionError(errorText(e));
      return false;
    }
  }, []);
  return { actionError, act };
}

/** Where sync stands: the height reached, the target, and an estimate from the recent heights. */
function useSync(s: AppStatus) {
  const mode = s.settings?.mode ?? "local";
  const t = syncTarget(mode, s.chain, s.wallet_info);
  const [samples, setSamples] = useState<Sample[]>([]);
  const height = t?.height;
  useEffect(() => {
    if (height === undefined) {
      setSamples([]);
      return;
    }
    setSamples((prev) => addSample(prev, { atMs: Date.now(), height }));
  }, [s, height]);
  if (!t || t.target <= t.height) return null;
  return { height: t.height, target: t.target, progress: t.height / t.target, estimate: syncEstimate(samples, t.target) };
}

/** Progress as an ink bar in a recessed slot (app.css): drawn in SVG, so the window's CSP needs no inline style. */
function ProgressRule({ progress }: { progress: number }) {
  const p = Math.min(1, Math.max(0, progress));
  return (
    <div
      className="progress"
      role="progressbar"
      aria-label={tr("app.sync_progress")}
      aria-valuemin={0}
      aria-valuemax={100}
      aria-valuenow={Math.floor(p * 1000) / 10}
      aria-valuetext={percent(p)}
    >
      <svg viewBox="0 0 1000 10" preserveAspectRatio="none" aria-hidden="true" focusable="false">
        <rect className="progress-done" x="0" y="0" width={Math.round(p * 1000)} height="10" />
      </svg>
    </div>
  );
}

/** The sync ledger: what is left, the recent rate and the time it may take. */
function syncRows(sync: ReturnType<typeof useSync>): LedgerRow[] {
  if (!sync) return [];
  const e = sync.estimate;
  return [
    { label: tr("app.blocks_to_go"), value: <Digits value={sync.target - sync.height} /> },
    {
      label: tr("app.recent_rate"),
      value: e ? blocksPerMinute(Math.round(e.perMinute)) : "—",
    },
    {
      label: tr("app.time_left"),
      value: e ? <span className="nowrap">{durationRange(e.lowSecs, e.highSecs)}</span> : "—",
      sub: e ? undefined : tr("app.an_estimate_of_the_time_left"),
    },
  ];
}

function BackupReminder({ status }: { status: AppStatus }) {
  const [hidden, setHidden] = useState(false);
  const { actionError, act } = useAct();
  const text = backupReminder(status.backup, status.backup_reminder_dismissed_at, Date.now() / 1000);
  if (!text || hidden) return null;
  return (
    <section className="notice notice-warn backup-reminder" aria-labelledby="backup-title">
      <p className="notice-head">
        <Icon name="warning" size={18} />
        <strong id="backup-title">{tr("app.check_your_recovery_words")}</strong>
      </p>
      <p>{sentences(text, tr("app.if_your_paper_copy_is_wrong"))}</p>
      <div className="actions">
        <button type="button" className="button-secondary" onClick={() => act(() => desktop.openWallet())} disabled={status.phase !== "running"}>
          {tr("app.open_the_wallet")}
        </button>
        <button
          type="button"
          className="button-quiet"
          onClick={async () => {
            if (await act(desktop.dismissBackupReminder)) setHidden(true);
          }}
        >
          {tr("app.remind_me_in_a_week")}
        </button>
      </div>
      {actionError && <ErrorMessage title={tr("app.that_did_not_work")} detail={actionError} />}
    </section>
  );
}

/** While the programs are down, Restart is the view's one key tag; otherwise a plate. */
function restartClass(s: AppStatus): string | undefined {
  return s.phase === "failed" || s.phase === "stopped" ? undefined : "button-secondary";
}

/** A problem on its own plate with a danger edge: the program's message, what to do, Restart, its last lines. */
function Problem({ status: s }: { status: AppStatus }) {
  const { actionError, act } = useAct();
  if (!s.problem) return null;
  return (
    <section className="problem" aria-labelledby="problem-title">
      <div className="error" role="alert">
        <p className="error-title" id="problem-title">
          <NodeGlyph kind="failed" />
          {problemTitle(s.problem.kind, s.problem.message)}
        </p>
        <p className="error-detail">{advice(s.problem.kind)}</p>
      </div>
      {!problemIsSettings(s.problem.kind) && s.settings && (
        <div className="actions">
          <button type="button" className={restartClass(s)} onClick={() => act(desktop.restart)} disabled={s.phase === "starting" || s.phase === "stopping"}>
            {tr("app.restart")}
          </button>
        </div>
      )}
      {s.problem.log_tail.length > 0 && (
        <pre className="log log-tail" dir="ltr" tabIndex={0} role="region" aria-label={tr("app.last_lines_of_the_program")}>
          {s.problem.log_tail.join("\n")}
        </pre>
      )}
      {actionError && <ErrorMessage title={tr("app.that_did_not_work")} detail={actionError} />}
    </section>
  );
}

export function Dashboard({ status }: { status: AppStatus }) {
  const { actionError, act } = useAct();
  const s = status;
  const mode = s.settings?.mode ?? "local";
  const busy = s.phase === "starting" || s.phase === "stopping";
  const watchOnly = s.settings?.watch_only ?? false;
  const canOpen = s.phase === "running" && !(watchOnly && watchOnlyWallet(s.wallet_info) !== "watchonly");
  // A problem offers its own Restart beside its cause; the ledger's would be the same action twice.
  const problemRestarts = !!s.problem && !problemIsSettings(s.problem.kind) && !!s.settings;

  // Restart and Quit belong with what they act on: at the foot of the programs' plate (Settings is on the rail).
  const programActions = (
    <div className="actions program-actions">
      {!problemRestarts && (
        <button type="button" className={restartClass(s)} onClick={() => act(desktop.restart)} disabled={busy || !s.settings}>
          {tr("app.restart")}
        </button>
      )}
      <button type="button" className="button-quiet" onClick={() => act(desktop.quit)}>
        {tr("app.quit")}
      </button>
    </div>
  );

  return (
    <div className="dash">
      <div className="page-head">
        <h1>{mode === "cold" ? tr("app.offline_signer") : mode === "remote" ? tr("app.wallet_remote_node") : tr("app.node_and_wallet")}</h1>
        <p className="lede" role="status" aria-busy={busy || undefined}>
          {s.step}
        </p>
      </div>
      <Problem status={s} />
      <UpdateBanner update={s.update} />
      <LinkNotice problem={s.link_problem} />
      <TorNotice tor={s.tor} remote={mode === "remote"} />
      {mode !== "cold" && <BackupReminder status={s} />}
      {/* From 1024 px two columns: the height on its name plate with the one key tag, the mode's own work
          and the log on the left; the sync ledger and the programs' plate on the right. Narrower, one
          column in the order: height, sync, the mode's work, programs, log (app.css). */}
      <div className="dash-grid">
        <div className="dash-main">
          {mode !== "cold" && (
            <div className="dash-height">
              <HeightFigure status={s} />
              <div className="actions primary-action">
                <button type="button" onClick={() => act(() => desktop.openWallet())} disabled={!canOpen}>
                  {s.wallet_window ? tr("app.show_the_wallet") : tr("app.open_the_wallet")}
                </button>
                {s.wallet_window && (
                  <button type="button" className="button-quiet" onClick={() => act(() => desktop.openWallet(true))} disabled={s.phase !== "running"}>
                    {tr("app.sign_the_wallet_in_again")}
                  </button>
                )}
              </div>
              {actionError && <ErrorMessage title={tr("app.that_did_not_work")} detail={actionError} />}
            </div>
          )}
          <div className="dash-work">
            {mode === "remote" && <RemoteWarningLine status={s} />}
            {mode === "remote" && s.settings?.remote && plainHttpOverNetwork(s.settings.remote.host) && (
              <PlainHttpWarning host={s.settings.remote.host} />
            )}
            {watchOnly && mode !== "cold" && <WatchOnlyCard status={s} />}
            {mode === "cold" && <ColdSigner status={s} />}
            {mode === "cold" && actionError && <ErrorMessage title={tr("app.that_did_not_work")} detail={actionError} />}
            {mode !== "cold" && !watchOnly && <PaymentsCard status={s} />}
            {s.mining.offered && <MiningCard status={s} />}
          </div>
          <div className="dash-log">
            <LogView />
          </div>
        </div>
        <div className="dash-side">
          {mode !== "cold" && <SyncLedger status={s} />}
          <div className="dash-programs">
            {mode === "local" && <NodeLedger status={s} actions={programActions} />}
            {mode === "remote" && <RemoteLedger status={s} actions={programActions} />}
            {mode === "cold" && <SignerLedger status={s} actions={programActions} />}
          </div>
          {mode === "local" && <div className="dash-peers">{<PeersCard peers={s.peers} />}</div>}
        </div>
      </div>
    </div>
  );
}

/** The sync state as a status word: the app's own node, or (remote) the wallet reading another node. */
function syncWord(s: AppStatus, syncing: boolean): { label: string; tone: Tone } {
  if (s.settings?.mode !== "remote") return syncState(s.chain, s.settings, s.node.running);
  const w = s.wallet_info;
  if (w?.sync_error) return { label: tr("app.cannot_sync_with_the_node", { error: w.sync_error }), tone: "danger" };
  if (syncing) return { label: tr("app.the_wallet_is_reading_blocks_from"), tone: "info" };
  if (w?.synced_height != null) return { label: tr("app.up_to_date_with_the_node"), tone: "ok" };
  return { label: tr("app.waiting_for_the_wallet_service"), tone: "muted" };
}

/**
 * The view's key figure: the height reached, engraved on its name plate, with its sync state on the
 * plate's foot and, while it syncs, the progress bar in its slot under the plate. With no height yet
 * the plate carries "—", and the state says why.
 */
function HeightFigure({ status: s }: { status: AppStatus }) {
  const sync = useSync(s);
  const remote = s.settings?.mode === "remote";
  const state = syncWord(s, sync !== null);
  const height = remote ? s.wallet_info?.synced_height : s.chain?.blocks;
  return (
    <>
      <NamePlate
        id="height"
        label={remote ? tr("app.wallet_has_read") : tr("app.blocks")}
        value={height != null ? <Digits value={height} /> : <span className="figure-none">—</span>}
        source={
          <Status kind={kindOf(state.tone)} tone={state.tone}>
            {state.label}
          </Status>
        }
      />
      {sync && (
        <div className="sync-progress">
          <ProgressRule progress={sync.progress} />
          <p className="hint">{tr("app.of_the_blocks_known_so_far", { percent: percent(sync.progress) })}</p>
        </div>
      )}
    </>
  );
}

/** The sync figures, on the wall beside the name plate: an engraved label over its ledger. */
function SideSection({ id, title, children }: { id: string; title: string; children: ReactNode }) {
  return (
    <section className="side-section" aria-labelledby={id}>
      <h2 className="context-label" id={id}>
        {title}
      </h2>
      {children}
    </section>
  );
}

/** What the app runs, on a raised plate: its ledger, any note, then Restart and Quit at its foot. */
function ProgramsPlate({ id, title, note, actions, children }: { id: string; title: string; note?: ReactNode; actions: ReactNode; children: ReactNode }) {
  return (
    <Card title={title} id={id}>
      {children}
      {note}
      {actions}
    </Card>
  );
}

/** A program's state as an engraved status plate: "Running" (filled lamp) or "Not running" (ring). */
function ProgramState({ running }: { running: boolean }) {
  return running ? <Badge tone="ok">{tr("model.running")}</Badge> : <Badge tone="muted">{tr("app.not_running")}</Badge>;
}

function SyncLedger({ status: s }: { status: AppStatus }) {
  const sync = useSync(s);
  const w = s.wallet_info;
  const rows: LedgerRow[] =
    s.settings?.mode === "remote"
      ? [{ label: tr("app.node_s_height_as_it_says"), value: w?.node_height != null ? <Digits value={w.node_height} /> : "—" }]
      : [
          { label: tr("app.best_header"), value: s.chain ? <Digits value={s.chain.headers} /> : "—" },
          { label: tr("app.peers"), value: s.chain ? <Digits value={s.chain.peers} /> : "—" },
        ];
  return (
    <SideSection id="sync-title" title={tr("app.sync")}>
      <Ledger rows={[...rows, ...syncRows(sync)]} />
      {sync?.estimate && <p className="hint side-hint">{tr("app.the_rate_changes_with")}</p>}
      {s.wallet_window && <p className="hint side-hint">{tr("app.if_the_wallet_window_asks_you")}</p>}
    </SideSection>
  );
}

/** A program the app runs: its state on a status plate, and while it runs its process id and where it
 * answers on the line under it. */
const programRow = (label: string, running: boolean, pid: number | null, address: string): LedgerRow => ({
  label,
  value: <ProgramState running={running} />,
  sub: running ? (
    <>
      {tr("app.pid_v0", { pid: pid ?? "—" })} · {address}
    </>
  ) : undefined,
});

function NodeLedger({ status: s, actions }: { status: AppStatus; actions: ReactNode }) {
  const pruned = (s.settings?.prune_mib ?? 0) > 0;
  return (
    <ProgramsPlate id="node-title" title={tr("app.node")} actions={actions} note={s.health_note && <p className="hint side-hint">{s.health_note}</p>}>
      <Ledger
        rows={[
          programRow(tr("app.node_program"), s.node.running, s.node.pid, `RPC 127.0.0.1:${s.node.port}`),
          programRow(tr("app.wallet_service"), s.wallet.running, s.wallet.pid, `127.0.0.1:${s.wallet.port}`),
          { label: tr("app.network"), value: s.settings ? networkName(s.settings.network) : "—" },
          {
            label: tr("app.storage"),
            value: pruned ? tr("app.pruned_to_v0_mib", { v0: num(s.settings?.prune_mib ?? 0) }) : tr("app.full_node"),
          },
          { label: tr("app.data_directory"), value: <Path value={s.settings?.datadir ?? "—"} /> },
          { label: tr("app.added_peers"), value: s.settings?.peers?.length ? s.settings.peers.join(", ") : tr("app.none") },
          ...torRows(s.tor),
        ]}
      />
    </ProgramsPlate>
  );
}

/** What a remote node learns, said once on the status screen; the whole list behind a disclosure. */
function RemoteWarningLine({ status: s }: { status: AppStatus }) {
  const r = s.settings?.remote;
  return (
    <div className="notice notice-warn remote-warning">
      <p className="notice-head">
        <Icon name="warning" size={18} />
        <span>{rich("app.learns_this_wallet_s_addresses_and", { node: <code>{r ? `${r.host}:${r.rpc_port}` : "—"}</code> })}</span>
      </p>
      <details className="disclosure">
        <summary>
          {tr("app.what_this_means")}
          <Icon name="disclosure" size={18} />
        </summary>
        <ul>
          {remoteWarning().map((x) => (
            <li key={x}>{x}</li>
          ))}
        </ul>
      </details>
    </div>
  );
}

function RemoteLedger({ status: s, actions }: { status: AppStatus; actions: ReactNode }) {
  const r = s.settings?.remote;
  return (
    <ProgramsPlate id="remote-title" title={tr("app.remote_node")} actions={actions} note={s.health_note && <p className="hint side-hint">{s.health_note}</p>}>
      <Ledger
        rows={[
          programRow(tr("app.wallet_service"), s.wallet.running, s.wallet.pid, `127.0.0.1:${s.wallet.port}`),
          {
            label: tr("app.node"),
            value: r ? <code className="path">{`http://${r.host.includes(":") ? `[${r.host}]` : r.host}:${r.rpc_port}/`}</code> : "—",
          },
          {
            label: tr("app.signs_in_with"),
            value: r?.cookie_file ? (
              rich("app.cookie_file_2", { path: <Path value={r.cookie_file} /> })
            ) : (
              tr("app.rpc_user_v0_v1", { v0: r?.rpc_user ?? "—", v1: s.remote_password_saved ? tr("app.password_saved") : tr("app.no_password_saved") })
            ),
          },
          { label: tr("app.network"), value: s.settings ? networkName(s.settings.network) : "—" },
          { label: tr("app.data_directory"), value: <Path value={s.settings?.datadir ?? "—"} /> },
          { label: tr("app.node_program"), value: tr("app.not_run_in_this_mode") },
          ...torRows(s.tor),
        ]}
      />
    </ProgramsPlate>
  );
}

function SignerLedger({ status: s, actions }: { status: AppStatus; actions: ReactNode }) {
  const net = s.settings?.network ?? "devnet";
  const walletDir = s.settings ? joinPath(pathStyleOf(s.app.os), s.settings.datadir, net, "wallet") : "";
  return (
    <ProgramsPlate id="signer-title" title={tr("app.this_computer")} actions={actions} note={<p className="hint side-hint">{tr("app.the_app_opens_no_connection_in")}</p>}>
      <Ledger
        rows={[
          { label: tr("app.network"), value: networkName(net) },
          { label: tr("app.wallet"), value: <Path value={walletDir || "—"} /> },
          { label: tr("app.signs_with"), value: <Path value={s.cli ?? "—"} /> },
          { label: tr("app.listens_on"), value: tr("app.listens_on_nothing") },
        ]}
      />
    </ProgramsPlate>
  );
}

/** A file input drawn as a secondary button with its label above, in the kit's field style. */
function FilePick({ id, label, accept, disabled, onChange }: { id: string; label: string; accept: string; disabled?: boolean; onChange: (e: ChangeEvent<HTMLInputElement>) => void }) {
  return (
    <div className="field file-pick">
      <label htmlFor={id}>{label}</label>
      <input id={id} type="file" accept={accept} onChange={onChange} disabled={disabled} />
    </div>
  );
}

function WatchOnlyCard({ status: s }: { status: AppStatus }) {
  const { actionError, act } = useAct();
  const [bundle, setBundle] = useState<{ name: string; text: string } | null>(null);
  const [birth, setBirth] = useState("");
  const [done, setDone] = useState<string | null>(null);
  const wallet = watchOnlyWallet(s.wallet_info);
  const loaded = wallet !== "none";
  const running = s.phase === "running";
  const birthOk = birth.trim() === "" || /^\d+$/.test(birth.trim());

  async function pick(e: ChangeEvent<HTMLInputElement>) {
    setDone(null);
    await act(async () => {
      const file = await readFile(e);
      if (file) setBundle(file);
    });
  }

  async function submit() {
    if (!bundle) return;
    const ok = await act(() =>
      loaded ? desktop.importWatchKeys(bundle.text) : desktop.createWatchOnly(bundle.text, birth.trim() ? Number(birth.trim()) : null),
    );
    if (ok) {
      setDone(loaded ? tr("app.the_keys_were_added") : tr("app.the_watch_only_wallet_was_created"));
      setBundle(null);
      if (!loaded) void desktop.openWallet().catch(() => {});
    }
  }

  const form = (
    <div className="form">
      <FilePick
        id="watch-bundle"
        label={loaded ? tr("app.bundle_with_more_keys") : tr("app.watch_key_bundle")}
        accept=".json,application/json,.txt,text/plain"
        onChange={pick}
        disabled={!running}
      />
      {bundle && bundle.name && (
        <p className="hint">{rich("app.chosen", { name: <code>{bundle.name}</code> })}</p>
      )}
      {PHONE_SIGNER_OFFERED && (
        <Field id="watch-frames" label={tr("app.or_paste_the_phone_s_frames")} hint={tr("app.watch_only_from_a_phone")}>
          {(c) => (
            <textarea
              {...c}
              rows={4}
              spellCheck={false}
              disabled={!running}
              value={bundle && !bundle.name ? bundle.text : ""}
              onChange={(e) => {
                setDone(null);
                setBundle(e.target.value.trim() ? { name: "", text: e.target.value } : null);
              }}
            />
          )}
        </Field>
      )}
      {!loaded && (
        <Field id="birth" label={tr("app.birth_height_optional")} hint={tr("app.the_first_block_that_can_hold")} error={birthOk ? undefined : tr("app.a_whole_number")}>
          {(c) => <input {...c} type="text" inputMode="numeric" value={birth} onChange={(e) => setBirth(e.target.value)} />}
        </Field>
      )}
      <div className="actions">
        {/* With no watch-only wallet yet, "Open the wallet" cannot be used: creating it is the view's one key tag. */}
        <button type="button" className={loaded ? "button-secondary" : undefined} onClick={submit} disabled={!bundle || !running || !birthOk}>
          {loaded ? tr("app.add_the_keys") : tr("app.create_the_watch_only_wallet")}
        </button>
      </div>
    </div>
  );

  return (
    <Card title={tr("app.watch_only_wallet")} id="watch-title">
      <div className="work-body">
        {wallet === "other" ? (
          <ErrorMessage title={tr("app.not_a_watch_only_wallet")} detail={tr("app.not_a_watch_only_wallet_detail", { kind: s.wallet_info?.kind ?? "?" })} />
        ) : (
          <>
            <p className="mode-note">
              <Icon name="lock" size={18} />
              <span>
                <strong>{tr("app.this_wallet_cannot_spend")}</strong>
                {tr("app.it_holds_public_keys_only_it")}
              </span>
            </p>
            {loaded ? (
              <>
                <p className="hint">{rich("app.to_watch_more_addresses_choose_a", { command: <code>{"ltr-wallet-cli export-watch --start <keypool>"}</code> })}</p>
                {form}
              </>
            ) : (
              <EmptyState>
                {rich("app.there_is_no_watch_only_wallet", { command: <code>{"ltr-wallet-cli export-watch"}</code> })}
              </EmptyState>
            )}
            {!loaded && form}
          </>
        )}
        {done && <p role="status">{done}</p>}
        {actionError && <ErrorMessage title={tr("app.that_did_not_work")} detail={actionError} />}
      </div>
    </Card>
  );
}

function shellQuote(p: string): string {
  return `'${p.replaceAll("'", "'\\''")}'`;
}

export function ColdSigner({ status: s }: { status: AppStatus }) {
  const { actionError, act } = useAct();
  const [text, setText] = useState("");
  const [imported, setImported] = useState<Imported | null>(null);
  const [password, setPassword] = useState("");
  const [signed, setSigned] = useState<Signed | null>(null);
  const [frames, setFrames] = useState<string[] | null>(null);
  const [savedPath, setSavedPath] = useState<string | null>(null);
  const [copied, setCopied] = useState(false);
  const [busy, setBusy] = useState(false);
  const ready = s.phase === "offline";
  const net = s.settings?.network ?? "devnet";
  const walletDir = s.settings ? joinPath(pathStyleOf(s.app.os), s.settings.datadir, net, "wallet") : "";

  function reset() {
    setImported(null);
    setSigned(null);
    setFrames(null);
    setSavedPath(null);
    setCopied(false);
  }

  async function run(f: () => Promise<void>) {
    setBusy(true);
    await act(f);
    setBusy(false);
  }

  const problems = imported ? reviewProblems(imported.review) : [];

  return (
    <>
      {ready && !s.cold_wallet && (
        <Card title={tr("app.wallet")} id="no-wallet-title">
          <div className="work-body">
            <EmptyState>{tr("app.there_is_no_wallet_here_yet")}</EmptyState>
            <pre className="command" dir="ltr">
              {`${shellQuote(s.cli ?? "ltr-wallet-cli")} --network ${net} --walletdir ${shellQuote(walletDir)} create`}
            </pre>
            <p className="hint">
              {rich("app.restore_hint", {
                restore: <code>{"restore"}</code>,
                create: <code>{"create"}</code>,
                export: <code>{"export-watch > bundle.json"}</code>,
              })}
            </p>
          </div>
        </Card>
      )}
      {/* The signer's four steps, each on its plate with its box number. The step at hand carries the
          view's one key tag: Review until the PSLT is read in, then Sign, then Copy. */}
      {ready && s.cold_wallet && (
        <Card title={tr("app.1_bring_the_pslt")} number="01" id="step-bring">
          <div className="step">
            <p className="step-note">{tr("app.paste_the_pslt_base64_or_the")}</p>
            <div className="form">
              <FilePick
                id="pslt-file"
                label={tr("app.pslt_or_frames_file")}
                accept=".pslt,.txt,text/plain"
                onChange={async (e) => {
                  await act(async () => {
                    const file = await readFile(e);
                    if (file) {
                      setText(file.text);
                      reset();
                    }
                  });
                }}
              />
              <Field id="pslt-text" label={tr("app.pslt_or_frames")}>
                {(c) => (
                  <textarea
                    {...c}
                    rows={5}
                    spellCheck={false}
                    value={text}
                    onChange={(e) => {
                      setText(e.target.value);
                      reset();
                    }}
                  />
                )}
              </Field>
              <div className="actions">
                <button
                  type="button"
                  className={imported ? "button-secondary" : undefined}
                  disabled={busy || !text.trim()}
                  aria-busy={busy || undefined}
                  onClick={() =>
                    run(async () => {
                      reset();
                      setImported(await desktop.coldImport(text));
                    })
                  }
                >
                  {tr("app.review")}
                </button>
              </div>
            </div>
          </div>
        </Card>
      )}
      {imported && <Review imported={imported} problems={problems} />}
      {imported && !signed && (
        <Card title={tr("app.3_sign")} number="03" id="step-sign">
          {problems.length > 0 ? (
            <p>{tr("app.the_signer_found_the_problems_above")}</p>
          ) : (
            <div className="step">
              <p className="step-note">{tr("app.ltr_wallet_cli_reviews_the_pslt")}</p>
              <form
                className="form"
                onSubmit={(e) => {
                  e.preventDefault();
                  void run(async () => {
                    const out = await desktop.coldSign(imported.pslt, password);
                    setPassword("");
                    setSigned(out);
                  });
                }}
              >
                <Field id="cold-password" label={tr("app.wallet_password")} hint={tr("app.given_to_ltr_wallet_cli_in")}>
                  {(c) => <input {...c} {...secretInput} type="password" value={password} onChange={(e) => setPassword(e.target.value)} />}
                </Field>
                <div className="actions">
                  <button type="submit" disabled={busy || !password} aria-busy={busy || undefined}>
                    {tr("app.sign")}
                  </button>
                </div>
              </form>
            </div>
          )}
        </Card>
      )}
      {signed && (
        <Card title={tr("app.4_take_it_to_the_online")} number="04" id="step-take">
          <div className="form">
            <p role="status">{signed.note}</p>
            <Field id="signed-pslt" label={tr("app.signed_pslt")}>
              {(c) => <textarea {...c} rows={5} readOnly spellCheck={false} value={signed.pslt} />}
            </Field>
            <div className="actions">
              <button
                type="button"
                onClick={() =>
                  act(async () => {
                    await navigator.clipboard.writeText(signed.pslt);
                    setCopied(true);
                  })
                }
              >
                <Icon name={copied ? "check" : "copy"} size={18} />
                {copied ? tr("app.copied") : tr("app.copy")}
              </button>
              <button type="button" className="button-quiet" disabled={busy} onClick={() => run(async () => setSavedPath(await desktop.coldSave(signed.pslt)))}>
                {tr("app.save_to_a_file")}
              </button>
              <button type="button" className="button-quiet" disabled={busy} onClick={() => run(async () => setFrames(await desktop.coldFrames(signed.pslt)))}>
                {tr("app.show_as_an_animated_qr_code")}
              </button>
            </div>
            {savedPath && (
              <p role="status">{rich("app.saved_as", { path: <Path value={savedPath} /> })}</p>
            )}
          </div>
          {frames && <AnimatedQr frames={frames} label={tr("app.signed_pslt")} />}
        </Card>
      )}
      {actionError && <ErrorMessage title={tr("app.that_did_not_work")} detail={actionError} />}
    </>
  );
}

/** An amount of the signer's review, from the exact units the CLI gives beside each amount
 * (`<key>_units`), through the kit: all 8 decimals, grouped, so the values align. */
function reviewAmount(units: number | undefined): ReactNode {
  return units !== undefined && Number.isSafeInteger(units) ? <Amount units={units} mode="ledger" /> : "—";
}

export function Review({ imported, problems }: { imported: Imported; problems: string[] }) {
  const r = imported.review;
  const caption = tr("app.outputs");
  return (
    <Card title={tr("app.2_review_as_this_wallet_judges")} number="02" id="step-review">
      <p className="hint review-note">{tr("app.each_output_is_judged_by_this")}</p>
      {problems.length > 0 && (
        <div className="error" role="alert">
          <p className="error-title">
            <NodeGlyph kind="failed" />
            {tr("app.do_not_sign")}
          </p>
          <ul>
            {problems.map((p) => (
              <li key={p}>{p}</li>
            ))}
          </ul>
        </div>
      )}
      <div className="review-head">
        <div>
          <Ledger
            rows={[
              { label: tr("app.transaction"), value: <Hash value={r.txid} full /> },
              { label: tr("app.leaves_this_wallet"), value: reviewAmount(r.sent_units) },
              { label: tr("app.fee"), value: reviewAmount(r.fee_units) },
              { label: tr("app.fee_rate_units_vb"), value: r.fee_rate !== undefined ? num(r.fee_rate) : "—" },
              {
                label: tr("app.already_signed"),
                value: r.complete ? tr("app.complete") : tr("app.inputs_signed", { signed: r.inputs.filter((i) => i.signed).length, count: r.inputs.length }),
              },
            ]}
          />
        </div>
      </div>
      <TableWrap caption={caption} moreLabel={tr("app.more_columns")}>
        <table className="table review">
          <caption>{caption}</caption>
          <thead>
            <tr>
              <th scope="col">{tr("app.address")}</th>
              <th scope="col" className="num">
                {tr("app.amount")}
              </th>
              <th scope="col">{tr("app.this_wallet_s_judgement")}</th>
            </tr>
          </thead>
          <tbody>
            {r.outputs.map((o, i) => {
              const v = outputVerdict(o);
              return (
                <tr key={i}>
                  <td className="review-address" data-label={tr("app.address")}>{o.address ? <Hash value={o.address} full group={4} /> : tr("app.not_an_address")}</td>
                  <td className="num" data-label={tr("app.amount")}>
                    {reviewAmount(o.amount_units)}
                  </td>
                  <td data-label={tr("app.this_wallet_s_judgement")}>
                    <Status kind={kindOf(v.tone)} tone={v.tone}>
                      {v.label}
                    </Status>
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>
      </TableWrap>
    </Card>
  );
}

function LogView() {
  const [lines, setLines] = useState<LogLine[]>([]);
  // The log files on disk hold the earlier runs; this run's lines follow them.
  const [earlier, setEarlier] = useState<LogLine[]>([]);
  const [filter, setFilter] = useState<LogFilter>("all");
  const [follow, setFollow] = useState(true);
  const box = useRef<HTMLPreElement>(null);
  const last = useRef(0);
  const names = sourceNames();

  useEffect(() => {
    let live = true;
    desktop.logHistory(HISTORY_LINES).then(
      (h) => live && setEarlier(h),
      () => {},
    );
    return () => {
      live = false;
    };
  }, []);

  useEffect(() => {
    let live = true;
    const run = () =>
      desktop.logs(last.current).then(
        (incoming) => {
          if (!live || incoming.length === 0) return;
          last.current = incoming.at(-1)?.seq ?? last.current;
          setLines((l) => appendLogs(l, incoming, LOG_LINES));
        },
        () => {},
      );
    void run();
    const t = window.setInterval(run, 1_000);
    return () => {
      live = false;
      window.clearInterval(t);
    };
  }, []);

  const shown = filter === "all" ? lines : lines.filter((l) => l.source === filter);
  const shownEarlier = filter === "all" ? earlier : earlier.filter((l) => l.source === filter);
  useEffect(() => {
    if (follow && box.current) box.current.scrollTop = box.current.scrollHeight;
  }, [shown.length, follow]);

  // The log is data, not a task: on the wall under its heading, in a recessed sheet, in Martian Mono.
  return (
    <section className="log-block" aria-labelledby="log-title">
      <div className="block-head">
        <h2 id="log-title">{tr("app.log")}</h2>
        <div className="block-actions">
          <label className="log-filter">
            {tr("app.show")}
            <select value={filter} onChange={(e) => setFilter(e.target.value as LogFilter)}>
              <option value="all">{tr("app.everything")}</option>
              <option value="node">{tr("app.latarisd")}</option>
              <option value="wallet">{tr("app.ltr_walletd")}</option>
              <option value="miner">{tr("panels.log_miner")}</option>
              <option value="app">{tr("app.the_app")}</option>
            </select>
          </label>
          <label className="check log-follow">
            <input type="checkbox" checked={follow} onChange={(e) => setFollow(e.target.checked)} />
            <span>{tr("app.follow")}</span>
          </label>
        </div>
      </div>
      <pre className="log" dir="ltr" ref={box} tabIndex={0} role="log" aria-label={tr("app.log_of_the_node_the_wallet")}>
        {shown.length === 0 && shownEarlier.length === 0 && tr("app.nothing_yet")}
        {shownEarlier.length > 0 && <span className="log-divider">{tr("panels.log_earlier")}{"\n"}</span>}
        {shownEarlier.map((l, i) => (
          <span key={`h${i}`} className={`log-line log-${l.source}`}>
            <span className="log-source">{names[l.source]}</span>
            <span className="log-text">{l.text}</span>
            {"\n"}
          </span>
        ))}
        {shownEarlier.length > 0 && <span className="log-divider">{tr("panels.log_this_run")}{"\n"}</span>}
        {shown.map((l) => (
          <span key={l.seq} className={`log-line log-${l.source}`}>
            <span className="log-source">{names[l.source]}</span>
            <span className="log-text">{l.text}</span>
            {"\n"}
          </span>
        ))}
      </pre>
    </section>
  );
}
