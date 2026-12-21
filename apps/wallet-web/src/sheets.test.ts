// Split recovery words on the screens (docs/WALLET.md, "Split recovery words"): the rules every screen of sheets
// shares, and the flows they make: create → sheets → check, and restore from sheets, against a stand-in for the
// service that answers as the real one does (the reasons and figures of docs/RPC.md, "Error reasons").
import { describe, expect, it } from "vitest";
import {
  type Answer,
  advance,
  COUNTS,
  currentNumber,
  DEFAULT_COUNT,
  DEFAULT_THRESHOLD,
  fitThreshold,
  hasWords,
  isLast,
  MAX_SHEETS,
  normalizeSheet,
  parseProblem,
  type SheetProblem,
  SHEET_WORDS,
  sheetLines,
  startEntry,
  submitSheet,
  thresholdsFor,
  validChoice,
} from "./sheets";

const problem = (reason: string, data: Record<string, unknown> = {}): SheetProblem => ({ reason, data });

describe("the choice of sheets", () => {
  it("starts at 2 of 3, as the service does", () => {
    expect([DEFAULT_THRESHOLD, DEFAULT_COUNT]).toEqual([2, 3]);
    expect(SHEET_WORDS).toBe(33);
    expect(validChoice(DEFAULT_THRESHOLD, DEFAULT_COUNT)).toBe(true);
  });

  it("allows 2 to 16 sheets and 2 up to all of them to restore, nothing else", () => {
    expect(validChoice(2, 2)).toBe(true);
    expect(validChoice(16, 16)).toBe(true);
    expect(validChoice(1, 3)).toBe(false);
    expect(validChoice(4, 3)).toBe(false);
    expect(validChoice(2, 17)).toBe(false);
    expect(validChoice(2.5, 3)).toBe(false);
    expect(COUNTS[0]).toBe(2);
    expect(COUNTS[COUNTS.length - 1]).toBe(MAX_SHEETS);
    expect(thresholdsFor(3)).toEqual([2, 3]);
    expect(thresholdsFor(2)).toEqual([2]);
    expect(thresholdsFor(16)).toHaveLength(15);
  });

  it("keeps the threshold valid when the count changes", () => {
    expect(fitThreshold(5, 3)).toBe(3);
    expect(fitThreshold(2, 9)).toBe(2);
    expect(fitThreshold(1, 4)).toBe(2);
    expect(fitThreshold(7, 2)).toBe(2);
    for (const count of COUNTS) for (const threshold of [2, 5, 16]) expect(validChoice(fitThreshold(threshold, count), count)).toBe(true);
  });
});

describe("a sheet as typed", () => {
  it("ignores case, extra spaces and line breaks", () => {
    expect(normalizeSheet("  Academic\tAGE\n  acid ")).toBe("academic age acid");
    expect(hasWords(" \n ")).toBe(false);
    expect(hasWords("acid")).toBe(true);
  });

  it("goes to the browser core one sheet to a line", () => {
    expect(sheetLines(["a  b", " C d "])).toBe("a b\nc d");
  });
});

describe("the browser core's refusal", () => {
  it("is read as its reason and figures", () => {
    const json = JSON.stringify({ code: -8, message: "sheet 2: word 7 is not a word of the sheets' list", data: { reason: "share_unknown_word", share: 2, position: 7 } });
    expect(parseProblem(json)).toEqual({ reason: "share_unknown_word", data: { reason: "share_unknown_word", share: 2, position: 7 } });
  });

  it("is nothing when the sheets are fine, and an unnamed refusal when it cannot be read", () => {
    expect(parseProblem(null)).toBeNull();
    expect(parseProblem(undefined)).toBeNull();
    expect(parseProblem("not json")?.reason).toBe("");
    expect(parseProblem(JSON.stringify({ code: -1, message: "x" }))?.reason).toBe("");
  });
});

describe("entering sheets one at a time", () => {
  it("asks 'Sheet 1', and for exactly as many more as the first valid sheet says", () => {
    let e = startEntry();
    expect(currentNumber(e)).toBe(1);
    expect(isLast(e)).toBe(false);
    const step = advance(e, "A B C", problem("shares_too_few", { needed: 3, got: 1 }));
    expect(step.kind).toBe("more");
    if (step.kind !== "more") return;
    e = step.entry;
    expect(e).toEqual({ given: ["a b c"], needed: 3 });
    expect(currentNumber(e)).toBe(2);
    expect(isLast(e)).toBe(false);
    const second = advance(e, "d e f", problem("shares_too_few", { needed: 3, got: 2 }));
    expect(second.kind).toBe("more");
    if (second.kind !== "more") return;
    expect(isLast(second.entry)).toBe(true);
    expect(advance(second.entry, "g h i", null).kind).toBe("done");
  });

  it("knows the number needed from the start when the choice was just made", () => {
    const e = startEntry(2);
    expect(isLast(e)).toBe(false);
    const step = advance(e, "a", problem("shares_too_few", { needed: 2, got: 1 }));
    expect(step.kind === "more" && isLast(step.entry)).toBe(true);
  });

  it("keeps the entry as it was when a sheet is refused", () => {
    const e = { given: ["a b"], needed: 2 };
    for (const reason of ["share_unknown_word", "share_checksum", "shares_mixed_sets", "share_duplicate", "wrong_password"]) {
      const step = advance(e, "x", problem(reason, { share: 2 }));
      expect(step).toEqual({ kind: "problem", problem: problem(reason, { share: 2 }) });
    }
  });

  it("does not take 'too few' for a sheet that was read when the count does not fit", () => {
    // The answer is about another number of sheets than were given: the screen names it rather than move on.
    const step = advance(startEntry(), "a", problem("shares_too_few", { needed: 2, got: 4 }));
    expect(step.kind).toBe("problem");
    const same = advance({ given: ["a"], needed: 2 }, "b", problem("shares_too_few", { needed: 2, got: 2 }));
    expect(same.kind).toBe("problem");
  });
});

