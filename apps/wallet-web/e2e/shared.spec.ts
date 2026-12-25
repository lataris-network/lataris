// A shared wallet, 2 of 3, from its own pages (docs/WALLET.md, "Shared wallets"): three wallet services, one browser
// each, make their keys (one of them reloads the page while its words are shown), hand out their key files, compare the
// fingerprint, make the wallet, save its setup file, receive coins, and pay: the
// first signs and passes the payment on as a file, the second opens it, reads it, signs and sends. Then the three add more
// keys, and a fourth service makes a shared wallet from a wrong setup, removes it, sets its keys aside and restores the
// first device's wallet from its words and the newest setup file. Same order of calls as bins/ltr-walletd/tests/shared.rs.
import { readFileSync } from "node:fs";
import { expect, type Page, test } from "@playwright/test";
import { accessible, fitsWidth, loadState, loginLink, mine, newContext, rpc, waitFor, type WalletService } from "./harness";

const s = loadState();
const PASSWORD = "shared wallet password";
// A runner's debug build takes about 22 s to make one device's 2,000 keys, and makes them again to find this device in the
// setup (the fingerprint, then the wallet): a step of three devices has more than the usual 90 s.
test.describe.configure({ mode: "serial", timeout: 300_000 });
const KEYS_MS = 120_000;

const pages: Page[] = [];
type SavedFile = { name: string; buffer: Buffer; mimeType: string };
let keyFiles: SavedFile[] = [];
const fingerprints: string[] = [];
let payment: SavedFile;
/** The first device's recovery words, and the newest setup file. */
let firstWords: string[] = [];
let setupFile: SavedFile;

async function saved(page: Page, button: string): Promise<SavedFile> {
  const [download] = await Promise.all([page.waitForEvent("download"), page.getByRole("button", { name: button, exact: true }).click()]);
  return { name: download.suggestedFilename(), buffer: readFileSync((await download.path()) ?? ""), mimeType: "application/json" };
}

test.beforeAll(async ({ browser }) => {
  for (const w of s.shared) {
    const context = await newContext(browser, { baseURL: w.origin, acceptDownloads: true });
    const page = await context.newPage();
    await page.goto(await loginLink(w));
    pages.push(page);
  }
});

/** From the start screen to the other cosigners' key files: this device's key file and its words. */
async function makeKeys(page: Page): Promise<{ file: SavedFile; words: string[] }> {
  await page.getByRole("link", { name: "Create a shared wallet" }).first().click();
  await expect(page.getByRole("heading", { level: 1, name: "Create a shared wallet" })).toBeVisible();
  await expect(page.getByText("Any 2 of the 3 devices must sign each payment. One device alone cannot spend.")).toBeVisible();
  await accessible(page);
  await page.getByRole("button", { name: "Continue" }).click();
  await page.getByLabel("Wallet password", { exact: true }).fill(PASSWORD);
  await page.getByLabel("Type it again").fill(PASSWORD);
  await page.getByRole("button", { name: "Make my keys" }).click();
  // While they are made the page says so, and how long it can take.
  await expect(page.getByText("This can take up to a minute on a slow computer. Keep this page open.")).toBeVisible();
  await expect(page.getByRole("button", { name: "Making your keys…" })).toBeDisabled();
  const list = page.getByRole("list", { name: "Recovery words, in order" });
  await expect(list).toBeVisible({ timeout: KEYS_MS });
  if (page === pages[0]) {
    // A page reloaded while the words are shown: the keys wait, and the same words come back with the password.
    const before = await page.locator(".words li").allTextContents();
    await page.reload();
    await page.getByRole("button", { name: "Continue" }).click();
    await expect(page.getByText("The 24 recovery words of these keys were never checked.")).toBeVisible();
    await page.getByLabel("Wallet password", { exact: true }).fill(PASSWORD);
    await page.getByRole("button", { name: "Show the words again" }).click();
    await expect(list).toBeVisible({ timeout: KEYS_MS });
    expect(await page.locator(".words li").allTextContents()).toEqual(before);
  }
  const words = await page.locator(".words li").allTextContents();
  expect(words).toHaveLength(24);
  await page.getByLabel("I have written down all 24 words, in order.").check();
  await page.getByRole("button", { name: "Continue" }).click();
  // The wallet service picks the three words: their fields come with its answer.
  const fields = page.getByLabel(/^Word \d+$/);
  await expect(fields).toHaveCount(3);
  for (const field of await fields.all()) {
    const n = Number((await field.getAttribute("id"))?.replace("word-", ""));
    await field.fill(words[n - 1] ?? "");
  }
  await page.getByRole("button", { name: "Check" }).click();
  const file = await saved(page, "Save your key file");
  await page.getByRole("button", { name: "Continue" }).click();
  return { file, words };
}

