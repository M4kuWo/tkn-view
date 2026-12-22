// The usage panel (src/index.html). Each test: what to do, what to expect.
const { test, expect } = require("@playwright/test");
const { card, snapshot, open, calls, shot, ago, win } = require("./helpers");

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

// Pay-per-use accounts (an API key): money spent, not limits left.
function spend(over) {
  const midnight = new Date(); midnight.setHours(24, 0, 0, 0);
  const next = new Date(); next.setMonth(next.getMonth() + 1, 1); next.setHours(0, 0, 0, 0);
  return {
    currency: "USD", today: 2.84, month: 36.4, last_month: 52.1, monthly_limit: null,
    days: [3.1, 4.2, 0.6, 0.4, 2.9, 3.6, 5.1, 2.2, 3.3, 0.8, 0.5, 4.4, 3.9, 2.84],
    day_resets_at: midnight.toISOString(), month_resets_at: next.toISOString(), ...over,
  };
}

test.describe("pay-per-use cards", () => {
  const api = (over) => card({ id: "api", label: "Claude API", provider: "claude-api", session: null, weekly: null, ...over });

  test("no limit: today and the month in dollars; the month bar grows toward last month", async ({ page }) => {
    await open(page, "index.html", { snapshot: snapshot([card({ label: "Work" }), api({ spend: spend() })]) });
    const c = page.locator(".card").nth(1);
    await expect(c.locator(".row .key")).toHaveText(["D", "M"]);
    await expect(c.locator(".pct")).toHaveText(["$2.84", "$36"]);
    await expect(c.locator(".bar.cols > i")).toHaveCount(14);
    await expect(c.locator(".bar.cols > i.today")).toHaveCount(1);
    const grow = await c.locator(".bar.grow > i").evaluate((e) => parseFloat(e.style.width));
    expect(grow).toBeCloseTo((36.4 / 52.1) * 100, 1);
    await expect(c.locator(".note")).toHaveText("Pay per use");
    await expect(c.locator(".row .day").last()).toHaveText(/^[A-Z]{3} 1$/);
    // Same size as a plan card.
    const heights = await page.locator(".card").evaluateAll((els) => els.map((e) => e.getBoundingClientRect().height));
    expect(new Set(heights).size, `heights: ${heights}`).toBe(1);
    await shot(page, "panel-api");
  });

  test("with the user's own limit: the month empties like a plan, coloured by what's left", async ({ page }) => {
    await open(page, "index.html", { snapshot: snapshot([api({ spend: spend({ monthly_limit: 50 }) })]) });
    const c = page.locator(".card");
    await expect(c.locator(".pct")).toHaveText(["$2.84", "27%"]); // 36.40 of 50 spent
    await expect(c.locator(".row").nth(1).locator(".bar > i")).toHaveClass("amber");
    await expect(c.locator(".note")).toHaveText("$36 of $50");
  });

  test("before the first reply it waits; clicking it opens no stats", async ({ page }) => {
    await open(page, "index.html", { snapshot: snapshot([api({ status: "setup", message: "Waiting for the first reply in Claude Code" })]) });
    const c = page.locator(".card");
    await expect(c.locator(".row .key")).toHaveText(["D", "M"]);
    await expect(c.locator(".note")).toHaveText("Not connected");
    await c.click();
    expect(await calls(page, "open_stats")).toHaveLength(0);
  });
});

test.describe("a limit raised mid-window", () => {
  test("the card says when, until the window resets", async ({ page }) => {
    const raised = { ...win(80, 3000), raised_at: ago(25) };
    await open(page, "index.html", { snapshot: snapshot([card({ weekly: raised }), card({ id: "plain" })]) });
    const [c, plain] = [page.locator(".card").nth(0), page.locator(".card").nth(1)];
    await expect(c.locator(".pct")).toHaveText(["80%", "80%"]);
    await expect(c.locator(".note")).toHaveText(/^Limit raised \d{1,2}:\d\d/);
    await expect(c.locator(".note")).toHaveAttribute("title", /weekly limit grew in the middle of its window/);
    await expect(plain.locator(".note")).toHaveCount(0);
  });

  test("an older raise names the day; a warning or extra usage comes first", async ({ page }) => {
    const old = { ...win(80, 3000), raised_at: ago(3 * 24 * 60) };
    await open(page, "index.html", {
      snapshot: snapshot([
        card({ id: "old", weekly: old }),
        card({ id: "warn", weekly: old, session: null, warning: "Session reset" }),
        card({ id: "extra", weekly: old, session: win(0, 70), extra: { enabled: true, currency: "USD", spent: 1, limit_reached: false } }),
      ]),
    });
    const notes = page.locator(".card .note");
    await expect(notes.nth(0)).toHaveText(/^Limit raised [A-Z][a-z]+ \d{1,2}:\d\d/);
    await expect(notes.nth(1)).toHaveText("Session reset");
    await expect(notes.nth(2)).toHaveText("Extra · $1.00 spent");
  });
});

