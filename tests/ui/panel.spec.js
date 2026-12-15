// The usage panel (src/index.html). Each test: what to do, what to expect.
const { test, expect } = require("@playwright/test");
const { card, snapshot, open, calls, shot, ago } = require("./helpers");

test.describe("panel", () => {
  test.beforeEach(async ({ page }) => {
    await open(page, "index.html", { snapshot: snapshot() });
    await expect(page.locator(".card")).toHaveCount(7);
  });

  test("every card has the same size in every state", async ({ page }) => {
    const heights = await page.locator(".card").evaluateAll((els) => els.map((e) => e.getBoundingClientRect().height));
    expect(new Set(heights).size, `heights: ${heights}`).toBe(1);
    await shot(page, "panel-states");
  });

  test("S and W rows are always drawn; an empty one is dashed", async ({ page }) => {
    for (const c of await page.locator(".card").all()) {
      await expect(c.locator(".row .key")).toHaveText(["S", "W"]);
    }
    const reset = page.locator(".card").nth(1); // session reset since the last reading
    await expect(reset.locator(".row").first()).toHaveClass(/empty/);
    await expect(reset.locator(".row").first().locator(".bar")).toHaveClass(/dashed/);
    await expect(reset.locator(".row").first().locator(".reset")).toHaveText("Waiting");
    await expect(reset.locator(".note")).toHaveText("Session reset");
  });

  test("the bottom line names the computer the numbers came from", async ({ page }) => {
    const meta = page.locator(".card .foot .meta");
    await expect(meta.nth(0)).toHaveText(/^This computer · \d+m ago$/); // no name given
    await expect(meta.nth(0)).toHaveAttribute("title", "From Claude Code's status line");
    await expect(meta.nth(2)).toHaveAttribute("title", "From Codex");
    await expect(meta.nth(1)).toHaveText(/^Work MacBook · 4h ago$/); // named computer
    await expect(meta.nth(1)).toHaveClass(/old/); // over an hour old: amber
    await expect(meta.nth(3)).toHaveText(/^Other computer · 5m ago$/); // unnamed computer
    await expect(page.locator(".card").nth(5).locator(".note")).toHaveText("Not connected");
    await expect(page.locator(".card").nth(6).locator(".note")).toHaveText("Can't update");
  });

  test("long text is cut on one line, never wrapped", async ({ page }) => {
    const foot = page.locator(".card").nth(6).locator(".foot");
    const meta = foot.locator(".meta");
    // The cards are drawn after the page gets its data, and measured once
    // fonts are in: single early measurements raced both (2026-12-12).
    await expect(meta).toHaveAttribute("title", /long message that has to be cut/);
    await page.evaluate(() => document.fonts.ready);
    await expect.poll(async () => (await foot.boundingBox())?.height ?? 999).toBeLessThanOrEqual(16);
    await expect.poll(() => meta.evaluate((e) => e.scrollWidth > e.clientWidth)).toBe(true); // shown with "…"
    await expect(meta).toHaveAttribute("title", /long message that has to be cut/);
  });

  test("a long alias shrinks to fit under the icon", async ({ page }) => {
    const label = page.locator(".card").nth(4).locator(".brand .label");
    await expect(label).toHaveText("Claude 12345");
    const [w, room] = await label.evaluate((e) => [e.getBoundingClientRect().width, e.parentElement.clientWidth]);
    expect(w).toBeLessThanOrEqual(room);
  });

  test("percent and bar colours follow the thresholds", async ({ page }) => {
    const first = page.locator(".card").nth(0);
    await expect(first.locator(".pct")).toHaveText(["80%", "60%"]);
    await expect(first.locator(".bar i").first()).toHaveClass("green");
    await expect(page.locator(".card").nth(2).locator(".bar i").first()).toHaveClass("red"); // 10% left
    await expect(page.locator(".card").nth(4).locator(".bar i").nth(1)).toHaveClass("amber"); // 35% left
  });

  test("lock keeps the panel open and shows the hand; unlock tells the app", async ({ page }) => {
    await expect(page.locator("#move")).toBeHidden();
    await page.click("#lock");
    await expect(page.locator("#panel")).toHaveClass(/pinned/);
    await expect(page.locator("#move")).toBeVisible();
    await shot(page, "panel-locked");
    await page.click("#lock");
    await expect(page.locator("#move")).toBeHidden();
    expect((await calls(page, "set_pinned")).map((c) => c.args.pinned)).toEqual([true, false]);
  });

  test("dragging the hand moves the window", async ({ page }) => {
    await page.click("#lock");
    await page.locator("#move").dispatchEvent("mousedown", { button: 0 });
    expect(await calls(page, "window.startDragging")).toHaveLength(1);
  });

  test("Esc unlocks a locked panel, or hides an open one", async ({ page }) => {
    await page.click("#lock");
    await page.keyboard.press("Escape");
    expect((await calls(page, "set_pinned")).at(-1).args.pinned).toBe(false);
    await page.keyboard.press("Escape");
    expect(await calls(page, "window.hide")).toHaveLength(1);
  });

  test("the gear opens settings, ↻ refreshes", async ({ page }) => {
    await page.click("#settings");
    await page.click("#refresh");
    expect(await calls(page, "open_settings")).toHaveLength(1);
    expect(await calls(page, "refresh_now")).toHaveLength(1);
  });

  test("a new snapshot redraws the cards (rename, order)", async ({ page }) => {
    await page.evaluate((s) => window.__emit("snapshot", s), snapshot([
      card({ id: "c", label: "GPT", provider: "codex" }),
      card({ id: "a", label: "Work" }),
    ]));
    await expect(page.locator(".brand .label")).toHaveText(["GPT", "Work"]);
  });

  test("the window is sized to the panel", async ({ page }) => {
    const h = await page.locator("#panel").evaluate((e) => Math.ceil(e.getBoundingClientRect().height));
    const sizes = await calls(page, "window.setSize");
    expect(sizes.at(-1).args[0]).toEqual({ width: 440, height: h });
  });

  test("sync problems show in the footer", async ({ page }) => {
    const s = snapshot();
    s.sync_error = "Relay rejected the key";
    await page.evaluate((x) => window.__emit("snapshot", x), s);
    await expect(page.locator("#status")).toHaveText("⚠ Relay rejected the key");
  });
});

