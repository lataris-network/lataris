import { formatNumber, Icon, isTestNetwork, Logo, networkLabel, NetworkMark, PwaDock, SkipLink, Status, VisuallyHidden } from "@ltr/ui-kit";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { type ReactNode, useEffect, useRef } from "react";
import { Link, NavLink, useLocation } from "react-router";
import { wallet } from "./api";
import "./pages/Swap.css";
import { useSwapInfo } from "./pages/SwapApi";
import { useSession } from "./session";
import { isShared } from "./shared";
import { useVaultInfo, vaultsListed } from "./vaults";
import { useLoaded, useWalletInfo } from "./wallet";
import { useMode } from "./signer";
import { WalletLanguageMenu } from "./i18n/language";
import { t } from "./i18n/t";

/** The page's title. On a test network it carries the network's name ("Send · Lataris Wallet · Testnet"):
 * one build serves every network, so an installed wallet's own name cannot say it, its window title does. */
export function usePageTitle(title: string) {
  const { state } = useSession();
  const network = state.status === "ready" ? state.network : undefined;
  useEffect(() => {
    document.title = isTestNetwork(network)
      ? t("layout.title_lataris_wallet_network", { title, network: networkLabel(network) })
      : t("layout.title_lataris_wallet", { title });
  }, [title, network]);
}

/** The install and "new version" plates' words, from the catalogue. */
function dockText() {
  return {
    updateTitle: t("pwa.update_title"),
    updateAction: t("pwa.update_action"),
    updateLater: t("pwa.update_later"),
    installTitle: t("pwa.install_title"),
    installBody: t("pwa.install_body"),
    installAction: t("pwa.install_action"),
    installLater: t("pwa.install_later"),
  };
}

/** The time left unlocked: seconds under a minute, minutes under an hour, then hours and minutes
 * ("23 h 42 min", not "1422 min"), each figure through the kit. */
function minutes(secs: number): string {
  if (secs < 60) return t("layout.n_seconds_short", { n: secs });
  const total = Math.ceil(secs / 60);
  if (total < 60) return t("layout.n_minutes_short", { n: total });
  const h = formatNumber(Math.floor(total / 60));
  const m = total % 60;
  return m === 0 ? t("layout.n_hours_short", { h }) : t("layout.n_hours_minutes_short", { h, m });
}

/** The lock, at the right of the header rail: a link to unlock, or the time left and "Lock now" (a plate). */
function LockStatus() {
  const info = useLoaded();
  const client = useQueryClient();
  const lock = useMutation({
    mutationFn: wallet.lock,
    onSettled: () => client.invalidateQueries({ queryKey: ["info"] }),
  });
  if (!info || info.kind === "watchonly") return null;
  if (info.locked) {
    return (
      <Link to="/unlock" className="button button-quiet lock-status">
        <Icon name="lock" size={18} />
        {t("layout.locked")}
        <span className="visually-hidden">{t("layout.unlock")}</span>
      </Link>
    );
  }
  return (
    <span className="lock-status">
      <Status kind="pending" tone="warn">
        {t("layout.unlocked")}
        {info.unlocked_for !== null && ` · ${minutes(info.unlocked_for)}`}
      </Status>
      <button type="button" className="button-secondary" onClick={() => lock.mutate()} disabled={lock.isPending}>
        <Icon name="lock" size={18} />
        {t("layout.lock_now")}
      </button>
    </span>
  );
}

/** The lockup: a link to the overview, except while the shell holds the routes. */
export function Brand({ linked }: { linked: boolean }) {
  const inner = (
    <>
      <Logo />
      <VisuallyHidden>{t("layout.lataris")}</VisuallyHidden>
      <span className="brand-sub">{t("layout.wallet")}</span>
    </>
  );
  return linked ? (
    <Link to="/" className="brand">
      {inner}
    </Link>
  ) : (
    <span className="brand">{inner}</span>
  );
}

type Group = { to: string; label: string; pages: [string, string][]; also?: string[] };

/**
 * The navigation in five groups: each group's first page is in the header rail; a
 * group with more than one page shows its pages in a strip of the rail, under a seam, while one of them
 * is open.
 */
const GROUPS: Group[] = [
  { to: "/", label: t("layout.overview"), pages: [["/", t("layout.overview")], ["/savings", t("layout.savings")], ["/vaults", t("layout.vaults")]] },
  {
    to: "/send",
    label: t("layout.send"),
    pages: [["/send", t("layout.send")], ["/contacts", t("layout.address_book")], ["/transfer", t("layout.move_a_payment")]],
  },
  {
    to: "/receive",
    label: t("layout.receive"),
    pages: [["/receive", t("layout.receive")], ["/requests", t("layout.requests")]],
  },
  { to: "/history", label: t("layout.history"), pages: [["/history", t("layout.history")]], also: ["/tx/"] },
  {
    to: "/settings",
    label: t("layout.settings"),
    pages: [["/settings", t("layout.settings")], ["/messages", t("layout.messages")], ["/recovery-card", t("layout.recovery_card")]],
  },
];

/** The offline signer's groups (pages/Signer.tsx): its home, signing, its export, and Settings. */
const SIGNER_GROUPS: Group[] = [
  { to: "/", label: t("layout.overview"), pages: [["/", t("layout.overview")]] },
  { to: "/signer/sign", label: t("signer.sign_a_payment"), pages: [["/signer/sign", t("signer.sign_a_payment")]] },
  { to: "/signer/export", label: t("signer.export_nav"), pages: [["/signer/export", t("signer.export_nav")]] },
  {
    to: "/settings",
    label: t("layout.settings"),
    pages: [["/settings", t("layout.settings")], ["/recovery-card", t("layout.recovery_card")]],
  },
];

