// End-to-end tests: the real app (Rust backend + pages), driven through
// WebDriver (`tauri-driver` + Microsoft Edge WebDriver). Windows (and Linux)
// only: macOS has no WebDriver for its web view. `npm run test:e2e`.
//
// Safe by design: sample numbers (TKN_DEMO=1) and a throwaway settings
// folder (TKN_CONFIG_DIR), so no login, provider, real relay or real setting
// is touched; the sync key goes to a file in that folder, not the credential
// store. Sync scenarios use a relay run on this computer (`relay/`, wrangler
// in local mode), skipped when Node >= 22 (TKN_NODE22, or
// %LOCALAPPDATA%\tknview-test\node22\node-v22*\node.exe) or the relay's
// npm packages are missing. The app is built into its own target folder,
// so a running `npm run dev` isn't disturbed.
//
// Needs, once: `cargo install tauri-driver --locked`, and msedgedriver of
// the installed Edge's version (path in MSEDGEDRIVER, or on PATH, or
// %LOCALAPPDATA%\tknview-test\edgedriver\msedgedriver.exe).

import { spawn, spawnSync } from "node:child_process";
import { createServer } from "node:http";
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, readdirSync, mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir, homedir } from "node:os";
import path from "node:path";
import { test, after, before } from "node:test";
import assert from "node:assert/strict";

const ROOT = path.resolve(import.meta.dirname, "..", "..");
const TARGET = path.join(ROOT, "src-tauri", "target", "e2e");
const EXE = path.join(TARGET, "debug", process.platform === "win32" ? "tknview.exe" : "tknview");
const PORT = 4444;
const W3C_ID = "element-6066-11e4-a52e-4f735466cecf";

function findEdgeDriver() {
  const candidates = [
    process.env.MSEDGEDRIVER,
    process.env.LOCALAPPDATA && path.join(process.env.LOCALAPPDATA, "tknview-test", "edgedriver", "msedgedriver.exe"),
  ].filter(Boolean);
  return candidates.find((p) => existsSync(p)) || "msedgedriver";
}

function findTauriDriver() {
  const p = path.join(homedir(), ".cargo", "bin", process.platform === "win32" ? "tauri-driver.exe" : "tauri-driver");
  return existsSync(p) ? p : "tauri-driver";
}

function findNode22() {
  if (process.env.TKN_NODE22 && existsSync(process.env.TKN_NODE22)) return process.env.TKN_NODE22;
  const dir = process.env.LOCALAPPDATA && path.join(process.env.LOCALAPPDATA, "tknview-test", "node22");
  if (!dir || !existsSync(dir)) return null;
  const sub = readdirSync(dir).find((d) => d.startsWith("node-v22"));
  return sub ? path.join(dir, sub, "node.exe") : null;
}

const RELAY_PORT = 8790;
const RELAY = `http://127.0.0.1:${RELAY_PORT}`;
let relayProc = null;
let relayUp = false;

/** A fresh relay on this computer (nothing leaves it). */
async function startRelay() {
  const node = findNode22();
  const wrangler = path.join(ROOT, "relay", "node_modules", "wrangler", "bin", "wrangler.js");
  if (!node || !existsSync(wrangler)) return;
  // A relay left over from an earlier run would answer instead of this
  // run's fresh one, with its old data (it is "already set up").
  const leftover = await fetch(`${RELAY}/health`).then((r) => r.ok, () => false);
  assert.ok(!leftover, `something already answers on ${RELAY} (a relay from an earlier test run?): stop it first`);
  relayProc = spawn(node, [wrangler, "dev", "--port", String(RELAY_PORT), "--persist-to", path.join(configDir, "relay-state")], {
    cwd: path.join(ROOT, "relay"),
    env: { ...process.env, WRANGLER_SEND_METRICS: "false" },
    stdio: "ignore",
  });
  for (let i = 0; i < 120 && !relayUp; i++) {
    try { relayUp = (await fetch(`${RELAY}/health`)).ok; } catch {}
    if (!relayUp) await new Promise((r) => setTimeout(r, 500));
  }
  // The tools are there, so a relay that won't start is a failure, not a skip.
  assert.ok(relayUp, "the local relay didn't start (relay/ with wrangler, Node 22)");
}

function stopRelay() {
  if (!relayProc) return;
  if (process.platform === "win32") spawnSync("taskkill", ["/pid", String(relayProc.pid), "/t", "/f"], { stdio: "ignore" });
  else relayProc.kill();
}

// ---------- a minimal WebDriver client ----------

let base = null;

