// Text that others wrote, shown as plain words: a payment link's label and message, an invoice's, a
// label in the address book (typed, or imported from a file). Characters that are invisible or that
// change the direction or the lines of the text are taken out, so such text cannot hide, reorder or
// spoof what is shown around it (an address, an amount, a name).

/** Control characters and the line and paragraph separators (U+2028, U+2029): they become a space. */
const BREAKS = /[\p{Cc}\p{Zl}\p{Zp}]/gu;
/** Format characters, removed: the bidirectional marks, embeddings, overrides and isolates, the
 * zero-width space and joiners, the word joiner, the byte order mark, the soft hyphen, tag characters. */
const FORMAT = /\p{Cf}/gu;

/** `s` without invisible, direction or line characters, each run of white space one space, trimmed. */
export function displayText(s: string): string {
  return s.replace(FORMAT, "").replace(BREAKS, " ").replace(/\s+/gu, " ").trim();
}

/** displayText of a label that may be missing: null when there is none, or nothing visible is left. */
export function displayLabel(s: string | null | undefined): string | null {
  const v = s == null ? "" : displayText(s);
  return v === "" ? null : v;
}

/** A fingerprint or a check code in groups of four digits, as it is shown and read aloud. */
export function inFours(code: string): string[] {
  return code.replace(/\s/g, "").match(/.{1,4}/g) ?? [];
}
