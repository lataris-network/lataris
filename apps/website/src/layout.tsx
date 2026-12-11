import { Icon, Logo, SkipLink } from "@ltr/ui-kit";
import {
  type CSSProperties,
  type FocusEvent,
  type KeyboardEvent,
  type ReactNode,
  useCallback,
  useEffect,
  useId,
  useRef,
  useState,
} from "react";
import { Link, NavLink, useLocation } from "react-router";
import { DocLink } from "./components";
import { type Group, GROUPS, NAV_SECTIONS, ROUTES, route } from "./routes";
import { COMMUNITY_URL, EXPLORER_URL, REPO_URL, RELEASES_URL, REPORT_VULNERABILITY_URL } from "./links";

/** The pages of a group, in the order of the route table. */
function pagesOf(g: Group) {
  return ROUTES.filter((r) => r.group === g);
}

/**
 * The main navigation, the same on every page, the home page included: three groups and the explorer,
 * engraved into the header rail. At 1024 px and up (on the home page's wall, from 860 px) each group is a
 * button that opens a plate of its pages hung under the rail; below that, a labelled "Menu" button opens
 * a full-height sheet with every group laid out. One list serves both, so every route is reachable from
 * either.
 */
function Nav({ sheetOpen, setSheetOpen }: { sheetOpen: boolean; setSheetOpen: (open: boolean) => void }) {
  const [openGroup, setOpenGroup] = useState<Group | null>(null);
  const { pathname, hash } = useLocation();
  const id = useId();
  const menuButton = useRef<HTMLButtonElement>(null);
  const nav = useRef<HTMLElement>(null);
  const groupButtons = useRef(new Map<Group, HTMLButtonElement>());

  // A new page closes the sheet and any panel.
  useEffect(() => {
    setOpenGroup(null);
    setSheetOpen(false);
  }, [pathname, hash, setSheetOpen]);

  // A panel closes when the pointer goes down outside the navigation.
  useEffect(() => {
    if (!openGroup) return;
    const away = (e: PointerEvent) => {
      if (!nav.current?.contains(e.target as Node)) setOpenGroup(null);
    };
    document.addEventListener("pointerdown", away);
    return () => document.removeEventListener("pointerdown", away);
  }, [openGroup]);

  const onKeyDown = (e: KeyboardEvent) => {
    if (e.key !== "Escape") return;
    if (openGroup) {
      groupButtons.current.get(openGroup)?.focus();
      setOpenGroup(null);
    } else if (sheetOpen) {
      setSheetOpen(false);
      menuButton.current?.focus();
    }
  };

  // Focus leaving the navigation (Tab past the last link) closes an open panel.
  const onBlur = (e: FocusEvent) => {
    if (openGroup && !nav.current?.contains(e.relatedTarget as Node | null)) setOpenGroup(null);
  };

  // The home page, Status and the FAQ belong to no group of the navigation.
  const currentGroup = ROUTES.find((r) => r.path === pathname)?.group ?? undefined;

  return (
    <nav className="site-nav" aria-label="Main" onKeyDown={onKeyDown} onBlur={onBlur} ref={nav}>
      <button
        ref={menuButton}
        type="button"
        className="menu-button"
        aria-expanded={sheetOpen}
        aria-controls={`${id}-sheet`}
        onClick={() => setSheetOpen(!sheetOpen)}
      >
        <Icon name={sheetOpen ? "close" : "menu"} size={18} />
        Menu
      </button>
      <div id={`${id}-sheet`} className={sheetOpen ? "nav-sheet open" : "nav-sheet"}>
        <ul className="nav-groups">
          {GROUPS.map((g) => {
            const open = openGroup === g;
            const panel = `${id}-${g}`;
            const sections = NAV_SECTIONS[g] ?? [];
            return (
              <li key={g} className="nav-group" data-current={currentGroup === g || undefined}>
                <button
                  ref={(el) => {
                    if (el) groupButtons.current.set(g, el);
                  }}
                  type="button"
                  className="group-toggle"
                  aria-expanded={open}
                  aria-controls={panel}
                  onClick={() => setOpenGroup(open ? null : g)}
                >
                  {g}
                  <Icon name="disclosure" size={16} className="group-mark" />
                </button>
                <span className="group-name" id={`${panel}-name`}>
                  {g}
                </span>
                <ul id={panel} className={open ? "group-panel open" : "group-panel"} aria-labelledby={`${panel}-name`}>
                  {pagesOf(g).map((r) => (
                    <li key={r.path}>
                      <NavLink to={r.path} end>
                        <span className="nav-label">{r.label}</span>
                        <span className="nav-desc">{r.description}</span>
                      </NavLink>
                    </li>
                  ))}
                  {sections.length > 0 && (
                    <li className="nav-sections">
                      {sections.map((s) => (
                        <Link key={s.to} to={s.to}>
                          {s.label}
                        </Link>
                      ))}
                    </li>
                  )}
                </ul>
              </li>
            );
          })}
          <li className="nav-group nav-explorer">
            {EXPLORER_URL.startsWith("/") ? (
              <Link to={EXPLORER_URL} className="nav-link">
                Explorer
              </Link>
            ) : (
              <a href={EXPLORER_URL} className="nav-link">
                Explorer
              </a>
            )}
          </li>
        </ul>
      </div>
    </nav>
  );
}

