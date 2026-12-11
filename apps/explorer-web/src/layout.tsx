import {
  formatDate,
  Icon,
  Logo,
  NetworkMark,
  NodeGlyph,
  OfflineBand,
  PwaDock,
  pwaDockText,
  SkipLink,
  Status,
  usePwa,
  VisuallyHidden,
} from "@ltr/ui-kit";
import { useQuery } from "@tanstack/react-query";
import { type FormEvent, type ReactNode, useEffect, useRef, useState } from "react";
import { Link, NavLink, useLocation, useNavigate } from "react-router";
import { api } from "./api";
import { type Lamp, lamp, pageOffline, pageStorage, rememberedNetwork, rememberNetwork } from "./connection";
import { useLive } from "./live";

/** The pages the "Insights" link leads to. */
const INSIGHT_PATHS = ["/insights", "/supply", "/mining", "/outputs"];

/** Sets the document title. */
export function usePageTitle(title: string) {
  useEffect(() => {
    document.title = `${title} · Lataris Explorer`;
  }, [title]);
}

/** The search slot. On the overview searching is the page's one primary action, so its button is the red key
 * tag; on every other page it is a plate, and the page's own content keeps the key tag (or has none). */
function SearchForm({ primary }: { primary: boolean }) {
  const [text, setText] = useState("");
  const navigate = useNavigate();
  const submit = (e: FormEvent) => {
    e.preventDefault();
    const q = text.trim();
    if (!q) return;
    setText("");
    void navigate(`/search?q=${encodeURIComponent(q)}`);
  };
  return (
    <form className="search" role="search" onSubmit={submit}>
      <label htmlFor="search-input" className="visually-hidden">
        Search by block height, block hash, transaction id or address
      </label>
      <input
        id="search-input"
        className="mono"
        type="search"
        name="q"
        value={text}
        onChange={(e) => setText(e.target.value)}
        placeholder="Height, hash, txid or address"
        autoComplete="off"
        spellCheck={false}
      />
      {primary ? (
        <button type="submit" className="button-primary">
          Search
        </button>
      ) : (
        <button type="submit" className="button-secondary">
          <Icon name="search" size={18} />
          Search
        </button>
      )}
    </form>
  );
}

/** Whether the page is in touch: the live feed's lamp (offline when the browser has no connection), and a
 * second lamp while the index catches up. */
function LiveStatus({ lamp, catchingUp }: { lamp: Lamp; catchingUp: boolean }) {
  return (
    <p className="rail-status">
      {lamp === "offline" ? (
        <Status kind="pending" tone="warn">
          Offline
        </Status>
      ) : lamp === "live" ? (
        <Status kind="done">Live updates on</Status>
      ) : (
        <Status kind="pending" tone="warn">
          Reconnecting…
        </Status>
      )}
      {catchingUp && (
        <Status kind="pending" tone="warn">
          Catching up with the chain
        </Status>
      )}
    </p>
  );
}

export function Layout({ children }: { children: ReactNode }) {
  const { pathname, hash } = useLocation();
  const home = pathname === "/";
  const main = useRef<HTMLElement>(null);
  const first = useRef(true);
  const live = useLive();
  const summary = useQuery({ queryKey: ["summary"], queryFn: api.summary });

  // After client-side navigation, move focus to the new content (as a page load would), or to the part of
  // the page a link named.
  useEffect(() => {
    if (first.current) {
      first.current = false;
      return;
    }
    window.scrollTo(0, 0);
    const target = hash ? document.getElementById(decodeURIComponent(hash.slice(1))) : null;
    (target ?? main.current)?.focus();
  }, [pathname, hash]);

  // The network tag: the summary's network, or the one it named last time (a start without a connection).
  const named = summary.data?.network;
  const [remembered] = useState(() => rememberedNetwork(pageStorage()));
  useEffect(() => {
    if (named) rememberNetwork(pageStorage(), named);
  }, [named]);
  const network = named ?? remembered ?? undefined;
  const rejected = summary.data?.trust.rejected;
  // Offline (the browser has no connection, or the explorer does not answer: connection.ts), the pages keep
  // what they last received: the band says so and when (a fixed time, so the live region is not read out
  // again as minutes pass), and the content is marked as not current (styles.css: [data-offline]) until the
  // connection returns and the pages refresh; a page with nothing yet says its figures will appear then.
  const { online } = usePwa();
  const away = pageOffline(online, summary);
  const asOf = summary.dataUpdatedAt > 0 ? formatDate(Math.floor(summary.dataUpdatedAt / 1000)) : null;

  return (
    <div className="shell">
      <SkipLink />
      {/* The steel rail: the lockup and the app's name, the kit's network tag on a test network (nothing else is
          said about the network), the navigation and the live lamp; under a seam, the search slot, the first
          thing on every page. */}
      <header className="topbar app-rail">
        <div className="topbar-inner">
          <Link to="/" className="brand">
            <Logo />
            <VisuallyHidden>Lataris</VisuallyHidden>
            <span className="brand-sub">Explorer</span>
          </Link>
          <NetworkMark network={network} />
          <nav className="nav" aria-label="Main">
            <NavLink to="/" end>
              Overview
            </NavLink>
            <NavLink to="/blocks">Blocks</NavLink>
            <NavLink to="/mempool">Mempool</NavLink>
            <Link to="/insights" aria-current={INSIGHT_PATHS.includes(pathname) ? "page" : undefined}>
              Insights
            </Link>
            <NavLink to="/api-docs">API</NavLink>
          </nav>
          <LiveStatus lamp={lamp(online, live.connected)} catchingUp={summary.data !== undefined && !summary.data.synced} />
        </div>
        <div className="rail-search">
          <div className="rail-search-inner">
            <SearchForm primary={home} />
          </div>
        </div>
      </header>
      <OfflineBand id="offline-note" offline={away}>
        You are offline. Figures resume when the connection returns.
        {asOf !== null && ` Last updated ${asOf}.`}
      </OfflineBand>
      {rejected && (
        // Only when the node served something the explorer refused: the pages stop at the last block it
        // accepted, and every page says so.
        <aside className="stopped" aria-label="Explorer status">
          <div className="stopped-inner">
            <p role="alert" className="stopped-alert">
              <NodeGlyph kind="failed" />
              This explorer has stopped at the last block it accepted. Its node sent a block or chain it refused
              ({rejected}).
            </p>
          </div>
        </aside>
      )}
      <main
        id="main"
        className="page"
        tabIndex={-1}
        ref={main}
        data-offline={away ? true : undefined}
        aria-describedby={away ? "offline-note" : undefined}
      >
        {children}
      </main>
      <PwaDock text={pwaDockText("the explorer")} />
    </div>
  );
}
