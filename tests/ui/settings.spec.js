// The settings window (src/settings.html). Each test: what to do, what to expect.
const { test, expect } = require("@playwright/test");
const { settings, syncing, connections, open, calls, shot } = require("./helpers");

const row = (page, label) => page.locator("#accounts .acct").filter({ has: page.locator(`input.alias[value="${label}"]`) });
const aliases = (page) => page.locator("#accounts input.alias").evaluateAll((els) => els.map((e) => e.value));

test.describe("settings", () => {
  test.beforeEach(async ({ page }) => {
    await open(page, "settings.html", { settings: settings(), connections: connections(), missingDirs: ["D:\\nope"] });
    await expect(page.locator("#accounts .acct")).toHaveCount(3);
  });

  test("the window sizes itself, then shows once", async ({ page }) => {
    await shot(page, "settings");
    expect((await calls(page, "window.setSize")).length).toBeGreaterThan(0);
    expect(await calls(page, "window.show")).toHaveLength(1);
  });

  test("rename: type and press Enter", async ({ page }) => {
    const input = row(page, "Personal").locator("input.alias");
    await input.fill("Home");
    await input.press("Enter");
    expect((await calls(page, "update_account")).at(-1).args).toEqual({ id: "a", label: "Home" });
    await expect(page.locator("#accounts input.alias").first()).toHaveValue("Home");
  });

  test("rename: Esc undoes the typing and keeps the window open", async ({ page }) => {
    const input = row(page, "Personal").locator("input.alias");
    await input.fill("Oops");
    await input.press("Escape");
    await expect(input).toHaveValue("Personal");
    expect(await calls(page, "update_account")).toHaveLength(0);
    expect(await calls(page, "window.close")).toHaveLength(0);
  });

  test("a name with an e-mail is refused, and the window says why", async ({ page }) => {
    const input = row(page, "Personal").locator("input.alias");
    await input.fill("me@work.test");
    await input.press("Enter");
    await expect(page.locator("#error")).toContainText("can't contain");
    await expect(page.locator("#accounts input.alias").first()).toHaveValue("Personal");
    await page.fill("#device-name", "pc@home.test");
    await page.press("#device-name", "Enter");
    await expect(page.locator("#error")).toBeVisible();
    await expect(page.locator("#error")).toContainText("can't contain");
    await expect(page.locator("#device-name")).toHaveValue("");
  });

  test("a change that can't be saved is reported, and goes away on success", async ({ page }) => {
    await page.evaluate(() => (window.__FAKE__.failSaves = "disk full"));
    await row(page, "Coder").locator(".remove").click();
    await expect(page.locator("#error")).toBeVisible();
    await expect(page.locator("#error")).toHaveText("disk full");
    await expect.poll(() => aliases(page)).toEqual(["Personal", "Office", "Coder"]); // nothing changed
    await page.evaluate(() => (window.__FAKE__.failSaves = null));
    await row(page, "Coder").locator(".remove").click();
    await expect(page.locator("#error")).toBeHidden();
  });

  test("an earlier change finishing late doesn't hide a newer error", async ({ page }) => {
    await page.evaluate(() => (window.__FAKE__.slowShareMs = 800));
    await row(page, "Coder").locator("label.check").click(); // slow save
    const input = row(page, "Personal").locator("input.alias");
    await input.fill("me@work.test");
    await input.press("Enter"); // refused at once
    await expect(page.locator("#error")).toContainText("can't contain");
    await page.waitForTimeout(1200); // the slow save is done by now
    await expect(page.locator("#error")).toBeVisible();
    await expect(page.locator("#error")).toContainText("can't contain");
  });

  test("aliases are limited to 12 characters", async ({ page }) => {
    await expect(page.locator("#accounts input.alias").first()).toHaveAttribute("maxlength", "12");
  });

  test("order: arrows move a card; the ends can't move further", async ({ page }) => {
    await expect(page.locator("#accounts .acct").first().locator(".up")).toBeDisabled();
    await expect(page.locator("#accounts .acct").last().locator(".down")).toBeDisabled();
    await row(page, "Personal").locator(".down").click();
    // Removed accounts keep their place at the end of the list sent.
    expect((await calls(page, "set_order")).at(-1).args.ids).toEqual(["b", "a", "c", "d"]);
    await expect.poll(() => aliases(page)).toEqual(["Office", "Personal", "Coder"]);
  });

  test("remove, then restore", async ({ page }) => {
    await row(page, "Coder").locator(".remove").click();
    await expect.poll(() => aliases(page)).toEqual(["Personal", "Office"]);
    await expect(page.locator("#removed .acct")).toHaveCount(2);
    await page.locator("#removed .acct").filter({ hasText: "Coder" }).locator(".restore").click();
    await expect.poll(() => aliases(page)).toEqual(["Personal", "Office", "Coder"]);
    expect((await calls(page, "update_account")).map((c) => c.args)).toEqual([
      { id: "c", hidden: true },
      { id: "c", hidden: false },
    ]);
  });

  test("Removed section only when something is removed", async ({ page }) => {
    await expect(page.locator("#removed-group")).toBeVisible();
    await page.locator("#removed .restore").click();
    await expect(page.locator("#removed-group")).toBeHidden();
  });

  test("share: on for this computer's accounts, greyed out for remote ones", async ({ page }) => {
    await expect(row(page, "Personal").locator("input.share")).toBeChecked();
    await expect(row(page, "Personal").locator("input.share")).toBeEnabled();
    await expect(row(page, "Office").locator("input.share")).toBeDisabled();
    await expect(row(page, "Coder").locator("input.share")).toBeEnabled();
    await row(page, "Coder").locator("label.check").click();
    expect((await calls(page, "update_account")).at(-1).args).toEqual({ id: "c", share: false });
  });

  test("each account says where it comes from", async ({ page }) => {
    await expect(row(page, "Personal").locator(".sub")).toHaveText("Claude · pc@example.com");
    await expect(row(page, "Office").locator(".sub")).toHaveText("Claude · From Work MacBook");
    await expect(row(page, "Coder").locator(".sub")).toHaveText("Codex · codex@example.com");
  });

  test("sync: names and session titles on, order off by default; toggling sends all three", async ({ page }) => {
    await expect(page.locator("#sync-names")).toBeChecked();
    await expect(page.locator("#sync-order")).not.toBeChecked();
    await expect(page.locator("#sync-titles")).toBeChecked();
    await page.locator("label.check", { hasText: "Sync order" }).click();
    expect((await calls(page, "set_sync")).at(-1).args).toEqual({ names: true, order: true, titles: true });
    await page.locator("label.check", { hasText: "Share session titles" }).click();
    expect((await calls(page, "set_sync")).at(-1).args).toEqual({ names: true, order: true, titles: false });
    await expect(page.locator("#sync-titles")).not.toBeChecked();
  });

  test("model titles: off by default; turning it on says so", async ({ page }) => {
    await expect(page.locator("#model-titles")).not.toBeChecked();
    await expect(page.locator("#stats-group .hint")).toContainText("first three prompts");
    await page.locator("label.check", { hasText: "Name untitled sessions with Claude" }).click();
    expect((await calls(page, "set_model_titles")).at(-1).args).toEqual({ on: true });
    await expect(page.locator("#model-titles")).toBeChecked();
  });

  test("extra usage: money by default; percent or tokens can be picked", async ({ page }) => {
    const seg = page.locator("#extra-display button");
    await expect(seg).toHaveText(["Money", "Percent", "Tokens"]);
    await expect(page.locator("#extra-display button.on")).toHaveText("Money");
    await expect(page.locator("#extra-group .hint")).toContainText("Tokens are always an estimate");
    await seg.nth(1).click();
    expect((await calls(page, "set_extra_display")).at(-1).args).toEqual({ mode: "percent" });
    await expect(page.locator("#extra-display button.on")).toHaveText("Percent");
    await expect(seg.nth(1)).toHaveAttribute("aria-checked", "true");
    await seg.nth(2).click();
    expect((await calls(page, "set_extra_display")).at(-1).args).toEqual({ mode: "tokens" });
    // Picking the one already chosen sends nothing.
    const n = (await calls(page, "set_extra_display")).length;
    await page.locator("#extra-display button.on").click();
    expect((await calls(page, "set_extra_display")).length).toBe(n);
  });

  test("computer name: type and press Enter", async ({ page }) => {
    await page.fill("#device-name", "Home PC");
    await page.press("#device-name", "Enter");
    expect((await calls(page, "set_device_name")).at(-1).args).toEqual({ name: "Home PC" });
    await expect(page.locator("#device-name")).toHaveValue("Home PC");
  });

  test("config folder: add, show, remove; errors are shown", async ({ page }) => {
    await page.fill("#dir", "D:\\nope");
    await page.click("#add-dir button");
    await expect(page.locator("#dir-error")).toHaveText("That folder doesn't exist");
    await page.fill("#dir", "C:\\Users\\me\\.claude-work");
    await page.click("#add-dir button");
    await expect(page.locator("#dir-error")).toBeHidden();
    await expect(page.locator("#dirs .dir")).toHaveText(["C:\\Users\\me\\.claude-work"]);
    await page.click("#dirs .remove-dir");
    await expect(page.locator("#dirs .dir")).toHaveCount(0);
  });

  test("Esc and × close the window", async ({ page }) => {
    await page.keyboard.press("Escape");
    await page.click("#close");
    expect(await calls(page, "window.close")).toHaveLength(2);
  });

  test("a change from another computer redraws, but not under the cursor", async ({ page }) => {
    const input = row(page, "Personal").locator("input.alias");
    await input.focus();
    await page.evaluate(() => {
      window.__FAKE__.settings.accounts[1].label = "Mac";
      window.__emit("settings-changed");
    });
    await expect(input).toBeFocused(); // still typing: not redrawn yet
    await input.blur();
    await expect.poll(() => aliases(page)).toEqual(["Personal", "Mac", "Coder"]);
  });
});

