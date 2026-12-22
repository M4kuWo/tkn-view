// The settings window: aliases, card order, sharing, removed accounts,
// extra Claude config folders, and what syncs between computers.
// Every change is saved at once (no Save button). Runs standalone in a
// browser with sample data.

const T = window.__TAURI__;
const WIDTH = 460;
const MAX_HEIGHT = 720;

const ICON = {
  close: `<svg viewBox="0 0 24 24"><path d="M6 6l12 12M18 6L6 18"/></svg>`,
  up: `<svg viewBox="0 0 24 24"><path d="M6 15l6-6 6 6"/></svg>`,
  down: `<svg viewBox="0 0 24 24"><path d="M6 9l6 6 6-6"/></svg>`,
  remove: `<svg viewBox="0 0 24 24"><path d="M4 7h16M9 7V4.5h6V7M6.5 7l1 13h9l1-13"/></svg>`,
  relay: `<svg viewBox="0 0 24 24"><circle cx="12" cy="12" r="8.5"/><path d="M3.5 12h17M12 3.5c2.6 2.6 3.6 5.4 3.6 8.5s-1 5.9-3.6 8.5c-2.6-2.6-3.6-5.4-3.6-8.5s1-5.9 3.6-8.5z"/></svg>`,
  folder: `<svg viewBox="0 0 24 24"><path d="M3.5 7.5a2 2 0 0 1 2-2h4l2 2.2h7a2 2 0 0 1 2 2v7.8a2 2 0 0 1-2 2h-13a2 2 0 0 1-2-2z"/></svg>`,
  hub: `<svg viewBox="0 0 24 24"><path d="M4 11.5 12 5l8 6.5M6.5 9.8V19h11V9.8"/><path d="M9.8 15.2a3.2 3.2 0 0 1 4.4 0M8.2 13.3a5.4 5.4 0 0 1 7.6 0"/></svg>`,
  computer: `<svg viewBox="0 0 24 24"><rect x="3.5" y="5" width="17" height="11" rx="1.8"/><path d="M9 19.5h6M12 16v3.5"/></svg>`,
  chevron: `<svg viewBox="0 0 24 24"><path d="M9 6l6 6-6 6"/></svg>`,
};

// Ways to sync, in the order offered. None is run by us: the relay is the
// user's own, the folder their own cloud, the hub one of their computers.
const SYNC_METHODS = {
  relay: {
    short: "Sync server",
    title: "Your own sync server",
    badge: "Works anywhere",
    desc: "A tiny free server (a relay) on your own Cloudflare account. Numbers arrive even while the other computer is off. About 10 minutes to set up, once.",
    via: "your sync server",
  },
  folder: {
    short: "Shared folder",
    title: "A shared folder",
    badge: "Easiest",
    desc: "OneDrive, iCloud Drive, Dropbox, Google Drive or Syncthing: any folder your computers all see. As quick as that folder syncs.",
    via: "a shared folder",
  },
  hub: {
    short: "Home network",
    title: "Home network",
    badge: "No cloud",
    desc: "One computer at home collects the numbers and the others send to it, while they're on the same network (or Tailscale).",
    via: "your home network",
  },
};

/** What the sync part of the window shows: a method being set up, the join form, a pairing code. */
const syncUi = { open: null, joining: false, joinMethod: "relay", folder: null, pairing: null, error: null, joinWaiting: null };

let view = null;
let conns = null;
/** Connection being confirmed ("tool|dir"), and the last result per connection. */
let confirming = null;
const results = {};
let shown = false;
let pendingRender = false;

function esc(s) {
  return String(s ?? "").replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]);
}

async function call(cmd, args) {
  if (!T) return previewCall(cmd, args);
  return T.core.invoke(cmd, args);
}

/** While a code is shown, ask every 3 s whether the other computer joined
 *  (for a shared folder, that is also when this computer answers it). */
let pairTimer = null;
function watchPairing() {
  clearTimeout(pairTimer);
  const p = syncUi.pairing;
  if (!p || p.result) return;
  pairTimer = setTimeout(async () => {
    if (syncUi.pairing !== p) return; // Done, or a newer code
    try {
      const st = await call("sync_pair_status", { code: p.code });
      if (syncUi.pairing !== p) return;
      const hadError = p.failed;
      if (hadError) {
        p.failed = false; // an earlier passing error no longer applies
        syncUi.error = null;
      }
      if (st === "joined" || st === "expired" || st === "unconfirmed") {
        p.result = st;
        return load();
      }
      if (hadError) load();
      if (st === "sent" && !p.sent) {
        p.sent = true;
        load();
      }
    } catch (err) {
      if (syncUi.pairing !== p) return; // an old code's error
      syncUi.error = String(err); // shown, and the code stays: keep asking
      p.failed = true;
      load();
    }
    watchPairing();
  }, 3000);
}

// Updates (src-tauri/src/update.rs) and this app's name.
let upd = null;
let appName = "TKN View";

