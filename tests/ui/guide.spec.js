// The relay setup guide (src/guide.html). Each test: what to do, what to expect.
const { test, expect } = require("@playwright/test");
const { open, calls, shot } = require("./helpers");

test.beforeEach(async ({ page }) => {
  await open(page, "guide.html", {});
  await expect(page.locator(".steps.big > li")).toHaveCount(5);
});

test("the links open only the two named pages", async ({ page }) => {
  await page.click('[data-link="cloudflare"]');
  await page.click('[data-link="node"]');
  expect((await calls(page, "open_guide_link")).map((c) => c.args.name)).toEqual(["cloudflare", "node"]);
});

test("saving the files shows where, and the commands start in that folder", async ({ page }) => {
  await expect(page.locator(".cmd code")).toHaveText(["npm install", "npx wrangler login", "npx wrangler deploy"]);
  await page.click("#save");
  await expect(page.locator("#saved")).toHaveText("Saved in C:\\Users\\me\\Downloads\\TKN View sync server");
  await expect(page.locator(".cmd code").first()).toHaveText('cd "C:\\Users\\me\\Downloads\\TKN View sync server"');
  await expect(page.locator(".cmd")).toHaveCount(4);
  await shot(page, "guide-saved");
});

test("Copy puts the command on the clipboard", async ({ page, context }) => {
  await context.grantPermissions(["clipboard-read", "clipboard-write"]);
  const deploy = page.locator(".cmd").filter({ hasText: "wrangler deploy" });
  await deploy.locator(".copy").click();
  await expect(deploy.locator(".copy")).toHaveText("Copied");
  expect(await page.evaluate(() => navigator.clipboard.readText())).toBe("npx wrangler deploy");
});

test("a failed save says why", async ({ page }) => {
  await page.evaluate(() => (window.__FAKE__.saveError = "Couldn't save the relay files in D:\\x: access denied"));
  await page.click("#save");
  await expect(page.locator("#error")).toBeVisible();
  await expect(page.locator("#error")).toHaveText(/access denied/);
  await expect(page.locator("#saved")).toBeHidden();
});

test("an AI assistant gets steps 2 to 4, with this app's path and limits", async ({ page, context }) => {
  await context.grantPermissions(["clipboard-read", "clipboard-write"]);
  await open(page, "guide.html", { guideInfo: { exe: "C:\\Apps\\TKN View\\tknview.exe", folder: "C:\\D\\TKN View sync server", windows: true } });
  await page.click("#copy-ai");
  await expect(page.locator("#copy-ai")).toHaveText("Copied");
  const text = await page.evaluate(() => navigator.clipboard.readText());
  expect(text).toContain("run the program C:\\Apps\\TKN View\\tknview.exe with the arguments: relay save");
  expect(text).toContain("npx wrangler deploy");
  expect(text).toContain("never print, save or ask me for tokens or keys");
  expect(text).toContain("ask before installing it");
  await page.click("#show-ai");
  await expect(page.locator("#ai-text")).toBeVisible();
  await expect(page.locator("#ai-text")).toHaveText(text);
  await shot(page, "guide-ai");
});

test("step 4 says how to open a terminal on this system", async ({ page }) => {
  await expect(page.locator("#terminal-how")).toHaveText(/address bar, type cmd/);
  await open(page, "guide.html", { guideInfo: { exe: "/Applications/TKN View.app/Contents/MacOS/tknview", folder: "/Users/x/Downloads/TKN View sync server", windows: false } });
  await expect(page.locator("#terminal-how")).toHaveText(/New Terminal at Folder/);
});

