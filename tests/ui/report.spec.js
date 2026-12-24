// The exported report as a page (src/report.html), drawn from what the app
// made. Each test: what it's given, what it must show.
const { test, expect } = require("@playwright/test");
const { open, calls } = require("./helpers");

const t = (s) => new Date(s).toISOString();
function tot(share, cost, tokens, replies) {
  return { share, cost, total_tokens: tokens, replies, unpriced: 0, part: 0, tokens: {} };
}

/** A report as `report_data` sends it: one account, one week that ran out. */
function report(over = {}, account = {}) {
  const all = { summary: true, weeks: true, days: true, projects: true, sessions: true, models: true, efforts: true, computers: true };
  return {
    made_at: t("2026-12-08T12:00:00Z"),
    from: t("2026-12-01T00:00:00Z"),
    to: t("2026-12-08T00:00:00Z"),
    from_day: "2026-12-01",
    to_day: "2026-12-07",
    parts: all,
    numbers: { percent: true, cost: true, tokens: true },
    hide_names: false,
    sample: false,
    accounts: [{
      label: "Work",
      provider: "claude",
      plan: "max",
      measure: "percent",
      can_percent: true,
      total: tot(30, 14, 3_500_000, 3),
      sessions: 3,
      computers: 2,
      shown_projects: 2,
      all_projects: 2,
      shown_part: null,
      outside: 70,
      weeks: [{ start: t("2026-12-01T00:00:00Z"), resets_at: t("2026-12-08T00:00:00Z"), used: 100, ran_out: true, full_at: t("2026-12-05T10:00:00Z"), raised_at: t("2026-12-06T09:00:00Z"), resets_used: [{ at: t("2026-12-03T11:00:00Z") }, { at: t("2026-12-04T11:00:00Z"), guessed: true }], before: false, current: false, past_limit: 8 }],
      weekly_ran_out: 1,
      five_hour: { windows: 1, ran_out: 1, at_limit_minutes: 120 },
      past_limit: 8,
      extra: null,
      chart: {
        unit: "day",
        keys: [{ label: "work", kind: "project" }, { label: "home", kind: "project" }, { label: "Outside TKN View", kind: "outside" }],
        buckets: Array.from({ length: 7 }, (_, i) => ({ start: t(`2026-12-0${i + 1}T00:00:00Z`), parts: [i === 0 ? 20 : 0, i === 2 ? 10 : 0, i === 4 ? 60 : 0], total: 0 })),
      },
      projects: [
        { label: "work", total: tot(20, 12, 3_000_000, 2), sessions: [{ title: "Fix the invoice totals", start: t("2026-12-01T09:00:00Z"), end: t("2026-12-01T09:15:00Z"), whole_days: false, total: tot(20, 4, 1_000_000, 1) }, { title: null, start: t("2026-12-05T11:00:00Z"), end: t("2026-12-05T11:15:00Z"), whole_days: false, total: tot(0, 8, 2_000_000, 1) }] },
        { label: "home", total: tot(10, 2, 500_000, 1), sessions: [] },
      ],
      models: [{ name: "claude-opus-5-5", total: tot(30, 14, 3_500_000, 3) }],
      efforts: [{ name: "high", total: tot(30, 14, 3_500_000, 3) }],
      computer_rows: [{ name: "This computer", total: tot(20, 12, 3_000_000, 2) }, { name: "Mac", total: tot(10, 2, 500_000, 1) }],
      rows: [],
      ...account,
    }],
    ...over,
  };
}

