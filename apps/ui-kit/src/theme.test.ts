import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { applyTheme, getTheme, parseTheme, setTheme, THEME_KEY, THEMES } from "./theme";

/** A document element with a class list, and a localStorage in a map. */
function fakes() {
  const classes = new Set<string>();
  const root = {
    classList: {
      add: (c: string) => void classes.add(c),
      remove: (c: string) => void classes.delete(c),
    },
  } as unknown as HTMLElement;
  const data = new Map<string, string>();
  const storage = {
    getItem: (k: string) => data.get(k) ?? null,
    setItem: (k: string, v: string) => void data.set(k, v),
    removeItem: (k: string) => void data.delete(k),
  };
  return { classes, root, data, storage };
}

describe("the theme choice", () => {
  let f: ReturnType<typeof fakes>;
  beforeEach(() => {
    f = fakes();
    vi.stubGlobal("localStorage", f.storage);
    vi.stubGlobal("document", { documentElement: f.root });
  });
  afterEach(() => vi.unstubAllGlobals());

  it("offers system, light and dark, and reads anything else as system", () => {
    expect(THEMES).toEqual(["system", "light", "dark"]);
    expect(parseTheme("dark")).toBe("dark");
    expect(parseTheme("light")).toBe("light");
    for (const bad of [null, undefined, "", "Dark", "sepia", 3, {}]) expect(parseTheme(bad)).toBe("system");
  });

  it("puts one scheme class on the page, and none for the system's", () => {
    applyTheme("dark", f.root);
    expect([...f.classes]).toEqual(["scheme-dark"]);
    applyTheme("light", f.root);
    expect([...f.classes]).toEqual(["scheme-light"]);
    applyTheme("system", f.root);
    expect([...f.classes]).toEqual([]);
  });

  it("keeps the choice, and forgets it for the system's", () => {
    expect(getTheme()).toBe("system");
    setTheme("dark");
    expect(f.data.get(THEME_KEY)).toBe("dark");
    expect(getTheme()).toBe("dark");
    expect([...f.classes]).toEqual(["scheme-dark"]);
    setTheme("system");
    expect(f.data.has(THEME_KEY)).toBe(false);
    expect([...f.classes]).toEqual([]);
  });

  it("still shows the choice where storage is refused", () => {
    vi.stubGlobal("localStorage", {
      getItem: () => {
        throw new Error("denied");
      },
      setItem: () => {
        throw new Error("denied");
      },
      removeItem: () => {
        throw new Error("denied");
      },
    });
    setTheme("light");
    expect([...f.classes]).toEqual(["scheme-light"]);
    expect(getTheme()).toBe("system");
  });
});
