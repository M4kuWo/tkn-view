// Scrollbars look the same in every window. Each test: what to do, what to expect.
const fs = require("fs");
const path = require("path");
const { test, expect } = require("@playwright/test");
const { open, shot, settings, connections, snapshot, stats } = require("./helpers");

const PAGES = [
  ["index.html", { snapshot: snapshot() }],
  ["settings.html", { settings: settings(), connections: connections() }],
  ["stats.html", { stats: stats() }],
  ["guide.html", {}],
];

test.describe("scrollbars", () => {
  test("the shared stylesheet styles the thumb, hides the arrows, and gates scrollbar-color", () => {
    const css = fs.readFileSync(path.join(__dirname, "../../src/styles.css"), "utf8");
    expect(css).toMatch(/::-webkit-scrollbar-thumb\s*\{[^}]*background-color:\s*var\(--track\)/);
    expect(css).toMatch(/::-webkit-scrollbar-button\s*\{[^}]*display:\s*none/);
    expect(css).toMatch(/@supports not selector\(::-webkit-scrollbar\)\s*\{[^}]*scrollbar-color/);
    for (const f of ["settings.css", "stats.css"]) {
      const other = fs.readFileSync(path.join(__dirname, "../../src", f), "utf8");
      expect(other, `${f} sets its own scrollbar`).not.toMatch(/scrollbar-(color|width)|::-webkit-scrollbar/);
    }
  });

  for (const [file, fake] of PAGES) {
    test(`${file} uses the shared dark scrollbar, not the system one`, async ({ page }) => {
      await open(page, file, fake);
      const found = await page.evaluate(() => ({
        // Every window loads the shared stylesheet that holds the scrollbar rules.
        shared: [...document.styleSheets].some((s) => /\/styles\.css$/.test(s.href || "")),
        // scrollbar-color set on any element would switch the ::-webkit-scrollbar
        // rules off in Chromium (WebView2), so no element may have it.
        withColor: [...document.querySelectorAll("*")]
          .filter((el) => getComputedStyle(el).scrollbarColor !== "auto").length,
      }));
      expect(found).toEqual({ shared: true, withColor: 0 });
    });
  }

  test("a long Settings window scrolls with the shared scrollbar", async ({ page }) => {
    await page.setViewportSize({ width: 520, height: 420 });
    await open(page, "settings.html", { settings: settings(), connections: connections() });
    await page.locator("#panel").evaluate((el) => { el.style.maxHeight = "380px"; });
    const scrolls = await page.locator("#panel").evaluate((el) => el.scrollHeight > el.clientHeight);
    expect(scrolls).toBe(true);
    await shot(page, "scrollbar-settings");
  });
});
