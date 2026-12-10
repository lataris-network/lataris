import { describe, expect, it } from "vitest";
import type { WalletEvent } from "./api";
import {
  backupText,
  csvFileName,
  csvFileText,
  findingText,
  healthHeadline,
  messageBytes,
  recentReorgs,
  reorgText,
} from "./health";

const backup = { has_words: true, reminder_days: 90 };

describe("wallet health in words", () => {
  it("never says a backup was checked when it was not", () => {
    expect(backupText({ ...backup, last_verified: null, days_since: null, check_due: true })).toEqual({
      tone: "warn",
      text: "Your recovery words have never been checked against this wallet.",
    });
    expect(backupText({ ...backup, last_verified: 1, days_since: 0, check_due: false })).toEqual({
      tone: "ok",
      text: "Your recovery words were last checked today.",
    });
    expect(backupText({ ...backup, last_verified: 1, days_since: 91, check_due: true }).text).toBe(
      "Your recovery words were last checked 91 days ago. Check them again at least every 90 days.",
    );
    expect(backupText({ ...backup, has_words: false, last_verified: null, days_since: null, check_due: false }).tone).toBe(
      "muted",
    );
  });

  it("counts findings and never claims everything is fine", () => {
    expect(healthHeadline({ findings: [] }).text).not.toMatch(/healthy|safe|all is well|guarantee/i);
    expect(healthHeadline({ findings: ["a"] })).toEqual({ tone: "warn", text: "1 thing needs your attention." });
    expect(healthHeadline({ findings: ["a", "b"] }).text).toBe("2 things need your attention.");
  });

  it("says the service's findings in the app's words, with no command lines", () => {
    const said = (f: string) => findingText(f);
    expect(
      said(
        'the recovery words have never been checked against this wallet: check your paper copy (Settings, "Check my paper copy", or ltr-wallet-cli call testrestore -)',
      ),
    ).toBe("Your recovery words have never been checked against this wallet. Check them in Settings.");
    expect(said("the recovery words were last checked 120 days ago: check your paper copy again")).toBe(
      "Your recovery words were last checked 120 days ago. Check them again in Settings.",
    );
    expect(
      said(
        "only 12 unused change keys left: export more from the signing wallet (ltr-wallet-cli export-watch --start 500, or exportwatchkeys with start 500) and importwatchkeys them",
      ),
    ).toBe("Only 12 unused change keys are left. Export more from the signing wallet and add them to this watch-only wallet.");
    expect(
      said(
        "only 3 unused receive keys left: export more multisig keys from every cosigner (exportmultisigkeys with start 9, or ltr-wallet-cli export-watch --multisig --start 9) and importmultisigkeys them, in setup order",
      ),
    ).toBe("Only 3 unused receiving keys are left. Export more keys from every cosigner and add them, in the order of the setup.");
    expect(said("1 payment(s) this wallet sent have waited more than 24 hours for a block: speed them up (bumpfee, cpfp) or wait")).toBe(
      "1 payment you sent has waited more than 24 hours for a block. Open it in History to speed it up, or wait.",
    );
    expect(said("2 incoming payment(s) have waited more than 24 hours for a block: the sender can speed them up, or you can with cpfp; or wait")).toBe(
      "2 incoming payments have waited more than 24 hours for a block. The sender can speed them up, or you can from History. Or wait.",
    );
    expect(said("1 reorganisation(s) in the last 7 days took this wallet's transactions out of the chain: look at listwalletevents")).toBe(
      "1 chain change in the last 7 days took this wallet’s transactions out of the chain.",
    );
    expect(said("webhook delivery is failing; 4 event(s) wait (ltr-wallet-cli invoice webhooks)")).toBe(
      "Webhook delivery is failing. 4 events are waiting.",
    );
    expect(said("not in touch with the node: connection refused")).toBe("The wallet is not in touch with the node: connection refused");
    expect(
      said(
        "the wallet is catching up with the node (block none of 900): balances, waiting payments and reorganisations are not up to date until it is done",
      ),
    ).toBe(
      "The wallet is catching up with the node (block 0 of 900). Balances, waiting payments and chain changes are not up to date until it is done.",
    );
    // A finding this app does not know yet: the service's words, starting with a capital.
    expect(said("a new check found something")).toBe("A new check found something");
    for (const f of [
      "the recovery words have never been checked against this wallet: check your paper copy (Settings, \"Check my paper copy\", or ltr-wallet-cli call testrestore -)",
      "1 reorganisation(s) in the last 7 days took this wallet's transactions out of the chain: look at listwalletevents",
    ]) {
      expect(said(f)).not.toMatch(/ltr-wallet-cli|paper copy|listwalletevents|cpfp|bumpfee/);
    }
  });
});

describe("reorganisation notices", () => {
  const event = (id: number, time: number, statuses: ("confirmed" | "pending" | "unknown")[]): WalletEvent => ({
    id,
    time,
    kind: "reorg",
    fork_height: 99,
    blocks: 2,
    txs: statuses.map((status, i) => ({ txid: `${i}`.repeat(64), height_before: 100 + i, status })),
    summary: "",
  });
  const now = 1_000_000_000;

  it("shows the last seven days, newest first", () => {
    const old = event(1, now - 8 * 86_400, ["pending"]);
    const a = event(2, now - 7 * 86_400, ["pending"]);
    const b = event(3, now - 10, ["pending"]);
    expect(recentReorgs([old, a, b], now).map((e) => e.id)).toEqual([3, 2]);
  });

  it("says what is out of the chain now", () => {
    expect(reorgText(event(1, now, ["pending", "unknown"]))).toBe(
      "The chain changed. 2 blocks were replaced, with 2 of your transactions in them. 2 are not in a block now. They may confirm again, or never.",
    );
    expect(reorgText(event(1, now, ["confirmed"]))).toBe(
      "The chain changed. 2 blocks were replaced, with 1 of your transactions in them. It is in a block again.",
    );
    expect(reorgText(event(1, now, ["confirmed", "pending"]))).toBe(
      "The chain changed. 2 blocks were replaced, with 2 of your transactions in them. 1 is not in a block now. It may confirm again, or never.",
    );
  });
});

describe("message signatures (SPEC [WAL-11])", () => {
  it("counts UTF-8 bytes, as signed", () => {
    expect(messageBytes("abc")).toBe(3);
    expect(messageBytes("ü✓")).toBe(5);
    expect(messageBytes("a\r\n")).toBe(3);
  });
});

it("starts the CSV file with a UTF-8 byte order mark, so a spreadsheet reads labels as UTF-8", async () => {
  const text = csvFileText("label\r\nMiete März\r\n");
  expect(text.charCodeAt(0)).toBe(0xfeff);
  const bytes = new Uint8Array(await new Blob([text]).arrayBuffer());
  expect([...bytes.slice(0, 3)]).toEqual([0xef, 0xbb, 0xbf]);
  expect(text.slice(1)).toBe("label\r\nMiete März\r\n");
});

it("names the CSV file by network and day", () => {
  expect(csvFileName("regtest", new Date(Date.UTC(2026, 11, 7, 23, 0)))).toBe("lataris-regtest-transactions-2026-12-07.csv");
  expect(csvFileName("devnet", new Date(Date.UTC(2026, 11, 7, 23, 0)))).toBe("lataris-testnet-transactions-2026-12-07.csv");
});