test("the dev app offers no Connect and says to connect in TKN View", async ({ page }) => {
  const c = connections();
  c.dev_app = true;
  await open(page, "settings.html", { settings: settings(), connections: c });
  await expect(page.locator("#connections .conn")).toHaveCount(3);
  await expect(page.locator("#connections .conn-action")).toHaveCount(0);
  await expect(page.locator("#dev-build")).toBeVisible();
  await expect(page.locator("#dev-build")).toContainText("Connect them in TKN View");
});

test.describe("connections", () => {
  const conn = (page, i) => page.locator("#connections .conn").nth(i);

  test.beforeEach(async ({ page }) => {
    await open(page, "settings.html", { settings: settings(), connections: connections() });
    await expect(page.locator("#connections .conn")).toHaveCount(3);
  });

  test("each hook shows its state and the action it offers", async ({ page }) => {
    await expect(conn(page, 0).locator(".state")).toHaveText("Not connected");
    await expect(conn(page, 0).locator(".conn-action")).toHaveText("Connect");
    await expect(conn(page, 1).locator(".state")).toHaveText("Connected with the Python script");
    await expect(conn(page, 1).locator(".conn-action")).toHaveText("Reconnect");
    await expect(conn(page, 2).locator(".state")).toHaveText("Another notify program is set");
    await expect(conn(page, 2).locator(".conn-action")).toHaveCount(0); // never replaced
    await expect(conn(page, 2).locator(".state")).toHaveAttribute("title", "Codex runs other-notifier");
  });

  test("Connect first shows what it adds and what it keeps; Cancel changes nothing", async ({ page }) => {
    await conn(page, 0).locator(".conn-action").click();
    const box = conn(page, 0).locator(".confirm");
    await expect(box).toContainText("settings.json");
    await expect(box).toContainText("tknview hook statusline");
    await expect(box).toContainText("Your current status line stays");
    await expect(box).toContainText("echo mine");
    await expect(box).toContainText("backup");
    await shot(page, "settings-connect");
    await box.locator(".cancel").click();
    await expect(conn(page, 0).locator(".confirm")).toHaveCount(0);
    expect(await calls(page, "set_connection")).toHaveLength(0);
  });

  test("confirming connects; Undo disconnects straight away", async ({ page }) => {
    await conn(page, 0).locator(".conn-action").click();
    await conn(page, 0).locator(".do-connect").click();
    await expect(conn(page, 0).locator(".state")).toHaveText("Connected");
    await expect(conn(page, 0).locator(".result")).toContainText("backup");
    await conn(page, 0).locator(".conn-action").click(); // Undo
    await expect(conn(page, 0).locator(".state")).toHaveText("Not connected");
    expect((await calls(page, "set_connection")).map((c) => c.args.on)).toEqual([true, false]);
    expect((await calls(page, "set_connection"))[0].args).toEqual({ tool: "claude", dir: "C:\\Users\\me\\.claude", on: true });
  });

  test("a failed connect says why", async ({ page }) => {
    await page.evaluate(() => (window.__FAKE__.connectError = "settings.json is not valid JSON; not touched"));
    await conn(page, 1).locator(".conn-action").click();
    await conn(page, 1).locator(".do-connect").click();
    await expect(conn(page, 1).locator(".result.error")).toHaveText("settings.json is not valid JSON; not touched");
    await expect(conn(page, 1).locator(".state")).toHaveText("Connected with the Python script");
  });

  test("a file it can't change says why and offers no button", async ({ page }) => {
    await page.evaluate(() => {
      Object.assign(window.__FAKE__.connections.connections[0], { state: "error", detail: "settings.json is not valid JSON; not touched" });
      window.__emit("settings-changed");
    });
    await expect(conn(page, 0).locator(".state")).toHaveText("Can't change this file");
    await expect(conn(page, 0).locator(".result.error")).toHaveText("settings.json is not valid JSON; not touched");
    await expect(conn(page, 0).locator(".conn-action")).toHaveCount(0);
  });

  test("a development build says the hooks point at it", async ({ page }) => {
    await expect(page.locator("#dev-build")).toBeHidden();
    await page.evaluate(() => {
      window.__FAKE__.connections.dev_build = true;
      window.__emit("settings-changed");
    });
    await expect(page.locator("#dev-build")).toBeVisible();
    await expect(page.locator("#dev-build")).toContainText("C:\\Apps\\tknview.exe");
  });
});