function agoText(ms) {
  const min = Math.floor((Date.now() - ms) / 60000);
  if (min < 1) return "just now";
  if (min < 60) return `${min} min ago`;
  if (min < 48 * 60) return `${Math.floor(min / 60)} h ago`;
  return `${Math.floor(min / 1440)} days ago`;
}

function renderAbout() {
  const el = document.getElementById("about");
  if (!upd) return (el.innerHTML = "");
  let line, button = "", notes = "";
  if (!upd.enabled) line = upd.off || "This copy doesn't update itself.";
  else if (upd.installing) line = `Installing version ${esc(upd.available)}… ${esc(appName)} restarts when it's done.`;
  else if (upd.checking) line = "Checking for updates…";
  else if (upd.available) {
    line = `<span class="ok-line">Version ${esc(upd.available)} is available.</span>`;
    button = `<button class="btn primary install-update">Update and restart</button>`;
    if (upd.notes) notes = `<div class="release-notes">${esc(upd.notes.slice(0, 1500))}</div>`;
  } else {
    line = upd.error
      ? `Couldn't check for updates: ${esc(upd.error)}. It tries again later.`
      : upd.checked_at ? `Up to date. Checked ${agoText(upd.checked_at)}.` : "Checks for updates a minute after starting, then every 6 hours.";
    button = `<button class="btn check-update">Check now</button>`;
  }
  el.innerHTML = `<div class="about-line"><span class="what">${esc(appName)} <span class="muted">version ${esc(upd.current)}</span></span>${button}</div>
    <p class="hint${upd.error && upd.enabled ? " warn" : ""}">${line}</p>${notes}`;
  fit();
}

async function load() {
  [view, conns] = await Promise.all([call("get_settings"), call("get_connections")]);
  render();
}

const CONN_TEXT = {
  connected: ["ok", "Connected", "Undo"],
  outdated: ["warn", "Points at another copy of the app", "Reconnect"],
  python: ["warn", "Connected with the Python script", "Reconnect"],
  missing: ["muted", "Not connected", "Connect"],
  other: ["bad", "Another notify program is set", null],
  error: ["bad", "Can't change this file", null],
};

function connectionRow(c) {
  const key = `${c.tool}|${c.dir}`;
  const [tone, text, found] = CONN_TEXT[c.state] || ["muted", c.state, null];
  const action = conns.dev_app ? null : found; // the dev app doesn't connect anything
  const name = c.tool === "codex" ? "Codex" : "Claude Code";
  const res = results[key];
  const confirm = confirming === key
    ? `<div class="confirm">
        <div>${c.state === "connected" ? "" : `This adds to <code>${esc(c.file)}</code>:`}</div>
        <pre>${esc(c.preview)}</pre>
        ${c.keeps ? `<div>Your current status line stays: TKN View runs it and shows its output.<pre>${esc(c.keeps)}</pre></div>` : ""}
        <div class="muted">A backup of the file is saved next to it first.</div>
        <div class="buttons"><button class="btn do-connect">${esc(action)}</button><button class="btn cancel">Cancel</button></div>
      </div>`
    : "";
  return `<div class="conn" data-key="${esc(key)}">
    <div class="acct">
      <span class="logo">${LOGOS[c.tool] || ""}</span>
      <div class="who"><div class="name">${name}</div><div class="sub" title="${esc(c.dir)}">${esc(c.dir)}</div></div>
      <span class="state ${tone}" title="${esc(c.state === "other" && c.detail ? `Codex runs ${c.detail}` : c.detail || "")}">${esc(text)}</span>
      ${action ? `<button class="btn conn-action" data-on="${c.state === "connected" ? "0" : "1"}">${esc(action)}</button>` : "<span></span>"}
    </div>
    ${confirm}
    ${res ? `<p class="${res.ok ? "hint" : "error"} result">${esc(res.text)}</p>`
      : c.state === "error" && c.detail ? `<p class="error result">${esc(c.detail)}</p>` : ""}
  </div>`;
}

function sub(a) {
  const where = a.remote ? `From ${view.seen_on[a.id] || "another computer"}` : a.email || "This computer";
  const kind = a.provider === "codex" ? "Codex" : a.provider === "claude-api" ? "Claude API" : "Claude";
  return `${kind} · ${where}`;
}

/** Pay-per-use accounts: an optional monthly limit in dollars (empty = none). */
function limitHtml(a) {
  if (a.provider !== "claude-api") return "";
  const v = (view.spend_limits || {})[a.id];
  return `<label class="limit" title="Optional: with a limit, the card's month bar empties like a plan's; without one, it shows money spent">Monthly limit $<input class="limit-input" inputmode="decimal" placeholder="none" value="${v ? esc(String(v)) : ""}" spellcheck="false" /></label>`;
}

