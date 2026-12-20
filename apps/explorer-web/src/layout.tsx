import {
  Icon,
  LanguageMenu,
  Logo,
  NetworkMark,
  NodeGlyph,
  OfflineBand,
  PwaDock,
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
import { useTexts } from "./i18n/use";
import { useLive } from "./live";

/** The pages the "Insights" link leads to. */
const INSIGHT_PATHS = ["/insights", "/supply", "/mining", "/network", "/outputs"];

/** Sets the document title. */
export function usePageTitle(title: string) {
  const { t } = useTexts();
  useEffect(() => {
    document.title = t("shell.title", { screen: title });
  }, [title, t]);
}

/** The search slot. On the overview searching is the page's one primary action, so its button is the red key
 * tag; on every other page it is a plate, and the page's own content keeps the key tag (or has none). */
function SearchForm({ primary }: { primary: boolean }) {
  const { t } = useTexts();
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
        {t("search.label")}
      </label>
      <input
        id="search-input"
        className="mono"
        type="search"
        name="q"
        value={text}
        onChange={(e) => setText(e.target.value)}
        placeholder={t("search.placeholder")}
        autoComplete="off"
        spellCheck={false}
      />
      {primary ? (
        <button type="submit" className="button-primary">
          {t("search.button")}
        </button>
      ) : (
        <button type="submit" className="button-secondary">
          <Icon name="search" size={18} />
          {t("search.button")}
        </button>
      )}
    </form>
  );
}

/** Whether the page is in touch: the live feed's lamp (offline when the browser has no connection), and a
 * second lamp while the index catches up. */
function LiveStatus({ lamp, catchingUp }: { lamp: Lamp; catchingUp: boolean }) {
  const { t } = useTexts();
  return (
    <p className="rail-status">
      {lamp === "offline" ? (
        <Status kind="pending" tone="warn">
          {t("live.offline")}
        </Status>
      ) : lamp === "live" ? (
        <Status kind="done">{t("live.on")}</Status>
      ) : (
        <Status kind="pending" tone="warn">
          {t("live.reconnecting")}
        </Status>
      )}
      {catchingUp && (
        <Status kind="pending" tone="warn">
          {t("live.catching_up")}
        </Status>
      )}
    </p>
  );
}

export function Layout({ children }: { children: ReactNode }) {
  const x = useTexts();
  const { t } = x;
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
  const asOf = summary.dataUpdatedAt > 0 ? x.date(Math.floor(summary.dataUpdatedAt / 1000)) : null;

  return (
    <div className="shell">
      <SkipLink label={t("shell.skip")} />
      {/* The steel rail: the lockup and the app's name, the kit's network tag on a test network (nothing else is
          said about the network), the navigation and the live lamp; under a seam, the search slot, the first
          thing on every page. */}
      <header className="topbar app-rail">
        <div className="topbar-inner">
          <Link to="/" className="brand">
            <Logo />
            <VisuallyHidden>Lataris</VisuallyHidden>
            <span className="brand-sub">{t("shell.app")}</span>
          </Link>
          <NetworkMark network={network} locale={x.locale} />
          <nav className="nav" aria-label={t("nav.label")}>
            <NavLink to="/" end>
              {t("nav.overview")}
            </NavLink>
            <NavLink to="/blocks">{t("nav.blocks")}</NavLink>
            <NavLink to="/mempool">{t("nav.mempool")}</NavLink>
            <Link to="/insights" aria-current={INSIGHT_PATHS.includes(pathname) ? "page" : undefined}>
              {t("nav.insights")}
            </Link>
            <NavLink to="/verify-file">{t("nav.verify")}</NavLink>
            <NavLink to="/api-docs">{t("nav.api")}</NavLink>
          </nav>
          <LiveStatus lamp={lamp(online, live.connected)} catchingUp={summary.data !== undefined && !summary.data.synced} />
          <LanguageMenu compact />
        </div>
        <div className="rail-search">
          <div className="rail-search-inner">
            <SearchForm primary={home} />
          </div>
        </div>
      </header>
      <OfflineBand id="offline-note" offline={away}>
        {t("offline.band")}
        {asOf !== null && ` ${t("offline.last_updated", { date: x.iso(asOf) })}`}
      </OfflineBand>
      {rejected && (
        // Only when the node served something the explorer refused: the pages stop at the last block it
        // accepted, and every page says so.
        <aside className="stopped" aria-label={t("stopped.label")}>
          <div className="stopped-inner">
            <p role="alert" className="stopped-alert">
              <NodeGlyph kind="failed" />
              {t("stopped.text", { reason: x.iso(rejected) })}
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