test("the title bar (logo and close) stays visible while scrolling", async ({ page }) => {
  await page.setViewportSize({ width: 470, height: 400 });
  await open(page, "settings.html", { settings: settings(), connections: connections() });
  await page.evaluate(() => (document.getElementById("panel").style.maxHeight = "380px"));
  const scrolled = await page.evaluate(() => {
    const p = document.getElementById("panel");
    p.scrollTop = p.scrollHeight;
    return p.scrollTop;
  });
  expect(scrolled).toBeGreaterThan(100);
  const panel = await page.locator("#panel").boundingBox();
  const bar = await page.locator(".titlebar").boundingBox();
  expect(Math.abs(bar.y - panel.y)).toBeLessThan(2);
  await expect(page.locator("#close")).toBeInViewport();
  // nothing scrolled shows through the bar
  const hit = await page.evaluate(() => {
    const r = document.querySelector(".titlebar .title").getBoundingClientRect();
    return !!document.elementFromPoint(r.right + 20, r.top + r.height / 2)?.closest(".titlebar");
  });
  expect(hit).toBe(true);
  await shot(page, "settings-scrolled");
});

/** The folder radio button for this path (backslashes escaped for CSS). */
const radio = (page, p) => page.locator(`#sync input[name="folder"][value="${p.replace(/\\/g, "\\\\")}"]`);

