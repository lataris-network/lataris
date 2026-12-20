// "Verify a file" in the built app: the browser works out a chosen file's stamp digest and asks the explorer only
// for that digest (the file is never sent), then says found, with its block, or not found. The digest of "abc" is
// a shared vector (testdata/wallet/stamp.json). The API is answered from fixtures (fixtures.ts).
import { expect, test } from "@playwright/test";
import { HASH, mockApi, TIP, TXID } from "./fixtures";

const ABC = "594fe0baba36c1979d61f960d3f7a9c93d23665cbe5b2e5e7086ea9f411cb4bc";

test.use({ locale: "en", viewport: { width: 1280, height: 800 } });

test("a chosen file is hashed here and looked up by its digest: found in a block, and a changed file not found", async ({ page }) => {
  await mockApi(page);
  const asked: string[] = [];
  const bodies: (string | null)[] = [];
  page.on("request", (r) => bodies.push(r.postData()));
  await page.route("**/api/stamp/**", async (route) => {
    const digest = new URL(route.request().url()).pathname.split("/").pop() ?? "";
    asked.push(digest);
    const stamps =
      digest === ABC
        ? [{ txid: TXID, vout: 1, confirmed: true, block_height: TIP - 2, block_hash: HASH, block_time: 1_781_170_200, confirmations: 3 }]
        : [];
    await route.fulfill({
      contentType: "application/json",
      body: JSON.stringify({ digest, found: stamps.length > 0, stamps, more: false, tip_height: TIP }),
    });
  });

  await page.goto("/");
  await page.getByRole("link", { name: "Verify a file" }).click();
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("Verify a file");

  await page.getByLabel("File", { exact: true }).setInputFiles({ name: "contract.txt", mimeType: "text/plain", buffer: Buffer.from("abc") });
  const result = page.locator(".verify-result");
  await expect(result).toContainText("Found");
  await expect(result).toContainText("3 confirmations");
  await expect(result.locator(`a[href="/block/${HASH}"]`)).toBeVisible();
  await expect(result.locator(`a[href="/tx/${TXID}"]`)).toBeVisible();
  await expect(page.locator(".verify-file")).toContainText("contract.txt");
  expect(asked).toEqual([ABC]);

  await page.getByLabel("File", { exact: true }).setInputFiles({ name: "contract.txt", mimeType: "text/plain", buffer: Buffer.from("abd") });
  await expect(result).toContainText("Not found");
  expect(asked).toHaveLength(2);
  expect(asked[1]).not.toBe(ABC);
  expect(asked[1]).toMatch(/^[0-9a-f]{64}$/);
  // Nothing was sent with a body: not the file, not anything else.
  expect(bodies.filter((b) => b !== null)).toEqual([]);
});