test("each device makes its own keys, shows its words, checks them and saves its key file", async () => {
  // Three devices, each on its own: at the same time, as three people would.
  const made = await Promise.all(pages.map(makeKeys));
  keyFiles = made.map((m) => m.file);
  firstWords = made[0]?.words ?? [];
  expect(keyFiles).toHaveLength(3);
});

/** Where the settings of a shared wallet take the next key files (other sections have files of their own to pick). */
const NEXT_FILES = '.cosigner-slots input[type="file"]';

/** Give a page the key files of the other cosigners, one after the other. */
async function addFiles(page: Page, files: SavedFile[], input = 'input[type="file"]') {
  let added = 0;
  for (const file of files) {
    await page.locator(input).first().setInputFiles(file);
    // Taken before the next one: the first field left is then the next file's.
    await expect(page.getByRole("button", { name: "Use another file" })).toHaveCount(++added);
  }
}

test("each device adds the other key files, in whatever order, and sees the same fingerprint", async () => {
  for (const [i, page] of pages.entries()) {
    const others = keyFiles.filter((_, j) => j !== i);
    await addFiles(page, i === 1 ? others.reverse() : others);
    await page.getByRole("button", { name: "Compare the setup" }).click();
    await expect(page.locator(".fingerprint .compare-code")).toBeVisible({ timeout: KEYS_MS });
    const fingerprint = (await page.locator(".fingerprint .compare-code").textContent()) ?? "";
    expect(fingerprint).toMatch(/^[0-9a-f]{4}( [0-9a-f]{4}){9}$/);
    fingerprints.push(fingerprint);
    await expect(page.getByText("This page cannot prove that the fingerprint it shows is the real one.")).toBeVisible();
    await expect(page.getByRole("button", { name: "Create the shared wallet" })).toBeDisabled();
    await fitsWidth(page);
  }
  expect(new Set(fingerprints).size).toBe(1);
});

test("after the tick each device makes the wallet, saves its setup file and says so", async () => {
  for (const page of pages) {
    await page.getByLabel("The fingerprint is the same on every device").check();
    await page.getByRole("button", { name: "Create the shared wallet" }).click();
    await expect(page.getByRole("heading", { level: 1, name: "Save the setup file" })).toBeVisible({ timeout: KEYS_MS });
    await expect(page.getByRole("button", { name: "Continue" })).toBeDisabled();
    const setup = JSON.parse((await saved(page, "Save the setup file")).buffer.toString("utf8")) as { setup_id: string };
    expect(setup.setup_id).toBe(fingerprints[0]?.replaceAll(" ", ""));
    await page.getByLabel("I have saved the setup file").check();
    await page.getByRole("button", { name: "Continue" }).click();
    await expect(page.getByRole("heading", { level: 1, name: "Your shared wallet is ready" })).toBeVisible();
  }
  for (const w of s.shared) {
    const info = await rpc<{ kind: string; multisig: { threshold: number; setup_saved: boolean } }>(w, "getwalletinfo");
    expect(info.kind).toBe("multisig");
    expect(info.multisig).toMatchObject({ threshold: 2, setup_saved: true });
  }
});

/** Once the wallet's scan has ended at the node's tip: a new shared wallet hands out no address before. */
async function scanned(w: WalletService) {
  type Info = { synced_height: number | null; node_height: number | null; rescanning: boolean; restore_scanning: boolean };
  await waitFor("the shared wallet's scan to end", 60_000, async () => {
    const info = await rpc<Info>(w, "getwalletinfo");
    return info.synced_height !== null && info.synced_height === info.node_height && !info.rescanning && !info.restore_scanning ? true : undefined;
  });
}

let address = "";
test("every device shows the same receive address and a payment arrives", async () => {
  // A scan ends at a recent block, so there is one, whatever ran before.
  await mine(s, 1, s.bob.address);
  for (const w of s.shared) await scanned(w);
  const addresses = await Promise.all(s.shared.map((w) => rpc<string>(w, "getreceiveaddress")));
  expect(new Set(addresses).size).toBe(1);
  address = addresses[0] ?? "";
  const page = pages[0] as Page;
  await page.goto("/receive");
  await expect(page.getByRole("heading", { name: "Your address", exact: true })).toBeVisible();
  const tip = await mine(s, 101, address);
  for (const w of s.shared) {
    await waitFor("the shared wallet to sync", 60_000, async () => {
      const info = await rpc<{ synced_height: number | null; balances: { total_units: number } }>(w, "getwalletinfo");
      return info.synced_height !== null && info.synced_height >= tip && info.balances.total_units > 0 ? true : undefined;
    });
  }
});