/** Swap, between Receive and History: only where the wallet service runs swaps (getswapinfo says so). */
const SWAP_GROUP: Group = {
  to: "/swap",
  label: t("swap.swap"),
  pages: [["/swap", t("swap.new_swap")], ["/swaps", t("swap.your_swaps")]],
};
const GROUPS_WITH_SWAP: Group[] = [...GROUPS.slice(0, 3), SWAP_GROUP, ...GROUPS.slice(3)];

/** The groups without the Vaults page: the Android app, the browser wallet, and a network where vaults are refused (`useVaultInfo`). */
function withoutVaults(groups: Group[]): Group[] {
  return groups.map((g) => ({ ...g, pages: g.pages.filter(([to]) => to !== "/vaults") }));
}

/**
 * A shared wallet's pages: Sign a payment beside Send, and without what a shared wallet cannot do (payment requests,
 * savings, swaps, message signing, the recovery card, the payment mover of single-key wallets).
 */
function forSharedWallet(groups: Group[]): Group[] {
  const hidden = new Set(["/requests", "/savings", "/swap", "/swaps", "/messages", "/recovery-card", "/transfer"]);
  return groups
    .filter((g) => !["/swap"].includes(g.to))
    .map((g) => ({
      ...g,
      pages: [...g.pages, ...(g.to === "/send" ? ([["/shared/sign", t("shared.sign_a_payment")]] as [string, string][]) : [])].filter(([to]) => !hidden.has(to)),
    }));
}

function groupOf(pathname: string, groups: Group[]) {
  return groups.find(
    (g) =>
      g.pages.some(([to]) => (to === "/" ? pathname === "/" : pathname === to || pathname.startsWith(`${to}/`))) ||
      g.also?.some((p) => pathname.startsWith(p)),
  );
}

/**
 * The shell. `held`: a new wallet's recovery words are not checked yet (backup.ts), and nothing in the shell leads
 * away from that: the lockup is not a link and the lock control is not shown; the language menu stays.
 */
export function Layout({ children, nav = true, held = false }: { children: ReactNode; nav?: boolean; held?: boolean }) {
  const { pathname } = useLocation();
  const main = useRef<HTMLElement>(null);
  const first = useRef(true);
  const { state } = useSession();
  const info = useWalletInfo().data;
  // The browser wallet never asks (useSwapInfo); an error or "not available" leaves the group out.
  const swapInfo = useSwapInfo(nav && state.status === "ready" && info?.loaded === true);
  const all = swapInfo.data?.available === true ? GROUPS_WITH_SWAP : GROUPS;
  const signer = useMode() === "signer";
  // As with swaps: an error or "not available" (the main network) leaves the Vaults page out of the rail.
  const vaultInfo = useVaultInfo(nav && state.status === "ready" && info?.loaded === true);
  const listed = signer ? SIGNER_GROUPS : vaultsListed(vaultInfo.data) ? all : withoutVaults(all);
  const groups = isShared(info) ? forSharedWallet(listed) : listed;

  // After client-side navigation, move focus to the new content (as a page load would).
  useEffect(() => {
    if (first.current) {
      first.current = false;
      return;
    }
    window.scrollTo(0, 0);
    main.current?.focus();
  }, [pathname]);

  const network = state.status === "ready" ? state.network : undefined;
  // A test network: the kit's network tag beside the lockup, nothing else; main has none.
  const group = nav ? groupOf(pathname, groups) : undefined;
  return (
    <div className="shell">
      <SkipLink label={t("layout.skip_to_content")} />
      <header className="topbar app-rail">
        <div className="topbar-inner">
          {/* The lockup draws the name; it is written once more for assistive technology only. */}
          <Brand linked={!held} />
          <NetworkMark network={network} />
          {nav && (
            <nav className="nav" aria-label={t("layout.main")} data-groups={groups.length}>
              {groups.map((g) => (
                <Link key={g.to} to={g.to} aria-current={group === g ? "page" : undefined}>
                  {g.label}
                </Link>
              ))}
            </nav>
          )}
          {!held && <LockStatus />}
          <div className="header-language">
            <WalletLanguageMenu compact />
          </div>
        </div>
        {group && group.pages.length > 1 && (
          <nav className="subnav" aria-label={t("layout.pages_of_group", { group: group.label })}>
            <div className="subnav-inner">
              {group.pages.map(([to, text]) => (
                <NavLink key={to} to={to} end={to === "/"}>
                  {text}
                </NavLink>
              ))}
            </div>
          </nav>
        )}
      </header>
      <main id="main" className="page" tabIndex={-1} ref={main}>
        {info?.sync_error && (
          <div className="notice notice-warn" role="status">
            <p>
              <strong>{t("layout.not_in_touch_with_the_node")}</strong>
              {t("layout.balances_may_be_out_of_date")}
              {info.sync_error}
            </p>
          </div>
        )}
        {children}
      </main>
      <footer className="footer">
        <div className="footer-inner">
          <span>{t("layout.your_keys_stay_in_your_own")}</span>
        </div>
      </footer>
      <PwaDock text={dockText()} />
    </div>
  );
}
