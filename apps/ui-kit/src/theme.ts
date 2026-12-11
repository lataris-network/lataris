// The light/dark choice: the system's (the default) or one picked by hand, kept in this browser.
// A hand-picked scheme is a class on <html> (`scheme-light` or `scheme-dark`, styles.css section 3);
// "system" has none, so the page follows prefers-color-scheme, live.
//
// Call applyStoredTheme() once before the first render (main.tsx); a picker calls setTheme().

/** What a person can choose. */
export type Theme = "system" | "light" | "dark";

export const THEMES: readonly Theme[] = ["system", "light", "dark"];

/** The localStorage key of the choice. */
export const THEME_KEY = "ltr.theme";

const CLASS: Record<Exclude<Theme, "system">, string> = { light: "scheme-light", dark: "scheme-dark" };

/** `value` as a theme, or "system" for anything else (an old, damaged or foreign entry). */
export function parseTheme(value: unknown): Theme {
  return value === "light" || value === "dark" ? value : "system";
}

function store(): Storage | null {
  try {
    return typeof localStorage === "undefined" ? null : localStorage;
  } catch {
    return null;
  }
}

/** The saved choice: "system" when there is none, or storage is not there. */
export function getTheme(): Theme {
  try {
    return parseTheme(store()?.getItem(THEME_KEY));
  } catch {
    return "system";
  }
}

/** Show `theme` on `root` (the document element): its class, and nothing else of the page changes. */
export function applyTheme(theme: Theme, root: Pick<HTMLElement, "classList"> | undefined = globalThis.document?.documentElement): void {
  if (!root) return;
  for (const c of Object.values(CLASS)) root.classList.remove(c);
  if (theme !== "system") root.classList.add(CLASS[theme]);
}

/** Show the saved choice. */
export function applyStoredTheme(): Theme {
  const theme = getTheme();
  applyTheme(theme);
  return theme;
}

/** Choose `theme`: shown at once and kept for the next visit. A browser that refuses storage still
 * shows it, for this visit. */
export function setTheme(theme: Theme): void {
  applyTheme(theme);
  try {
    if (theme === "system") store()?.removeItem(THEME_KEY);
    else store()?.setItem(THEME_KEY, theme);
  } catch {
    // Storage refused: the choice lasts as long as this page.
  }
}
