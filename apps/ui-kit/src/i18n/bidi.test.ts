import { describe, expect, it } from "vitest";
import { isolateLtrValue, isolateNumbers } from "./bidi";

const LRI = "⁦";
const PDI = "⁩";

describe("left-to-right units in right-to-left text", () => {
  it("isolates an amount with its unit as one piece", () => {
    expect(isolateNumbers("المتاح: 2 551.499 942 64 LTR")).toBe(`المتاح: ${LRI}2 551.499 942 64 LTR${PDI}`);
  });
  it("isolates each figure and a fee rate, and leaves words alone", () => {
    expect(isolateNumbers("خلال نحو 6 كتل · 1 unit/vB")).toBe(`خلال نحو ${LRI}6${PDI} كتل · ${LRI}1 unit/vB${PDI}`);
    expect(isolateNumbers("بدون أرقام")).toBe("بدون أرقام");
  });
  it("keeps the figures of a hyphenated name in the name", () => {
    expect(isolateNumbers("إذا كُسر ML-DSA-65")).toBe("إذا كُسر ML-DSA-65");
    expect(isolateNumbers("مخطط ML-DSA-65 بعد 6 كتل، ثم −5 LTR")).toBe(`مخطط ML-DSA-65 بعد ${LRI}6${PDI} كتل، ثم ${LRI}−5 LTR${PDI}`);
  });
  it("isolates an address whole and does not isolate its digits again", () => {
    const address = isolateLtrValue("ltr1q8c6fshw2ek9v");
    expect(address).toBe(`${LRI}ltr1q8c6fshw2ek9v${PDI}`);
    expect(isolateNumbers(`إلى ${address} مبلغ 5 LTR`)).toBe(`إلى ${address} مبلغ ${LRI}5 LTR${PDI}`);
  });
  it("leaves a value that holds Arabic letters, and an empty one, as it is", () => {
    expect(isolateLtrValue("محمد")).toBe("محمد");
    expect(isolateLtrValue("")).toBe("");
    expect(isolateLtrValue("2 551.499")).toBe("2 551.499");
    expect(isolateLtrValue(isolateLtrValue("abc"))).toBe(`${LRI}abc${PDI}`);
  });
});