function accountRow(a, i, n) {
  const shareTitle = a.remote
    ? "Seen only from another computer: that computer shares it"
    : "Send this account's numbers to my other computers";
  return `<div class="acct" data-id="${esc(a.id)}">
    <span class="logo">${LOGOS[a.provider] || ""}</span>
    <div class="who">
      <input class="alias" value="${esc(a.label)}" maxlength="${view.max_label}" spellcheck="false" title="Alias shown on the card (empty = default name)" />
      <div class="sub" title="${esc(sub(a))}">${esc(sub(a))}</div>
      ${limitHtml(a)}
    </div>
    ${a.provider === "claude-api" ? `<span class="no-share" title="Money spent stays on this computer (not synced yet)"></span>`
      : `<label class="check small" title="${shareTitle}"><input type="checkbox" class="share" ${a.share && !a.remote ? "checked" : ""} ${a.remote ? "disabled" : ""} /><span class="box"></span>Share</label>`}
    <span class="order">
      <button class="icon up" title="Move up" ${i === 0 ? "disabled" : ""}>${ICON.up}</button>
      <button class="icon down" title="Move down" ${i === n - 1 ? "disabled" : ""}>${ICON.down}</button>
    </span>
    <button class="icon remove" title="Remove (you can restore it below)">${ICON.remove}</button>
  </div>`;
}

function removedRow(a) {
  return `<div class="acct removed" data-id="${esc(a.id)}">
    <span class="logo">${LOGOS[a.provider] || ""}</span>
    <div class="who"><div class="name">${esc(a.label)}</div><div class="sub">${esc(sub(a))}</div></div>
    <button class="btn restore">Restore</button>
  </div>`;
}

function render() {
  // Don't redraw under the user's cursor while an alias is being typed.
  if (document.activeElement && (document.activeElement.classList.contains("alias") || document.activeElement.classList.contains("limit-input"))) {
    pendingRender = true;
    return;
  }
  pendingRender = false;
  const visible = view.accounts.filter((a) => !a.hidden);
  const removed = view.accounts.filter((a) => a.hidden);
  document.getElementById("accounts").innerHTML = visible.length
    ? visible.map((a, i) => accountRow(a, i, visible.length)).join("")
    : `<p class="hint">No accounts yet: connect Claude Code or Codex below.</p>`;
  document.getElementById("connections").innerHTML = conns.connections.map(connectionRow).join("");
  const dev = document.getElementById("dev-build");
  dev.hidden = !conns.dev_build && !conns.dev_app;
  dev.textContent = conns.dev_app
    ? "TKN View Dev doesn't connect Claude Code or Codex: it shows what TKN View's connections save. Connect them in TKN View."
    : `Development build: the hooks would run ${conns.exe}. Reconnect after installing the app.`;
  document.getElementById("removed-group").hidden = !removed.length;
  document.getElementById("removed").innerHTML = removed.map(removedRow).join("");
  document.getElementById("dirs").innerHTML = view.claude_config_dirs
    .map((d) => `<div class="dir"><span title="${esc(d)}">${esc(d)}</span><button class="icon remove-dir" data-dir="${esc(d)}" title="Remove from this list (a folder the Claude Code hook reports is still read)">${ICON.close}</button></div>`)
    .join("");
  const dn = document.getElementById("device-name");
  if (document.activeElement !== dn) dn.value = view.device_name;
  dn.maxLength = view.max_device_name;
  document.getElementById("sync-names").checked = view.sync_names;
  document.getElementById("sync-order").checked = view.sync_order;
  document.getElementById("sync-titles").checked = view.sync_titles;
  document.getElementById("model-titles").checked = view.model_titles;
  for (const b of document.querySelectorAll("#extra-display button")) {
    const on = b.dataset.mode === (view.extra_display || "money");
    b.classList.toggle("on", on);
    b.setAttribute("aria-checked", on ? "true" : "false");
  }
  // The number next to the icon is macOS only; the Windows tray shows just the icon.
  document.getElementById("menubar-group").hidden = !navigator.userAgent.includes("Mac");
  const mb = document.getElementById("menu-bar-account");
  const shown = view.accounts.filter((a) => !a.hidden);
  mb.innerHTML =
    `<option value="">First card (${esc(shown[0]?.label || "none yet")})</option>` +
    shown.map((a) => `<option value="${esc(a.id)}">${esc(a.label)}</option>`).join("") +
    `<option value="*">Lowest of all accounts (changes between them)</option>`;
  mb.value = [...mb.options].some((o) => o.value === view.menu_bar_account) ? view.menu_bar_account : "";
  const on = !!syncState().method;
  document.getElementById("sync-hint").textContent = on
    ? "The newest change wins. Names you never changed stay as each computer named them. Session titles show in Stats on your other computers; turning it off takes them back."
    : "These apply once sync is on.";
  document.getElementById("sync").innerHTML = renderSync();
  fit();
}

function syncState() {
  return view.sync || { method: view.relay_on ? "relay" : null, where: "", computers: [], folders: [] };
}

function methodIcon(m) {
  return `<span class="m-icon">${ICON[m]}</span>`;
}