test.describe("report page", () => {
  test("shows the account, the dates, the summary, the week and the projects, then says it's drawn", async ({ page }) => {
    await open(page, "report.html", { report: report() });
    await expect(page.locator("header .meta")).toHaveText("Work · Claude Code · Max · Dec 1 – Dec 7, 2026");
    await expect(page.locator(".tile .k")).toHaveText(["Weekly limit", "Past the limit", "At list price", "Tokens"]);
    await expect(page.locator(".tile .v")).toHaveText(["Ran out 1×", "≈ $8.00", "$14.00", "3.5M"]);
    await expect(page.locator(".tile .s").first()).toHaveText("in 1 week, ≈ 2 d 14 h before the reset");
    await expect(page.locator(".tile .s").nth(3)).toHaveText("3 replies · 3 sessions");
    const week = page.locator("section", { hasText: "Weekly limit, week by week" }).locator("tbody tr");
    await expect(week).toHaveCount(1);
    await expect(week).toContainText("100%");
    await expect(week).toContainText("2 d 14 h early");
    await expect(week).toContainText("Limit raised");
    await expect(week.locator(".tag.reset")).toHaveText([/^Free reset used /, /^Free reset used .*\(estimated\)$/]);
    await expect(page.locator("svg.chart text", { hasText: "free reset used" })).toHaveCount(2);
    await expect(page.locator(".line")).toHaveText("5-hour limit: ran out 1 time in 1 window, 2 h at the limit in all.");
    await expect(page.locator("svg.chart text", { hasText: "ran out" })).toHaveCount(1);
    await expect(page.locator(".legend span")).toHaveText(["work", "home", "Outside TKN View"]);
    const projects = page.locator("section", { hasText: "Projects" }).locator("tbody tr");
    await expect(projects.locator("td.name")).toHaveText(["work", "Fix the invoice totals", /^Session, /, "home", /^Outside TKN View/]);
    await expect(page.locator(".splits h2")).toHaveText(["Models", "Effort", "Computers"]);
    await expect(page.locator(".foot")).toContainText("A share is TKN View's estimate");
    await expect.poll(async () => (await calls(page, "report_drawn")).length).toBe(1);
  });

  test("only what was asked for, in the numbers asked for", async ({ page }) => {
    const r = report({
      parts: { summary: true, weeks: false, days: false, projects: true, sessions: false, models: false, efforts: false, computers: false },
      numbers: { percent: false, cost: true, tokens: false },
    });
    await open(page, "report.html", { report: r });
    await expect(page.locator(".tile .k")).toHaveText(["Weekly limit", "Past the limit", "At list price", "Replies"]);
    await expect(page.locator("h2")).toHaveText(["Projects"]);
    await expect(page.locator("thead th")).toHaveText(["Project", "List price", "Replies", "Sessions"]);
    await expect(page.locator("tbody td.name")).toHaveText(["work", "home"]); // no sessions, no share-only Outside row
    await expect(page.locator(".foot")).not.toContainText("A share is");
  });

  test("some of the projects: says how many and how much of the account's use", async ({ page }) => {
    await open(page, "report.html", { report: report({}, { shown_projects: 1, all_projects: 2, shown_part: 0.667 }) });
    await expect(page.locator(".note")).toHaveText("Shown: 1 of 2 projects (67% of this account's use). The limit, week by week, is the whole account's.");
  });

  test("with the month's extra-usage figure, and without any readings of the limit", async ({ page }) => {
    await open(page, "report.html", { report: report({}, { extra: { currency: "USD", spent: 42.1, limit: 100 }, weeks: [] }) });
    await expect(page.locator(".tile .s").nth(1)).toHaveText("at list price, while a limit was used up; Claude says $42.10 of extra usage this month");
    await expect(page.locator(".tile .v").first()).toHaveText("—");
    await expect(page.locator(".empty")).toHaveText("No readings of the weekly limit in these dates.");
  });

  test("one of a kind is said in the singular", async ({ page }) => {
    await open(page, "report.html", { report: report({}, { total: tot(30, 14, 3_500_000, 1), sessions: 1, five_hour: { windows: 1, ran_out: 0, at_limit_minutes: 0 } }) });
    await expect(page.locator(".tile .s").nth(3)).toHaveText("1 reply · 1 session");
    await expect(page.locator(".line")).toHaveText("5-hour limit: ran out 0 times in 1 window.");
  });

  test("two accounts: each starts its own page", async ({ page }) => {
    const r = report();
    r.accounts.push({ ...r.accounts[0], label: "Home", provider: "codex", plan: null });
    await open(page, "report.html", { report: r });
    await expect(page.locator("article.account")).toHaveCount(2);
    await expect(page.locator("header .meta").nth(1)).toHaveText("Home · Codex · Dec 1 – Dec 7, 2026");
    expect(await page.locator("article.account").nth(1).evaluate((e) => getComputedStyle(e).breakBefore)).toBe("page");
  });

  test("when there's no report to draw, it says so and never asks to print", async ({ page }) => {
    await open(page, "report.html", {});
    await expect(page.locator("#report")).toHaveText("The report couldn't be drawn: No report is being made");
    expect(await calls(page, "report_drawn")).toHaveLength(0);
  });
});
