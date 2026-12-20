// Settings' network section (Android app only; src/network.ts): main for a new install, Testnet to try Lataris with
// coins that have no value; and, read-only, the light client's connection (its nodes, its scan mode, and whether a
// seed node that proved its identity backs the chain). Outside the app both render nothing.
import { Ledger, Status, useAnnounce, VisuallyHidden } from "@ltr/ui-kit";
import { useQuery } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { t } from "../i18n/t";
import {
  answerText,
  choiceDetail,
  choiceName,
  type Connection,
  type NetworkId,
  networkBridge,
  inAndroidApp,
  offersSwitch,
  scanText,
  stateDetail,
} from "../network";
import { Section } from "./common";

/** The query of the app's network. */
export const NETWORK_QUERY = ["network"] as const;
/** The query of the light client's connection. */
export const CONNECTION_QUERY = ["network", "connection"] as const;
/** How often the connection is asked again while a page shows it. */
const CONNECTION_REFRESH_MS = 10_000;
/** An answer older than this is not gone by (the light client may take up to 30 s to answer an ask). */
const CONNECTION_MAX_AGE_MS = 20_000;
/** How often a page that uses the answer looks at its age again, with nothing else changing. */
const CONNECTION_AGE_CHECK_MS = 5_000;

/**
 * The app's light client connection: `null` outside the Android app (the desktop app and the browser wallet, whose
 * node is the user's own or the wallet service), `undefined` in the app while there is no answer to go by: none yet,
 * no call to ask (it must not read as verified), the last one failed or is being retried, or the answer is older
 * than 20 s (an earlier answer is not kept: it fails closed).
 */
export function useConnection(): Connection | null | undefined {
  const bridge = networkBridge();
  const ask = bridge?.connection?.bind(bridge) ?? null;
  const app = inAndroidApp();
  const query = useQuery({
    queryKey: CONNECTION_QUERY,
    queryFn: async () => (ask === null ? null : await ask()),
    enabled: ask !== null,
    refetchInterval: CONNECTION_REFRESH_MS,
    // A failed ask reads as no answer at once; the next one comes with the interval.
    retry: false,
  });
  // The answer's age is looked at again every few seconds, so an ask that hangs cannot keep an old answer shown.
  const [, setNow] = useState(0);
  useEffect(() => {
    if (!app) return undefined;
    const timer = setInterval(() => setNow((n) => n + 1), CONNECTION_AGE_CHECK_MS);
    return () => clearInterval(timer);
  }, [app]);
  if (!app) return null;
  if (ask === null || query.isError || query.failureCount > 0) return undefined;
  if (query.data == null || Date.now() - query.dataUpdatedAt > CONNECTION_MAX_AGE_MS) return undefined;
  return query.data;
}

/**
 * Read-only: the nodes the light client is connected to (each with its network group and whether it proved its
 * identity), how it decides which blocks concern the wallet, and whether a seed node that proved its identity
 * backs the chain. When none does, received payments are shown as not yet verified; sending works either way.
 */
export function NetworkConnection() {
  const c = useConnection();
  if (c == null) return null;
  const verified = c.state === "verified";
  if (c.state === "not_running") {
    return (
      <Section id="connection" title={t("network.connection")}>
        <div className="stack">
          <Ledger rows={[{ label: t("network.state"), value: <Status kind="pending">{t("network.not_running")}</Status> }]} />
          <p className="hint">{stateDetail(c)}</p>
        </div>
      </Section>
    );
  }
  return (
    <Section id="connection" title={t("network.connection")}>
      <div className="stack">
        <Ledger
          rows={[
            {
              label: t("network.state"),
              value: <Status kind={verified ? "done" : "pending"}>{verified ? t("network.verified") : t("network.unverified")}</Status>,
            },
            { label: t("network.scan_mode"), value: scanText(c.scan) },
          ]}
        />
        {verified ? <p className="hint">{stateDetail(c)}</p> : <p className="notice notice-warn">{stateDetail(c)}</p>}
        <h3 className="context-label">{t("network.nodes")}</h3>
        {c.peers.length === 0 ? (
          <p className="hint">{t("network.no_nodes")}</p>
        ) : (
          <Ledger
            rows={c.peers.map((p) => ({
              key: p.address,
              label: p.address,
              value: (
                <Status kind={p.authenticated ? "done" : "pending"}>
                  {p.authenticated ? t("network.node_authenticated") : t("network.node_unauthenticated")}
                </Status>
              ),
              sub: t("network.node_group", { group: p.group }),
            }))}
          />
        )}
      </div>
    </Section>
  );
}

/** What a call that threw (the app, not the wallet service) is told as. */
const thrown = (e: unknown) => t("network.failed", { detail: e instanceof Error ? e.message : String(e) });

/**
 * The two networks as choices, the one the app is on checked. Choosing the other and pressing the button switches:
 * the app restarts its wallet service on that network (a moment), and the page reloads into its session.
 */
export function NetworkSettings() {
  const bridge = networkBridge();
  const announce = useAnnounce();
  const query = useQuery({
    queryKey: NETWORK_QUERY,
    queryFn: async () => (bridge === null ? null : await bridge.status()),
    enabled: bridge !== null,
  });
  const [picked, setPicked] = useState<NetworkId | null>(null);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<string | null>(null);
  const status = query.data;
  if (bridge === null || !offersSwitch(status)) return null;
  const now = status.network as NetworkId;
  const chosen = picked ?? now;
  const switchTo = async () => {
    setBusy(true);
    setMessage(null);
    try {
      const a = await bridge.choose(chosen);
      if (a.outcome === "done") {
        announce(t("network.switching"));
        // The session is the other network's: load the page again into it.
        window.location.reload();
        return;
      }
      setMessage(answerText(a));
      setPicked(null);
      void query.refetch();
    } catch (e) {
      setMessage(thrown(e));
    }
    setBusy(false);
  };
  return (
    <Section id="network" title={t("network.network")}>
      <div className="stack">
        <p>{t("network.how_it_works")}</p>
        <fieldset disabled={busy}>
          <legend>
            <VisuallyHidden>{t("network.network")}</VisuallyHidden>
          </legend>
          <div className="choices choices-stacked">
            {status.choices.map((id) => (
              <label className="choice" key={id}>
                <input type="radio" name="network" value={id} checked={chosen === id} onChange={() => setPicked(id)} />
                <span>
                  {choiceName(id)}
                  <small>{choiceDetail(id)}</small>
                </span>
              </label>
            ))}
          </div>
        </fieldset>
        <div className="actions">
          <button
            type="button"
            className="button-secondary"
            onClick={() => void switchTo()}
            disabled={busy || chosen === now}
            aria-busy={busy || undefined}
          >
            {busy ? t("network.switching") : t("network.switch_to", { network: choiceName(chosen) })}
          </button>
        </div>
        {message && (
          <p className="field-error" role="alert">
            {message}
          </p>
        )}
      </div>
    </Section>
  );
}