async function wd(method, route, body) {
  const res = await fetch(`${base}${route}`, {
    method,
    headers: { "content-type": "application/json" },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const json = await res.json().catch(() => ({}));
  if (!res.ok) throw new Error(`${method} ${route}: ${json.value?.message || res.status}`);
  return json.value;
}

/** Find an element, waiting for it to be drawn (the windows redraw after
 *  every answer from the app, which can take a moment). */
const $ = async (css) => {
  const until = Date.now() + 8000;
  for (;;) {
    try {
      return (await wd("POST", "/element", { using: "css selector", value: css }))[W3C_ID];
    } catch (e) {
      if (!/no such element/.test(e.message) || Date.now() > until) throw e;
      await new Promise((r) => setTimeout(r, 100));
    }
  }
};
/** Click like a person: first bring the element to the middle of the
 *  window (WebDriver's own scrolling can leave it under the fixed title bar). */
const click = async (css) => {
  for (let tries = 0; ; tries++) {
    try {
      const id = await $(css);
      await wd("POST", "/execute/sync", {
        script: "arguments[0].scrollIntoView({ block: 'center' });",
        args: [{ [W3C_ID]: id }],
      });
      return await wd("POST", `/element/${id}/click`, {});
    } catch (e) {
      // Redrawn between finding and clicking: find it again.
      if (!/stale element/.test(e.message) || tries >= 5) throw e;
    }
  }
};
const run = (fn, ...args) => wd("POST", "/execute/sync", { script: `return (${fn}).apply(null, arguments)`, args });
const handles = () => wd("GET", "/window/handles");
/** Is the current page's native window shown? (asks the app, not the page) */
const nativeVisible = () =>
  wd("POST", "/execute/async", {
    script: "const done = arguments[arguments.length - 1]; window.__TAURI__.window.getCurrentWindow().isVisible().then(done, (e) => done('error: ' + e));",
    args: [],
  });
/** When the panel last got a snapshot from the refresh loop. */
const lastRefresh = () => run(() => snap && snap.updated_at);
const switchTo = (handle) => wd("POST", "/window", { handle });

/** Select all and type, as a person would. (WebDriver's "clear" fires a
 *  change event of its own, which saves an empty alias first.) A field the
 *  page redrew between finding and typing is found again: typing replaces
 *  all of it, so once more is the same. */
async function type(css, text) {
  for (let i = 0; ; i++) {
    const id = await $(css);
    try {
      return await wd("POST", `/element/${id}/value`, { text: `\uE009a\uE000${text}` }); // Ctrl+A, release, text
    } catch (e) {
      if (i >= 3 || !/stale element/.test(String(e))) throw e;
    }
  }
}

/** Retry `check` until it passes (the app works asynchronously). */
async function eventually(check, ms = 8000) {
  const end = Date.now() + ms;
  for (;;) {
    try {
      return await check();
    } catch (e) {
      if (Date.now() > end) throw e;
      await new Promise((r) => setTimeout(r, 200));
    }
  }
}

// ---------- app lifecycle ----------

const configDir = mkdtempSync(path.join(tmpdir(), "tknview-e2e-"));
const config = () => JSON.parse(readFileSync(path.join(configDir, "config.json"), "utf8"));
// With TKN_CONFIG_DIR the app (and its hooks) use this fake home folder, so
// Connect never touches the real Claude Code / Codex settings.
const home = path.join(configDir, "home");
const claudeDir = path.join(home, ".claude");
const claudeSettings = path.join(claudeDir, "settings.json");
const codexConfig = path.join(home, ".codex", "config.toml");
mkdirSync(claudeDir, { recursive: true });
mkdirSync(path.dirname(codexConfig), { recursive: true });
writeFileSync(claudeSettings, JSON.stringify({ theme: "dark", statusLine: { type: "command", command: "echo mine" } }));
// The default folder's login is the sample account "Claude 1", so its card
// has stats: one session of fixture log (Stats reads only this fake home).
writeFileSync(path.join(home, ".claude.json"), JSON.stringify({ oauthAccount: { emailAddress: "demo-one@example.com", accountUuid: "uuid-e2e" } }));
const statsLog = path.join(claudeDir, "projects", "e2e", "s-e2e.jsonl");
mkdirSync(path.dirname(statsLog), { recursive: true });
const minutesAgo = (m) => new Date(Date.now() - m * 60000).toISOString();
writeFileSync(
  statsLog,
  [
    { type: "session-owner", sessionId: "s-e2e", accountUuid: "uuid-e2e" },
    { type: "ai-title", sessionId: "s-e2e", aiTitle: "Sample session" },
    ...[20, 10].map((m, i) => ({
      type: "assistant", timestamp: minutesAgo(m), sessionId: "s-e2e", cwd: path.join(configDir, "sample-project"),
      message: { id: `m-e2e-${i}`, model: "claude-opus-5-5", usage: { input_tokens: 1_000_000, output_tokens: 0 } },
    })),
  ].map((r) => JSON.stringify(r)).join("\n") + "\n",
);
writeFileSync(codexConfig, 'model = "x"\n');
const exportsDir = path.join(configDir, "exports");
mkdirSync(exportsDir, { recursive: true });

// A fake feedback inbox on this computer: the report form posts here
// (TKN_FEEDBACK_URL; a test run never uses the built-in address).
const inbox = [];
const inboxServer = createServer((req, res) => {
  let body = "";
  req.on("data", (c) => (body += c));
  req.on("end", () => {
    inbox.push({ method: req.method, url: req.url, body });
    res.writeHead(200, { "content-type": "application/json" });
    res.end(JSON.stringify({ ok: true, id: inbox.length }));
  });
});
await new Promise((r) => inboxServer.listen(0, "127.0.0.1", r));
const INBOX = `http://127.0.0.1:${inboxServer.address().port}`;

/** Run the built program the way Claude Code / Codex run a hook. */
function hook(args, input = "") {
  const r = spawnSync(EXE, ["hook", ...args], { input, encoding: "utf8", env: { ...process.env, TKN_CONFIG_DIR: configDir }, timeout: 15000 });
  assert.equal(r.status, 0, `hook ${args} failed: ${r.stderr}`);
  return r.stdout.trim();
}
const connRow = (tool) => `#connections .conn[data-key^="${tool}|"]`;
let driver = null;
let panel = null;

before(async () => {
  console.log("building the app for the tests (first time takes a few minutes)...");
  const cargoBin = path.join(homedir(), ".cargo", "bin", process.platform === "win32" ? "cargo.exe" : "cargo");
  const build = spawnSync(existsSync(cargoBin) ? cargoBin : "cargo", ["build", "--manifest-path", path.join(ROOT, "src-tauri", "Cargo.toml"), "--target-dir", TARGET], {
    stdio: "inherit",
  });
  assert.equal(build.status, 0, "cargo build failed");
  await startRelay();

  driver = spawn(findTauriDriver(), ["--port", String(PORT), "--native-driver", findEdgeDriver()], {
    // TKN_TEST_UPDATE: a pretend newer version (nothing is downloaded).
    // WEBVIEW2_USER_DATA_FOLDER: the pages' own storage (Stats remembers
    // its range and measure there) in the test folder, never shared with
    // the installed app or an earlier run.
    // TKN_TEST_SAVE_DIR: exported reports go there (no save window to click).
    env: { ...process.env, TKN_DEMO: "1", TKN_CONFIG_DIR: configDir, TKN_TEST_UPDATE: "9.0.0", TKN_FEEDBACK_URL: INBOX, TKN_TEST_SAVE_DIR: exportsDir, WEBVIEW2_USER_DATA_FOLDER: path.join(configDir, "webview") },
    stdio: ["ignore", "ignore", "inherit"],
  });
  base = `http://127.0.0.1:${PORT}`;
  const session = await eventually(
    () => fetch(`${base}/session`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ capabilities: { alwaysMatch: { browserName: "wry", "tauri:options": { application: EXE } } } }),
    }).then((r) => r.json()),
    20000,
  );
  assert.ok(session.value?.sessionId, `no WebDriver session: ${JSON.stringify(session)}`);
  base += `/session/${session.value.sessionId}`;
  panel = (await handles())[0];
});

after(async () => {
  try {
    await wd("DELETE", "");
  } catch {}
  driver?.kill();
  driverB?.kill();
  for (const c of copies) c.kill();
  stopRelay();
  inboxServer.close();
  await new Promise((r) => setTimeout(r, 1000));
  rmSync(configDir, { recursive: true, force: true });
});

const cardLabels = () => run(() => [...document.querySelectorAll(".card .brand .label")].map((e) => e.textContent));

async function openSettings() {
  await switchTo(panel);
  await click("#settings");
  const h = await eventually(async () => {
    const all = await handles();
    assert.equal(all.length, 2, "settings window not open");
    return all.find((x) => x !== panel);
  });
  await switchTo(h);
  await eventually(async () => assert.ok((await run(() => document.querySelectorAll("#accounts .acct").length)) > 0));
}

// ---------- scenarios: what to do, what to expect ----------

test("new accounts get default names, in reading order", async () => {
  await eventually(async () => assert.deepEqual(await cardLabels(), ["Claude 1", "Claude 2", "GPT"]));
  const left = await run(() => document.querySelector(".card .pct").textContent);
  assert.equal(left, "62%"); // demo: 38% of the 5-hour window used
});

test("lock keeps the panel open while another window has focus", async () => {
  // No tray to click here: lock first, then show it (an unlocked panel
  // hides as soon as another window takes the focus, like a menu).
  await click("#lock");
  await wd("POST", "/execute/async", {
    script: "const done = arguments[arguments.length - 1]; window.__TAURI__.window.getCurrentWindow().show().then(() => done(true), done);",
    args: [],
  });
  assert.equal(await nativeVisible(), true);
  await eventually(async () => assert.ok(await run(() => document.getElementById("panel").classList.contains("pinned"))));
});

test("clicking a card opens its stats, read from the logs in this test's own folder", async () => {
  const id = createHash("sha256").update("claude:demo-one@example.com").digest("hex").slice(0, 12);
  await click(`.card[data-id="${id}"]`);
  const h = await eventually(async () => {
    const all = await handles();
    assert.equal(all.length, 2, "stats window not open");
    return all.find((x) => x !== panel);
  });
  await switchTo(h);
  // The first scan runs a few seconds after start.
  await eventually(async () => assert.deepEqual(await run(() => [...document.querySelectorAll(".prow .pname")].map((e) => e.textContent)), ["sample-project"]), 20000);
  assert.equal(await run(() => document.querySelector(".who-title").textContent), "Claude 1");
  // This week: the card's readings were recorded, so the window's used % leads.
  // The sample card was at 62% from its first reading, with no reply between
  // readings: all of it is Unattributed.
  await eventually(async () => assert.equal(await run(() => document.querySelector(".summary .num").textContent), "62%"));
  assert.equal(await run(() => document.querySelector(".plist .unattributed .val").textContent), "≈ 62%");
  // 30 days in %: the week's share, counted against one weekly limit.
  await click("#more");
  await click('.seg .menu button[data-range="30d"]');
  await eventually(async () => assert.equal(await run(() => document.querySelector(".summary .unit").textContent), "of a weekly limit used"));
  assert.equal(await run(() => document.querySelector(".summary .num").textContent), "≈ 62%");
  assert.ok(await run(() => document.querySelectorAll(".chart .col path").length > 0), "the chart has a bar");
  // $: the estimated cost.
  await click('.measure [data-measure="cost"]');
  await eventually(async () => assert.equal(await run(() => document.querySelector(".summary .num").textContent), "≈ $8.00")); // 2M input tokens of Opus 5.5
  assert.ok(await run(() => document.querySelectorAll(".chart .col path").length > 0), "the chart has a bar");
  await click(".prow");
  assert.deepEqual(await run(() => [...document.querySelectorAll(".srow .n")].map((e) => e.textContent)), ["Sample session"]);
  assert.ok(existsSync(path.join(configDir, "stats.json")), "stats saved in the test folder");
  await click("#close");
  await eventually(async () => assert.equal((await handles()).length, 1));
  await switchTo(panel);
});