test.describe("sync", () => {
  test("off: three ways to sync and a way to join", async ({ page }) => {
    await open(page, "settings.html", { settings: settings(), connections: connections() });
    await expect(page.locator("#sync .method .m-title")).toHaveText([/Your own sync server/, /A shared folder/, /Home network/]);
    await expect(page.locator("#sync-hint")).toHaveText("These apply once sync is on.");
    await expect(page.locator("#sync .join")).toBeVisible();
  });

  test("relay setup sends the address; on success the computer list shows", async ({ page }) => {
    await open(page, "settings.html", { settings: settings(), connections: connections() });
    await page.click('.method[data-m="relay"] .method-head');
    await page.fill("#relay-url", "https://relay.example.workers.dev");
    await page.click(".start");
    await expect(page.locator(".sync-status .name")).toContainText("Syncing through your sync server");
    await expect(page.locator(".computer")).toHaveCount(1);
    await expect(page.locator(".computer .seen")).toHaveText("not sent yet");
    expect((await calls(page, "sync_setup"))[0].args).toEqual({ method: "relay", where: "https://relay.example.workers.dev" });
  });

  test("shared folder: the folders found are offered; another can be chosen; setup sends the picked one", async ({ page }) => {
    const s = settings();
    s.sync.folders = [
      { name: "OneDrive", path: "C:\\Users\\me\\OneDrive" },
      { name: "Dropbox", path: "C:\\Users\\me\\Dropbox" },
    ];
    await open(page, "settings.html", { settings: s, connections: connections(), chosenFolder: "E:\\Sync" });
    await page.click('.method[data-m="folder"] .method-head');
    await expect(page.locator('#sync input[name="folder"]')).toHaveCount(2);
    await expect(page.locator('#sync input[name="folder"]').first()).toBeChecked();
    await page.click("#sync .choose-folder");
    await expect(page.locator('#sync input[name="folder"]')).toHaveCount(3);
    await expect(radio(page, "E:\\Sync")).toBeChecked();
    await radio(page, "C:\\Users\\me\\Dropbox").locator("+ .dot-r").click();
    await page.click(".start");
    expect((await calls(page, "sync_setup"))[0].args).toEqual({ method: "folder", where: "C:\\Users\\me\\Dropbox" });
    await expect(page.locator(".sync-status .name")).toContainText("Syncing through a shared folder");
  });

  test("shared folder: none found says so and still lets you choose one", async ({ page }) => {
    await open(page, "settings.html", { settings: settings(), connections: connections(), chosenFolder: "E:\\Sync" });
    await page.click('.method[data-m="folder"] .method-head');
    await expect(page.locator("#sync .folders")).toContainText("No OneDrive, iCloud Drive, Dropbox or Google Drive folder found here.");
    await page.click("#sync .choose-folder");
    await expect(radio(page, "E:\\Sync")).toBeChecked();
    await shot(page, "sync-folder-chosen");
  });

  test("a failed setup says why and stays on the form", async ({ page }) => {
    await open(page, "settings.html", { settings: settings(), connections: connections() });
    await page.evaluate(() => (window.__FAKE__.syncError = "This relay is already set up. Join it instead"));
    await page.click('.method[data-m="relay"] .method-head');
    await page.fill("#relay-url", "https://relay.example.workers.dev");
    await page.click(".start");
    await expect(page.locator("#sync .error")).toHaveText("This relay is already set up. Join it instead");
    await expect(page.locator("#relay-url")).toBeVisible();
  });

  test("the relay's guide opens from its setup steps", async ({ page }) => {
    await open(page, "settings.html", { settings: settings(), connections: connections() });
    await page.click('.method[data-m="relay"] .method-head');
    await page.click("#sync .guide");
    expect(await calls(page, "open_sync_guide")).toHaveLength(1);
  });

  test("join sends the method, address and code", async ({ page }) => {
    await open(page, "settings.html", { settings: settings(), connections: connections() });
    await page.click("#sync .join");
    await page.fill("#join-relay", "https://relay.example.workers.dev");
    await page.fill("#join-code", "7q4m-k2xp-9rwd");
    await page.click(".do-join");
    await expect(page.locator(".sync-status")).toBeVisible();
    expect((await calls(page, "sync_join"))[0].args).toEqual({ method: "relay", where: "https://relay.example.workers.dev", code: "7q4m-k2xp-9rwd" });
  });

  test("on: computers with when each was last heard from", async ({ page }) => {
    await open(page, "settings.html", { settings: syncing(), connections: connections() });
    await expect(page.locator(".computer .c-name")).toHaveText([/Home PC \(this computer\)/, "Work MacBook", "Old laptop"]);
    await expect(page.locator(".computer .seen")).toHaveText(["now", "3 min ago", "3 days ago"]);
    await expect(page.locator(".computer .seen").nth(2)).toHaveClass(/late/); // over a day: amber
    await expect(page.locator(".sync-status .sub")).toHaveText("https://relay.example.workers.dev");
  });

  test("each computer shows its app version; an older one says to update it", async ({ page }) => {
    await open(page, "settings.html", { settings: syncing(), connections: connections() });
    const ver = page.locator(".computer .ver");
    await expect(ver).toHaveText(["0.2.0", "0.1.0 · older version: update it there"]); // the laptop sends none
    await expect(ver.nth(1)).toHaveClass(/differs/);
    await expect(ver.nth(0)).not.toHaveClass(/differs/);
  });

  test("Add a computer shows a code; Done cancels it", async ({ page }) => {
    await open(page, "settings.html", { settings: syncing(), connections: connections() });
    await page.click(".add-computer");
    await expect(page.locator(".code-big")).toHaveText("7Q4M-K2XP-9RWD");
    await expect(page.locator(".pairing")).toContainText("with the same sync server address");
    await page.click(".end-pairing");
    await expect(page.locator(".pairing")).toHaveCount(0);
    expect((await calls(page, "sync_unpair"))[0].args).toEqual({ code: "7Q4M-K2XP-9RWD" });
  });

  test("a relay code just works once for 10 minutes", async ({ page }) => {
    await open(page, "settings.html", { settings: syncing(), connections: connections() });
    await page.click(".add-computer");
    await expect(page.locator(".pairing")).toContainText("Works once, for 10 minutes.");
    await expect(page.locator(".waiting-line")).toHaveCount(0);
  });

  test("shared folder: keep the code open; it says when the other computer has joined", async ({ page }) => {
    const s = syncing();
    s.sync.method = "folder";
    s.sync.where = "C:\\Users\\me\\OneDrive\\TKN View sync";
    await open(page, "settings.html", { settings: s, connections: connections(), pairStatuses: ["waiting", "sent", "joined"] });
    await page.click(".add-computer");
    await expect(page.locator(".pairing")).toContainText("Keep this open until it has joined");
    await expect(page.locator(".waiting-line")).toHaveText("Waiting for the other computer…");
    await expect(page.locator(".waiting-line")).toHaveText("Key sent. Waiting for the other computer to confirm…", { timeout: 10000 });
    await expect(page.locator(".pairing .ok-line")).toHaveText("✓ The other computer has joined.", { timeout: 10000 });
    expect((await calls(page, "sync_pair_status")).map((c) => c.args)).toEqual(Array(3).fill({ code: "7Q4M-K2XP-9RWD" }));
    await shot(page, "sync-folder-joined");
    await page.click(".end-pairing");
    await expect(page.locator(".pairing")).toHaveCount(0);
    expect(await calls(page, "sync_unpair")).toHaveLength(0); // nothing left to cancel
  });

  test("shared folder: sent but never confirmed says what that means", async ({ page }) => {
    const s = syncing();
    s.sync.method = "folder";
    await open(page, "settings.html", { settings: s, connections: connections(), pairStatuses: ["sent", "unconfirmed"] });
    await page.click(".add-computer");
    await expect(page.locator(".pairing")).toContainText("didn't confirm in time", { timeout: 15000 });
  });

  test("a Stop that didn't finish offers Try again", async ({ page }) => {
    const s = settings();
    s.sync.unfinished = true;
    await open(page, "settings.html", { settings: s, connections: connections() });
    await expect(page.locator(".unfinished")).toContainText("stopping didn't finish");
    await page.click(".unfinished .stop-sync");
    expect(await calls(page, "sync_stop")).toHaveLength(1);
  });

  test("shared folder: an expired code says so", async ({ page }) => {
    const s = syncing();
    s.sync.method = "folder";
    await open(page, "settings.html", { settings: s, connections: connections(), pairStatuses: ["expired"] });
    await page.click(".add-computer");
    await expect(page.locator(".pairing")).toContainText("That code has expired.", { timeout: 10000 });
  });

  test("shared folder: Join shows it is waiting for the other computer", async ({ page }) => {
    const s = settings();
    s.sync.folders = [{ name: "OneDrive", path: "C:\\Users\\me\\OneDrive" }];
    await open(page, "settings.html", { settings: s, connections: connections() });
    await page.evaluate(() => {
      const f = window.__TAURI__.core.invoke;
      window.__order = [];
      window.__TAURI__.core.invoke = (cmd, args) => {
        if (cmd === "sync_join" || cmd === "sync_join_cancel") window.__order.push([cmd, args.attempt]);
        return cmd === "sync_join" ? new Promise(() => {}) : f(cmd, args); // Join never answers
      };
    });
    await page.click("#sync .join");
    await page.click('#sync .seg-b[data-m="folder"]');
    await page.fill("#join-code", "7Q4M-K2XP-9RWD");
    await page.click(".do-join");
    await expect(page.locator(".do-join")).toHaveText("Waiting for the other computer…");
    await expect(page.locator(".do-join")).toBeDisabled();
    await expect(page.locator("#join-code")).toHaveValue("7Q4M-K2XP-9RWD");
    // A redraw (e.g. settings changed elsewhere) keeps the waiting state.
    await page.evaluate(() => load());
    await expect(page.locator(".do-join")).toHaveText("Waiting for the other computer…");
    // Cancel really stops the app waiting.
    await page.click(".cancel-join");
    expect(await calls(page, "sync_join_cancel")).toHaveLength(1);
    // The Join went out first, and the Cancel names that same attempt.
    const order = await page.evaluate(() => window.__order);
    expect(order.map((o) => o[0])).toEqual(["sync_join", "sync_join_cancel"]);
    expect(order[1][1]).toBe(order[0][1]);
    expect(order[0][1]).toMatch(/^join-/);
    await page.click("#sync .join");
    await expect(page.locator(".do-join")).toHaveText("Join");
    await expect(page.locator("#sync .error")).toHaveCount(0);
  });

  test("shared folder: a passing error while a code is shown keeps the code and keeps asking", async ({ page }) => {
    const s = syncing();
    s.sync.method = "folder";
    await open(page, "settings.html", { settings: s, connections: connections() });
    await page.evaluate(() => {
      const f = window.__TAURI__.core.invoke;
      let n = 0;
      window.__TAURI__.core.invoke = (cmd, args) => (cmd === "sync_pair_status" ? (++n === 1 ? Promise.reject("Couldn't write in the shared folder") : Promise.resolve("joined")) : f(cmd, args));
    });
    await page.click(".add-computer");
    await expect(page.locator("#sync .error")).toHaveText("Couldn't write in the shared folder", { timeout: 10000 });
    await expect(page.locator(".code-big")).toHaveText("7Q4M-K2XP-9RWD");
    await expect(page.locator(".pairing .ok-line")).toBeVisible({ timeout: 10000 });
    await expect(page.locator("#sync .error")).toHaveCount(0); // the passing error is gone once it worked
  });

  test("Stop turns sync off", async ({ page }) => {
    await open(page, "settings.html", { settings: syncing(), connections: connections() });
    await page.click(".stop-sync");
    await expect(page.locator(".sync-off")).toBeVisible();
    expect(await calls(page, "sync_stop")).toHaveLength(1);
  });
});


