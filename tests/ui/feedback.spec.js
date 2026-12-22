// Report a bug / suggest a feature (src/feedback.html). Each test: what to do, what to expect.
const { test, expect } = require("@playwright/test");
const { open, calls, shot } = require("./helpers");

test("Send stays off until there is text; the report carries what the form shows", async ({ page }) => {
  await open(page, "feedback.html", {});
  await expect(page.locator("#details")).toContainText("Accounts: 1 Claude, 1 Codex");
  await expect(page.locator("#send")).toBeDisabled();
  await page.click('[data-kind="idea"]');
  await page.fill("#message", "  A dark and a light theme  ");
  await page.fill("#contact", "Alex");
  await expect(page.locator("#send")).toBeEnabled();
  await shot(page, "feedback-filled");
  await page.click("#send");
  await expect(page.locator("#sent")).toHaveText("Sent. Thank you!");
  await expect(page.locator("#message")).toHaveValue("");
  await expect(page.locator("#send")).toBeDisabled();
  expect((await calls(page, "send_feedback")).map((c) => c.args)).toEqual([
    { kind: "idea", message: "  A dark and a light theme  ", contact: "Alex", includeDetails: true },
  ]);
});

test("unticking the details sends without them and greys them out", async ({ page }) => {
  await open(page, "feedback.html", {});
  await page.fill("#message", "The panel opens off screen");
  await page.click("label.check");
  await expect(page.locator("#details")).toHaveClass(/off/);
  await page.click("#send");
  expect((await calls(page, "send_feedback"))[0].args).toMatchObject({ kind: "bug", includeDetails: false });
});

test("a failed send says why and keeps the text", async ({ page }) => {
  await open(page, "feedback.html", { sendError: "Couldn't reach the server; check the connection" });
  await page.fill("#message", "Numbers are stale");
  await page.click("#send");
  await expect(page.locator("#error")).toHaveText(/Couldn't reach the server/);
  await expect(page.locator("#message")).toHaveValue("Numbers are stale");
  await expect(page.locator("#sent")).toBeHidden();
});

test("too long a text can't be sent", async ({ page }) => {
  await open(page, "feedback.html", { feedbackInfo: { available: true, max_message: 20, details: "App: x" } });
  await page.fill("#message", "x".repeat(21));
  await expect(page.locator("#count")).toContainText("please shorten it");
  await expect(page.locator("#send")).toBeDisabled();
});

test("a build without an inbox offers GitHub instead", async ({ page, context }) => {
  await context.grantPermissions(["clipboard-read", "clipboard-write"]);
  await open(page, "feedback.html", { feedbackInfo: { available: false, max_message: 5000, details: "App: x" } });
  await expect(page.locator("#send-row")).toBeHidden();
  await expect(page.locator("#no-inbox")).toBeVisible();
  await page.fill("#message", "Crash on start");
  await page.click("#github");
  await expect.poll(async () => (await calls(page, "open_issues")).length).toBe(1);
  // The clipboard may hand back Windows line ends.
  expect((await page.evaluate(() => navigator.clipboard.readText())).replace(/\s*\r?\n/g, "\n")).toBe("Bug: Crash on start\nApp: x");
});

test("text edited while sending is kept; unchanged text is cleared", async ({ page }) => {
  // (Typing after the send has finished hides "Sent": make sure it's still sending.)
  await open(page, "feedback.html", { sendDelay: 2000 });
  await page.fill("#message", "First thought");
  await page.click("#send");
  await expect(page.locator("#send")).toHaveText("Sending…");
  await page.fill("#message", "First thought, and a second one");
  await expect(page.locator("#sent")).toBeVisible();
  await expect(page.locator("#message")).toHaveValue("First thought, and a second one");
  expect((await calls(page, "send_feedback"))[0].args.message).toBe("First thought");
  await page.click("#send");
  await expect(page.locator("#message")).toHaveValue("");
});

test("when the text can't be copied, it says so and still opens GitHub", async ({ page }) => {
  await open(page, "feedback.html", { feedbackInfo: { available: false, max_message: 5000, details: "App: x" } });
  await page.evaluate(() => { navigator.clipboard.writeText = () => Promise.reject(new Error("denied")); });
  await page.fill("#message", "Crash on start");
  await page.click("#github");
  await expect(page.locator("#error")).toHaveText(/Couldn't copy your text/);
  await expect(page.locator("#message")).toHaveValue("Crash on start");
  await expect.poll(async () => (await calls(page, "open_issues")).length).toBe(1);
});

test("the panel's bubble button opens the form", async ({ page }) => {
  await open(page, "index.html", {});
  await page.click("#feedback");
  expect(await calls(page, "open_feedback")).toHaveLength(1);
});