test("the first cosigner reviews, signs and passes the payment on as a file", async () => {
  const page = pages[0] as Page;
  await page.goto("/send");
  await page.getByLabel("Pay to").fill(s.bob.address);
  await page.getByLabel(/^Amount/).fill("3");
  await page.getByRole("button", { name: "Review payment" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "Check the payment" })).toBeVisible();
  await page.getByLabel("Wallet password").fill(PASSWORD);
  await page.getByRole("button", { name: "Sign and pass on" }).click();
  // A device's first unlock makes its 2,000 keys again, to check them against the recovery words.
  await expect(page.getByText("1 of 2 signatures")).toBeVisible({ timeout: KEYS_MS });
  payment = { ...(await saved(page, "Save the payment file")), mimeType: "text/plain" };
});

test("the second cosigner reads what it pays and who has signed, then signs and sends", async () => {
  const page = pages[1] as Page;
  await page.goto("/shared/sign");
  await page.locator('input[type="file"]').first().setInputFiles(payment);
  await expect(page.getByText("1 of 2 signatures")).toBeVisible();
  // The cosigners stand in the order of their key IDs: the first device's place is its wallet's to say.
  const first = await rpc<{ multisig: { own_slot: number } }>(s.shared[0]!, "getwalletinfo");
  await expect(page.getByText(`Cosigner ${first.multisig.own_slot + 1}`, { exact: true })).toBeVisible();
  await expect(page.getByRole("button", { name: "Send", exact: true })).toHaveCount(0);
  await accessible(page);
  await page.getByLabel("Wallet password").fill(PASSWORD);
  await page.getByRole("button", { name: "Sign", exact: true }).click();
  await expect(page.getByText("2 of 2 signatures")).toBeVisible({ timeout: KEYS_MS });
  await page.getByRole("button", { name: "Send", exact: true }).click();
  await expect(page.getByText(/The payment is on its way/)).toBeVisible();
});

const digits = async (page: Page) => ((await page.locator(".fingerprint .compare-code").last().textContent()) ?? "").replaceAll(" ", "");

test("later, every device adds more keys: one new fingerprint, and a setup file that lists them", async () => {
  test.setTimeout(600_000);
  type Info = { multisig: { setup_id: string; setup_saved: boolean; keys: { receive: number } } };
  const before = await rpc<Info>(s.shared[0]!, "getwalletinfo");
  // Each device makes its next keys from its settings, and gives the others the new file.
  const next = async (page: Page) => {
    await page.goto("/settings");
    await expect(page.getByRole("heading", { name: "Add more keys" })).toBeVisible();
    await page.getByLabel(/^Addresses to prepare: 100/).check();
    await page.locator("#shared-add-pw").fill(PASSWORD);
    await page.getByRole("button", { name: "Make the next keys" }).click();
    await expect(page.getByText("Give this new key file to the other cosigners, and add theirs below.")).toBeVisible({ timeout: KEYS_MS });
    return saved(page, "Save your key file");
  };
  const files = await Promise.all(pages.map(next));
  const ids: string[] = [];
  for (const [i, page] of pages.entries()) {
    // This device's own file is refused, wherever it is picked.
    await page.locator(NEXT_FILES).first().setInputFiles(files[i]!);
    await expect(page.getByText("One of these files is this device's own key file.")).toBeVisible();
    await addFiles(
      page,
      files.filter((_, j) => j !== i),
      NEXT_FILES,
    );
    await page.getByRole("button", { name: "Compare the new setup" }).click();
    await expect(page.getByText("Fingerprint of the new setup")).toBeVisible({ timeout: KEYS_MS });
    ids.push(await digits(page));
    await expect(page.getByRole("button", { name: "Add the keys" })).toBeDisabled();
  }
  expect(new Set(ids).size).toBe(1);
  expect(ids[0]).not.toBe(before.multisig.setup_id);
  for (const [i, page] of pages.entries()) {
    await page.getByLabel("The fingerprint is the same on every device").check();
    await page.getByRole("button", { name: "Add the keys" }).click();
    await expect(page.getByText("The new keys are added.").first()).toBeVisible({ timeout: KEYS_MS });
    // The tick is for a file that was saved: there is none yet.
    await expect(page.getByLabel("I have saved the setup file").last()).toBeDisabled();
    const [download] = await Promise.all([page.waitForEvent("download"), page.getByRole("button", { name: "Save the setup file", exact: true }).last().click()]);
    const buffer = readFileSync((await download.path()) ?? "");
    setupFile = { name: download.suggestedFilename(), buffer, mimeType: "application/json" };
    expect((JSON.parse(buffer.toString("utf8")) as { setup_id: string }).setup_id).toBe(ids[0]);
    await page.getByLabel("I have saved the setup file").last().check();
    await page.getByRole("button", { name: "Done", exact: true }).last().click();
    await waitFor("the setup file to be noted as saved", 30_000, async () => {
      const { multisig } = await rpc<Info>(s.shared[i]!, "getwalletinfo");
      return multisig.setup_saved && multisig.setup_id === ids[0] && multisig.keys.receive === before.multisig.keys.receive + 100 ? true : undefined;
    });
  }
});