function renderSync() {
  const s = syncState();
  const err = syncUi.error ? `<p class="error">${esc(syncUi.error)}</p>` : "";
  if (s.method) return syncOn(s) + err;
  if (syncUi.joining) return joinPanel(s) + err;
  const unfinished = s.unfinished
    ? `<div class="unfinished"><p>Sync is off, but stopping didn't finish cleaning up (this computer's numbers or its key may still be there).</p><button class="btn stop-sync">Try again</button></div>`
    : "";
  return `${unfinished}<p class="sync-off"><span class="dot off"></span>Sync is off: your numbers stay on this computer. Choose how your computers reach each other:</p>
    <div class="methods">${Object.keys(SYNC_METHODS).map((m) => methodRow(m, s)).join("")}</div>
    ${err}
    <p class="join-line">Already syncing on another computer? <button class="link join">Join it with a pairing code</button></p>`;
}

function methodRow(m, s) {
  const d = SYNC_METHODS[m];
  const open = syncUi.open === m;
  return `<div class="method ${open ? "open" : ""}" data-m="${m}">
    <button class="method-head">
      ${methodIcon(m)}
      <span class="m-text"><span class="m-title">${d.title}<span class="badge">${d.badge}</span></span><span class="m-desc">${d.desc}</span></span>
      <span class="chev">${ICON.chevron}</span>
    </button>
    ${open ? setupPanel(m, s) : ""}
  </div>`;
}

function folderChoices(s) {
  const pick = syncUi.folder ?? s.folders[0]?.path;
  const list = [...s.folders];
  if (syncUi.folder && !list.some((f) => f.path === syncUi.folder)) list.push({ name: "Chosen folder", path: syncUi.folder });
  if (!list.length) return `<div class="folders"><p class="muted">No OneDrive, iCloud Drive, Dropbox or Google Drive folder found here.</p>
    <button class="btn choose-folder">Choose a folder…</button></div>`;
  return `<div class="folders">${list
    .map((f) => `<label class="radio"><input type="radio" name="folder" value="${esc(f.path)}" ${f.path === pick ? "checked" : ""}/><span class="dot-r"></span><span><b>${esc(f.name)}</b><span class="sub">${esc(f.path)}</span></span></label>`)
    .join("")}
    <button class="btn choose-folder">Choose another folder…</button></div>`;
}

function setupPanel(m, s) {
  const store = navigator.userAgent.includes("Mac") ? "your Keychain" : "Windows Credential Manager";
  const body = {
    relay: `<ol class="steps">
        <li><b>Create your server</b> on a free Cloudflare account. The guide walks you through it, step by step, or lets an AI assistant do most of it.
          <div><button class="btn guide">Open the guide</button></div></li>
        <li><b>Paste its address</b><input id="relay-url" class="wide" spellcheck="false" placeholder="https://tknview-relay.you.workers.dev" /></li>
        <li><b>Start syncing.</b> TKN View makes a secret sync key and keeps it in ${store}; your other computers get it with a pairing code.</li>
      </ol>`,
    folder: `<p>Pick a folder your other computers see too:</p>${folderChoices(s)}
      <p class="muted">TKN View keeps a “TKN View sync” folder in it. Its files are locked with your secret sync key (kept in ${store}), so the cloud service can't read your numbers.</p>`,
    hub: `<p><b>This computer becomes the hub.</b> Keep it on; your other computers send their numbers to it and read everyone's back.</p>
      <p class="muted">Same home network only, or over Tailscale. A laptop away from home catches up when it's back. Windows asks once to let TKN View use private networks.</p>`,
  }[m];
  const go = { relay: "Start syncing", folder: "Start syncing", hub: "Make this computer the hub" }[m];
  return `<div class="setup">${body}
    <div class="buttons"><button class="btn primary start" data-m="${m}">${go}</button><button class="btn cancel-setup">Cancel</button></div>
  </div>`;
}

function joinPanel(s) {
  const m = syncUi.joinMethod;
  const where = {
    relay: `<label class="field-label" for="join-relay">Sync server address</label><input id="join-relay" class="wide" spellcheck="false" placeholder="https://tknview-relay.you.workers.dev" />`,
    folder: `<span class="field-label">The same shared folder</span>${folderChoices(s)}`,
    hub: s.hub_found
      ? `<p class="found"><span class="dot ok"></span>Found the hub on <b>${esc(s.hub_found.name)}</b> <span class="muted">(${esc(s.hub_found.address)})</span></p>`
      : `<p class="found"><span class="dot off"></span>Looking for the hub on this network…</p>`,
  }[m];
  return `<div class="setup join-panel">
    <p class="setup-title">Join your other computers</p>
    <span class="field-label">How do they sync?</span>
    <div class="seg">${Object.keys(SYNC_METHODS)
      .map((k) => `<button class="seg-b ${k === m ? "on" : ""}" data-m="${k}">${methodIcon(k)}${SYNC_METHODS[k].short}</button>`)
      .join("")}</div>
    ${where}
    <label class="field-label" for="join-code">Pairing code</label>
    <input id="join-code" class="wide code" spellcheck="false" maxlength="14" placeholder="XXXX-XXXX-XXXX" value="${esc(syncUi.joinWaiting?.code || "")}" ${syncUi.joinWaiting ? "disabled" : ""} />
    <p class="muted">On a computer that already syncs: Settings → Sync → Add a computer.</p>
    <div class="buttons">${syncUi.joinWaiting ? `<button class="btn primary do-join" disabled>Waiting for the other computer…</button>` : `<button class="btn primary do-join">Join</button>`}<button class="btn cancel-join">Cancel</button></div>
  </div>`;
}