test("Stats switches account from its title, and exports a report as CSV, Excel and PDF files", async () => {
  await switchTo(panel);
  const id = createHash("sha256").update("claude:demo-one@example.com").digest("hex").slice(0, 12);
  await click(`.card[data-id="${id}"]`);
  const h = await eventually(async () => {
    const all = await handles();
    assert.equal(all.length, 2, "stats window not open");
    return all.find((x) => x !== panel);
  });
  await switchTo(h);
  await eventually(async () => assert.equal(await run(() => document.querySelector("#switch")?.textContent), "Claude 1"));
  // The title lists every account with stats and switches to one.
  await click("#switch");
  assert.deepEqual(await run(() => [...document.querySelectorAll(".acct-menu button")].map((e) => e.textContent)), ["Claude 1", "Claude 2", "GPT"]);
  await click('.acct-menu button:nth-child(2)');
  await eventually(async () => assert.equal(await run(() => document.querySelector("#switch").textContent), "Claude 2"));
  await click("#switch");
  await click('.acct-menu button:nth-child(1)');
  await eventually(async () => assert.equal(await run(() => document.querySelector("#switch").textContent), "Claude 1"));
  await eventually(async () => assert.ok(await run(() => document.querySelectorAll(".prow").length > 0)), 20000);

  await click("#export");
  await eventually(async () => assert.equal(await run(() => document.querySelector(".proj-row span")?.textContent), "Projects: all 1"));
  const saved = async (ext) => {
    await click("#do-export");
    const name = await eventually(async () => {
      const s = await run(() => document.getElementById("exp-status").textContent);
      assert.match(s, new RegExp(`^Saved “(.+ report - Claude 1 - .+\\.${ext})”\\. Show in folder$`));
      return s.match(/“(.+)”/)[1];
    }, 30000);
    const file = path.join(exportsDir, name);
    assert.ok(existsSync(file), `no file ${name}`);
    return readFileSync(file);
  };
  await click('[data-format="csv"]');
  const csv = (await saved("csv")).toString("utf8");
  assert.ok(csv.startsWith("\ufeffDate,Account,Project,Model,Effort,Computer,"), csv.slice(0, 80));
  assert.match(csv, /,Claude 1,sample-project,claude-opus-5-5,/);
  await click('[data-format="xlsx"]');
  assert.equal((await saved("xlsx")).subarray(0, 2).toString(), "PK", "a workbook is a zip file");
  // The PDF is drawn in a window of its own and printed to the file.
  await click('[data-format="pdf"]');
  const pdf = await saved("pdf");
  assert.equal(pdf.subarray(0, 5).toString(), "%PDF-");
  assert.ok(pdf.length > 5000, `a PDF of ${pdf.length} bytes`);
  await eventually(async () => assert.equal((await handles()).length, 2, "the report window closes"));
  // Hidden names: the project is "Project A" and its name is nowhere in the file.
  await click('label.check:has([data-exp-flag="hide_names"])');
  await click('[data-format="csv"]');
  const hidden = (await saved("csv")).toString("utf8");
  assert.match(hidden, /,Project A,/);
  assert.ok(!hidden.includes("sample-project"));
  await click("#close");
  await eventually(async () => assert.equal((await handles()).length, 1));
  await switchTo(panel);
});

test("the bubble opens the report form; Send posts the text and only the details shown", async () => {
  await switchTo(panel);
  await click("#feedback");
  const h = await eventually(async () => {
    const all = await handles();
    assert.equal(all.length, 2, "report form not open");
    return all.find((x) => x !== panel);
  });
  await switchTo(h);
  const shown = await eventually(async () => {
    const d = await run(() => document.getElementById("details").textContent);
    assert.match(d, /Accounts: 2 Claude, 1 Codex/);
    assert.match(d, /Sample data: on/); // the app's answer, not a preview
    return d;
  });
  // It shows itself once drawn (needs the window permissions, like Settings).
  await eventually(async () => assert.equal(await nativeVisible(), true, "the report form never showed"));
  await click('[data-kind="idea"]');
  await type("#message", "A light theme, please");
  await type("#contact", "Alex");
  await click("#send");
  await eventually(async () => assert.equal(await run(() => document.getElementById("sent").textContent), "Sent. Thank you!"));
  assert.equal(inbox.length, 1);
  assert.equal(inbox[0].method, "POST");
  assert.equal(inbox[0].url, "/v1/report");
  const sent = JSON.parse(inbox[0].body);
  assert.equal(sent.kind, "idea");
  assert.equal(sent.message, "A light theme, please");
  assert.equal(sent.contact, "Alex");
  assert.equal(sent.details, shown, "the details sent are the ones shown");
  for (const word of ["demo-one@example.com", "demo-two@example.com", "Claude 1", "GPT", configDir]) {
    assert.ok(!inbox[0].body.includes(word), `the report holds ${word}`);
  }
  // The request log names the call, never its text.
  const log = readFileSync(path.join(configDir, "logs", "requests.jsonl"), "utf8");
  assert.match(log, /"kind":"feedback"/);
  assert.ok(!log.includes("light theme"), "the report's text is in the log");
  await click("#close");
  await eventually(async () => assert.equal((await handles()).length, 1));
  await switchTo(panel);
});

test("the gear opens the settings window with every account; the locked panel stays", async () => {
  await openSettings();
  const settings = await wd("GET", "/window");
  await switchTo(panel);
  assert.equal(await nativeVisible(), true, "locked panel hid when settings took the focus");
  await switchTo(settings);
  const aliases = await run(() => [...document.querySelectorAll("#accounts input.alias")].map((e) => e.value));
  assert.deepEqual(aliases, ["Claude 1", "Claude 2", "GPT"]);
});

test("rename: saved with its time, shown on the card", async () => {
  await type("#accounts .acct:nth-child(1) input.alias", "Work"); // Enter
  await eventually(() => {
    const a = config().accounts[0];
    assert.equal(a.label, "Work");
    assert.ok(a.label_at > 0, "label_at not set");
  });
  const settings = (await handles()).find((h) => h !== panel);
  await switchTo(panel);
  await eventually(async () => assert.deepEqual(await cardLabels(), ["Work", "Claude 2", "GPT"]));
  await switchTo(settings);
});

test("order: moving GPT up reorders the cards", async () => {
  await click("#accounts .acct:nth-child(3) .up");
  await eventually(() => assert.deepEqual(config().accounts.map((a) => a.label), ["Work", "GPT", "Claude 2"]));
  assert.ok(config().order_at > 0);
  const settings = (await handles()).find((h) => h !== panel);
  await switchTo(panel);
  await eventually(async () => assert.deepEqual(await cardLabels(), ["Work", "GPT", "Claude 2"]));
  await switchTo(settings);
});

test("remove: the card goes and doesn't come back with new readings; restore", async () => {
  await click("#accounts .acct:nth-child(3) .remove");
  await eventually(() => assert.equal(config().accounts.find((a) => a.label === "Claude 2").hidden, true));
  const settings = (await handles()).find((h) => h !== panel);
  await switchTo(panel);
  // Wait for a refresh that started after the removal (fresh sample readings
  // for the removed account arrive with it).
  const before = await lastRefresh();
  await eventually(async () => assert.notEqual(await lastRefresh(), before), 25000);
  const next = await lastRefresh();
  await eventually(async () => assert.notEqual(await lastRefresh(), next), 25000);
  assert.deepEqual(await cardLabels(), ["Work", "GPT"]);
  assert.equal(config().accounts.length, 3, "removed account was added again");
  await switchTo(settings);
  await click("#removed .restore");
  await switchTo(panel);
  await eventually(async () => assert.deepEqual(await cardLabels(), ["Work", "GPT", "Claude 2"]));
  await switchTo(settings);
});

