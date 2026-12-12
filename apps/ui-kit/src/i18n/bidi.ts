// Right-to-left sentences with figures in them: a number with its unit ("2 551.499 942 64 LTR"), an address or a hash
// is one left-to-right unit. Wrapped in the isolates U+2066 and U+2069 (as `<bdi dir="ltr">` does in markup), the
// neighbouring Arabic neither reorders its characters nor moves its punctuation. For text that is not markup
// (a catalogue sentence filled with its values); in left-to-right languages nothing is added.

const LRI = "⁦";
const PDI = "⁩";
/** A number (groups separated by spaces, points or commas, optionally signed) with a unit that follows it. */
const NUMBER_RUN = /[+\-−]?\d(?:[\d.,    ]*\d)?(?:[   ](?:LTR|unit\/vB|vB)\b)?/g;
const RTL_LETTER = /[֐-ࣿיִ-﷿ﹰ-ﻼ]/;
const ISOLATED = /⁦[^⁩]*⁩/g;

/** `value` as one left-to-right unit when it has Latin letters and no right-to-left ones (an address, a hash); figures are `isolateNumbers`'s. */
export function isolateLtrValue(value: string): string {
  return value !== "" && /[A-Za-z]/.test(value) && !RTL_LETTER.test(value) && !value.includes(LRI) ? `${LRI}${value}${PDI}` : value;
}

/** Every number with its unit in `text`, outside what is already isolated, as one left-to-right unit. */
export function isolateNumbers(text: string): string {
  let out = "";
  let last = 0;
  for (const m of text.matchAll(ISOLATED)) {
    out += text.slice(last, m.index).replace(NUMBER_RUN, (run) => `${LRI}${run}${PDI}`) + m[0];
    last = (m.index ?? 0) + m[0].length;
  }
  return out + text.slice(last).replace(NUMBER_RUN, (run) => `${LRI}${run}${PDI}`);
}
