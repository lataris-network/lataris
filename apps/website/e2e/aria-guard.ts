// Firefox's content process crashes (SIGSEGV: a null write in Element::GetAttrAssociatedElementsForBindings; stock
// Firefox 153 ESR and 162 and Playwright's Firefox 159 alike) once one element's `ariaLabelledByElements`, or another
// `aria…Elements` getter, has been read from two script worlds: here Playwright's isolated world, which reads it to
// find elements by role and name, and the page's own world, where axe reads it. The site never reads these getters.
// On Firefox each test's context hides them from the page's world before the page runs, so axe reads the aria-*
// attributes instead (they name the same elements) and only the isolated world reads the getters. The wallet's
// suite does the same (apps/wallet-web/e2e/harness.ts, guardContext). Other engines are left as they are.

import { type BrowserContext, expect, type Page } from "@playwright/test";

/** The ARIA element-reference getters (`ariaLabelledByElements`, `ariaDescribedByElements`, …). */
const ARIA_ELEMENTS_GETTER = /^aria[A-Z]\w*Elements$/;

const isFirefox = (context: BrowserContext) => context.browser()?.browserType().name() === "firefox";

/** On Firefox, hide the getters from the page's world in every page of `context` (a spec's beforeEach). */
export async function guardContext(context: BrowserContext) {
  if (!isFirefox(context)) return;
  await context.addInitScript((source) => {
    const getter = new RegExp(source);
    const proto = Element.prototype as unknown as Record<string, unknown>;
    for (const name of Object.getOwnPropertyNames(Element.prototype)) if (getter.test(name)) delete proto[name];
  }, ARIA_ELEMENTS_GETTER.source);
}

/** Before axe runs on Firefox: the page's context has the guard (or axe would crash the page). */
export async function expectGuarded(page: Page) {
  if (!isFirefox(page.context())) return;
  const shown = await page.evaluate(
    (source) => Object.getOwnPropertyNames(Element.prototype).filter((n) => new RegExp(source).test(n)),
    ARIA_ELEMENTS_GETTER.source,
  );
  expect(shown, "on Firefox, the spec guards its context (test.beforeEach with guardContext), or axe crashes the page").toEqual([]);
}
