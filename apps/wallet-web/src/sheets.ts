// Split recovery words on the screens (docs/WALLET.md, "Split recovery words"; SPEC [WAL-16]): the plain rules every
// screen of sheets shares, kept apart from the screens so that they can be tested without a page.
//
// A sheet is 33 words (SLIP-39). The wallet makes `count` of them, any `threshold` of which restore it. Sheets are
// entered one at a time: the service (or the browser wallet's core) reads each as it comes, and the first valid
// sheet tells how many are needed (`shares_too_few`, with `needed`), so the screens never decode a sheet themselves
// and carry no word list: a word that is not on the list is named by its position (`share_unknown_word`).

/** Words on one sheet of a Lataris wallet. */
export const SHEET_WORDS = 33;
/** The default choice: any 2 of 3. */
export const DEFAULT_THRESHOLD = 2;
export const DEFAULT_COUNT = 3;
/** The fewest sheets that restore a wallet, and the most sheets a set may have. */
export const MIN_NEEDED = 2;
export const MAX_SHEETS = 16;

/** A sheet as typed or pasted: lower case, one space between words. */
export function normalizeSheet(text: string): string {
  return text.toLowerCase().split(/\s+/u).filter(Boolean).join(" ");
}

/** Whether a sheet was typed at all (the rest is for the service to judge). */
export function hasWords(text: string): boolean {
  return normalizeSheet(text) !== "";
}

/** The sheets of a list as one text, a sheet to a line (what the browser wallet's core reads). */
export function sheetLines(sheets: readonly string[]): string {
  return sheets.map(normalizeSheet).join("\n");
}

/** `2 ≤ threshold ≤ count ≤ 16`. */
export function validChoice(threshold: number, count: number): boolean {
  return Number.isInteger(threshold) && Number.isInteger(count) && threshold >= MIN_NEEDED && threshold <= count && count <= MAX_SHEETS;
}

/** The threshold that stays valid when the count changes: never above the count, never below 2. */
export function fitThreshold(threshold: number, count: number): number {
  return Math.min(Math.max(threshold, MIN_NEEDED), Math.max(count, MIN_NEEDED));
}

/** The choices of a count: 2 to 16 sheets. */
export const COUNTS: readonly number[] = Array.from({ length: MAX_SHEETS - 1 }, (_, i) => i + MIN_NEEDED);

/** The thresholds a count allows: 2 up to the count. */
export function thresholdsFor(count: number): number[] {
  return Array.from({ length: Math.max(count, MIN_NEEDED) - MIN_NEEDED + 1 }, (_, i) => i + MIN_NEEDED);
}

/** What a refused sheet says: the reason and the figures (`share`, `position`, `needed`, `got` ...). */
export interface SheetProblem {
  reason: string;
  data: Record<string, unknown>;
}

/** The browser wallet core's `sheets_problem` answer (null, or `{code, message, data: {reason, ...}}` as JSON). */
export function parseProblem(json: string | null | undefined): SheetProblem | null {
  if (json === null || json === undefined) return null;
  try {
    const v = JSON.parse(json) as { data?: Record<string, unknown> | null };
    const data = v.data ?? {};
    const reason = typeof data.reason === "string" ? data.reason : "";
    return { reason, data };
  } catch {
    return { reason: "", data: {} };
  }
}

/** The sheets entered so far in a restore or a check, and how many the set needs (null until a sheet has said). */
export interface Entry {
  /** Sheets read correctly, normalized. Secret: dropped as soon as the screen is done with them. */
  given: string[];
  needed: number | null;
}

/** An entry with no sheet yet; `needed` is known where the person chose it (the check right after creation). */
export function startEntry(needed: number | null = null): Entry {
  return { given: [], needed };
}

/** The number of the sheet being entered (1-based). */
export const currentNumber = (e: Entry): number => e.given.length + 1;

/** The sheet being entered completes the set, so the next answer restores or checks. */
export const isLast = (e: Entry): boolean => e.needed !== null && currentNumber(e) >= e.needed;

export type Step =
  /** A good sheet, and more are needed: the new entry holds it. */
  | { kind: "more"; entry: Entry }
  /** Every sheet needed is in and nothing is wrong with them: the screen goes on (restore, or the check's answer). */
  | { kind: "done" }
  /** The sheet was refused: the entry is as it was. */
  | { kind: "problem"; problem: SheetProblem };

/**
 * What the answer to `[...entry.given, sheet]` means. `answer` is null when the whole list was accepted, else the
 * reason it was refused. "Too few" with the right number given is no refusal: the sheet was read, and the set needs
 * more.
 */
export function advance(entry: Entry, sheet: string, answer: SheetProblem | null): Step {
  if (answer === null) return { kind: "done" };
  if (answer.reason === "shares_too_few") {
    const got = answer.data.got;
    const needed = answer.data.needed;
    if (typeof needed === "number" && needed > entry.given.length + 1 && (got === undefined || got === entry.given.length + 1)) {
      return { kind: "more", entry: { given: [...entry.given, normalizeSheet(sheet)], needed } };
    }
  }
  return { kind: "problem", problem: answer };
}

/** What `run` answers for a list of sheets: null (accepted), or why not. "mismatch": well formed, but not this wallet's. */
export type Answer = SheetProblem | null | "mismatch";

export type Submitted =
  | { kind: "more"; entry: Entry }
  | { kind: "done" }
  | { kind: "problem"; problem: SheetProblem }
  | { kind: "mismatch" };

/**
 * One sheet entered: `run` is asked about the sheets given so far and this one (a restore, a check at the service,
 * or the browser core's reading of them), and its answer says whether to ask for another sheet, go on, or name what
 * is wrong. A refused sheet leaves the entry as it was, so the person corrects that sheet and no other.
 */
export async function submitSheet(entry: Entry, text: string, run: (sheets: string[]) => Promise<Answer>): Promise<Submitted> {
  const sheet = normalizeSheet(text);
  const answer = await run([...entry.given, sheet]);
  if (answer === "mismatch") return { kind: "mismatch" };
  const step = advance(entry, sheet, answer);
  return step;
}