test.describe("a fourth device", () => {
  let page: Page;
  const w = s.spare;
  type Unloaded = { loaded: boolean; multisig_keys_pending: boolean; multisig_keys_unchecked: boolean };

  test.beforeAll(async ({ browser }) => {
    const context = await newContext(browser, { baseURL: w.origin, acceptDownloads: true });
    page = await context.newPage();
    await page.goto(await loginLink(w));
  });

  test("removes a shared wallet made from a wrong setup: its keys wait again, with the same key file", async () => {
    test.setTimeout(600_000);
    const { file } = await makeKeys(page);
    await addFiles(page, [keyFiles[0]!, keyFiles[1]!]);
    await page.getByRole("button", { name: "Compare the setup" }).click();
    await expect(page.locator(".fingerprint .compare-code")).toBeVisible({ timeout: KEYS_MS });
    await page.getByLabel("The fingerprint is the same on every device").check();
    await page.getByRole("button", { name: "Create the shared wallet" }).click();
    await expect(page.getByRole("heading", { level: 1, name: "Save the setup file" })).toBeVisible({ timeout: KEYS_MS });
    // It can go once its first scan is done.
    await scanned(w);
    await page.goto("/settings");
    await expect(page.getByRole("heading", { name: "Remove this shared wallet" })).toBeVisible();
    const remove = page.getByRole("button", { name: "Remove this shared wallet" });
    await page.locator("#shared-remove-pw").fill(PASSWORD);
    await expect(remove).toBeDisabled();
    await page.getByLabel("Nobody was given an address of this shared wallet").check();
    await accessible(page);
    await remove.click();
    await waitFor("the keys to wait again", 60_000, async () => {
      const info = await rpc<Unloaded>(w, "getwalletinfo");
      return !info.loaded && info.multisig_keys_pending && !info.multisig_keys_unchecked ? true : undefined;
    });
    await page.goto("/shared/key-file");
    await page.getByLabel("Wallet password", { exact: true }).fill(PASSWORD);
    await page.locator('form button[type="submit"]').click();
    await expect(page.getByRole("button", { name: "Save your key file", exact: true })).toBeVisible({ timeout: KEYS_MS });
    // Named by its key ID, which covers every key in it.
    expect((await saved(page, "Save your key file")).name).toBe(file.name);
  });

  test("sets its keys aside after a tick, and starts over", async () => {
    await page.goto("/");
    await page.getByText("Discard these keys and start over").click();
    const discard = page.getByRole("button", { name: "Discard the keys" });
    await expect(discard).toBeDisabled();
    await page.getByLabel("No shared wallet uses these keys").check();
    await discard.click();
    await expect(page.getByRole("link", { name: "Restore a shared wallet" }).first()).toBeVisible();
    expect((await rpc<Unloaded>(w, "getwalletinfo")).multisig_keys_pending).toBe(false);
  });

  test("restores the first device's wallet from its words and the setup file, and sees its coins", async () => {
    test.setTimeout(600_000);
    await page.getByRole("link", { name: "Restore a shared wallet" }).first().click();
    await page.locator('input[type="file"]').first().setInputFiles(setupFile);
    await expect(page.locator(".fingerprint .compare-code")).toBeVisible({ timeout: KEYS_MS });
    await page.getByRole("button", { name: "Continue" }).click();
    await page.getByLabel("Recovery words").fill(firstWords.join(" "));
    await page.getByLabel("Wallet password", { exact: true }).fill(PASSWORD);
    await page.getByLabel("Type it again").fill(PASSWORD);
    await page.getByRole("button", { name: "Continue" }).click();
    await expect(page.getByLabel("All 40 digits are the same")).toBeVisible({ timeout: KEYS_MS });
    await expect(page.getByRole("button", { name: "Restore the wallet" })).toBeDisabled();
    await page.getByLabel("All 40 digits are the same").check();
    await page.getByRole("button", { name: "Restore the wallet" }).click();
    type Info = { loaded: boolean; multisig: { setup_id: string; own_slot: number; setup_saved: boolean }; restore_scanning?: boolean; balances: { total_units: number } };
    const first = await rpc<Info>(s.shared[0]!, "getwalletinfo");
    await waitFor("the restored wallet to see the coins", 120_000, async () => {
      const info = await rpc<Info>(w, "getwalletinfo");
      return info.loaded && info.restore_scanning !== true && info.balances.total_units === first.balances.total_units ? true : undefined;
    });
    const info = await rpc<Info>(w, "getwalletinfo");
    expect(info.multisig).toMatchObject({ setup_id: first.multisig.setup_id, own_slot: first.multisig.own_slot, setup_saved: true });
  });
});