function seenText(c) {
  if (c.seen_at == null) return c.me ? "not sent yet" : "never";
  const min = Math.floor((Date.now() - c.seen_at) / 60000);
  if (min < 1) return "now";
  if (min < 60) return `${min} min ago`;
  if (min < 48 * 60) return `${Math.floor(min / 60)} h ago`;
  return `${Math.floor(min / 1440)} days ago`;
}

function syncOn(s) {
  const d = SYNC_METHODS[s.method];
  const p = syncUi.pairing;
  const folder = s.method === "folder";
  const RESULT = {
    joined: "✓ The other computer has joined.",
    expired: "That code has expired. Add a computer makes a new one.",
    unconfirmed: "The other computer got the key but didn't confirm in time. If it says Syncing, it joined; otherwise make a new code.",
  };
  const pairing = p && p.result
    ? `<div class="pairing"><p class="${p.result === "joined" ? "ok-line" : "muted"}">${RESULT[p.result]}</p>
        <div class="buttons"><button class="btn end-pairing">OK</button></div></div>`
    : p
    ? `<div class="pairing">
        <span class="field-label">Pairing code</span>
        <div class="code-big">${esc(p.code)}</div>
        <p class="muted">On the other computer: install TKN View, then Settings → Sync → <b>Join it with a pairing code</b>${s.method === "relay" ? ", with the same sync server address" : s.method === "folder" ? ", with the same shared folder" : ""}. ${folder ? ` <b>Keep this open</b> until it has joined: this computer hands the key over, once, within ${Math.round(p.expires_in / 60)} minutes.` : ` Works once, for ${Math.round(p.expires_in / 60)} minutes.`}</p>
        ${folder ? `<p class="muted waiting-line">${p.sent ? "Key sent. Waiting for the other computer to confirm…" : "Waiting for the other computer…"}</p>` : ""}
        <div class="buttons"><button class="btn copy-code">Copy</button><button class="btn end-pairing">Done</button></div>
      </div>`
    : `<button class="btn add-computer">Add a computer</button>`;
  return `<div class="sync-status">
      ${methodIcon(s.method)}
      <div class="who"><div class="name"><span class="dot ok"></span>Syncing through ${d.via}</div><div class="sub" title="${esc(s.where)}">${esc(s.where)}</div></div>
      <button class="btn stop-sync">Stop</button>
    </div>
    <div class="computers">${s.computers
      .map((c) => `<div class="computer"><span class="m-icon small">${ICON.computer}</span><span class="c-name">${esc(c.name)}${c.me ? ` <span class="muted">(this computer)</span>` : ""}</span>${c.version ? `<span class="ver${c.version_note ? " differs" : ""}" title="${esc(c.version_note || "TKN View version")}">${esc(c.version)}${c.version_note ? ` · ${esc(c.version_note)}` : ""}</span>` : ""}<span class="seen ${!c.me && c.seen_at && Date.now() - c.seen_at > 86400000 ? "late" : ""}">${esc(seenText(c))}</span></div>`)
      .join("")}</div>
    ${pairing}`;
}

// Size the native window to the content, then show it (first time only).
function fit() {
  if (!T) return;
  const h = Math.min(MAX_HEIGHT, Math.ceil(document.getElementById("panel").scrollHeight));
  const win = T.window.getCurrentWindow();
  win.setSize(new T.dpi.LogicalSize(WIDTH, h)).catch(() => {});
  if (!shown) {
    shown = true;
    win.show().then(() => win.setFocus()).catch(() => {});
  }
}

// Ids in the new order: visible cards first, removed ones keep their place at the end.
function moveOrder(id, delta) {
  const visible = view.accounts.filter((a) => !a.hidden).map((a) => a.id);
  const i = visible.indexOf(id), j = i + delta;
  if (i < 0 || j < 0 || j >= visible.length) return null;
  [visible[i], visible[j]] = [visible[j], visible[i]];
  return visible.concat(view.accounts.filter((a) => a.hidden).map((a) => a.id));
}

// A change that couldn't be saved says so (instead of silently snapping
// back). Only the latest change decides: an earlier one finishing later
// doesn't hide a newer error.
let lastAct = 0;
async function act(cmd, args) {
  const banner = document.getElementById("error");
  const me = ++lastAct;
  try {
    await call(cmd, args);
    if (me === lastAct) banner.hidden = true;
  } catch (e) {
    if (me === lastAct) {
      banner.textContent = String(e);
      banner.hidden = false;
    }
  }
  await load();
}

