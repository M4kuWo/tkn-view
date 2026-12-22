// Shared by the screen tests: sample data and opening a page with the fake backend.
const fs = require("fs");
const path = require("path");
const { pathToFileURL } = require("url");

const SRC = path.join(__dirname, "..", "..", "src");
const SHOTS = path.join(__dirname, "shots");

const at = (mins) => new Date(Date.now() + mins * 60000).toISOString();
const ago = (mins) => at(-mins);
const win = (left, mins) => ({ left, resets_at: at(mins) });

function card(over) {
  return {
    id: "x", label: "CARD", provider: "claude", status: "ok", message: null, warning: null,
    data_at: ago(2), source: "statusline", device: null, plan: null,
    session: win(80, 120), weekly: win(60, 3000), ...over,
  };
}

/** Every card state the panel knows, as the backend would send them. */
function snapshot(accounts) {
  return {
    updated_at: new Date().toISOString(),
    poll_seconds: 180,
    thresholds: { green: 50, red: 20 },
    sync_error: null,
    accounts: accounts || [
      card({ id: "a", label: "Personal" }),
      card({ id: "b", label: "Office", source: "relay", device: "Work MacBook", data_at: ago(240), session: null, warning: "Session reset" }),
      card({ id: "c", label: "Coder", provider: "codex", source: "codex-app-server", session: win(10, 60) }),
      card({ id: "d", label: "Claude 2", source: "relay", data_at: ago(5) }),
      card({ id: "e", label: "Claude 12345", weekly: win(35, 3000) }),
      card({ id: "f", label: "GPT", provider: "codex", status: "setup", message: "Waiting for the first reading", session: null, weekly: null, data_at: null, source: null }),
      card({ id: "g", label: "GPT 2", provider: "codex", status: "error", message: "can't start codex: program not found (a long message that has to be cut)", session: null, weekly: null }),
    ],
  };
}

function settings() {
  return {
    accounts: [
      { id: "a", label: "Personal", provider: "claude", email: "pc@example.com", share: true, remote: false, hidden: false },
      { id: "b", label: "Office", provider: "claude", email: null, share: true, remote: true, hidden: false },
      { id: "c", label: "Coder", provider: "codex", email: "codex@example.com", share: true, remote: false, hidden: false },
      { id: "d", label: "Claude 3", provider: "claude", email: "old@example.com", share: true, remote: false, hidden: true },
    ],
    seen_on: { b: "Work MacBook" },
    device_name: "",
    max_device_name: 32,
    claude_config_dirs: [],
    sync_names: true,
    sync_titles: true,
    model_titles: false,
    menu_bar_account: "",
    extra_display: "money",
    sync_order: false,
    relay_on: true,
    max_label: 12,
    sync: { method: null, where: "", computers: [], folders: [], hub_found: null },
  };
}

/** Settings while syncing through a relay with two computers. */
function syncing() {
  const s = settings();
  s.relay_on = true;
  s.sync = {
    method: "relay",
    where: "https://relay.example.workers.dev",
    computers: [
      { name: "Home PC", me: true, seen_at: Date.now() - 20000, version: "0.2.0", version_note: null },
      { name: "Work MacBook", me: false, seen_at: Date.now() - 3 * 60000, version: "0.1.0", version_note: "older version: update it there" },
      { name: "Old laptop", me: false, seen_at: Date.now() - 3 * 86400000, version: null, version_note: null },
    ],
    folders: [],
    hub_found: null,
  };
  return s;
}