test("pause asks the app; paused shows in the footer and the button resumes", async ({ page }) => {
  await open(page, "index.html", { snapshot: snapshot() });
  const button = page.locator("#pause");
  await expect(button).toHaveAttribute("title", "Pause checks");
  await button.click();
  expect((await calls(page, "set_paused_cmd")).map((c) => c.args.paused)).toEqual([true]);
  await expect(button).toHaveAttribute("title", "Resume checks");
  const s = snapshot();
  s.paused = "Paused";
  s.sync_error = "Relay rejected the key"; // paused says why nothing updates, first
  await page.evaluate((x) => window.__emit("snapshot", x), s);
  await expect(page.locator("#status")).toHaveText("Paused");
  await expect(page.locator("#panel")).toHaveClass(/paused/);
  await shot(page, "panel-paused");
  await button.click();
  expect((await calls(page, "set_paused_cmd")).map((c) => c.args.paused)).toEqual([true, false]);
  await expect(button).toHaveAttribute("title", "Pause checks");
});

test("a paused app starts with Resume, and the dev app says why it waits", async ({ page }) => {
  const s = snapshot();
  s.paused = "TKN View is running: pause it to test here";
  await open(page, "index.html", { snapshot: s, info: { name: "TKN View Dev", dev: true, paused: false } });
  await expect(page.locator("#status")).toHaveText("TKN View is running: pause it to test here");
  await expect(page.locator("#pause")).toHaveAttribute("title", "Pause checks");
  await open(page, "index.html", { snapshot: snapshot(), info: { name: "TKN View", dev: false, paused: true } });
  await expect(page.locator("#pause")).toHaveAttribute("title", "Resume checks");
});

test("the test copy carries a DEV tag; the real app doesn't", async ({ page }) => {
  await open(page, "index.html", { snapshot: snapshot() });
  await expect(page.locator(".brandbar svg")).toHaveCount(1);
  await expect(page.locator(".dev-tag")).toHaveCount(0);
  await open(page, "index.html", { snapshot: snapshot(), info: { name: "TKN View Dev", dev: true, paused: false } });
  await expect(page.locator(".dev-tag")).toHaveText("DEV");
  await shot(page, "panel-dev");
});

test("no accounts yet: one explaining card", async ({ page }) => {
  await open(page, "index.html", { snapshot: snapshot([]) });
  await expect(page.locator(".card .notice")).toContainText("No accounts yet");
});

test("old data dims the cards", async ({ page }) => {
  const s = snapshot();
  s.updated_at = ago(60); // more than 3 polls ago
  await open(page, "index.html", { snapshot: s });
  await expect(page.locator("#panel")).toHaveClass(/stale/);
});

test("this computer's own readings carry the name the user gave it", async ({ page }) => {
  const snap = snapshot();
  snap.device_name = "Home PC";
  await open(page, "index.html", { snapshot: snap });
  const meta = page.locator(".card .foot .meta");
  await expect(meta.nth(0)).toHaveText(/^Home PC · \d+m ago$/);
  await expect(meta.nth(1)).toHaveText(/^Work MacBook · 4h ago$/); // other computers keep theirs
});

test("a newer version shows Update; clicking it installs, once", async ({ page }) => {
  await open(page, "index.html", { snapshot: snapshot() });
  const b = page.locator("#update");
  await expect(b).toBeHidden(); // nothing found yet
  await page.evaluate(() => window.__emit("update", { current: "0.1.0", enabled: true, available: "0.2.0" }));
  await expect(b).toBeVisible();
  await expect(b).toHaveAttribute("title", "Install version 0.2.0 and restart");
  await shot(page, "panel-update");
  await b.click();
  await expect(b).toHaveText("Updating…");
  await expect(b).toBeDisabled();
  expect(await calls(page, "install_update")).toHaveLength(1);
});

test("a copy that doesn't update itself never shows Update", async ({ page }) => {
  await open(page, "index.html", { snapshot: snapshot(), update: { current: "0.1.0", enabled: false, available: "0.2.0" } });
  await expect(page.locator("#update")).toBeHidden();
});