function init() {
  document.getElementById("title").innerHTML = `${TKN_LOGO}<span class="sep">Settings</span>`;
  document.getElementById("close").innerHTML = ICON.close;
  const close = () => (T ? T.window.getCurrentWindow().close() : null);
  document.getElementById("close").addEventListener("click", close);
  document.addEventListener("keydown", (e) => {
    if (e.key === "Escape") close();
  });

  const accounts = document.getElementById("panel");
  accounts.addEventListener("click", (e) => {
    const btn = e.target.closest("button");
    const row = e.target.closest(".acct");
    if (!btn || !row) return;
    const id = row.dataset.id;
    if (btn.classList.contains("up") || btn.classList.contains("down")) {
      const ids = moveOrder(id, btn.classList.contains("up") ? -1 : 1);
      if (ids) act("set_order", { ids });
    } else if (btn.classList.contains("remove")) {
      act("update_account", { id, hidden: true });
    } else if (btn.classList.contains("restore")) {
      act("update_account", { id, hidden: false });
    }
  });
  accounts.addEventListener("change", (e) => {
    const row = e.target.closest(".acct");
    if (!row) return;
    if (e.target.classList.contains("alias")) act("update_account", { id: row.dataset.id, label: e.target.value });
    if (e.target.classList.contains("share")) act("update_account", { id: row.dataset.id, share: e.target.checked });
    if (e.target.classList.contains("limit-input")) {
      const text = e.target.value.trim().replace(/^\$/, "").replace(",", ".");
      const limit = text === "" ? null : Number(text);
      if (limit !== null && !(limit >= 0)) {
        const banner = document.getElementById("error");
        banner.textContent = "Enter the monthly limit in dollars, like 50, or leave it empty";
        banner.hidden = false;
        return;
      }
      act("set_spend_limit", { account: row.dataset.id, limit: limit || null });
    }
  });
  accounts.addEventListener("keydown", (e) => {
    if (e.key === "Enter" && (e.target.classList.contains("alias") || e.target.classList.contains("limit-input"))) e.target.blur();
    if (e.key === "Escape" && e.target.classList.contains("alias")) {
      e.stopPropagation(); // undo the edit instead of closing the window
      e.target.value = view.accounts.find((a) => a.id === e.target.closest(".acct").dataset.id)?.label ?? "";
      e.target.blur();
    }
  });
  accounts.addEventListener("focusout", (e) => {
    if ((e.target.classList.contains("alias") || e.target.classList.contains("limit-input")) && pendingRender) setTimeout(render, 0);
  });

  document.getElementById("connections").addEventListener("click", async (e) => {
    const row = e.target.closest(".conn");
    if (!row) return;
    const key = row.dataset.key;
    const [tool, ...rest] = key.split("|");
    const dir = rest.join("|");
    const btn = e.target.closest("button");
    if (!btn) return;
    if (btn.classList.contains("conn-action")) {
      if (btn.dataset.on === "0") return setConnection(key, tool, dir, false); // Undo: straight away
      confirming = key; // Connect / Reconnect: show what it adds first
      delete results[key];
      return render();
    }
    if (btn.classList.contains("cancel")) {
      confirming = null;
      return render();
    }
    if (btn.classList.contains("do-connect")) return setConnection(key, tool, dir, true);
  });

  document.getElementById("dirs").addEventListener("click", (e) => {
    const btn = e.target.closest(".remove-dir");
    if (btn) act("remove_config_dir", { path: btn.dataset.dir });
  });
  document.getElementById("add-dir").addEventListener("submit", async (e) => {
    e.preventDefault();
    const input = document.getElementById("dir");
    const err = document.getElementById("dir-error");
    try {
      await call("add_config_dir", { path: input.value });
      input.value = "";
      err.hidden = true;
    } catch (x) {
      err.textContent = String(x);
      err.hidden = false;
    }
    await load();
  });

  const dn = document.getElementById("device-name");
  dn.addEventListener("change", () => act("set_device_name", { name: dn.value }));
  dn.addEventListener("keydown", (e) => {
    if (e.key === "Enter") dn.blur();
    if (e.key === "Escape") { e.stopPropagation(); dn.value = view.device_name; dn.blur(); }
  });

  const sync = () =>
    act("set_sync", {
      names: document.getElementById("sync-names").checked,
      order: document.getElementById("sync-order").checked,
      titles: document.getElementById("sync-titles").checked,
    });
  document.getElementById("sync-names").addEventListener("change", sync);
  document.getElementById("sync-order").addEventListener("change", sync);
  document.getElementById("sync-titles").addEventListener("change", sync);
  document.getElementById("model-titles").addEventListener("change", (e) => act("set_model_titles", { on: e.target.checked }));
  document.getElementById("menu-bar-account").addEventListener("change", (e) => act("set_menu_bar_account", { account: e.target.value }));
  document.getElementById("extra-display").addEventListener("click", (e) => {
    const b = e.target.closest("button[data-mode]");
    if (b && !b.classList.contains("on")) act("set_extra_display", { mode: b.dataset.mode });
  });

  document.getElementById("sync").addEventListener("click", async (e) => {
    const b = e.target.closest("button");
    if (!b) return;
    syncUi.error = null;
    const pickedFolder = () => document.querySelector('#sync input[name="folder"]:checked')?.value;
    try {
      if (b.classList.contains("method-head")) {
        const m = b.closest(".method").dataset.m;
        syncUi.open = syncUi.open === m ? null : m;
      } else if (b.classList.contains("cancel-setup")) syncUi.open = null;
      else if (b.classList.contains("join")) syncUi.joining = true;
      else if (b.classList.contains("cancel-join")) {
        syncUi.joining = false;
        const waiting = syncUi.joinWaiting;
        if (waiting) {
          syncUi.joinWaiting = null;
          await call("sync_join_cancel", { attempt: waiting.attempt });
        }
      }
      else if (b.classList.contains("seg-b")) syncUi.joinMethod = b.dataset.m;
      else if (b.classList.contains("guide")) await call("open_sync_guide");
      else if (b.classList.contains("choose-folder")) {
        const f = await call("choose_folder");
        if (f) syncUi.folder = f;
      } else if (b.classList.contains("start")) {
        const m = b.dataset.m;
        const where = m === "relay" ? document.getElementById("relay-url").value.trim() : m === "folder" ? pickedFolder() : "";
        await call("sync_setup", { method: m, where });
        syncUi.open = null;
      } else if (b.classList.contains("do-join")) {
        const m = syncUi.joinMethod;
        const where = m === "relay" ? document.getElementById("join-relay").value.trim() : m === "folder" ? pickedFolder() : "";
        const code = document.getElementById("join-code").value.trim();
        if (m === "folder") {
          // Waits for the other computer; survives redraws; Cancel stops it.
          // The attempt id is made before anything else, so a Cancel pressed
          // during the redraw below still names this Join.
          const token = { code, attempt: `join-${Date.now()}-${Math.random().toString(36).slice(2)}` };
          syncUi.joinWaiting = token;
          const joined = call("sync_join", { method: m, where, code, attempt: token.attempt });
          load();
          try {
            await joined;
          } catch (err) {
            if (syncUi.joinWaiting !== token) return; // cancelled: nothing to say
            syncUi.joinWaiting = null;
            throw err;
          }
          if (syncUi.joinWaiting !== token) return load();
          syncUi.joinWaiting = null;
        } else await call("sync_join", { method: m, where, code });
        syncUi.joining = false;
      } else if (b.classList.contains("add-computer")) {
        syncUi.pairing = await call("sync_pair");
        watchPairing();
      } else if (b.classList.contains("end-pairing")) {
        const code = syncUi.pairing.code;
        const finished = !!syncUi.pairing.result;
        syncUi.pairing = null;
        if (finished) return load();
        await call("sync_unpair", { code });
      }
      else if (b.classList.contains("copy-code")) navigator.clipboard?.writeText(syncUi.pairing.code).catch(() => {});
      else if (b.classList.contains("stop-sync")) {
        await call("sync_stop");
        syncUi.pairing = null;
      }
    } catch (err) {
      syncUi.error = String(err);
    }
    await load();
  });
  document.getElementById("sync").addEventListener("change", (e) => {
    if (e.target.name === "folder") syncUi.folder = e.target.value;
  });

  if (T) T.event.listen("settings-changed", load);
  else document.body.classList.add("preview");
  load();

  document.getElementById("about").addEventListener("click", async (e) => {
    const b = e.target.closest("button");
    if (!b) return;
    try {
      if (b.classList.contains("check-update")) upd = await call("check_update");
      else if (b.classList.contains("install-update")) await call("install_update");
    } catch (err) {
      upd = { ...upd, installing: false, error: String(err) };
    }
    renderAbout();
  });
  if (T) {
    T.event.listen("update", (e) => { upd = e.payload; renderAbout(); });
    call("app_info").then((i) => { appName = i.name; renderAbout(); }).catch(() => {});
  }
  call("get_update").then((u) => { upd = u; renderAbout(); }).catch(() => {});
  setInterval(renderAbout, 60000); // "checked N min ago"
}