test.describe("Claude extra usage", () => {
  const on = (over) => ({ enabled: true, currency: "USD", limit_reached: false, ...over });
  const out = win(0, 70); // the 5-hour limit used up, back in 70 minutes

  test("available: a thin line on each bar's empty part, no note", async ({ page }) => {
    await open(page, "index.html", { snapshot: snapshot([card({ extra: on({ spent: 0 }) }), card({ id: "plain" })]) });
    const [c, plain] = [page.locator(".card").nth(0), page.locator(".card").nth(1)];
    await expect(c.locator(".bar.extra-on")).toHaveCount(2);
    await expect(c.locator(".pct")).toHaveText(["80%", "60%"]);
    await expect(c.locator(".note")).toHaveCount(0);
    await expect(plain.locator(".bar.extra-on")).toHaveCount(0);
  });

  test("in use with no cap: the used-up window fills striped and shows what's spent", async ({ page }) => {
    await open(page, "index.html", { snapshot: snapshot([card({ session: out, extra: on({ spent: 4.2 }) })]) });
    const c = page.locator(".card");
    const s = c.locator(".row").nth(0);
    await expect(s).toHaveClass(/on-extra/);
    await expect(s.locator(".bar > i")).toHaveClass("extra striped");
    await expect(s.locator(".bar > i")).toHaveAttribute("style", "width:100%");
    await expect(c.locator(".pct")).toHaveText(["$4.20", "60%"]);
    await expect(s.locator(".reset .main")).toHaveText(/^1h 1\dm$/); // plan back
    await expect(c.locator(".note")).toHaveText("Extra · $4.20 spent");
    await expect(c.locator(".note")).toHaveClass(/extra/);
    await expect(c.locator(".note")).toHaveAttribute("title", /Plan limit back in 1h 1\dm/);
    // The other window is drawn as usual, without the line (the budget shows once).
    await expect(c.locator(".row").nth(1).locator(".bar")).not.toHaveClass(/extra-on/);
  });

  test("in use with a cap: the fill is what's left of the budget", async ({ page }) => {
    await open(page, "index.html", { snapshot: snapshot([card({ session: out, extra: on({ spent: 18, limit: 50, used_percent: 36 }) })]) });
    const c = page.locator(".card");
    await expect(c.locator(".row").nth(0).locator(".bar > i")).toHaveClass("extra");
    await expect(c.locator(".row").nth(0).locator(".bar > i")).toHaveAttribute("style", "width:64%");
    await expect(c.locator(".pct")).toHaveText(["$32", "60%"]);
    await expect(c.locator(".note")).toHaveText("Extra · $32 of $50 left");
  });

  test("a cap known only as a percent shows the percent left", async ({ page }) => {
    await open(page, "index.html", { snapshot: snapshot([card({ session: out, extra: on({ spent: 18, used_percent: 36 }) })]) });
    const c = page.locator(".card");
    await expect(c.locator(".pct").first()).toHaveText("64%");
    await expect(c.locator(".note")).toHaveText("Extra · 64% left");
  });

  test("the cap reached: the fill turns red and says it's used up", async ({ page }) => {
    await open(page, "index.html", { snapshot: snapshot([card({ session: out, extra: on({ spent: 50, limit: 50, used_percent: 100, limit_reached: true }) })]) });
    const c = page.locator(".card");
    await expect(c.locator(".row").nth(0)).toHaveClass(/used-up/);
    await expect(c.locator(".row").nth(0).locator(".bar > i")).toHaveClass("red");
    await expect(c.locator(".pct").first()).toHaveText("0%");
    await expect(c.locator(".note")).toHaveText("Extra usage used up");
    await expect(c.locator(".note")).toHaveClass(/bad/);
  });

  test("both windows used up: the budget goes on the one that resets last, the other is a plain 0%", async ({ page }) => {
    await open(page, "index.html", { snapshot: snapshot([card({ session: out, weekly: win(0, 3000), extra: on({ spent: 4.2 }) })]) });
    const rows = page.locator(".card .row");
    await expect(rows.nth(0)).not.toHaveClass(/on-extra/);
    await expect(rows.nth(0).locator(".pct")).toHaveText("0%");
    await expect(rows.nth(1)).toHaveClass(/on-extra/);
    await expect(rows.nth(1).locator(".pct")).toHaveText("$4.20");
  });

  // Shown another way (Settings): estimates from the account's own use.
  const est = { week_points_per_dollar: 1.2, tokens_per_dollar: 8e5 };
  const shown = (mode, accounts) => ({ ...snapshot(accounts), extra_display: mode });

  test("as percent with no cap: an estimate of how far past the week, money kept in the note", async ({ page }) => {
    await open(page, "index.html", { snapshot: shown("percent", [card({ session: out, extra: on({ spent: 4.2, ...est }) })]) });
    const c = page.locator(".card");
    await expect(c.locator(".pct")).toHaveText(["+5%", "60%"]); // $4.20 x 1.2 points per dollar
    await expect(c.locator(".pct").first()).not.toHaveClass(/money/);
    await expect(c.locator(".note")).toHaveText("Extra · ≈5% of a week · $4.20");
    await expect(c.locator(".note")).toHaveAttribute("title", /estimated from this account's own use/);
  });

  test("as percent with a cap: exact, the share of the cap left", async ({ page }) => {
    await open(page, "index.html", { snapshot: shown("percent", [card({ session: out, extra: on({ spent: 18, limit: 50, used_percent: 36, ...est }) })]) });
    const c = page.locator(".card");
    await expect(c.locator(".pct").first()).toHaveText("64%");
    await expect(c.locator(".note")).toHaveText("Extra · 64% of $50 left");
  });

  test("as tokens: an estimate, spent with no cap or left of a cap", async ({ page }) => {
    await open(page, "index.html", {
      snapshot: shown("tokens", [
        card({ id: "nocap", session: out, extra: on({ spent: 4.2, ...est }) }),
        card({ id: "cap", session: out, extra: on({ spent: 18, limit: 50, used_percent: 36, ...est }) }),
      ]),
    });
    const [nocap, cap] = [page.locator(".card").nth(0), page.locator(".card").nth(1)];
    await expect(nocap.locator(".pct").first()).toHaveText("+3.4M"); // $4.20 x 800k
    await expect(nocap.locator(".note")).toHaveText("Extra · ≈3.4M tokens · $4.20");
    await expect(cap.locator(".pct").first()).toHaveText("≈26M"); // $32 left x 800k
    await expect(cap.locator(".note")).toHaveText("Extra · ≈26M tokens left of $50");
  });

  test("with nothing to estimate from yet, percent and tokens show money", async ({ page }) => {
    for (const mode of ["percent", "tokens"]) {
      await open(page, "index.html", { snapshot: shown(mode, [card({ session: out, extra: on({ spent: 4.2 }) })]) });
      await expect(page.locator(".card .pct").first()).toHaveText("$4.20");
      await expect(page.locator(".card .note")).toHaveText("Extra · $4.20 spent");
    }
    // Tokens with a cap but no estimate: the money left.
    await open(page, "index.html", { snapshot: shown("tokens", [card({ session: out, extra: on({ spent: 18, limit: 50, used_percent: 36 }) })]) });
    await expect(page.locator(".card .pct").first()).toHaveText("$32");
  });

  test("the cap reached reads the same in every mode", async ({ page }) => {
    for (const mode of ["money", "percent", "tokens"]) {
      await open(page, "index.html", { snapshot: shown(mode, [card({ session: out, extra: on({ spent: 50, limit: 50, used_percent: 100, limit_reached: true, ...est }) })]) });
      await expect(page.locator(".card .pct").first()).toHaveText("0%");
      await expect(page.locator(".card .note")).toHaveText("Extra usage used up");
    }
  });

  test("every extra-usage card keeps the size of the others", async ({ page }) => {
    // The page's own preview of every card state (opened as a file, no app).
    const url = require("url").pathToFileURL(require("path").join(__dirname, "../../src/index.html")).href;
    await page.goto(`${url}#states`);
    await expect(page.locator(".card")).toHaveCount(15);
    const heights = await page.locator(".card").evaluateAll((els) => els.map((e) => e.getBoundingClientRect().height));
    expect(new Set(heights).size, `heights: ${heights}`).toBe(1);
    await expect(page.locator(".row.on-extra")).toHaveCount(4);
    await shot(page, "panel-extra-states");
  });
});
