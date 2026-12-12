// Firefox crashes a page's content process (SIGSEGV in Element::GetAttrAssociatedElementsForBindings; stock Firefox
// 153 ESR and 162) once one element's `ariaLabelledByElements`, or another `aria…Elements` getter, has been read from
// two script worlds, such as the page's own and an extension's content script. The wallet never reads these getters,
// so no single extension that does can crash it. This test keeps it so: the end-to-end harness hides the getters from
// the page on Firefox (e2e/harness.ts, guardContext) and would not notice the wallet starting to read them.

import { readdirSync, readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";

const ROOT = fileURLToPath(new URL("../../../", import.meta.url));
const GETTER = /\baria[A-Z][A-Za-z]*Elements?\b/;

describe("the ARIA element-reference getters", () => {
  it("are read nowhere in the wallet or the kit it is built from", () => {
    const readers: string[] = [];
    for (const dir of ["apps/wallet-web/src", "apps/ui-kit/src"]) {
      for (const file of readdirSync(ROOT + dir, { recursive: true, encoding: "utf8" })) {
        if (!/\.(ts|tsx)$/.test(file) || /\.test\.ts$/.test(file)) continue;
        const match = readFileSync(`${ROOT}${dir}/${file}`, "utf8").match(GETTER);
        if (match) readers.push(`${dir}/${file}: ${match[0]}`);
      }
    }
    expect(readers).toEqual([]);
  });
});