function connections() {
  return {
    dev_build: false,
    exe: "C:\\Apps\\tknview.exe",
    connections: [
      { tool: "claude", dir: "C:\\Users\\me\\.claude", file: "C:\\Users\\me\\.claude\\settings.json", state: "missing",
        detail: "echo mine", preview: '"statusLine": { "command": "tknview hook statusline" }', keeps: "echo mine" },
      { tool: "claude", dir: "D:\\work-claude", file: "D:\\work-claude\\settings.json", state: "python",
        detail: "python tknview_push.py statusline", preview: '"statusLine": { "command": "tknview hook statusline" }', keeps: null },
      { tool: "codex", dir: "C:\\Users\\me\\.codex", file: "C:\\Users\\me\\.codex\\config.toml", state: "other",
        detail: "other-notifier", preview: 'notify = ["tknview", "hook", "codex-notify"]', keeps: null },
    ],
  };
}

/** Open src/<file> with the fake backend holding `fake` ({ snapshot, settings, ... }). */
// One init script holding both the data and the fake: Playwright doesn't
// promise an order between separate init scripts.
async function open(page, file, fake) {
  const fakeJs = fs.readFileSync(path.join(__dirname, "fake-tauri.js"), "utf8");
  await page.addInitScript({ content: `window.__FAKE__ = ${JSON.stringify(fake)};\n${fakeJs}` });
  await page.goto(pathToFileURL(path.join(SRC, file)).href);
}

/** Commands the page sent, optionally only one kind. */
async function calls(page, cmd) {
  const all = await page.evaluate(() => window.__calls);
  return cmd ? all.filter((c) => c.cmd === cmd) : all;
}

/** Keep a picture of the page for a human look (tests/ui/shots, not in git). */
async function shot(page, name) {
  await page.locator("#panel").screenshot({ path: path.join(SHOTS, `${name}.png`) });
}

/** A stats total as the backend sends it. */
function total(cost, tokens, replies, part, unpriced = 0, share = null) {
  return {
    replies, cost, unpriced, part, share, total_tokens: tokens,
    tokens: { input: Math.round(tokens * 0.1), output: Math.round(tokens * 0.1), reasoning: 5, cache_write_5m: Math.round(tokens * 0.1), cache_read: Math.round(tokens * 0.7) },
  };
}

/** What get_stats answers: one account, a week of sample work. */
function stats(over) {
  return {
    account: { id: "a", label: "Personal", provider: "claude" },
    scanned_at: new Date().toISOString(),
    problem: null,
    sample: false,
    view: {
      from: ago(3 * 1440), to: ago(0), approximate: false, unmatched: 0, limit: null,
      measure: "cost", can_percent: false, can_cost: true, prev: false, next: false, plans: [], plan: null,
      total: total(10, 2_000_000, 40, 1),
      projects: [
        { id: "example.com/someone/app", label: "app", total: total(7.5, 1_500_000, 30, 0.75), sessions: [
          { id: "s1", title: "Fix the tray icon", start: ago(300), end: ago(240), total: total(5, 1_000_000, 20, 0.5) },
          { id: "s2", title: null, start: ago(2000), end: ago(1990), total: total(2.5, 500_000, 10, 0.25) },
        ] },
        { id: "example.com/someone/web", label: "web", total: total(2.5, 500_000, 10, 0.25), sessions: [] },
      ],
      models: [{ name: "claude-opus-5-5", total: total(10, 2_000_000, 40, 1) }],
      efforts: [{ name: "high", total: total(6, 1_200_000, 24, 0.6) }, { name: "medium", total: total(4, 800_000, 16, 0.4) }],
      computers: [{ name: "This computer", me: true, total: total(8, 1_600_000, 32, 0.8) }, { name: "Work MacBook", total: total(2, 400_000, 8, 0.2) }],
      chart: {
        unit: "day",
        keys: ["example.com/someone/app", "example.com/someone/web"],
        buckets: [
          { start: ago(3 * 1440), parts: [5, 0], total: 5 },
          { start: ago(2 * 1440), parts: [0, 0], total: 0 },
          { start: ago(1440), parts: [2.5, 2.5], total: 5 },
        ],
      },
    },
    ...over,
  };
}

module.exports = { card, snapshot, settings, syncing, connections, open, calls, shot, ago, win, stats, total };
