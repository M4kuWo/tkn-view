// Screen tests (tests/ui): the panel and settings pages in a headless
// browser with a fake Tauri backend. `npm run test:ui`.
// Windows uses the installed Edge; elsewhere Playwright's Chromium
// (`npx playwright install chromium` once) or PW_CHANNEL=chrome.
const { defineConfig } = require("@playwright/test");

module.exports = defineConfig({
  testDir: "tests/ui",
  outputDir: "tests/ui/results",
  reporter: [["list"]],
  fullyParallel: true,
  use: {
    channel: process.env.PW_CHANNEL || (process.platform === "win32" ? "msedge" : undefined),
    viewport: { width: 560, height: 1000 },
  },
});