test.describe("about and updates", () => {
  const about = (page) => page.locator("#about");

  test("up to date: the version, and Check now asks again", async ({ page }) => {
    await open(page, "settings.html", { settings: settings(), connections: connections(), update: { current: "0.1.0", enabled: true, checked_at: Date.now() - 5 * 60000 } });
    await expect(about(page).locator(".what")).toHaveText("TKN View version 0.1.0");
    await expect(about(page).locator(".hint")).toHaveText("Up to date. Checked 5 min ago.");
    await about(page).locator(".check-update").click();
    expect(await calls(page, "check_update")).toHaveLength(1);
    await expect(about(page).locator(".hint")).toHaveText("Up to date. Checked just now.");
  });

  test("a newer version: its notes, and one click installs it", async ({ page }) => {
    await open(page, "settings.html", { settings: settings(), connections: connections(), update: { current: "0.1.0", enabled: true, checked_at: Date.now(), available: "0.2.0", notes: "Faster sync.\n<b>not bold</b>" } });
    await expect(about(page).locator(".hint")).toHaveText("Version 0.2.0 is available.");
    await expect(about(page).locator(".release-notes")).toHaveText("Faster sync.\n<b>not bold</b>"); // shown as text
    await shot(page, "settings-update");
    await about(page).locator(".install-update").click();
    expect(await calls(page, "install_update")).toHaveLength(1);
    await expect(about(page).locator(".hint")).toContainText("Installing version 0.2.0");
    await expect(about(page).locator("button")).toHaveCount(0);
  });

  test("a failed check says so and offers to try again", async ({ page }) => {
    await open(page, "settings.html", { settings: settings(), connections: connections(), update: { current: "0.1.0", enabled: true, checked_at: Date.now(), error: "no connection" } });
    await expect(about(page).locator(".hint")).toHaveText("Couldn't check for updates: no connection. It tries again later.");
    await expect(about(page).locator(".hint")).toHaveClass(/warn/);
    await expect(about(page).locator(".check-update")).toBeVisible();
  });

  test("TKN View Dev doesn't update itself and has no buttons for it", async ({ page }) => {
    await open(page, "settings.html", { settings: settings(), connections: connections(), info: { name: "TKN View Dev", dev: true, paused: false }, update: { current: "0.1.0", enabled: false, off: "Updates are off here (this copy is built from the code)." } });
    await expect(about(page).locator(".what")).toHaveText("TKN View Dev version 0.1.0");
    await expect(about(page).locator(".hint")).toHaveText("Updates are off here (this copy is built from the code).");
    await expect(about(page).locator("button")).toHaveCount(0);
  });
});

