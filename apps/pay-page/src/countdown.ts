/** The time left as a clock: `4:05` under an hour, `1:04:05` from an hour, hours without a day count
 * (`720:00:00` for 30 days). Latin digits and no unit words, so it needs no translation. */
export function clock(seconds: number): string {
  const s = Math.max(0, Math.floor(seconds));
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const sec = String(s % 60).padStart(2, "0");
  return h > 0 ? `${h}:${String(m).padStart(2, "0")}:${sec}` : `${m}:${sec}`;
}
