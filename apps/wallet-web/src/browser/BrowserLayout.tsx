// The browser wallet's frame: the app rail of the comps (lockup and "Wallet", the Testnet tag, the five
// pages, the lock at the right), the skip link, main and the footer. It is layout.tsx's frame without the
// desktop wallet's session and groups, so it works before any wallet exists. During onboarding (`nav`
// false) the rail holds only the lockup and the Testnet tag.

import { formatNumber, Icon, Logo, networkLabel, NetworkMark, SkipLink, Status, VisuallyHidden } from "@ltr/ui-kit";
import { useQueryClient } from "@tanstack/react-query";
import { createContext, type ReactNode, useContext, useEffect, useRef } from "react";
import { Link, useLocation } from "react-router";
import { WalletLanguageMenu, WalletLanguageOffer } from "../i18n/language";
import { t } from "../i18n/t";
import { useVault, VaultCode, VaultError } from "./vault";

/** The browser wallet runs on the public test network, whose identifier is `devnet`. */
const NETWORK = "devnet";

/** An onboarding flow (create, restore, open a file) asks to stay on screen while the vault changes state
 * under it: it ends with a result the person reads, then `release()`. */
export interface Onboarding {
  hold(): void;
  release(): void;
}

export const OnboardingContext = createContext<Onboarding>({
  hold: () => {},
  release: () => {},
});

export function useOnboarding(): Onboarding {
  return useContext(OnboardingContext);
}

/** The page's title: "Send · Lataris Wallet · Testnet". */
export function useBrowserTitle(title: string) {
  useEffect(() => {
    document.title = t("browserlayout.title_wallet_network", { title, network: networkLabel(NETWORK) });
  }, [title]);
}

/** A ref for the page's h1 (`tabIndex={-1}`): focus moves to it when the step opens, as a page load
 * would. */
export function useFocusHeading() {
  const ref = useRef<HTMLHeadingElement>(null);
  useEffect(() => {
    const id = requestAnimationFrame(() => ref.current?.focus());
    return () => cancelAnimationFrame(id);
  }, []);
  return ref;
}

/** What to tell a person about a refused vault operation (codes only come from the worker; its own
 * message is never shown). */
export function vaultErrorText(e: unknown): string {
  if (e instanceof VaultError) {
    switch (e.code) {
      case VaultCode.WRONG_PASSWORD:
        return t("browserlayout.that_password_is_not_right");
      case VaultCode.TOO_MANY_ATTEMPTS:
        return t("browserlayout.too_many_wrong_passwords_wait", { n: e.waitSecs ?? 0 });
      case VaultCode.LOCKED:
        return t("browserlayout.unlock_the_wallet_first");
      case VaultCode.CLOSED:
        return t("browserlayout.the_wallet_was_closed_unlock_it");
      case VaultCode.INCONSISTENT:
        return t("browserlayout.this_browsers_wallet_data_is_inconsistent");
      case VaultCode.TESTNET_RESET:
        return t("browserlayout.the_test_network_was_reset");
      case VaultCode.WEAK_FILE:
        return t("browserlayout.this_wallet_file_is_sealed_too");
      case VaultCode.BAD_FILE:
        return t("browserlayout.this_is_not_a_wallet_file");
      case VaultCode.BAD_WORDS:
        return t("browserlayout.these_are_not_24_valid_recovery");
      case VaultCode.NOT_THIS_WALLET:
        return t("browserlayout.these_words_are_not_this_wallet");
      case VaultCode.WEAK_PASSWORD:
        return t("browserlayout.use_at_least_10_characters");
      case VaultCode.SERVICE_UNAVAILABLE:
        return t("browserlayout.the_wallet_service_cannot_be_reached");
      default:
        break;
    }
  }
  return t("browserlayout.something_went_wrong_try_again");
}

/** The time left before signing locks: seconds under a minute, else minutes. */
function left(secs: number): string {
  if (secs < 60) return t("browserlayout.n_seconds_short", { n: secs });
  return t("browserlayout.n_minutes_short", { n: formatNumber(Math.ceil(secs / 60)) });
}

/** The lock, at the right of the rail: the time left and "Lock now", or a link to unlock. */
function LockStatus() {
  const vault = useVault();
  const client = useQueryClient();
  if (vault.state === "unlocked") {
    return (
      <span className="lock-status">
        <Status kind="pending" tone="warn">
          {t("browserlayout.unlocked")}
          {vault.signingLeftSecs !== null && ` · ${left(vault.signingLeftSecs)}`}
        </Status>
        <button
          type="button"
          className="button-secondary"
          onClick={() => {
            void vault.lock().then(() => client.invalidateQueries({ queryKey: ["info"] }));
          }}
        >
          <Icon name="lock" size={18} />
          {t("browserlayout.lock_now")}
        </button>
      </span>
    );
  }
  if (vault.state === "view") {
    return (
      <Link to="/unlock" className="button button-quiet lock-status">
        <Icon name="lock" size={18} />
        {t("browserlayout.locked")}
        <VisuallyHidden>{t("browserlayout.unlock")}</VisuallyHidden>
      </Link>
    );
  }
  return null;
}

/** True when `pathname` is one of `pages` or under it. */
function within(pathname: string, pages: string[]): boolean {
  return pages.some((p) => (p === "/" ? pathname === "/" : pathname === p || pathname.startsWith(`${p}/`)));
}

export function BrowserLayout({ children, nav }: { children: ReactNode; nav: boolean }) {
  const { pathname } = useLocation();
  const main = useRef<HTMLElement>(null);
  const first = useRef(true);

  // After client-side navigation, move focus to the new content (as a page load would).
  useEffect(() => {
    if (first.current) {
      first.current = false;
      return;
    }
    window.scrollTo(0, 0);
    main.current?.focus();
  }, [pathname]);

  const groups: { to: string; label: string; pages: string[] }[] = [
    { to: "/", label: t("browserlayout.overview"), pages: ["/"] },
    { to: "/send", label: t("browserlayout.send"), pages: ["/send", "/contacts"] },
    { to: "/receive", label: t("browserlayout.receive"), pages: ["/receive"] },
    { to: "/history", label: t("browserlayout.history"), pages: ["/history", "/tx"] },
    { to: "/settings", label: t("browserlayout.settings"), pages: ["/settings", "/recovery-card"] },
  ];

  return (
    <div className="shell">
      <SkipLink label={t("browserlayout.skip_to_content")} />
      <WalletLanguageOffer />
      <header className="topbar app-rail">
        <div className="topbar-inner">
          {/* The lockup draws the name; it is written once more for assistive technology only. */}
          <Link to="/" className="brand">
            <Logo />
            <VisuallyHidden>{t("browserlayout.lataris")}</VisuallyHidden>
            <span className="brand-sub">{t("browserlayout.wallet")}</span>
          </Link>
          <NetworkMark network={NETWORK} />
          {nav && (
            <nav className="nav" aria-label={t("browserlayout.main")}>
              {groups.map((g) => (
                <Link key={g.to} to={g.to} aria-current={within(pathname, g.pages) ? "page" : undefined}>
                  {g.label}
                </Link>
              ))}
            </nav>
          )}
          {nav && <LockStatus />}
          <div className="header-language">
            <WalletLanguageMenu compact />
          </div>
        </div>
      </header>
      <main id="main" className="page" tabIndex={-1} ref={main}>
        {children}
      </main>
      <footer className="footer">
        <div className="footer-inner">
          <span>{t("browserlayout.your_keys_are_made_and_kept")}</span>
        </div>
      </footer>
    </div>
  );
}