const MAC = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko)";
const WINDOWS = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko)";
const openSettings = (page) => open(page, "settings.html", { settings: settings(), connections: connections() });

test.describe("menu bar (macOS)", () => {
  test.use({ userAgent: MAC });
  test.beforeEach(async ({ page }) => {
    await openSettings(page);
    await expect(page.locator("#accounts .acct")).toHaveCount(3);
  });

  test("first card by default; any shown account or the lowest can be picked", async ({ page }) => {
    const mb = page.locator("#menu-bar-account");
    await expect(mb).toHaveValue("");
    const options = await mb.locator("option").allTextContents();
    expect(options[0]).toMatch(/^First card \(/);
    expect(options.at(-1)).toMatch(/^Lowest of all accounts/);
    expect(options).not.toContain("Claude 3"); // a removed account isn't offered
    await mb.selectOption({ label: "Office" });
    expect((await calls(page, "set_menu_bar_account")).at(-1).args).toEqual({ account: "b" });
    await mb.selectOption("*");
    expect((await calls(page, "set_menu_bar_account")).at(-1).args).toEqual({ account: "*" });
  });

  test("the drop-down is dark like the text fields, not the system's white one", async ({ page }) => {
    const look = await page.locator("#menu-bar-account").evaluate((el) => {
      const s = getComputedStyle(el);
      return { bg: s.backgroundColor, color: s.color, appearance: s.appearance };
    });
    expect(look.appearance).toBe("none");
    expect(look.bg).toBe("rgb(13, 15, 19)"); // #0d0f13, the text fields' background
    const [r, g, b] = look.color.match(/\d+/g).map(Number);
    expect(r + g + b).toBeGreaterThan(600); // light text
    await page.locator("#menubar-group").scrollIntoViewIfNeeded();
    await shot(page, "settings-menu-bar-select");
  });
});

test.describe("menu bar (Windows)", () => {
  test.use({ userAgent: WINDOWS });
  test("the Windows tray shows only the icon, so there's no menu bar choice", async ({ page }) => {
    await openSettings(page);
    await expect(page.locator("#accounts .acct")).toHaveCount(3);
    await expect(page.locator("#menubar-group")).toBeHidden();
  });
});

test.describe("pay-per-use accounts", () => {
  test("only they get a monthly limit; a typed amount is saved, empty takes it away", async ({ page }) => {
    const s = settings();
    s.accounts.push({ id: "e", label: "Claude API", provider: "claude-api", email: "C:\\Users\\me\\.claude", share: true, remote: false, hidden: false });
    s.spend_limits = {};
    await open(page, "settings.html", { settings: s, connections: connections() });
    await expect(page.locator("#accounts .acct")).toHaveCount(4);
    await expect(page.locator("#accounts .limit-input")).toHaveCount(1);
    const row = page.locator('#accounts .acct[data-id="e"]');
    await expect(row.locator(".sub")).toHaveText("Claude API · C:\\Users\\me\\.claude");
    await row.locator(".limit-input").fill("$50");
    await row.locator(".limit-input").press("Enter");
    expect((await calls(page, "set_spend_limit")).at(-1).args).toEqual({ account: "e", limit: 50 });
    await expect(row.locator(".limit-input")).toHaveValue("50");
    await shot(page, "settings-api-limit");
    await row.locator(".limit-input").fill("");
    await row.locator(".limit-input").press("Enter");
    expect((await calls(page, "set_spend_limit")).at(-1).args).toEqual({ account: "e", limit: null });
    await expect(row.locator(".limit-input")).toHaveValue("");
    await row.locator(".limit-input").fill("lots");
    await row.locator(".limit-input").press("Enter");
    await expect(page.locator("#error")).toHaveText(/monthly limit in dollars/);
    expect(await calls(page, "set_spend_limit")).toHaveLength(2);
  });
});