async function setConnection(key, tool, dir, on) {
  confirming = null;
  try {
    results[key] = { ok: true, text: await call("set_connection", { tool, dir, on }) };
  } catch (e) {
    results[key] = { ok: false, text: String(e) };
  }
  await load();
}

// Browser preview: sample accounts, changes kept in memory.
const sample = {
  accounts: [
    { id: "a", label: "Office", provider: "claude", email: "you@example.com", share: true, remote: false, hidden: false },
    { id: "b", label: "Personal", provider: "claude", email: null, share: true, remote: true, hidden: false },
    { id: "c", label: "Coder", provider: "codex", email: "you@example.com", share: true, remote: false, hidden: false },
    { id: "d", label: "Claude 3", provider: "claude", email: "old@example.com", share: true, remote: false, hidden: true },
    { id: "e", label: "Claude API", provider: "claude-api", email: "C:\\Users\\you\\.claude-api", share: true, remote: false, hidden: false },
  ],
  spend_limits: {},
  seen_on: { b: "Home PC" },
  device_name: "Work MacBook",
  max_device_name: 32,
  claude_config_dirs: ["C:\\Users\\you\\.claude-work"],
  sync_names: true,
  sync_order: false,
  sync_titles: true,
  model_titles: false,
  menu_bar_account: "",
  extra_display: "money",
  relay_on: true,
  max_label: 12,
  sync: {
    method: "relay",
    where: "https://tknview-relay.you.workers.dev",
    computers: [
      { name: "Work MacBook", me: true, seen_at: Date.now() },
      { name: "Home PC", me: false, seen_at: Date.now() - 120000 },
    ],
    folders: [
      { name: "OneDrive", path: "C:\\Users\\you\\OneDrive" },
      { name: "Google Drive", path: "G:\\My Drive" },
    ],
    hub_found: { name: "Home PC", address: "192.168.1.20" },
  },
};