/** A stand-in for the service: a set of `threshold` sheets for one wallet, answering as `checkrecoverysheets`,
 * `createwallet` with `shares` and the browser core's `sheets_problem` do (sheets read before anything else). */
function service(threshold: number, sheets: string[], other = "a different set") {
  const calls: string[][] = [];
  const run = async (list: string[]): Promise<Answer> => {
    calls.push(list);
    for (const [i, s] of list.entries()) {
      const at = i + 1;
      const words = s.split(" ");
      const bad = words.findIndex((w) => w.startsWith("zz"));
      if (bad >= 0) return problem("share_unknown_word", { share: at, position: bad + 1 });
      if (words.length !== SHEET_WORDS) return problem("share_length", { share: at, words: words.length });
      if (s === other) return problem("shares_mixed_sets", { share: at });
      const first = list.indexOf(s);
      if (first !== i) return problem("share_duplicate", { share: at, first: first + 1 });
    }
    if (list.length < threshold) return problem("shares_too_few", { needed: threshold, got: list.length });
    if (list.length > threshold) return problem("shares_too_many", { needed: threshold, got: list.length });
    return list.every((s) => sheets.includes(s)) ? null : "mismatch";
  };
  return { run, calls };
}

const sheet = (name: string) => Array.from({ length: SHEET_WORDS }, (_, i) => `${name}${i}`).join(" ");

describe("create → sheets → check", () => {
  const sheets = [sheet("a"), sheet("b"), sheet("c")];

  it("checks two of three sheets, one at a time, and ends on the second", async () => {
    const svc = service(2, sheets);
    let entry = startEntry(2);
    const first = await submitSheet(entry, sheets[2] as string, svc.run);
    expect(first.kind).toBe("more");
    if (first.kind !== "more") return;
    entry = first.entry;
    expect(currentNumber(entry)).toBe(2);
    const second = await submitSheet(entry, (sheets[0] as string).toUpperCase(), svc.run);
    expect(second.kind).toBe("done");
    // Each call carried the sheets so far, normalized, and nothing else.
    expect(svc.calls).toEqual([[sheets[2]], [sheets[2], sheets[0]]]);
  });

  it("names a wrong word by its position, on the sheet being entered", async () => {
    const svc = service(2, sheets);
    const typo = sheet("a").replace("a7", "zz7");
    const step = await submitSheet(startEntry(2), typo, svc.run);
    expect(step).toEqual({ kind: "problem", problem: problem("share_unknown_word", { share: 1, position: 8 }) });
  });

  it("says the same sheet twice is the same sheet", async () => {
    const svc = service(2, sheets);
    const first = await submitSheet(startEntry(2), sheets[0] as string, svc.run);
    if (first.kind !== "more") throw new Error("expected more");
    const again = await submitSheet(first.entry, sheets[0] as string, svc.run);
    expect(again).toEqual({ kind: "problem", problem: problem("share_duplicate", { share: 2, first: 1 }) });
  });

  it("says when sheets are well formed but not this wallet's", async () => {
    const svc = service(2, sheets);
    const first = await submitSheet(startEntry(2), sheet("x"), svc.run);
    if (first.kind !== "more") throw new Error("expected more");
    expect((await submitSheet(first.entry, sheet("y"), svc.run)).kind).toBe("mismatch");
  });
});

describe("restore from sheets", () => {
  const sheets = [sheet("p"), sheet("q"), sheet("r")];

  it("learns how many are needed from the first valid sheet, then asks for exactly that many", async () => {
    const svc = service(3, sheets);
    let entry = startEntry();
    const seen: number[] = [];
    for (const s of sheets) {
      seen.push(currentNumber(entry));
      const step = await submitSheet(entry, s, svc.run);
      if (step.kind === "more") entry = step.entry;
      else expect(step.kind).toBe("done");
    }
    expect(seen).toEqual([1, 2, 3]);
    expect(entry.needed).toBe(3);
  });

  it("names a sheet of another set, and lets the person enter another in its place", async () => {
    const other = sheet("o");
    const svc = service(2, sheets, other);
    const first = await submitSheet(startEntry(), sheets[0] as string, svc.run);
    if (first.kind !== "more") throw new Error("expected more");
    const wrong = await submitSheet(first.entry, other, svc.run);
    expect(wrong).toEqual({ kind: "problem", problem: problem("shares_mixed_sets", { share: 2 }) });
    expect((await submitSheet(first.entry, sheets[1] as string, svc.run)).kind).toBe("done");
  });

  it("reports a sheet of the wrong length with its figures", async () => {
    const svc = service(2, sheets);
    const step = await submitSheet(startEntry(), "a b c", svc.run);
    expect(step).toEqual({ kind: "problem", problem: problem("share_length", { share: 1, words: 3 }) });
  });
});