test("a name with an e-mail is refused and nothing is saved", async () => {
  await type("#accounts .acct:nth-child(1) input.alias", "me@work.test\uE007");
  await eventually(async () => assert.match(await run(() => document.getElementById("error").textContent), /can't contain/));
  assert.equal(config().accounts[0].label, "Work");
  assert.ok(!JSON.stringify(config()).includes("work.net"));
});

test("computer name and sync order are saved", async () => {
  await type("#device-name", "Test PC");
  await click("label.check:has(#sync-order)");
  await eventually(() => {
    const c = config();
    assert.equal(c.device_name, "Test PC");
    assert.equal(c.sync_order, true);
    assert.equal(c.sync_names, true);
  });
});

test("session titles: sharing is on by default; both title switches are saved", async () => {
  assert.equal(config().share_session_titles ?? true, true);
  assert.notEqual(config().model_titles, true);
  await click("label.check:has(#sync-titles)");
  await eventually(() => assert.equal(config().share_session_titles, false));
  await click("label.check:has(#sync-titles)");
  await eventually(() => assert.equal(config().share_session_titles, true));
  // On, then straight off again: while on, the app may ask Claude Code to
  // name a quiet session, and this test's fixture session has a title.
  await click("label.check:has(#model-titles)");
  await eventually(() => assert.equal(config().model_titles, true));
  await click("label.check:has(#model-titles)");
  await eventually(() => assert.notEqual(config().model_titles, true)); // off is left out of the file
});

test("extra usage display: Money, Percent or Tokens is saved and reaches the panel", async () => {
  assert.equal(config().extra_display ?? "money", "money");
  await click('#extra-display button[data-mode="percent"]');
  await eventually(() => assert.equal(config().extra_display, "percent"));
  const mode = () => wd("POST", "/execute/async", {
    script: "const done = arguments[arguments.length - 1]; window.__TAURI__.core.invoke('get_snapshot').then((s) => done(s.extra_display), (e) => done('error: ' + e));",
    args: [],
  });
  await eventually(async () => assert.equal(await mode(), "percent"));
  await eventually(async () => assert.equal(await run(() => document.querySelector("#extra-display button.on")?.dataset.mode), "percent"));
  await click('#extra-display button[data-mode="money"]');
  await eventually(() => assert.equal(config().extra_display, "money"));
});

// The control is shown on macOS only (Windows has no number by the tray
// icon); the command and the saved setting are the same everywhere.
test("menu bar: the first card by default; an account or the lowest of all is saved", async () => {
  assert.equal(await run(() => document.getElementById("menubar-group").hidden), true);
  const choose = (value) => run((v) => {
    const s = document.getElementById("menu-bar-account");
    s.value = v;
    s.dispatchEvent(new Event("change", { bubbles: true }));
  }, value);
  assert.equal(config().menu_bar_account ?? "", "");
  assert.equal(await run(() => document.getElementById("menu-bar-account").value), "");
  const values = await run(() => [...document.getElementById("menu-bar-account").options].map((o) => o.value));
  assert.equal(values[0], "");
  assert.equal(values.at(-1), "*");
  await choose("*");
  await eventually(() => assert.equal(config().menu_bar_account, "*"));
  const account = values.find((v) => v && v !== "*");
  if (account) {
    await choose(account);
    await eventually(() => assert.equal(config().menu_bar_account, account));
  }
  await choose("");
  await eventually(() => assert.equal(config().menu_bar_account ?? "", "")); // the default is left out of the file
});

test("a config folder that doesn't exist is refused", async () => {
  await type("#dir", path.join(configDir, "missing"));
  await click("#add-dir button");
  await eventually(async () => assert.equal(await run(() => document.getElementById("dir-error").textContent), "That folder doesn't exist"));
  assert.deepEqual(config().claude_config_dirs, []);
});

test("Connect Claude Code: shows what it adds, keeps the user's status line", async () => {
  await eventually(async () => assert.equal(await run((s) => document.querySelector(s + " .state").textContent, connRow("claude")), "Not connected"));
  await click(`${connRow("claude")} .conn-action`);
  const box = await run((s) => document.querySelector(s + " .confirm").textContent, connRow("claude"));
  assert.match(box, /hook statusline/);
  assert.match(box, /echo mine/);
  await click(`${connRow("claude")} .do-connect`);
  await eventually(async () => assert.equal(await run((s) => document.querySelector(s + " .state").textContent, connRow("claude")), "Connected"));
  const settings = JSON.parse(readFileSync(claudeSettings, "utf8"));
  assert.match(settings.statusLine.command, /tknview(\.exe)?" hook statusline$/);
  assert.equal(settings.theme, "dark");
});

test("the connected status line saves the reading and shows the user's own line", async () => {
  const input = JSON.stringify({ rate_limits: { five_hour: { used_percentage: 30, resets_at: 4102444800 }, seven_day: { used_percentage: 60, resets_at: 4102444800 } } });
  assert.equal(hook(["statusline"], input), "mine");
  const latest = path.join(home, ".tknview", "latest");
  const files = existsSync(latest) ? readdirSync(latest) : [];
  assert.equal(files.length, 1, "no reading saved");
  const saved = JSON.parse(readFileSync(path.join(latest, files[0]), "utf8"));
  assert.equal(saved.session.used_percent, 30);
  assert.equal(saved.account, "demo-one@example.com");
});

test("the status line skips an idle terminal's old figures and marks a limit raised mid-week", async () => {
  // As seen 2026-12-18 (made-up figures): the week went from 100% used to
  // 20% with the same reset time after an admin's grant.
  const input = (sid, week) => JSON.stringify({ session_id: sid, rate_limits: { five_hour: { used_percentage: 5, resets_at: 4102400000 }, seven_day: { used_percentage: week, resets_at: 4102444800 } } });
  const latest = path.join(home, ".tknview", "latest");
  const saved = () => JSON.parse(readFileSync(path.join(latest, readdirSync(latest)[0]), "utf8")).weekly;
  hook(["statusline"], input("e2e-busy", 99));
  hook(["statusline"], input("e2e-busy", 100));
  hook(["statusline"], input("e2e-idle", 70));
  assert.equal(saved().used_percent, 100, "the idle terminal's 70% wasn't saved");
  hook(["statusline"], input("e2e-busy", 20));
  assert.equal(saved().used_percent, 20);
  assert.ok(saved().raised_at > 0, "marked as a raised limit");
  hook(["statusline"], input("e2e-idle", 70));
  assert.equal(saved().used_percent, 20, "old figures from before the raise stay out");
  const terminals = readdirSync(path.join(home, ".tknview", "terminals")).map((f) => readFileSync(path.join(home, ".tknview", "terminals", f), "utf8")).join("");
  assert.ok(!terminals.includes("e2e-busy"), "session ids are kept only as a hash");
});

test("Connect Codex, and its hook leaves a hint", async () => {
  await click(`${connRow("codex")} .conn-action`);
  await click(`${connRow("codex")} .do-connect`);
  await eventually(() => assert.match(readFileSync(codexConfig, "utf8"), /^model = "x"\nnotify = \[.*"hook", "codex-notify"\]\n$/));
  hook(["codex-notify", '{"type":"agent-turn-complete","last-assistant-message":"secret text"}']);
  const hint = readFileSync(path.join(home, ".tknview", "codex-hint.json"), "utf8");
  assert.ok(!hint.includes("secret"), "conversation text saved");
});

test("Undo puts the user's status line back", async () => {
  await click(`${connRow("claude")} .conn-action`);
  await eventually(() => assert.equal(JSON.parse(readFileSync(claudeSettings, "utf8")).statusLine.command, "echo mine"));
  await click(`${connRow("codex")} .conn-action`);
  await eventually(() => assert.equal(readFileSync(codexConfig, "utf8"), 'model = "x"\n'));
});

test("a connected extra Claude folder can't be removed until it is undone", async () => {
  const extra = path.join(configDir, "work-claude");
  mkdirSync(extra, { recursive: true });
  writeFileSync(path.join(extra, ".claude.json"), JSON.stringify({ oauthAccount: { emailAddress: "work@example.com" } }));
  const row = `#connections .conn[data-key$="work-claude"]`;
  await type("#dir", extra);
  await click("#add-dir button");
  await eventually(async () => assert.ok(await run((s) => !!document.querySelector(s), row), "extra folder row missing"));
  await click(`${row} .conn-action`);
  await click(`${row} .do-connect`);
  await eventually(() => assert.match(JSON.parse(readFileSync(path.join(extra, "settings.json"), "utf8")).statusLine.command, /hook statusline$/));
  await run((p) => window.__TAURI__.core.invoke("remove_config_dir", { path: p }).catch((e) => (window.__removeErr = String(e))), extra);
  await eventually(async () => assert.match(String(await run(() => window.__removeErr)), /Undo it under Connections first/));
  assert.ok(config().claude_config_dirs.includes(extra));
  await click(`${row} .conn-action`); // Undo
  await eventually(() => assert.equal(JSON.parse(readFileSync(path.join(extra, "settings.json"), "utf8")).statusLine, undefined));
});

const keyFile = path.join(configDir, "test-relay-key");
/** The stored key, checked to belong to the local relay ("tknview-relay-v1 <relay> <key>"). */
const readKey = () => {
  if (!existsSync(keyFile)) return null;
  const [tag, relay, key] = readFileSync(keyFile, "utf8").trim().split(/\s+/);
  assert.equal(tag, "tknview-relay-v1");
  assert.equal(relay, RELAY, "key stored for another relay");
  return key;
};
const syncText = () => run(() => document.getElementById("sync").textContent);
let pairingCode = null;
let firstKey = null;

test("the relay guide opens from Settings and saves the relay exactly as tested", async () => {
  const settingsWin = await run(() => window.__TAURI__.window.getCurrentWindow().label);
  assert.equal(settingsWin, "settings");
  const before = await handles();
  await click('.method[data-m="relay"] .method-head');
  await click("#sync .guide");
  const guideWin = await eventually(async () => {
    const h = (await handles()).find((x) => !before.includes(x));
    assert.ok(h, "guide window not open");
    return h;
  });
  const settingsHandle = before.find((x) => x !== panel);
  await switchTo(guideWin);
  await eventually(async () => assert.equal(await run(() => document.querySelectorAll(".steps.big > li").length), 5));
  await click("#save");
  const dir = path.join(configDir, "home", "Downloads", "TKN View sync server");
  await eventually(async () => assert.equal(await run(() => document.getElementById("saved").textContent), `Saved in ${dir}`));
  assert.equal(readFileSync(path.join(dir, "src", "index.js"), "utf8"), readFileSync(path.join(ROOT, "relay", "src", "index.js"), "utf8"));
  assert.ok(existsSync(path.join(dir, "wrangler.jsonc")) && existsSync(path.join(dir, "README.txt")));
  await click("#close");
  await eventually(async () => assert.ok(!(await handles()).includes(guideWin), "guide still open"));
  await switchTo(settingsHandle);
  await click('.method[data-m="relay"] .method-head'); // fold it again for the next scenario
});

test("`tknview relay save` (for an AI assistant) saves the same files and prints the folder", () => {
  const dir = path.join(configDir, "home", "Downloads", "TKN View sync server");
  rmSync(dir, { recursive: true, force: true });
  const r = spawnSync(EXE, ["relay", "save"], { encoding: "utf8", env: { ...process.env, TKN_CONFIG_DIR: configDir }, timeout: 15000 });
  assert.equal(r.status, 0, r.stderr);
  assert.equal(r.stdout.trim(), dir);
  assert.equal(readFileSync(path.join(dir, "src", "index.js"), "utf8"), readFileSync(path.join(ROOT, "relay", "src", "index.js"), "utf8"));
});

test("`tknview relay save --help` only prints how to use it; an unknown option does nothing", () => {
  const dir = path.join(configDir, "home", "Downloads", "TKN View sync server");
  rmSync(dir, { recursive: true, force: true });
  const env = { ...process.env, TKN_CONFIG_DIR: configDir };
  const help = spawnSync(EXE, ["relay", "save", "--help"], { encoding: "utf8", env, timeout: 15000 });
  assert.equal(help.status, 0);
  assert.match(help.stdout, /usage: tknview relay save/);
  const wrong = spawnSync(EXE, ["relay", "save", "--force"], { encoding: "utf8", env, timeout: 15000 });
  assert.equal(wrong.status, 2);
  assert.match(wrong.stderr, /usage/);
  assert.ok(!existsSync(dir), "no files written");
});

test("`tknview pause` / `resume` act on the running app at once, like the panel's button", async () => {
  const env = { ...process.env, TKN_DEMO: "1", TKN_CONFIG_DIR: configDir };
  const cli = (cmd) => spawnSync(EXE, [cmd], { encoding: "utf8", env, timeout: 20000 });
  const status = () => run(() => document.getElementById("status").textContent);
  const settingsWindow = await wd("GET", "/window"); // the next scenarios carry on there
  await switchTo(panel);
  let r = cli("pause");
  assert.equal(r.status, 0, r.stderr);
  assert.equal(r.stdout.trim(), "TKN View: paused");
  assert.equal(config().paused, true, "kept for the next start");
  await eventually(async () => assert.equal(await status(), "Paused"));
  assert.equal(await run(() => document.getElementById("pause").title), "Resume checks");
  assert.equal(cli("status").stdout.trim(), "TKN View: running, paused");
  r = cli("resume");
  assert.equal(r.stdout.trim(), "TKN View: resumed", r.stderr);
  assert.equal(config().paused, undefined);
  await eventually(async () => assert.notEqual(await status(), "Paused"));
  assert.equal(cli("status").stdout.trim(), "TKN View: running, checking");
  // The panel's button does the same.
  await click("#pause");
  await eventually(() => assert.equal(config().paused, true));
  await click("#pause");
  await eventually(() => assert.equal(config().paused, undefined));
  await switchTo(settingsWindow);
});

test("a second copy on the same settings doesn't start (it would check twice)", () => {
  const env = { ...process.env, TKN_DEMO: "1", TKN_CONFIG_DIR: configDir };
  const second = spawnSync(EXE, [], { encoding: "utf8", env, timeout: 30000 });
  assert.equal(second.status, 0);
  assert.match(second.stderr, /already running/);
});

test("updates: Check now finds the newer version; Update in the panel installs it", async () => {
  const settingsWindow = await wd("GET", "/window");
  const version = JSON.parse(readFileSync(path.join(ROOT, "package.json"), "utf8")).version;
  const about = () => run(() => document.getElementById("about").textContent.replace(/\s+/g, " ").trim());
  await eventually(async () => assert.match(await about(), new RegExp(`TKN View version ${version.replace(/\./g, "\\.")}`)));
  // The automatic check may already have found it (a minute after starting).
  if (!(await about()).includes("9.0.0")) await click("#about .check-update");
  await eventually(async () => assert.match(await about(), /Version 9\.0\.0 is available\./));
  const log = path.join(configDir, "logs", "requests.jsonl");
  const checks = readFileSync(log, "utf8").trim().split("\n").map((l) => JSON.parse(l)).filter((l) => l.kind === "update-check");
  assert.ok(checks.length >= 1 && checks.every((c) => c.ok && c.found === "9.0.0"), "each check is in the test run's own request log");
  await switchTo(panel);
  await eventually(async () => assert.equal(await run(() => document.getElementById("update").hidden), false));
  await click("#update");
  await eventually(() => assert.equal(readFileSync(path.join(configDir, "update-installed"), "utf8"), "9.0.0"));
  await eventually(async () => assert.equal(await run(() => document.getElementById("update").textContent), "Updating…"));
  await switchTo(settingsWindow);
  await eventually(async () => assert.match(await about(), /Installing version 9\.0\.0/));
  // `tknview update` asks the same running app (it is already installing).
  const r = spawnSync(EXE, ["update"], { encoding: "utf8", env: { ...process.env, TKN_DEMO: "1", TKN_CONFIG_DIR: configDir }, timeout: 310000 });
  assert.equal(r.status, 0, r.stderr);
  assert.equal(r.stdout.trim(), "TKN View: already installing version 9.0.0");
});

test("sync: set up a relay from Settings; the key is made here and kept", async (t) => {
  if (!relayUp) return t.skip("no local relay (needs Node 22 and relay/node_modules)");
  await click('.method[data-m="relay"] .method-head');
  await type("#relay-url", RELAY);
  await click("#sync .start");
  await eventually(async () => assert.equal(config().relay_url, RELAY, await syncText()), 15000);
  firstKey = readKey();
  assert.match(firstKey, /^[0-9a-f]{64}$/);
  assert.ok(!JSON.stringify(config()).includes(firstKey), "key in the settings file");
  await eventually(async () => assert.match(await syncText(), /Syncing through your sync server/));
  // Its entry on the relay is this installation's own (not named by its
  // device id, so a copied settings file can't write over it).
  const entries = await eventually(async () => {
    const r = await fetch(`${RELAY}/v1/devices`, { headers: { authorization: `Bearer ${firstKey}` } }).then((x) => x.json());
    assert.equal(r.devices.length, 1);
    return r.devices;
  }, 30000);
  assert.notEqual(entries[0].device, config().device_id);
  assert.equal(entries[0].snapshot.device, config().device_id);
});

test("sync: this computer's stats go to the relay; another computer's show in the Stats window", async (t) => {
  if (!relayUp) return t.skip("no local relay");
  const auth = { authorization: `Bearer ${firstKey}` };
  const demoOne = accountId("claude", "demo-one@example.com");
  // Ours: the fixture log's two replies, without the session's title or id.
  const mine = await eventually(async () => {
    const r = await fetch(`${RELAY}/v1/stats`, { headers: auth }).then((x) => x.json());
    assert.equal(r.entries.length, 1);
    return r.entries[0].stats;
  }, 60000);
  assert.equal(mine.device, config().device_id);
  // The replies are of the one account the fixture log is from; the list
  // also names the accounts whose limit readings go with them (this
  // computer's own readings only, never one another computer sent).
  assert.deepEqual(mine.accounts, [["claude", demoOne]]);
  // (Sample cards' readings are never sent: this run has none to send.)
  const own = ["statusline", "usage-cache", "codex-app-server", "codex-log"];
  assert.ok((mine.readings || []).every((r) => own.includes(r[5])), "a reading not this computer's own was sent");
  assert.deepEqual(mine.projects.map((p) => p[1]), ["sample-project"]);
  assert.equal(mine.rows.reduce((n, r) => n + r[6], 0), 2);
  // The session id never leaves; its title does, as "Share session titles"
  // is on (the default, and as the title switches scenario left it).
  assert.ok(!JSON.stringify(mine).includes("s-e2e"), "a session's id left the computer");
  assert.deepEqual((mine.titles || []).map((t) => t[1]), ["Sample session"]);
  // Another computer's, as it would send them.
  const now = Math.floor(Date.now() / 1000);
  const other = {
    v: 1, device: "otherpc01", name: "Other PC", from: now - (now % 900) - 8 * 86400, rev: Date.now(), // on a quarter hour
    accounts: [["claude", demoOne]], projects: [["example.com/someone/remote-app", "remote-app"]],
    sessions: ["abc123abc123"], models: ["claude-opus-5-5"], efforts: [""],
    rows: [[now - (now % 900) - 900, 0, 0, 0, 0, 0, 3, 3.2, 0, [800000, 0, 0, 0, 0, 0]]],
  };
  // Its live entry says which computer the entry is; stats are taken only
  // from the entry of the computer they claim to be.
  const live = { v: 1, device: "otherpc01", device_name: "Other PC", accounts: [], sent_at: now };
  assert.ok((await fetch(`${RELAY}/v1/devices/otherslot01`, { method: "PUT", headers: auth, body: JSON.stringify(live) })).ok);
  assert.ok((await fetch(`${RELAY}/v1/stats/otherslot01`, { method: "PUT", headers: auth, body: JSON.stringify(other) })).ok);
  // One that claims to be that computer from another entry is ignored.
  const fake = { ...other, rev: Date.now() + 1, projects: [["example.com/someone/impostor", "impostor"]] };
  assert.ok((await fetch(`${RELAY}/v1/stats/fakeslot01`, { method: "PUT", headers: auth, body: JSON.stringify(fake) })).ok);
  // The card's Stats window shows its project and its computer by name.
  const settingsWindow = await wd("GET", "/window");
  await switchTo(panel);
  await click(`.card[data-id="${demoOne}"]`);
  const h = await eventually(async () => {
    const all = await handles();
    assert.equal(all.length, 3, "stats window not open");
    return all.find((x) => x !== panel && x !== settingsWindow);
  });
  await switchTo(h);
  // (Taken once the app's next pull of live numbers has seen the entry: once a minute.)
  await eventually(async () => assert.deepEqual((await run(() => [...document.querySelectorAll(".prow .pname")].map((e) => e.textContent))).sort(), ["remote-app", "sample-project"]), 90000);
  await click('[data-split="computers"]');
  await eventually(async () => assert.ok((await run(() => [...document.querySelectorAll(".xrow .pname")].map((e) => e.textContent))).includes("Other PC")));
  await click("#close");
  await eventually(async () => assert.equal((await handles()).length, 2));
  for (const p of ["stats/otherslot01", "stats/fakeslot01", "devices/otherslot01"]) await fetch(`${RELAY}/v1/${p}`, { method: "DELETE", headers: auth });
  await switchTo(settingsWindow);
});

test("sync: Add a computer gives a one-time code; Stop forgets the key", async (t) => {
  if (!relayUp) return t.skip("no local relay");
  await click("#sync .add-computer");
  pairingCode = await eventually(async () => {
    const c = await run(() => document.querySelector(".code-big")?.textContent);
    assert.match(c || "", /^[0-9A-Z]{4}-[0-9A-Z]{4}-[0-9A-Z]{4}$/);
    return c;
  });
  await click("#sync .stop-sync");
  await eventually(() => assert.equal(config().relay_url, ""));
  assert.equal(readKey(), null, "key still stored after Stop");
  await eventually(async () => assert.match(await syncText(), /Sync is off/));
  const left = await fetch(`${RELAY}/v1/devices`, { headers: { authorization: `Bearer ${firstKey}` } }).then((x) => x.json());
  assert.equal(left.devices.length, 0, "its numbers are taken off the relay");
  const stats = await fetch(`${RELAY}/v1/stats`, { headers: { authorization: `Bearer ${firstKey}` } }).then((x) => x.json());
  assert.equal(stats.entries.length, 0, "its stats are taken off the relay");
});

test("sync: joining with the code brings the same key back", async (t) => {
  if (!relayUp) return t.skip("no local relay");
  await click("#sync .join");
  await type("#join-relay", RELAY);
  await type("#join-code", pairingCode.toLowerCase()); // forgiving about case
  await click("#sync .do-join");
  await eventually(() => assert.equal(config().relay_url, RELAY), 15000);
  assert.equal(readKey(), firstKey);
});

test("sync: a used code doesn't work twice, and says so", async (t) => {
  if (!relayUp) return t.skip("no local relay");
  await click("#sync .stop-sync");
  await eventually(() => assert.equal(config().relay_url, ""));
  await eventually(async () => assert.match(await syncText(), /Sync is off/)); // the window has redrawn
  await click("#sync .join");
  await type("#join-relay", RELAY);
  await type("#join-code", pairingCode);
  await click("#sync .do-join");
  await eventually(async () => assert.match(await syncText(), /unknown or expired/), 15000);
  assert.equal(config().relay_url, "");
  assert.equal(readKey(), null);
});

const cloud = path.join(home, "OneDrive");
const syncDir = path.join(cloud, "TKN View sync");
const folderKey = () => {
  if (!existsSync(keyFile)) return null;
  // "tknview-relay-v1 <place> <key>"; the place (a folder path) can hold spaces.
  const m = readFileSync(keyFile, "utf8").trim().match(/^(\S+) (.+) (\S+)$/);
  assert.equal(m[1], "tknview-relay-v1");
  assert.equal(m[2], `folder:${syncDir}`, "key stored for another place");
  const key = m[3];
  return key;
};

test("sync: set up a shared folder; its files are locked and the key is kept here", async () => {
  mkdirSync(cloud, { recursive: true });
  if (await run(() => !!document.querySelector("#sync .cancel-join"))) await click("#sync .cancel-join"); // left open by the relay scenarios
  await click('.method[data-m="folder"] .method-head');
  await eventually(async () => assert.equal(await run(() => document.querySelector('#sync input[name="folder"]:checked')?.value), cloud));
  await click("#sync .start");
  await eventually(() => assert.equal(config().sync_folder, syncDir), 15000);
  assert.equal(config().relay_url, "");
  const key = folderKey();
  assert.match(key, /^[0-9a-f]{64}$/);
  const marker = readFileSync(path.join(syncDir, "tknview-sync.json"), "utf8");
  assert.ok(!marker.includes(key) && !JSON.stringify(config()).includes(key), "key readable outside the credential store");
  await eventually(async () => assert.match(await syncText(), /Syncing through a shared folder/));
});

test("sync: Add a computer leaves a locked offer in the folder; Done takes it away", async () => {
  const offers = () => readdirSync(syncDir).filter((f) => f.startsWith("pair-"));
  await click("#sync .add-computer");
  const code = await eventually(async () => {
    const c = await run(() => document.querySelector(".code-big")?.textContent);
    assert.match(c || "", /^[0-9A-Z]{4}-[0-9A-Z]{4}-[0-9A-Z]{4}$/);
    return c;
  }, 15000);
  assert.equal(offers().length, 1);
  const offer = readFileSync(path.join(syncDir, offers()[0]), "utf8");
  assert.ok(!offer.includes(code) && !offer.includes(code.replace(/-/g, "")) && !offer.includes(folderKey()));
  await click("#sync .end-pairing");
  await eventually(() => assert.equal(offers().length, 0));
});

test("sync: Stop leaves the folder and forgets the key; a wrong code is refused", async () => {
  await click("#sync .stop-sync");
  await eventually(() => assert.equal(config().sync_folder, ""));
  assert.equal(folderKey(), null, "key still stored after Stop");
  await eventually(async () => assert.match(await syncText(), /Sync is off/));
  await click("#sync .join");
  await click('#sync .seg-b[data-m="folder"]');
  await eventually(async () => assert.equal(await run(() => document.querySelector('#sync input[name="folder"]:checked')?.value), cloud));
  await type("#join-code", "7Q4M-K2XP-9RWD");
  await click("#sync .do-join");
  await eventually(async () => assert.match(await syncText(), /unknown or expired/), 15000);
  assert.equal(config().sync_folder, "");
  assert.equal(folderKey(), null);
  await click("#sync .cancel-join");
});

// ------------------------------------------- two copies of the app, for real
// Test runs sync their sample numbers (only inside the temp folder). The
// other copies run without WebDriver, each with its own settings folder,
// set up as if they had joined: the folder and the key in their settings.
const copies = [];
const dropbox = path.join(home, "Dropbox");
const dropboxSync = path.join(dropbox, "TKN View sync");
let sharedKey = null;
function startCopy(name, settings) {
  const dir = path.join(configDir, `copy-${name}`);
  mkdirSync(dir, { recursive: true });
  writeFileSync(path.join(dir, "config.json"), JSON.stringify({ ...settings, sync_folder: dropboxSync }));
  writeFileSync(path.join(dir, "test-relay-key"), `tknview-relay-v1 folder:${dropboxSync} ${sharedKey}`);
  const child = spawn(EXE, [], { env: { ...process.env, TKN_DEMO: "1", TKN_CONFIG_DIR: dir, WEBVIEW2_USER_DATA_FOLDER: path.join(dir, "webview") }, stdio: "ignore" });
  copies.push(child);
  return () => JSON.parse(readFileSync(path.join(dir, "config.json"), "utf8"));
}
/** A copy's file in the shared folder (same rule as folder::slot): a
 *  hash of its own install secret, the group (from the key) and its id. */
const sha = (t) => createHash("sha256").update(t).digest("hex");
const slotOf = (dir, device, key) => {
  const secret = readFileSync(path.join(dir, "test-install-secret"), "utf8");
  const group = sha(`tknview-group-v1\n${key}`).slice(0, 16);
  return path.join(dropboxSync, `${sha(`tknview-slot-v1\n${secret}\n${group}\n${device}`).slice(0, 16)}.json`);
};
const slotFiles = () => readdirSync(dropboxSync).filter((f) => /^[0-9a-f]{16}\.json$/.test(f));

/** Ask the Settings window to redraw (its computer list updates on redraw). */
const redrawnSync = async () => {
  await run(() => load());
  return syncText();
};

test("two copies of the app sync through a shared folder", async () => {
  mkdirSync(dropbox, { recursive: true });
  await click('.method[data-m="folder"] .method-head');
  await eventually(async () => assert.ok(await run((p) => [...document.querySelectorAll('#sync input[name="folder"]')].some((i) => i.value === p), dropbox)));
  await run((p) => {
    const r = [...document.querySelectorAll('#sync input[name="folder"]')].find((i) => i.value === p);
    r.checked = true;
    r.dispatchEvent(new Event("change", { bubbles: true }));
  }, dropbox);
  await click("#sync .start");
  await eventually(() => assert.equal(config().sync_folder, dropboxSync), 15000);
  sharedKey = readFileSync(keyFile, "utf8").trim().match(/ (\S+)$/)[1];
  startCopy("second", { device_id: "secondpc01", device_name: "Second PC" });
  // Each installation writes its own file (never named after its id).
  await eventually(() => assert.equal(slotFiles().length, 2), 30000);
  const mine = slotOf(configDir, config().device_id, sharedKey);
  assert.ok(existsSync(mine));
  const theirs = slotFiles().map((f) => path.join(dropboxSync, f)).find((f) => f !== mine);
  assert.equal(statSync(mine).size, statSync(theirs).size, "padded to the same size");
  // Its stats sit beside them in a sealed file of their own.
  const stats = mine.replace(/\.json$/, ".stats.json");
  await eventually(() => assert.ok(existsSync(stats), "no stats file"), 30000);
  const sealed = readFileSync(stats, "utf8");
  assert.ok(!sealed.includes("sample-project") && !sealed.includes("claude-opus"), "the stats file is sealed");
  // This copy pulls once a minute while in use.
  await eventually(async () => assert.match(await redrawnSync(), /Second PC/), 100000);
});

test("a copied settings file is noticed: one of the two computers takes a new id", async () => {
  const second = () => JSON.parse(readFileSync(path.join(configDir, "copy-second", "config.json"), "utf8"));
  const third = startCopy("third", { device_id: "secondpc01", device_name: "Copied PC" });
  await eventually(() => assert.notEqual(second().device_id, third().device_id), 150000);
  const moved = second().device_id === "secondpc01" ? third() : second();
  assert.match(moved.device_id, /^[0-9a-f]{12}$/);
  // Neither wrote over the other: the first copy's file is still its own.
  assert.ok(existsSync(slotOf(configDir, config().device_id, sharedKey)));
});

test("Stop on the first copy; the others keep their own files", async () => {
  const mine = slotOf(configDir, config().device_id, sharedKey);
  const before = readFileSync(mine, "utf8");
  await click("#sync .stop-sync");
  await eventually(() => assert.equal(config().sync_folder, ""));
  // Its numbers are replaced by a sealed "left" note (so an old copy can't bring it back).
  const after = readFileSync(mine, "utf8");
  assert.notEqual(after, before);
  assert.ok(!after.includes("withdrawn") && !after.includes("Sample"), "the note is sealed too");
  assert.ok(!existsSync(mine.replace(/\.json$/, ".stats.json")), "its stats file goes");
  assert.ok(slotFiles().length >= 3, "the others' files stay");
  for (const c of copies) c.kill();
});

// ------------------- two app windows pair through their own Settings
// A second tauri-driver drives a second copy (its own settings folder, its
// own test account). `base` is switched to talk to one or the other.
let driverB = null;
const gdrive = path.join(home, "Google Drive");
const gdriveSync = path.join(gdrive, "TKN View sync");
const dirB = path.join(configDir, "paired-b");
const configB = () => JSON.parse(readFileSync(path.join(dirB, "config.json"), "utf8"));
/** The app's account id (same rule as providers::account_id). */
const accountId = (provider, email) => createHash("sha256").update(`${provider}:${email}`).digest("hex").slice(0, 12);
let baseA = null;
let baseB = null;
const onA = () => (base = baseA);
const onB = () => (base = baseB);

test("two app windows pair through Settings and share their numbers", async () => {
  mkdirSync(gdrive, { recursive: true });
  mkdirSync(dirB, { recursive: true });
  writeFileSync(path.join(dirB, "config.json"), JSON.stringify({ device_name: "Paired PC" }));
  driverB = spawn(findTauriDriver(), ["--port", "4446", "--native-port", "4447", "--native-driver", findEdgeDriver()], {
    env: { ...process.env, TKN_DEMO: "1", TKN_CONFIG_DIR: dirB, TKN_TEST_ACCOUNT: "claude:paired-b@example.com:33", TKN_TEST_PICK_FOLDER: gdrive, WEBVIEW2_USER_DATA_FOLDER: path.join(dirB, "webview") },
    stdio: ["ignore", "ignore", "inherit"],
  });
  const sessionB = await eventually(
    () => fetch("http://127.0.0.1:4446/session", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ capabilities: { alwaysMatch: { browserName: "wry", "tauri:options": { application: EXE } } } }),
    }).then((r) => r.json()),
    20000,
  );
  baseA = base;
  baseB = `http://127.0.0.1:4446/session/${sessionB.value.sessionId}`;

  // A sets up the Google Drive folder and shows a code.
  onA();
  await click('.method[data-m="folder"] .method-head');
  await eventually(async () => assert.ok(await run((p) => [...document.querySelectorAll('#sync input[name="folder"]')].some((i) => i.value === p), gdrive)));
  await run((p) => {
    const r = [...document.querySelectorAll('#sync input[name="folder"]')].find((i) => i.value === p);
    r.checked = true;
    r.dispatchEvent(new Event("change", { bubbles: true }));
  }, gdrive);
  await click("#sync .start");
  await eventually(() => assert.equal(config().sync_folder, gdriveSync), 15000);
  await click("#sync .add-computer");
  const code = await eventually(async () => {
    const c = await run(() => document.querySelector(".code-big")?.textContent);
    assert.match(c || "", /^[0-9A-Z]{4}-[0-9A-Z]{4}-[0-9A-Z]{4}$/);
    return c;
  }, 15000);

  // B opens Settings, picks the same folder ("Choose another folder…") and joins.
  onB();
  const panelB = (await handles())[0];
  await switchTo(panelB);
  await click("#settings");
  const settingsB = await eventually(async () => {
    const all = await handles();
    assert.equal(all.length, 2);
    return all.find((x) => x !== panelB);
  });
  await switchTo(settingsB);
  await click("#sync .join");
  await click('#sync .seg-b[data-m="folder"]');
  await click("#sync .choose-folder");
  await eventually(async () => assert.equal(await run(() => document.querySelector('#sync input[name="folder"]:checked')?.value), gdrive));
  await type("#join-code", code);
  await click("#sync .do-join");
  await eventually(() => assert.equal(configB().sync_folder, gdriveSync), 60000);
  await eventually(async () => assert.match(await syncText(), /Syncing through a shared folder/));

  // A hears it worked (B confirmed it saved the key).
  onA();
  await eventually(async () => assert.equal(await run(() => document.querySelector(".pairing .ok-line")?.textContent), "✓ The other computer has joined."), 30000);
  await click("#sync .end-pairing");

  // A gets B's own account and name (A reads the folder once a minute),
  // and its panel shows B's real number: 33% used, so 67% left.
  const bAccount = accountId("claude", "paired-b@example.com");
  await eventually(async () => {
    assert.ok(config().accounts.some((a) => a.id === bAccount), "B's account not here yet");
    assert.match(await redrawnSync(), /Paired PC/);
  }, 120000);
  const settingsA = await wd("GET", "/window");
  const panelPcts = async () => {
    await switchTo(panel);
    const p = await run(() => [...document.querySelectorAll(".card .pct")].map((e) => e.textContent));
    await switchTo(settingsA);
    return p;
  };
  await eventually(async () => assert.ok((await panelPcts()).includes("67%"), "B's number not on A's panel"), 30000);

  // B stops: A drops B's numbers (from the panel, not just the list).
  onB();
  await click("#sync .stop-sync");
  await eventually(() => assert.equal(configB().sync_folder, ""));
  onA();
  await eventually(async () => assert.ok(!(await panelPcts()).includes("67%"), "B's number still on A's panel"), 120000);
  assert.doesNotMatch(await redrawnSync(), /Paired PC/);
});