const sampleConns = {
  dev_build: false,
  exe: "C:\\Program Files\\TKN View\\tknview.exe",
  connections: [
    { tool: "claude", dir: "C:\\Users\\you\\.claude", file: "C:\\Users\\you\\.claude\\settings.json", state: "python", detail: "python tknview_push.py statusline", preview: '"statusLine": { "type": "command", "command": "\\"C:\\\\Program Files\\\\TKN View\\\\tknview.exe\\" hook statusline", "padding": 0 }', keeps: null },
    { tool: "codex", dir: "C:\\Users\\you\\.codex", file: "C:\\Users\\you\\.codex\\config.toml", state: "missing", detail: null, preview: 'notify = ["C:\\\\Program Files\\\\TKN View\\\\tknview.exe", "hook", "codex-notify"]', keeps: null },
  ],
};

function previewCall(cmd, args) {
  const acc = (id) => sample.accounts.find((a) => a.id === id);
  if (cmd === "get_connections") return JSON.parse(JSON.stringify(sampleConns));
  if (cmd === "set_connection") {
    const c = sampleConns.connections.find((x) => x.tool === args.tool && x.dir === args.dir);
    c.state = args.on ? "connected" : "missing";
    return args.on ? "Connected (backup: settings.json.bak-20261211-120000)" : "Disconnected";
  }
  if (cmd === "get_settings") return JSON.parse(JSON.stringify(sample));
  if (cmd === "get_update" || cmd === "check_update") return { current: "0.1.0", enabled: true, available: "0.2.0", notes: "Sample release notes.", checked_at: Date.now() };
  if (cmd === "app_info") return { name: "TKN View", dev: false, paused: false };
  if (cmd === "update_account") {
    const a = acc(args.id);
    if (args.label !== undefined && args.label.includes("@")) throw 'Names can\'t contain "@" (keeps e-mail addresses off the relay)';
    if (args.label !== undefined) a.label = args.label.trim().slice(0, 12) || a.label;
    if (args.share !== undefined) a.share = args.share;
    if (args.hidden !== undefined) a.hidden = args.hidden;
  }
  if (cmd === "set_order") sample.accounts.sort((x, y) => args.ids.indexOf(x.id) - args.ids.indexOf(y.id));
  if (cmd === "set_device_name") sample.device_name = args.name.trim();
  if (cmd === "set_model_titles") sample.model_titles = args.on;
  if (cmd === "set_menu_bar_account") sample.menu_bar_account = args.account;
  if (cmd === "set_extra_display") sample.extra_display = args.mode;
  if (cmd === "set_spend_limit") {
    if (args.limit) sample.spend_limits[args.account] = args.limit;
    else delete sample.spend_limits[args.account];
  }
  if (cmd === "set_sync") Object.assign(sample, { sync_names: args.names, sync_order: args.order, sync_titles: args.titles });
  if (cmd === "sync_setup" || cmd === "sync_join") {
    if (cmd === "sync_join" && !/^[A-Z0-9]{4}-[A-Z0-9]{4}-[A-Z0-9]{4}$/i.test(args.code)) throw "That pairing code doesn't look right: it's 12 letters and digits, like 7Q4M-K2XP-9RWD";
    if (args.method === "relay" && !/^https:\/\/\S+$/.test(args.where)) throw "Paste the relay address: it starts with https://";
    const where = args.method === "folder" ? args.where + "\\TKN View sync" : args.method === "hub" ? (cmd === "sync_join" ? `hub on ${sample.sync.hub_found.name}` : "this computer is the hub") : args.where;
    Object.assign(sample.sync, { method: args.method, where, computers: [{ name: sample.device_name || "This computer", me: true, seen_at: Date.now() }].concat(cmd === "sync_join" ? [{ name: "Home PC", me: false, seen_at: Date.now() }] : []) });
  }
  if (cmd === "sync_pair") return { code: "7Q4M-K2XP-9RWD", expires_in: 600 };
  if (cmd === "sync_stop") sample.sync.method = null;
  if (cmd === "choose_folder") return null;
  if (cmd === "open_sync_guide") return null;
  if (cmd === "remove_config_dir") sample.claude_config_dirs = sample.claude_config_dirs.filter((d) => d !== args.path);
  if (cmd === "add_config_dir") {
    if (!args.path.trim()) throw "Type or paste a folder";
    sample.claude_config_dirs.push(args.path.trim());
  }
}

init();
