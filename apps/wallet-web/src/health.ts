// Wallet health, reorganisation notices, message signatures and the CSV download, in words
// (docs/WALLET.md, "Wallet health", "Reorganisation notices", "Signing messages", "Exporting the
// history"). A health check is not a guarantee: these say what was checked, never that all is well.

import { formatNumber, networkName, type Tone } from "@ltr/ui-kit";
import type { WalletEvent, WalletHealth } from "./api";
import { t as tr } from "./i18n/t";

const DAY = 86_400;

/** How long ago the recovery words were last checked, in words. */
export function backupText(b: WalletHealth["backup"]): { tone: Tone; text: string } {
  if (!b.has_words) return { tone: "muted", text: tr("health.this_wallet_has_no_recovery_words") };
  if (b.last_verified === null || b.days_since === null) {
    return { tone: "warn", text: tr("health.your_paper_copy_of_the_recovery") };
  }
  const ago =
    b.days_since === 0 ? "today" : b.days_since === 1 ? "yesterday" : tr("health.v0_days_ago", { v0: formatNumber(b.days_since) });
  if (b.check_due) {
    return {
      tone: "warn",
      text: tr("health.your_paper_copy_was_last_checked", { ago, v1: formatNumber(b.reminder_days) }),
    };
  }
  return { tone: "ok", text: tr("health.your_paper_copy_was_last_checked_2", { ago }) };
}

/** One line for the top of the health card: how many findings, never "all is well". */
export function healthHeadline(h: Pick<WalletHealth, "findings">): { tone: Tone; text: string } {
  const n = h.findings.length;
  if (n === 0) return { tone: "ok", text: tr("health.none_of_the_checks_below_found") };
  return {
    tone: "warn",
    text: n === 1 ? tr("health.one_thing_needs_your_attention") : tr("health.n_things_need_your_attention", { n: formatNumber(n) }),
  };
}

/** A count as figures, with the text for one or for more. */
function counted(m: RegExpMatchArray, one: string, many: (n: string) => string): string {
  const n = Number(m[1]);
  return n === 1 ? one : many(formatNumber(n));
}

/** The chain a key pool warning names, in words. */
const chainWords = (chain: string | undefined) => (chain === "change" ? tr("health.chain_change") : tr("health.chain_receiving"));

/** The findings the wallet service writes (lowercase, for an operator, with command lines), each matched by
 * its opening words and said in this app's words. */
const FINDINGS: [RegExp, (m: RegExpMatchArray) => string][] = [
  [/^the recovery words have never been checked/, () => tr("health.finding_words_never_checked")],
  [
    /^the recovery words were last checked (\d+) days? ago/,
    (m) => tr("health.finding_words_checked_days_ago", { n: formatNumber(Number(m[1])) }),
  ],
  [
    /^only (\d+) unused (receive|change) keys left: export more from the signing wallet/,
    (m) => tr("health.finding_keys_left_watch_only", { n: formatNumber(Number(m[1])), chain: chainWords(m[2]) }),
  ],
  [
    /^only (\d+) unused (receive|change) keys left: export more multisig keys/,
    (m) => tr("health.finding_keys_left_multisig", { n: formatNumber(Number(m[1])), chain: chainWords(m[2]) }),
  ],
  [/^payments may have arrived beyond the addresses/, () => tr("health.finding_beyond_watched_addresses")],
  [
    /^(\d+) payment\(s\) this wallet sent have waited more than 24 hours/,
    (m) => counted(m, tr("health.finding_one_sent_waiting"), (n) => tr("health.finding_n_sent_waiting", { n })),
  ],
  [
    /^(\d+) incoming payment\(s\) have waited more than 24 hours/,
    (m) => counted(m, tr("health.finding_one_incoming_waiting"), (n) => tr("health.finding_n_incoming_waiting", { n })),
  ],
  [
    /^(\d+) reorganisation\(s\) in the last 7 days/,
    (m) => counted(m, tr("health.finding_one_chain_change"), (n) => tr("health.finding_n_chain_changes", { n })),
  ],
  [
    /^(\d+) webhook event\(s\) were given up on/,
    (m) => counted(m, tr("health.finding_one_webhook_given_up"), (n) => tr("health.finding_n_webhooks_given_up", { n })),
  ],
  [
    /^webhook delivery is failing; (\d+) event\(s\) wait/,
    (m) => counted(m, tr("health.finding_webhooks_failing_one"), (n) => tr("health.finding_webhooks_failing_n", { n })),
  ],
  [/^not in touch with the node: (.+)$/s, (m) => tr("health.finding_not_in_touch", { error: m[1] })],
  [
    /^the wallet is catching up with the node \(block (\d+|none) of (\d+)\)/,
    (m) =>
      tr("health.finding_catching_up", {
        at: formatNumber(m[1] === "none" ? 0 : Number(m[1])),
        tip: formatNumber(Number(m[2])),
      }),
  ],
  [/^the wallet has not finished a sync with the node/, () => tr("health.finding_no_sync_yet")],
];

/** A finding of `getwallethealth` as the page says it: a known one in this app's words, any other as the
 * service wrote it, with its first letter capitalised. */
export function findingText(finding: string): string {
  for (const [pattern, say] of FINDINGS) {
    const m = finding.match(pattern);
    if (m) return say(m);
  }
  return finding.charAt(0).toUpperCase() + finding.slice(1);
}

/** Reorganisations of the last `days` days that took this wallet's transactions out, newest first. */
export function recentReorgs(events: WalletEvent[], now: number, days = 7): WalletEvent[] {
  return events.filter((e) => e.kind === "reorg" && e.time + days * DAY >= now).sort((a, b) => b.time - a.time);
}

/** A reorganisation notice in words. */
export function reorgText(e: WalletEvent): string {
  const n = e.txs.length;
  const blocks = `${formatNumber(e.blocks)} ${e.blocks === 1 ? tr("health.block") : tr("health.blocks")}`;
  const back = e.txs.filter((t) => t.status === "confirmed").length;
  const txs = tr("health.v0_of_your_transactions", { v0: formatNumber(n) });
  const now =
    back === n
      ? n === 1
        ? tr("health.it_is_in_a_block_again")
        : tr("health.all_are_in_blocks_again")
      : n - back === 1
        ? tr("health.one_is_not_in_a_block")
        : tr("health.n_are_not_in_a_block", { n: formatNumber(n - back) });
  return tr("health.the_chain_changed_blocks_were_replaced", { blocks, txs, now });
}

/** The longest message the wallet signs, in bytes of UTF-8 (SPEC [WAL-11]). */
export const MAX_MESSAGE_BYTES = 65_536;

/** The size of `text` as signed: UTF-8 bytes, unchanged (no trimming, no line-end changes). */
export function messageBytes(text: string): number {
  return new TextEncoder().encode(text).length;
}

/** The contents of a downloaded history file: a UTF-8 byte order mark, so a spreadsheet that guesses
 * the encoding (Excel opening a .csv) reads labels such as "Miete März" as written, then the CSV. */
export function csvFileText(csv: string): string {
  return `\uFEFF${csv}`;
}

/** The name of a downloaded history file, with the network as people know it ("lataris-testnet-…"). */
export function csvFileName(network: string, at: Date): string {
  return `lataris-${networkName(network)}-transactions-${at.toISOString().slice(0, 10)}.csv`;
}
