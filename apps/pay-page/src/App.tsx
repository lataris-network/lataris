import { Logo, LanguageMenu, Loading, NetworkMark, SkipLink, useAnnounce, VisuallyHidden } from "@ltr/ui-kit";
import { useEffect, useRef, useState } from "react";
import { Checkout } from "./Checkout";
import { useTexts } from "./i18n/use";
import { follow, type Follower, type Invoice, isStale, mayAskForMoney, type Moment, moment, secondsLeft, tokenFromPath, type Trouble, troubleAfter } from "./invoice";

type Shown = { kind: "loading" } | { kind: "gone" } | { kind: "invoice"; inv: Invoice; receivedAt: Moment };

/** The invoice behind the page's own address, followed live; the countdown runs on the listener's clock. When nothing
 * was heard for a while, or as soon as the shop's service says that it cannot see payments, what to pay with is hidden
 * until a fresh answer has come. */
export function App() {
  const x = useTexts();
  const { t } = x;
  const announce = useAnnounce();
  const [shown, setShown] = useState<Shown>({ kind: "loading" });
  const [trouble, setTrouble] = useState<Trouble>("none");
  const [now, setNow] = useState(moment);
  const follower = useRef<Follower | null>(null);
  const token = useRef(tokenFromPath(window.location.pathname));

  useEffect(() => {
    document.title = t("shell.title");
  }, [t]);

  useEffect(() => {
    const tok = token.current;
    if (!tok) {
      setShown({ kind: "gone" });
      return;
    }
    const f = follow(tok, {
      onInvoice: (inv) => {
        setTrouble("none");
        setShown({ kind: "invoice", inv, receivedAt: moment() });
      },
      onGone: () => setShown((s) => (s.kind === "invoice" ? s : { kind: "gone" })),
      onRetry: (reason) => setTrouble((before) => troubleAfter(before, reason)),
    });
    follower.current = f;
    return () => f.stop();
  }, []);

  // The clock ticks once a second while the page may ask for money; it is never announced. It is read again as soon
  // as the tab is shown, so that an old code is not on screen until the next tick.
  const counting = shown.kind === "invoice" && mayAskForMoney(shown.inv);
  useEffect(() => {
    if (!counting) return;
    const tick = () => setNow(moment());
    const id = window.setInterval(tick, 1000);
    document.addEventListener("visibilitychange", tick);
    return () => {
      window.clearInterval(id);
      document.removeEventListener("visibilitychange", tick);
    };
  }, [counting]);

  // Back from sleep, the request the page was waiting on may be lost: ask anew at once.
  const stale = counting && isStale(shown.receivedAt, now);
  useEffect(() => {
    if (stale) follower.current?.askNow();
  }, [stale]);

  const network = shown.kind === "invoice" ? shown.inv.network : null;
  const left = shown.kind === "invoice" ? secondsLeft(shown.inv, shown.receivedAt.wall, Math.max(now.wall, shown.receivedAt.wall)) : 0;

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
        {shown.kind === "loading" && (
          <div className="pay">
            <Loading what="" text={t("shell.loading")} />
            {trouble !== "none" && (
              <p className="hint" role="status">
                {t("err.retry_first")}
              </p>
            )}
          </div>
        )}
        {shown.kind === "gone" && (
          <section className="panel pay-plate pay-gone" aria-labelledby="pay-title">
            <h1 id="pay-title">{t("title.plain")}</h1>
            <p role="status">{t("err.not_found")}</p>
          </section>
        )}
        {shown.kind === "invoice" && <Checkout inv={shown.inv} left={left} x={x} stale={stale} trouble={trouble} onCopied={announce} />}
      </main>
      <footer className="footer">
        <div className="footer-inner">
          <span>{t("shell.footer")}</span>
        </div>
      </footer>
    </div>
  );
}