export function Layout({ children }: { children: ReactNode }) {
  const { pathname, hash } = useLocation();
  const main = useRef<HTMLElement>(null);
  const first = useRef(true);
  const [sheetOpen, setSheet] = useState(false);
  // Where the sheet starts: under the bar where it stands, so the Menu button does not move under the
  // finger; null when the bar has scrolled away, and then it is pinned to the top while the sheet is open.
  const [sheetTop, setSheetTop] = useState<number | null>(null);
  const bar = useRef<HTMLDivElement>(null);
  const setSheetOpen = useCallback((open: boolean) => {
    if (open) {
      const r = bar.current?.getBoundingClientRect();
      setSheetTop(r && r.top >= 0 ? Math.round(r.bottom) : null);
    }
    setSheet(open);
  }, []);
  const home = pathname === "/";

  // After client-side navigation, move focus to the new content as a page load would, and scroll to the
  // fragment if the link named one. A link in the open sheet closes it in the same navigation, and until
  // that render lands <main> is still inert and the page still locked, so the move waits for the sheet to
  // close: focus goes to the new page, not back to the Menu button.
  const arrived = useRef(false);
  useEffect(() => {
    if (first.current) {
      first.current = false;
      if (hash) document.getElementById(decodeURIComponent(hash.slice(1)))?.scrollIntoView();
      return;
    }
    arrived.current = true;
  }, [pathname, hash]);
  useEffect(() => {
    if (!arrived.current || sheetOpen) return;
    arrived.current = false;
    const target = hash ? document.getElementById(decodeURIComponent(hash.slice(1))) : null;
    if (target) target.scrollIntoView();
    else window.scrollTo(0, 0);
    main.current?.focus({ preventScroll: true });
  }, [pathname, hash, sheetOpen]);

  // While the sheet is open the page behind it does not scroll.
  useEffect(() => {
    document.documentElement.classList.toggle("sheet-open", sheetOpen);
    return () => document.documentElement.classList.remove("sheet-open");
  }, [sheetOpen]);

  return (
    <div className={home ? "shell shell-home" : "shell"}>
      <SkipLink />
      {(
        <header
          className={["site-header", home ? "home-phone-header" : "", sheetOpen && sheetTop === null ? "bar-pinned" : ""]
            .filter(Boolean)
            .join(" ")}
          style={sheetOpen && sheetTop !== null ? ({ "--sheet-top": `${sheetTop}px` } as CSSProperties) : undefined}
        >
          <div className="site-header-inner">
            <div className="site-bar" ref={bar}>
              <Link to="/" className="brand" aria-label="Lataris, home">
                <Logo size={26} />
              </Link>
              <Nav sheetOpen={sheetOpen} setSheetOpen={setSheetOpen} />
            </div>
          </div>
        </header>
      )}
      <main id="main" className={home ? "page page-home" : "page"} tabIndex={-1} ref={main} inert={sheetOpen}>
        {children}
      </main>
      <footer className="site-footer" inert={sheetOpen}>
        <div className="footer-inner">
          <Link to="/" className="footer-mark" aria-label="Lataris, home">
            <Logo size={32} />
          </Link>
          <nav className="footer-nav" aria-label="Pages">
            {GROUPS.map((g) => (
              <div key={g} className="footer-group">
                <h2>{g}</h2>
                <ul>
                  {pagesOf(g).map((r) => (
                    <li key={r.path}>
                      <Link to={r.path}>{r.label}</Link>
                    </li>
                  ))}
                  {(NAV_SECTIONS[g] ?? []).map((s) => (
                    <li key={s.to}>
                      <Link to={s.to}>{s.label}</Link>
                    </li>
                  ))}
                </ul>
              </div>
            ))}
          </nav>
          <nav className="footer-links" aria-label="Project">
            <ul>
              <li>
                <a href={REPO_URL}>GitHub</a>
              </li>
              <li>
                <a href={RELEASES_URL}>Releases</a>
              </li>
              <li>
                <DocLink doc="docs" />
              </li>
              <li>
                <a href={COMMUNITY_URL}>Community</a>
              </li>
              <li>
                <a href={REPORT_VULNERABILITY_URL}>Report a vulnerability</a>
              </li>
              <li>
                <Link to="/status">{route("/status").label}</Link>
              </li>
              <li>
                <Link to="/faq">{route("/faq").label}</Link>
              </li>
            </ul>
          </nav>
        </div>
      </footer>
    </div>
  );
}