test("cleanup: the second window closes; the first stops syncing", async () => {
  if (baseB) {
    onB();
    try {
      await wd("DELETE", "");
    } catch {}
  }
  driverB?.kill();
  onA();
});

test("a Stop that couldn't clean up offers Try again, which finishes it", async () => {
  assert.equal(config().sync_folder, gdriveSync, "the first window still syncs (from the pairing test)");
  // The folder's marker is away (a cloud hiccup): the "left" note can't be written.
  const marker = path.join(gdriveSync, "tknview-sync.json");
  const aside = `${marker}.aside`;
  writeFileSync(aside, readFileSync(marker));
  rmSync(marker);
  await click("#sync .stop-sync");
  await eventually(() => assert.equal(config().sync_folder, ""));
  assert.match(config().stop_unfinished, /^folder /);
  await eventually(async () => assert.match(await syncText(), /Try again/));
  assert.ok(existsSync(keyFile), "the key stays until the cleanup worked");
  // Back again: Try again finishes, and only then is the key gone.
  writeFileSync(marker, readFileSync(aside));
  await click("#sync .unfinished .stop-sync");
  await eventually(() => assert.equal(config().stop_unfinished, ""));
  await eventually(async () => assert.doesNotMatch(await redrawnSync(), /Try again/));
  assert.ok(!existsSync(keyFile) || !readFileSync(keyFile, "utf8").trim(), "key removed");
});

