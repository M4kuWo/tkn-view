// The Stats window (src/stats.html). Each test: what to do, what to expect.
const { test, expect } = require("@playwright/test");
const { open, calls, shot, stats, total, snapshot, card } = require("./helpers");

test.describe("stats", () => {
  test("shows the account, an estimated cost, its projects and the period", async ({ page }) => {
    await open(page, "stats.html", { stats: stats() });
    await expect(page.locator(".who-title")).toHaveText("Personal");
    await expect(page.locator(".summary .num")).toHaveText("≈ $10.00");
    await expect(page.locator(".summary .unit")).toHaveText("at list price");
    await expect(page.locator(".summary .sub")).toHaveText("2.0M tokens · 40 replies · 2 projects");
    await expect(page.locator(".summary .period")).toHaveText(/^Since .+: this week's window\.$/);
    await expect(page.locator(".prow .pname")).toHaveText(["app", "web"]);
    await expect(page.locator(".prow .val")).toHaveText(["$7.50", "$2.50"]);
    await expect(page.locator(".prow .sbar i").first()).toHaveAttribute("style", /width:75\.0%/);
    await expect(page.locator(".stats-foot")).toContainText("Cost is an estimate at API list prices");
    await shot(page, "stats-week");
  });

  test("a project opens to its sessions; one without a title is named by its start", async ({ page }) => {
    await open(page, "stats.html", { stats: stats() });
    await expect(page.locator(".srow")).toHaveCount(0);
    await page.locator(".prow").first().click();
    await expect(page.locator(".srow .n")).toHaveText(["Fix the tray icon", /^Session at /]);
    await expect(page.locator(".srow .val")).toHaveText(["$5.00", "$2.50"]);
    await expect(page.locator(".prow").nth(1)).toBeDisabled(); // no sessions to show
    await page.locator(".prow").first().click();
    await expect(page.locator(".srow")).toHaveCount(0);
  });

  test("the range buttons ask for that range and the choice is remembered", async ({ page }) => {
    const session = stats();
    session.view.total = total(1.5, 300_000, 6, 1);
    await open(page, "stats.html", { stats: stats(), statsByRange: { session } });
    await expect(page.locator(".seg button.on")).toHaveText("This week"); // the default
    await page.locator(".seg button", { hasText: "5-hour window" }).click();
    await expect(page.locator(".summary .num")).toHaveText("≈ $1.50");
    await expect(page.locator(".summary .period")).toHaveText(/this 5-hour window\.$/);
    expect((await calls(page, "get_stats")).map((c) => c.args.range)).toEqual(["week", "session"]);
    await page.reload();
    await expect(page.locator(".seg button.on")).toHaveText("5-hour window");
  });

  test("model, effort and computer splits switch in place", async ({ page }) => {
    await open(page, "stats.html", { stats: stats() });
    await expect(page.locator(".xrow .pname")).toHaveText(["claude-opus-5-5"]);
    await page.locator(".h2tabs button", { hasText: "Effort" }).click();
    await expect(page.locator(".xrow .pname")).toHaveText(["high", "medium"]);
    await page.locator(".h2tabs button", { hasText: "Computer" }).click();
    await expect(page.locator(".xrow .pname")).toHaveText(["This computer (this computer)", "Work MacBook"]);
    expect((await calls(page, "get_stats")).length).toBe(1); // no new request
  });

  test("without any cost (Codex), tokens lead and no price note is shown", async ({ page }) => {
    const s = stats({ account: { id: "c", label: "Coder", provider: "codex" } });
    Object.assign(s.view, { measure: "tokens", can_cost: false });
    s.view.total = total(0, 2_500_000, 40, 1, 40);
    s.view.projects = [{ id: "p", label: "app", total: total(0, 2_500_000, 40, 1, 40), sessions: [] }];
    await open(page, "stats.html", { stats: s });
    await expect(page.locator(".summary .num")).toHaveText("2.5M");
    await expect(page.locator(".summary .unit")).toHaveText("tokens");
    await expect(page.locator(".prow .val")).toHaveText("2.5M tokens");
    await expect(page.locator(".stats-foot")).not.toContainText("list prices");
    await expect(page.locator(".stats-foot")).toContainText("From Codex's logs");
  });

  test("first scan, no activity, unknown window start and unmatched replies each say so", async ({ page }) => {
    await open(page, "stats.html", { stats: stats({ scanned_at: null }) });
    await expect(page.locator(".reading")).toHaveText(/Reading your Claude Code logs for the first time/);

    const empty = stats();
    empty.view.total = total(0, 0, 0, 0);
    empty.view.projects = [];
    empty.view.unmatched = 3;
    await open(page, "stats.html", { stats: empty });
    await expect(page.locator(".group .hint").first()).toHaveText("No Claude Code activity for this account in this period.");
    await expect(page.locator(".hint", { hasText: "not yet matched" })).toHaveText("3 replies on this computer from Claude Code sessions not yet matched to an account aren't counted here.");

    const approx = stats();
    approx.view.approximate = true;
    await open(page, "stats.html", { stats: approx });
    await expect(page.locator(".summary .period")).toHaveText("The last 7 days: this week's window start isn't known yet (no reading of it).");
  });

  test("no account chosen, a problem, and a failed request are shown", async ({ page }) => {
    await open(page, "stats.html", { stats: stats({ account: null, view: null }) });
    await expect(page.locator(".hint")).toHaveText("Click an account's card to see where its usage went.");
    await open(page, "stats.html", { stats: stats({ problem: "The stats file couldn't be read (bad); it was kept as stats.damaged.json and the logs are read again." }) });
    await expect(page.locator("#error")).toBeVisible();
    await expect(page.locator("#error")).toContainText("couldn't be read");
    await open(page, "stats.html", { stats: stats(), statsError: "Unknown range" });
    await expect(page.locator("#error")).toHaveText("Unknown range");
  });

  test("heads-ups that a provider change may spoil the numbers are shown above the numbers, and none when all is well", async ({ page }) => {
    await open(page, "stats.html", { stats: stats() });
    await expect(page.locator(".notices")).toHaveCount(0);
    const flagged = stats({ notices: ["3 lines of Claude Code's logs from the last week couldn't be read, so their replies aren't counted.", "No list price for claude-opus-9 yet: <b>its</b> replies have no cost."] });
    await open(page, "stats.html", { stats: flagged });
    await expect(page.locator(".notices .notice")).toHaveText([/^3 lines of Claude Code's logs/, /^No list price for claude-opus-9/]);
    await expect(page.locator(".notices b")).toHaveCount(0); // text, never markup
    const box = await page.locator(".notices").boundingBox();
    const sum = await page.locator(".summary").boundingBox();
    expect(box.y).toBeLessThan(sum.y);
    await shot(page, "stats-notices");
  });

  test("new numbers and a different card redraw; a slow older answer never wins", async ({ page }) => {
    const week = stats();
    const today = stats();
    today.view.total = total(3, 600_000, 12, 1);
    await open(page, "stats.html", { stats: week, statsByRange: { today }, statsDelayMs: { week: 600 } });
    // the first (week) answer is slow; the user picks Today meanwhile
    await page.locator(".seg button", { hasText: "Today" }).click();
    await expect(page.locator(".summary .num")).toHaveText("≈ $3.00");
    await page.waitForTimeout(800);
    await expect(page.locator(".summary .num")).toHaveText("≈ $3.00");
    await page.evaluate(() => {
      window.__FAKE__.statsByRange.today.account = { id: "b", label: "Office", provider: "claude" };
      window.__emit("stats-target", "b");
    });
    await expect(page.locator(".who-title")).toHaveText("Office");
  });
});

test.describe("stats: share of the limit", () => {
  function windowed() {
    const s = stats();
    const v = s.view;
    v.limit = { window: "weekly", used: 62, unattributed: 9, since: v.from };
    Object.assign(v, { measure: "percent", can_percent: true });
    v.total = total(10, 2_000_000, 40, 1, 0, 53);
    v.projects[0].total = total(7.5, 1_500_000, 30, 30 / 62, 0, 30);
    v.projects[0].sessions[0].total = total(5, 1_000_000, 20, 0.3, 0, 20.4);
    v.projects[1].total = total(2.5, 500_000, 10, 23 / 62, 0, 23);
    v.projects[1].label = "web";
    return s;
  }

  test("after a free reset a window can use more than a limit's worth: the bar holds all of it", async ({ page }) => {
    const s = windowed();
    s.view.limit = { window: "weekly", used: 110, unattributed: 10, since: s.view.from };
    s.view.projects[0].total.share = 60;
    s.view.projects[1].total.share = 40;
    await open(page, "stats.html", { stats: s });
    await expect(page.locator(".summary .num")).toHaveText("110%");
    const widths = await page.locator(".limitbar i").evaluateAll((els) => els.map((e) => e.style.width));
    expect(widths).toEqual(["54.55%", "36.36%", "9.09%"]); // 60, 40 and 10 of 110, not past the bar's end
    // In cost, the line under it names the window's own limit.
    s.view.measure = "cost";
    await open(page, "stats.html", { stats: s });
    await expect(page.locator(".summary .sub")).toContainText("110% of the weekly limit");
  });

  test("a 5-hour window that ran out says so of the 5-hour limit, not in weekly limits", async ({ page }) => {
    const s = windowed();
    Object.assign(s.view, { measure: "cost", limit: { window: "session", used: 100, unattributed: 0, since: s.view.from } });
    await page.addInitScript(() => localStorage.setItem("stats-range", "session"));
    await open(page, "stats.html", { stats: s });
    await expect(page.locator(".summary .sub")).toContainText("100% of the 5-hour limit");
    await expect(page.locator(".summary .sub")).not.toContainText("limits' worth");
  });

  test("the window's used % leads; each project shows its share; Unattributed is always shown", async ({ page }) => {
    await open(page, "stats.html", { stats: windowed() });
    await expect(page.locator(".summary .num")).toHaveText("62%");
    await expect(page.locator(".summary .unit")).toHaveText("of the weekly limit used");
    await expect(page.locator(".summary .sub")).toHaveText("≈ $10.00 at list price · 2.0M tokens · 40 replies · 2 projects");
    await expect(page.locator(".limitbar i")).toHaveCount(3); // app, web, Unattributed
    await expect(page.locator(".limitbar i").last()).toHaveClass(/hatch/);
    await expect(page.locator(".prow .val")).toHaveText(["≈ 30%", "≈ 23%"]);
    await expect(page.locator(".plist .unattributed .val")).toHaveText("≈ 9%");
    await expect(page.locator(".plist .unattributed")).toHaveAttribute("title", /claude\.ai/);
    await expect(page.locator(".plist .unattributed .pname")).toHaveText("Outside TKN View (Claude apps, cloud sessions, untracked computers)");
    await expect(page.locator(".plist .xnote")).toHaveCount(0); // nothing estimated here
    await expect(page.locator(".prow").first()).toHaveAttribute("title", /≈ \$7\.50 at list price/);
    await page.locator(".prow").first().click();
    await expect(page.locator(".srow .val").first()).toHaveText("≈ 20%");
    await expect(page.locator(".stats-foot")).toContainText("A share is the rise in the limit between two readings");
    await shot(page, "stats-share");
  });

  test("for a Codex account, Outside TKN View names Codex's own web and cloud", async ({ page }) => {
    const s = windowed();
    s.account = { id: "c", label: "Coder", provider: "codex" };
    await open(page, "stats.html", { stats: s });
    await expect(page.locator(".plist .unattributed .pname")).toHaveText("Outside TKN View (Codex cloud, untracked computers)");
    await expect(page.locator(".plist .unattributed")).toHaveAttribute("title", /Codex cloud tasks/);
    await expect(page.locator(".plist .unattributed")).not.toHaveAttribute("title", /claude\.ai/);
  });

  test("a known window without readings says why there's no share", async ({ page }) => {
    await open(page, "stats.html", { stats: stats() });
    await expect(page.locator(".summary .hint", { hasText: "No reading" })).toHaveText("No reading of this window's limit yet, so each project's share isn't known; cost instead.");
    await page.evaluate(() => localStorage.setItem("stats-range", "today"));
    await page.reload();
    await expect(page.locator(".summary .hint", { hasText: "No reading" })).toHaveCount(0); // not a window
  });
});

test.describe("stats: longer periods and dates", () => {
  test("Longer opens a menu; a choice asks for it, names the button and is remembered", async ({ page }) => {
    await open(page, "stats.html", { stats: stats() });
    await expect(page.locator(".seg .menu")).toHaveCount(0);
    await page.locator("#more").click();
    await expect(page.locator(".seg .menu button")).toHaveText(["30 days", "90 days", "12 months", "All time", "Dates…"]);
    await page.locator(".seg .menu button", { hasText: "90 days" }).click();
    await expect(page.locator(".seg .menu")).toHaveCount(0);
    await expect(page.locator("#more")).toHaveText("90 days");
    await expect(page.locator("#more")).toHaveClass(/on/);
    expect((await calls(page, "get_stats")).map((c) => c.args.range)).toEqual(["week", "90d"]);
    await page.reload();
    await expect(page.locator("#more")).toHaveText("90 days");
    // Esc closes the menu, not the window
    await page.locator("#more").click();
    await page.keyboard.press("Escape");
    await expect(page.locator(".seg .menu")).toHaveCount(0);
  });

  test("every tab keeps one window size; a long one scrolls inside it, never sideways", async ({ page }) => {
    await page.setViewportSize({ width: 460, height: 720 }); // the window
    const long = stats();
    long.view.projects = Array.from({ length: 30 }, (_, i) => ({
      id: `p${i}`, label: `a-project-with-a-rather-long-folder-name-${i}`, total: total(0.1, 20_000, 1, 1), sessions: [],
    }));
    const empty = stats();
    empty.view.total = total(0, 0, 0, 0);
    empty.view.projects = [];
    await open(page, "stats.html", { stats: stats(), statsByRange: { session: long, today: empty } });
    const measure = () => page.locator("#panel").evaluate((el) => ({
      height: el.getBoundingClientRect().height,
      inner: el.clientWidth,
      sideways: el.scrollWidth > el.clientWidth,
      scrolls: el.scrollHeight > el.clientHeight,
    }));
    const first = await measure();
    expect(first.height).toBe(720);
    const seen = { week: first };
    for (const [id, label] of [["session", "5-hour window"], ["today", "Today"]]) {
      await page.locator(".seg button", { hasText: label }).click();
      await expect(page.locator(".seg button.on")).toHaveText(label);
      seen[id] = await measure();
    }
    await page.locator("#more").click();
    await page.locator(".seg .menu button", { hasText: "Dates" }).click();
    seen.custom = await measure();
    expect(seen.session.scrolls).toBe(true);
    expect(seen.today.scrolls).toBe(false);
    for (const [id, m] of Object.entries(seen)) {
      expect(m, id).toEqual({ height: 720, inner: first.inner, sideways: false, scrolls: m.scrolls });
    }
    // The native window is sized once, never per tab.
    const sizes = await calls(page, "window.setSize");
    expect(sizes.length).toBe(1);
    expect(sizes[0].args[0].width).toBe(460);
    await shot(page, "stats-one-size");
  });

  test("Dates… asks for a first and last day; Show sends them and they are remembered", async ({ page }) => {
    const chosen = stats();
    chosen.view.total = total(4, 800_000, 9, 1);
    await open(page, "stats.html", { stats: stats(), statsByRange: { custom: chosen } });
    await page.locator("#more").click();
    await page.locator(".seg .menu button", { hasText: "Dates" }).click();
    await expect(page.locator("#more")).toHaveText("Dates");
    await expect(page.locator(".group .hint")).toHaveText("Choose the first and last day, then Show.");
    await page.locator("#from").fill("2026-11-01");
    await page.locator("#to").fill("2026-11-30");
    await page.locator(".custom button").click();
    await expect(page.locator(".summary .num")).toHaveText("≈ $4.00");
    const last = (await calls(page, "get_stats")).at(-1).args;
    expect(last).toEqual({ range: "custom", from: "2026-11-01", to: "2026-11-30", measure: "percent" });
    await page.reload();
    await expect(page.locator("#from")).toHaveValue("2026-11-01");
    expect((await calls(page, "get_stats")).at(-1).args).toEqual({ range: "custom", from: "2026-11-01", to: "2026-11-30", measure: "percent" });
  });

  test("a period reaching back over 35 days says older days have no sessions", async ({ page }) => {
    const s = stats();
    s.view.from = new Date(Date.now() - 90 * 86400e3).toISOString();
    await open(page, "stats.html", { stats: s });
    await expect(page.locator(".stats-foot")).toContainText("older than 35 days is kept by day (UTC), with its sessions but not their times");
  });
});

test.describe("stats: chart", () => {
  test("one stacked bar per day in project colours; hovering one shows its day and parts", async ({ page }) => {
    await open(page, "stats.html", { stats: stats() });
    await expect(page.locator(".chart-group h2")).toHaveText("By day · estimated cost");
    await expect(page.locator(".chart .col")).toHaveCount(3);
    await expect(page.locator(".chart .col").nth(1).locator("path")).toHaveCount(0); // a quiet day
    await expect(page.locator(".chart .col").nth(2).locator("path")).toHaveCount(2); // app and web
    const fills = await page.locator(".chart .col").nth(2).locator("path").evaluateAll((p) => p.map((e) => e.getAttribute("fill")));
    expect(fills).toEqual(["#338ced", "#e76624"]);
    await expect(page.locator(".chart .ymax")).toHaveText("$5.00");
    await expect(page.locator(".legend span")).toHaveText(["app", "web"]);
    // the project list uses the same colours
    await expect(page.locator(".prow .dot").first()).toHaveAttribute("style", /#338ced/);
    await expect(page.locator("#tip")).toBeHidden();
    await page.locator(".chart .col").nth(2).locator(".hit").hover();
    await expect(page.locator("#tip")).toBeVisible();
    await expect(page.locator("#tip .tt")).toHaveText("$5.00");
    await expect(page.locator("#tip .tr span")).toHaveText(["app", "web"]);
    await shot(page, "stats-chart-hover");
    await page.mouse.move(5, 5);
    await expect(page.locator("#tip")).toBeHidden();
  });

  test("tokens when nothing has a price; the rest of the projects is one grey 'Other projects'", async ({ page }) => {
    const s = stats();
    Object.assign(s.view, { measure: "tokens", can_cost: false });
    s.view.chart = { unit: "week", keys: ["example.com/someone/app", ""], buckets: [{ start: new Date().toISOString(), parts: [2_000_000, 500_000], total: 2_500_000 }] };
    await open(page, "stats.html", { stats: s });
    await expect(page.locator(".chart-group h2")).toHaveText("By week · tokens");
    await expect(page.locator(".chart .ymax")).toHaveText("2.5M tokens");
    await expect(page.locator(".legend span")).toHaveText(["app", "Other projects"]);
    const fills = await page.locator(".chart .col path").evaluateAll((p) => p.map((e) => e.getAttribute("fill")));
    expect(fills).toEqual(["#338ced", "#6b7280"]);
  });

  test("no chart when the period has nothing to draw", async ({ page }) => {
    const s = stats();
    s.view.chart.buckets.forEach((b) => { b.parts = [0, 0]; b.total = 0; });
    await open(page, "stats.html", { stats: s });
    await expect(page.locator(".chart-group")).toHaveCount(0);
  });
});

test.describe("stats: % · $ · T", () => {
  function today(used) {
    const s = stats();
    Object.assign(s.view, { measure: "percent", can_percent: true, limit: { window: "weekly", used, unattributed: 2, since: s.view.from } });
    s.view.total = total(10, 2_000_000, 40, 1, 0, used - 2);
    s.view.projects[0].total = total(7.5, 1_500_000, 30, 0.6, 0, (used - 2) * 0.75);
    s.view.projects[1].total = total(2.5, 500_000, 10, 0.2, 0, (used - 2) * 0.25);
    return s;
  }

  test("the switch asks for its measure and the choice is remembered; one this range can't show is off", async ({ page }) => {
    await open(page, "stats.html", { stats: stats() }); // cost: no readings here
    await expect(page.locator(".measure button")).toHaveText(["%", "$", "T"]);
    await expect(page.locator('.measure [data-measure="percent"]')).toBeDisabled();
    await expect(page.locator('.measure [data-measure="percent"]')).toHaveAttribute("title", "No readings of the limit in this period");
    await expect(page.locator('.measure [data-measure="cost"]')).toHaveClass(/on/);
    await page.locator('.measure [data-measure="tokens"]').click();
    expect((await calls(page, "get_stats")).at(-1).args).toEqual({ range: "week", back: 0, measure: "tokens" });
    await page.reload();
    expect((await calls(page, "get_stats")).at(-1).args.measure).toBe("tokens");
  });

  test("a day in percent is its share of a weekly limit; past 100% it counts limits", async ({ page }) => {
    await page.addInitScript(() => localStorage.setItem("stats-range", "today"));
    await open(page, "stats.html", { stats: today(14) });
    await expect(page.locator(".summary .num")).toHaveText("≈ 14%");
    await expect(page.locator(".summary .unit")).toHaveText("of a weekly limit used");
    await expect(page.locator(".summary .sub")).toHaveText("≈ $10.00 at list price · 2.0M tokens · 40 replies · 2 projects");
    await expect(page.locator(".limitbar")).toHaveCount(0); // a day isn't one window
    await expect(page.locator(".prow .val")).toHaveText(["≈ 9%", "≈ 3%"]);
    await expect(page.locator(".plist .unattributed .val")).toHaveText("≈ 2%");
    await expect(page.locator(".chart-group h2")).toHaveText("By day · % of the weekly limit");
    await open(page, "stats.html", { stats: today(240) });
    await expect(page.locator(".summary .num")).toHaveText("2.4");
    await expect(page.locator(".summary .unit")).toHaveText("weekly limits' worth used");
  });

  test("percent before the first readings says those days have no share", async ({ page }) => {
    const s = today(14);
    s.view.limit.since = new Date(Date.now() - 86400e3).toISOString();
    await page.addInitScript(() => localStorage.setItem("stats-range", "30d")); // a single window never has this note
    await open(page, "stats.html", { stats: s });
    await expect(page.locator(".summary .history-from")).toHaveText(/^Limit history starts .+: days before have no share\.$/);
  });

  test("a window whose limit history began inside it says from when, to the minute", async ({ page }) => {
    const s = stats();
    s.view.measure = "percent";
    s.view.limit = { window: "weekly", used: 30, unattributed: 20, estimated: 0, since: s.view.from,
      history_from: new Date(new Date(s.view.from).getTime() + 26 * 3600e3).toISOString() };
    await open(page, "stats.html", { stats: s });
    await expect(page.locator(".summary .history-from")).toHaveText(/^Limit history starts .+\d:\d\d.*: use before that has no share, so it shows as Unattributed\.$/);
    // A window whose history began before it: no note.
    s.view.limit.history_from = new Date(new Date(s.view.from).getTime() - 3600e3).toISOString();
    await open(page, "stats.html", { stats: s });
    await expect(page.locator(".summary .history-from")).toHaveCount(0);
  });

  test("in $ or T the share moves to the line below, and Unattributed leaves the list", async ({ page }) => {
    const s = today(14);
    s.view.measure = "cost";
    await open(page, "stats.html", { stats: s });
    await expect(page.locator(".summary .num")).toHaveText("≈ $10.00");
    await expect(page.locator(".summary .sub")).toHaveText("≈ 14% of the weekly limit · 2.0M tokens · 40 replies · 2 projects");
    await expect(page.locator(".plist .unattributed")).toHaveCount(0);
    await expect(page.locator(".prow").first()).toHaveAttribute("title", /≈ 9% of the weekly limit/);
  });
});

test.describe("stats: earlier windows (◀ ▶)", () => {
  test("◀ asks for the window before, ▶ comes back; the period names it", async ({ page }) => {
    const now = stats();
    Object.assign(now.view, { prev: true, next: false });
    const earlier = stats();
    Object.assign(earlier.view, { prev: false, next: true, from: "2026-12-03T00:00:00Z", to: "2026-12-10T00:00:00Z" });
    await open(page, "stats.html", { stats: now });
    await expect(page.locator("#next")).toBeDisabled();
    await page.evaluate((e) => (window.__FAKE__.stats = e), earlier);
    await page.locator("#prev").click();
    await expect(page.locator(".summary .period")).toHaveText(/^3 Dec – 10 Dec: an earlier weekly window\.$|^Dec 3 – Dec 10: an earlier weekly window\.$/);
    await expect(page.locator("#prev")).toBeDisabled();
    expect((await calls(page, "get_stats")).map((c) => c.args.back)).toEqual([0, 1]);
    await page.evaluate((e) => (window.__FAKE__.stats = e), now);
    await page.locator("#next").click();
    expect((await calls(page, "get_stats")).at(-1).args.back).toBe(0);
    // another range starts at the current window again
    await page.locator("#prev").click();
    await page.locator(".seg button", { hasText: "5-hour window" }).click();
    expect((await calls(page, "get_stats")).at(-1).args).toEqual({ range: "session", back: 0, measure: "percent" });
  });

  test("no arrows when there's no other window", async ({ page }) => {
    await open(page, "stats.html", { stats: stats() });
    await expect(page.locator(".wnav")).toHaveCount(0);
  });
});

test.describe("stats: plans, Unattributed and old sessions", () => {
  test("a plan change is a marked line on the chart and the plan is in the summary", async ({ page }) => {
    const s = stats();
    s.view.plan = "max";
    s.view.plans = [{ at: s.view.chart.buckets[1].start, plan: "max", before: "pro" }];
    await open(page, "stats.html", { stats: s });
    await expect(page.locator(".summary .sub")).toContainText("plan: max");
    await expect(page.locator(".chart .planmark")).toHaveCount(1);
    await expect(page.locator(".chart .planmark text")).toHaveText("max");
    await expect(page.locator(".chart .planmark title")).toHaveText(/^Plan: pro → max, /);
    await expect(page.locator(".stats-foot")).toContainText("After a plan change, a percent is of a different limit.");
  });

  test("a free reset used and a raised limit are marked lines, and the reset is said in the summary", async ({ page }) => {
    const s = stats();
    s.view.marks = [
      { at: s.view.chart.buckets[1].start, kind: "reset", five_hour: true, weekly: true },
      { at: s.view.chart.buckets[2].start, kind: "raised", five_hour: false, weekly: true },
    ];
    await open(page, "stats.html", { stats: s });
    await expect(page.locator(".chart .limitmark")).toHaveCount(2);
    await expect(page.locator(".chart .limitmark.reset text")).toHaveText("reset");
    await expect(page.locator(".chart .limitmark.reset title")).toHaveText(/^Free reset used, .*: the 5-hour and weekly limits started over$/);
    await expect(page.locator(".chart .limitmark.raised title")).toHaveText(/^Limit raised, .*: usage started over$/);
    await expect(page.locator(".summary .resets-used")).toHaveText(/^Free reset used, .*: the 5-hour and weekly limits started over\.$/);
    // Seen from the usage alone: said so.
    s.view.marks = [{ at: s.view.chart.buckets[1].start, kind: "reset", guessed: true, five_hour: false, weekly: true }];
    await open(page, "stats.html", { stats: s });
    await expect(page.locator(".summary .resets-used")).toContainText("the weekly limit started over (seen from the usage alone: the count of free resets wasn't read then)");
  });

  test("an old window with days that don't say their window says its split leaves them out", async ({ page }) => {
    const s = stats();
    const pct = { measure: "percent", can_percent: true, limit: { window: "session", used: 2, unattributed: 0, since: s.view.from } };
    Object.assign(s.view, pct, { days_unsplit: true });
    await open(page, "stats.html", { stats: s });
    await expect(page.locator(".summary .days-unsplit")).toHaveText("Some of this window's days were merged into whole days before TKN View kept each window's part, so their use isn't split among its projects.");
    // Not in cost (those are the days' own), nor in percent without it.
    s.view.measure = "cost";
    await open(page, "stats.html", { stats: s });
    await expect(page.locator(".summary .days-unsplit")).toHaveCount(0);
    const plain = stats();
    Object.assign(plain.view, pct);
    await open(page, "stats.html", { stats: plain });
    await expect(page.locator(".summary .big")).toBeVisible();
    await expect(page.locator(".summary .days-unsplit")).toHaveCount(0);
  });

  test("an old window holding part of a whole day says its replies, tokens and cost include all of it", async ({ page }) => {
    const s = stats();
    s.view.whole_days = true;
    const text = "Older than 5 weeks, only whole days are kept: this window's replies, tokens and cost include all of the days it starts or ends in.";
    await open(page, "stats.html", { stats: s });
    await expect(page.locator(".summary .whole-days")).toHaveText(text);
    // In percent too (its cost and replies are shown there as well).
    Object.assign(s.view, { measure: "percent", can_percent: true, limit: { window: "session", used: 2, unattributed: 0, since: s.view.from } });
    await open(page, "stats.html", { stats: s });
    await expect(page.locator(".summary .whole-days")).toHaveText(text);
    // Not without it.
    await open(page, "stats.html", { stats: stats() });
    await expect(page.locator(".summary .big")).toBeVisible();
    await expect(page.locator(".summary .whole-days")).toHaveCount(0);
  });

  test("without resets or raises there are no such lines", async ({ page }) => {
    await open(page, "stats.html", { stats: stats() });
    await expect(page.locator(".chart .limitmark")).toHaveCount(0);
    await expect(page.locator(".summary .resets-used")).toHaveCount(0);
  });

  test("replies after a break that got their share by estimate are said under Outside TKN View", async ({ page }) => {
    const s = stats();
    Object.assign(s.view, { measure: "percent", can_percent: true, limit: { window: "weekly", used: 12, unattributed: 2, estimated: 3, since: s.view.from } });
    await open(page, "stats.html", { stats: s });
    await expect(page.locator(".plist .xnote")).toHaveText("≈ 3% of the projects' share is estimated (replies after a break)");
    await expect(page.locator(".plist .xnote")).toHaveAttribute("title", /learned from your recent readings/);
  });

  test("the estimate is said even when nothing is left outside", async ({ page }) => {
    const s = stats();
    Object.assign(s.view, { measure: "percent", can_percent: true, limit: { window: "weekly", used: 12, unattributed: 0, estimated: 3, since: s.view.from } });
    await open(page, "stats.html", { stats: s });
    await expect(page.locator(".plist .unattributed")).toHaveCount(0);
    await expect(page.locator(".plist .xnote")).toContainText("≈ 3% of the projects' share is estimated");
  });

  test("in percent the chart shows Unattributed, hatched, with its own legend entry", async ({ page }) => {
    const s = stats();
    Object.assign(s.view, { measure: "percent", can_percent: true, limit: { window: "weekly", used: 12, unattributed: 2, since: s.view.from } });
    s.view.chart = { unit: "day", keys: ["example.com/someone/app", "~unattributed"], buckets: [{ start: s.view.from, parts: [4, 2], total: 6 }] };
    await open(page, "stats.html", { stats: s });
    await expect(page.locator(".legend span")).toHaveText(["app", "Outside TKN View"]);
    const fills = await page.locator(".chart .col path").evaluateAll((p) => p.map((e) => e.getAttribute("fill")));
    expect(fills).toEqual(["#338ced", "url(#hatch)"]);
    await expect(page.locator(".chart .ymax")).toHaveText("6.0%");
  });

  test("a session older than 35 days shows its days, not times", async ({ page }) => {
    const s = stats();
    s.view.projects[0].sessions = [{ id: "old", title: null, start: "2026-09-02T00:00:00Z", end: "2026-09-04T00:00:00Z", whole_days: true, total: total(1, 100, 1, 0.1) }];
    await open(page, "stats.html", { stats: s });
    await page.locator(".prow").first().click();
    await expect(page.locator(".srow .n")).toHaveText(/^Session on (2 Sept?|Sep 2)$/);
    await expect(page.locator(".srow .when")).toHaveText(/^(2 Sept? – 3 Sept?|Sep 2 – Sep 3)$/);
  });
});

test.describe("stats: other computers", () => {
  test("a sync problem with stats is said under the lists; none, nothing", async ({ page }) => {
    const s = stats();
    s.sync_note = "Your sync server doesn't take stats yet: it needs an update (Settings → Sync → the relay guide). Live numbers sync as before.";
    await open(page, "stats.html", { stats: s });
    await expect(page.locator(".sync-note")).toHaveText(/^Other computers: Your sync server doesn't take stats yet/);
    await open(page, "stats.html", { stats: stats() });
    await expect(page.locator(".sync-note")).toHaveCount(0);
  });
});

test.describe("panel → stats", () => {
  test("a Codex card shows its banked free resets on the logo, with when they expire", async ({ page }) => {
    const codex = card({ id: "c", label: "Coder", provider: "codex" });
    codex.free_resets = { available: 2, expires: ["2026-12-26T20:29:00Z", "2027-01-20T10:00:00Z"] };
    await open(page, "index.html", { snapshot: snapshot([card({ id: "a", label: "Personal" }), codex, card({ id: "d", label: "None", provider: "codex" })]) });
    await expect(page.locator(".card .free-resets")).toHaveCount(1);
    const badge = page.locator(".card").nth(1).locator(".free-resets");
    await expect(badge.locator("b")).toHaveText("2");
    await expect(badge.locator(".fr-tip")).toBeHidden();
    await badge.hover();
    await expect(badge.locator(".fr-tip strong")).toHaveText("2 free resets available");
    await expect(badge.locator(".fr-tip span")).toHaveText([/^Full reset \(weekly \+ 5-hour\), expires .*2026/, /^Full reset \(weekly \+ 5-hour\), expires .*2027/, "Use it in Codex or on chatgpt.com"]);
    await expect(badge).toHaveAttribute("title", ""); // the card's tooltip doesn't cover it
    // it never changes the card's size
    const heights = await page.locator(".card").evaluateAll((els) => els.map((e) => e.getBoundingClientRect().height));
    expect(new Set(heights).size).toBe(1);
    await shot(page, "panel-free-resets");
    await page.mouse.move(0, 0);
    // one reset, and a count without dates
    codex.free_resets = { available: 1, expires: [] };
    await open(page, "index.html", { snapshot: snapshot([codex]) });
    await page.locator(".free-resets").hover();
    await expect(page.locator(".fr-tip strong")).toHaveText("1 free reset available");
    await expect(page.locator(".fr-tip span").first()).toHaveText("Full reset of the weekly and 5-hour limits");
  });

  test("clicking a card opens that account's stats", async ({ page }) => {
    await open(page, "index.html", { snapshot: snapshot([card({ id: "a", label: "Personal" }), card({ id: "c", label: "Coder", provider: "codex" })]) });
    await page.locator(".card").nth(1).click();
    expect((await calls(page, "open_stats")).map((c) => c.args)).toEqual([{ account: "c" }]);
  });
});

const ACCOUNTS = [
  { id: "a", label: "Personal", provider: "claude" },
  { id: "c", label: "Coder", provider: "codex" },
];

// The local dates the period buttons stand for, as the page works them out.
function ymd(d) {
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`;
}
const today = () => ymd(new Date());
// The boxes are drawn over their checkbox: a click goes to the label, as a person's would.
const tick = (page, sel) => page.locator("label.check", { has: page.locator(sel) }).click();
const monthStart = () => ymd(new Date(new Date().getFullYear(), new Date().getMonth(), 1));

test.describe("stats: switch account", () => {
  test("the account in the title opens a list of the others and switches to one", async ({ page }) => {
    await open(page, "stats.html", { stats: stats({ accounts: ACCOUNTS }) });
    await expect(page.locator("#switch")).toHaveText("Personal");
    await page.locator("#switch").click();
    await expect(page.locator(".acct-menu button")).toHaveText(["Personal", "Coder"]);
    await expect(page.locator(".acct-menu button.on")).toHaveText("Personal");
    await shot(page, "stats-switch");
    await page.locator(".acct-menu button", { hasText: "Coder" }).click();
    expect((await calls(page, "open_stats")).map((c) => c.args)).toEqual([{ account: "c" }]);
    await expect(page.locator(".acct-menu")).toHaveCount(0);
    // The app shows that account and says so.
    await page.evaluate(() => {
      window.__FAKE__.stats.account = { id: "c", label: "Coder", provider: "codex" };
      window.__emit("stats-target");
    });
    await expect(page.locator("#switch")).toHaveText("Coder");
  });

  test("the list closes with Escape or a click elsewhere; the same account asks nothing", async ({ page }) => {
    await open(page, "stats.html", { stats: stats({ accounts: ACCOUNTS }) });
    await page.locator("#switch").click();
    await page.keyboard.press("Escape");
    await expect(page.locator(".acct-menu")).toHaveCount(0);
    await page.locator("#switch").click();
    await page.locator(".summary").click();
    await expect(page.locator(".acct-menu")).toHaveCount(0);
    await page.locator("#switch").click();
    await page.locator(".acct-menu button", { hasText: "Personal" }).click();
    expect(await calls(page, "open_stats")).toHaveLength(0);
  });

  test("with one account the title is just its name", async ({ page }) => {
    await open(page, "stats.html", { stats: stats({ accounts: [ACCOUNTS[0]] }) });
    await expect(page.locator(".who-title")).toHaveText("Personal");
    await expect(page.locator("#switch")).toHaveCount(0);
  });
});

test.describe("stats: export a report", () => {
  test("opens on the account shown and this month, and says what the dates hold", async ({ page }) => {
    await open(page, "stats.html", { stats: stats({ accounts: ACCOUNTS }) });
    await expect(page.locator("#export")).toBeVisible();
    await page.locator("#export").click();
    await expect(page.locator("#title")).toHaveText("Export report");
    await expect(page.locator("#export")).toBeHidden();
    await expect(page.locator("#exp-accounts input:checked")).toHaveCount(1);
    await expect(page.locator('[data-exp-account="a"]')).toBeChecked();
    await expect(page.locator("#exp-from")).toHaveValue(monthStart());
    await expect(page.locator("#exp-to")).toHaveValue(today());
    expect((await calls(page, "report_outline")).map((c) => c.args)).toEqual([{ accounts: ["a"], from: monthStart(), to: today() }]);
    await expect(page.locator("#exp-outline")).toHaveText("2 weekly windows. The first began before the first day: it's shown in full, marked.");
    await shot(page, "stats-export");
    await page.locator("#back").click();
    await expect(page.locator(".summary")).toBeVisible();
    await expect(page.locator("#switch")).toBeVisible();
  });

  test("sends what was chosen and says where it went", async ({ page }) => {
    await open(page, "stats.html", { stats: stats({ accounts: ACCOUNTS }) });
    await page.locator("#export").click();
    await page.locator('[data-format="xlsx"]').click();
    await page.locator('[data-preset="work"]').click();
    await expect(page.locator('[data-exp-part="days"]')).not.toBeChecked();
    await expect(page.locator('[data-exp-flag="no_titles"]')).toBeChecked();
    await tick(page, '[data-exp-account="c"]');
    await page.locator("#do-export").click();
    await expect(page.locator("#exp-status")).toHaveText("Saved “TKN View report.xlsx”. Show in folder");
    const [sent] = (await calls(page, "export_report")).map((c) => c.args.request);
    expect(sent).toEqual({
      accounts: ["a", "c"],
      from: monthStart(),
      to: today(),
      format: "xlsx",
      parts: { summary: true, weeks: true, days: false, projects: true, sessions: false, models: false, efforts: false, computers: false },
      numbers: { percent: true, cost: true, tokens: false },
      projects: null,
      hide_names: false,
      no_titles: true,
    });
    await page.locator("#exp-show").click();
    expect(await calls(page, "show_export")).toHaveLength(1);
    // The choices are kept for next time (not the accounts).
    await page.reload();
    await page.locator("#export").click();
    await expect(page.locator('[data-format="xlsx"]')).toHaveClass(/on/);
    await expect(page.locator('[data-preset="work"]')).toHaveClass(/on/);
    await expect(page.locator("#exp-accounts input:checked")).toHaveCount(1);
  });

  test("some projects, hidden names, other dates", async ({ page }) => {
    await open(page, "stats.html", { stats: stats({ accounts: ACCOUNTS }) });
    await page.locator("#export").click();
    await expect(page.locator(".proj-row span")).toHaveText("Projects: all 2");
    await page.locator("#exp-choose").click();
    await tick(page, '[data-exp-project="p2"]');
    await expect(page.locator(".proj-row span")).toHaveText("Projects: 1 of 2");
    await tick(page, '[data-exp-flag="hide_names"]');
    await page.locator('[data-period="lastweek"]').click();
    const outlines = await calls(page, "report_outline");
    expect(outlines).toHaveLength(2);
    expect(outlines[1].args.from < outlines[1].args.to).toBe(true);
    await page.locator("#do-export").click();
    const [sent] = (await calls(page, "export_report")).map((c) => c.args.request);
    expect([sent.projects, sent.hide_names, sent.from, sent.to]).toEqual([["p1"], true, outlines[1].args.from, outlines[1].args.to]);
    await page.locator("#exp-all").click();
    await expect(page.locator(".proj-row span")).toHaveText("Projects: all 2");
  });

  test("a CSV greys out the parts; nothing to export keeps the button off", async ({ page }) => {
    await open(page, "stats.html", { stats: stats({ accounts: ACCOUNTS }) });
    await page.locator("#export").click();
    await page.locator('[data-format="csv"]').click();
    await expect(page.locator('[data-exp-part="summary"]')).toBeDisabled();
    await expect(page.locator("#exp-parts .hint")).toHaveText("A CSV is one table: a row per day, project, model, effort and computer.");
    for (const n of ["percent", "cost", "tokens"]) await tick(page, `[data-exp-number="${n}"]`);
    await expect(page.locator("#do-export")).toBeDisabled();
    await expect(page.locator("#exp-status")).toHaveText("Choose at least one kind of number.");
    await tick(page, '[data-exp-number="cost"]');
    await tick(page, '[data-exp-account="a"]');
    await expect(page.locator("#exp-status")).toHaveText("Choose at least one account.");
    await tick(page, '[data-exp-account="a"]');
    await page.locator('[data-format="pdf"]').click();
    for (const p of ["summary", "weeks", "days", "projects", "models", "efforts", "computers"]) await tick(page, `[data-exp-part="${p}"]`);
    await expect(page.locator("#exp-status")).toHaveText("Choose at least one part to put in.");
    await expect(page.locator('[data-preset="custom"]')).toHaveClass(/on/);
    expect(await calls(page, "export_report")).toHaveLength(0);
  });

  test("while it's made the button waits; a cancelled save says nothing, a failed one says why", async ({ page }) => {
    await open(page, "stats.html", { stats: stats({ accounts: ACCOUNTS }), exportCancel: true, exportDelay: 300 });
    await page.locator("#export").click();
    await page.locator("#do-export").click();
    await expect(page.locator("#exp-status")).toHaveText("Making the report…");
    await expect(page.locator("#do-export")).toBeDisabled();
    await expect(page.locator("#exp-status")).toHaveText("You pick where it's saved. Nothing is sent anywhere.");
    await page.evaluate(() => Object.assign(window.__FAKE__, { exportCancel: false, exportError: "Couldn't save the report: access denied" }));
    await page.locator("#do-export").click();
    await expect(page.locator("#exp-status.error")).toHaveText("Couldn't save the report: access denied");
  });

  test("where the system's print window saves the PDF, the page says so", async ({ page }) => {
    await open(page, "stats.html", { stats: stats({ accounts: ACCOUNTS }), printWindow: true });
    await page.locator("#export").click();
    await page.locator("#do-export").click();
    await expect(page.locator("#exp-status")).toHaveText("In the print window, choose Save as PDF.");
  });
});