test("× closes the settings window", async () => {
  await click("#close");
  await eventually(async () => assert.equal((await handles()).length, 1));
});

test("unlocking closes the panel", async () => {
  await switchTo(panel);
  assert.equal(await nativeVisible(), true);
  await click("#lock");
  await eventually(async () => assert.equal(await nativeVisible(), false));
});

test("pay-per-use: the hook adds up an API key's session costs, and a Claude API card shows them", async () => {
  // An API key has no login in .claude.json (moved aside for this test).
  const state = path.join(home, ".claude.json");
  const aside = `${state}.aside`;
  writeFileSync(aside, readFileSync(state));
  rmSync(state);
  try {
    const input = (cost) => JSON.stringify({ session_id: "e2e-api", model: { display_name: "Sonnet" }, cost: { total_cost_usd: cost } });
    hook(["statusline"], input(0.5));
    hook(["statusline"], input(1.25));
    const dir = path.join(home, ".tknview", "spend");
    assert.equal(readdirSync(dir).length, 1, "one pay-per-use account");
    await switchTo(panel);
    await eventually(async () => assert.ok((await cardLabels()).includes("Claude API")), 20000);
    const card = await run(() => {
      const c = [...document.querySelectorAll(".card")].find((e) => e.querySelector(".label").textContent === "Claude API");
      return { keys: [...c.querySelectorAll(".row .key")].map((e) => e.textContent), pct: [...c.querySelectorAll(".pct")].map((e) => e.textContent) };
    });
    assert.deepEqual(card.keys, ["D", "M"]);
    assert.equal(card.pct[0], "$1.25");
    const acc = config().accounts.find((a) => a.provider === "claude-api");
    assert.ok(acc && acc.label === "Claude API", "added with its default name");
  } finally {
    writeFileSync(state, readFileSync(aside));
    rmSync(aside);
  }
});

test("extra usage: Claude Code's saved /usage result with extra usage on shows on the used-up window", async () => {
  const state = path.join(home, ".claude.json");
  const before = readFileSync(state);
  const login = JSON.parse(before);
  const now = Date.now();
  // Shapes as Claude Code writes them (made-up amounts): the 5-hour limit
  // used up, extra usage on with no cap and $4.20 spent.
  writeFileSync(state, JSON.stringify({
    ...login,
    cachedUsageUtilization: {
      accountUuid: login.oauthAccount.accountUuid,
      fetchedAtMs: now,
      utilization: {
        five_hour: { utilization: 100, resets_at: new Date(now + 4 * 3600e3).toISOString() },
        seven_day: { utilization: 40, resets_at: new Date(now + 4 * 86400e3).toISOString() },
        extra_usage: { is_enabled: true, monthly_limit: null, used_credits: 420, currency: "USD", decimal_places: 2, spend_limit_reached: false },
        spend: { enabled: true, used: { amount_minor: 420, currency: "USD", exponent: 2 }, limit: null, cap: null, percent: 0 },
      },
    },
  }));
  try {
    const id = config().accounts.find((a) => a.email === login.oauthAccount.emailAddress).id;
    await switchTo(panel);
    const look = () => run((id) => {
      const c = document.querySelector(`.card[data-id="${id}"]`);
      return c && {
        extraRow: [...c.querySelectorAll(".row")].findIndex((r) => r.classList.contains("on-extra")),
        pct: [...c.querySelectorAll(".pct")].map((e) => e.textContent),
        note: c.querySelector(".note")?.textContent,
      };
    }, id);
    await eventually(async () => assert.deepEqual(await look(), { extraRow: 0, pct: ["$4.20", "60%"], note: "Extra · $4.20 spent" }), 20000);
  } finally {
    writeFileSync(state, before);
  }
});
