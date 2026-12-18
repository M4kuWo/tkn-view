// Renders a usage snapshot (see src-tauri/src/model.rs) as the panel.
// Runs inside the Tauri app, or standalone in a browser with sample data.

const T = window.__TAURI__;
const PANEL_WIDTH = 440;

let snap = null;
let lastHeight = 0;
let pinned = false;
// This app (TKN View or TKN View Dev) and whether its checks are paused.
let info = { name: "TKN View", dev: false, paused: false };
// Updates (src-tauri/src/update.rs): a newer version shows the Update button.
let upd = { enabled: false, available: null, installing: false };

const ICONS = {
  lockOpen: `<svg viewBox="0 0 24 24"><rect x="5" y="11" width="14" height="10" rx="2.5"/><path d="M8.5 11V7.5a3.5 3.5 0 0 1 6.7-1.4"/></svg>`,
  lockShut: `<svg viewBox="0 0 24 24"><rect x="5" y="11" width="14" height="10" rx="2.5"/><path d="M8.5 11V7.5a3.5 3.5 0 0 1 7 0V11"/></svg>`,
  gear: `<svg viewBox="0 0 24 24"><circle cx="12" cy="12" r="3"/><path d="M19.4 15a1.7 1.7 0 0 0 .3 1.8l.1.1a2 2 0 1 1-2.8 2.8l-.1-.1a1.7 1.7 0 0 0-1.8-.3 1.7 1.7 0 0 0-1 1.5V21a2 2 0 1 1-4 0v-.1a1.7 1.7 0 0 0-1.1-1.5 1.7 1.7 0 0 0-1.8.3l-.1.1a2 2 0 1 1-2.8-2.8l.1-.1a1.7 1.7 0 0 0 .3-1.8 1.7 1.7 0 0 0-1.5-1H3a2 2 0 1 1 0-4h.1a1.7 1.7 0 0 0 1.5-1.1 1.7 1.7 0 0 0-.3-1.8l-.1-.1a2 2 0 1 1 2.8-2.8l.1.1a1.7 1.7 0 0 0 1.8.3H9a1.7 1.7 0 0 0 1-1.5V3a2 2 0 1 1 4 0v.1a1.7 1.7 0 0 0 1 1.5 1.7 1.7 0 0 0 1.8-.3l.1-.1a2 2 0 1 1 2.8 2.8l-.1.1a1.7 1.7 0 0 0-.3 1.8V9a1.7 1.7 0 0 0 1.5 1H21a2 2 0 1 1 0 4h-.1a1.7 1.7 0 0 0-1.5 1z"/></svg>`,
  pause: `<svg viewBox="0 0 24 24"><path d="M9 6v12M15 6v12"/></svg>`,
  bubble: `<svg viewBox="0 0 24 24"><path d="M20 15a2 2 0 0 1-2 2H8l-4 4V6a2 2 0 0 1 2-2h12a2 2 0 0 1 2 2z"/><path d="M12 8v3.5M12 14.2v.1"/></svg>`,
  play: `<svg viewBox="0 0 24 24"><path d="M8 5.5v13l10.5-6.5z"/></svg>`,
  hand: `<svg viewBox="0 0 24 24"><path d="M7.5 12.5V7a1.5 1.5 0 0 1 3 0v4.5"/><path d="M10.5 11V5.5a1.5 1.5 0 0 1 3 0V11"/><path d="M13.5 11V6.5a1.5 1.5 0 0 1 3 0V12"/><path d="M16.5 10a1.5 1.5 0 0 1 3 0v5a6 6 0 0 1-6 6H12a5 5 0 0 1-3.8-1.8l-3.3-3.9a1.5 1.5 0 0 1 2.2-2l1.4 1.4"/></svg>`,
};

// Lock: the panel stays open and the hand appears to drag it around.
// Unlock: it closes; the next click on the tray icon opens it in the usual place.
function showPinned() {
  document.getElementById("panel").classList.toggle("pinned", pinned);
  const lock = document.getElementById("lock");
  lock.innerHTML = pinned ? ICONS.lockShut : ICONS.lockOpen;
  lock.title = pinned ? "Unlock (closes the panel)" : "Keep open";
}

function setPinned(on) {
  pinned = on;
  showPinned();
  if (T) T.core.invoke("set_pinned", { pinned: on });
}

function colorFor(left, th) {
  if (left > th.green) return "green";
  if (left >= th.red) return "amber";
  return "red";
}

const DAYS = ["SUN", "MON", "TUE", "WED", "THU", "FRI", "SAT"];

function resetText(iso, weekly) {
  if (!iso) return { main: "—", day: "" };
  const when = new Date(iso);
  let mins = Math.max(0, Math.round((when - Date.now()) / 60000));
  if (mins === 0) return { main: "now", day: "" };
  const d = Math.floor(mins / 1440), h = Math.floor((mins % 1440) / 60), m = mins % 60;
  let main;
  if (d > 0) main = h ? `${d}d ${h}h` : `${d}d`;
  else if (h > 0) main = `${h}h ${m}m`;
  else main = `${m}m`;
  return { main, day: weekly ? DAYS[when.getDay()] : "" };
}

// Both rows are always drawn, so every card keeps the same size and the
// columns never shift. Without a number: a dashed bar, "—" and `pending`
// ("Waiting" after a reset) in the reset column.
function rowHtml(key, w, th, weekly, pending) {
  if (!w) {
    return `<div class="row empty">
      <span class="key">${key}</span>
      <span class="bar dashed"></span>
      <span class="pct">—</span>
      <span class="reset${pending ? " waiting" : ""}"><div class="main">${pending || "—"}</div></span>
    </div>`;
  }
  const left = Math.round(w.left);
  const r = resetText(w.resets_at, weekly);
  return `<div class="row">
    <span class="key">${key}</span>
    <span class="bar"><i class="${colorFor(w.left, th)}" style="width:${Math.max(left, 0)}%"></i></span>
    <span class="pct">${left}%</span>
    <span class="reset"><div class="main">${r.main}</div>${r.day ? `<div class="day">${r.day}</div>` : ""}</span>
  </div>`;
}

function esc(s) {
  return String(s ?? "").replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]);
}

// One layout for every state: brand | S row / W row | bottom line with the
// source on the left and the status (reset, error, setup) on the right.
// Free resets the account has banked (Codex): a badge on the logo, like a
// consumable next to a health bar. Hover: how many and when they expire.
const RESET_ICON = `<svg viewBox="0 0 24 24"><path d="M4 12a8 8 0 1 0 2.4-5.7"/><path d="M4 4v4.5h4.5"/></svg>`;

// The label shows at once on hover (a native tooltip came late or not at
// all in the panel; user, 2026-12-13). title="" keeps the card's own
// tooltip from showing over it.
function freeResetsHtml(f) {
  if (!f || !f.available) return "";
  const when = (iso) => new Date(iso).toLocaleString([], { day: "numeric", month: "short", year: "numeric", hour: "2-digit", minute: "2-digit" });
  const n = f.available;
  const head = `${n} free ${n === 1 ? "reset" : "resets"} available`;
  const lines = (f.expires || []).map((t) => `Full reset (weekly + 5-hour), expires ${when(t)}`);
  if (!lines.length) lines.push("Full reset of the weekly and 5-hour limits");
  lines.push("Use it in Codex or on chatgpt.com");
  const label = [head, ...lines].join(". ");
  return `<span class="free-resets" title="" tabindex="0" aria-label="${esc(label)}">${RESET_ICON}<b>${n}</b>`
    + `<span class="fr-tip" role="tooltip"><strong>${esc(head)}</strong>${lines.map((l) => `<span>${esc(l)}</span>`).join("")}</span></span>`;
}

function cardHtml(a, th) {
  const brand = `<div class="brand"><span class="logo">${LOGOS[a.provider] || ""}${freeResetsHtml(a.free_resets)}</span><span class="label">${esc(a.label)}</span></div>`;
  const ok = a.status === "ok";
  const pending = ok ? "Waiting" : "";
  const rows = `<div class="rows">
    ${rowHtml("S", ok ? a.session : null, th, false, a.session ? "" : pending)}
    ${rowHtml("W", ok ? a.weekly : null, th, true, a.weekly ? "" : pending)}
  </div>`;
  let left = metaHtml(a);
  let note = "";
  if (ok && a.warning) {
    note = `<span class="note warn" title="${esc(a.warning)}">${esc(a.warning)}</span>`;
  } else if (!ok) {
    const title = a.status === "setup" ? "Not connected" : "Can't update";
    const msg = a.message ? a.message[0].toUpperCase() + a.message.slice(1) : "";
    left = `<span class="meta" title="${esc(msg)}">${esc(msg)}</span>`;
    note = `<span class="note ${a.status === "setup" ? "warn" : "bad"}">${title}</span>`;
  }
  return `<article class="card ${a.status}" data-id="${esc(a.id)}" title="Stats: where this account's usage went">${brand}${rows}<div class="foot">${left}${note}</div></article>`;
}

function agoText(iso) {
  const s = Math.max(0, Math.round((Date.now() - new Date(iso)) / 1000));
  if (s < 60) return `${s}s ago`;
  if (s < 3600) return `${Math.floor(s / 60)}m ago`;
  if (s < 86400) return `${Math.floor(s / 3600)}h ago`;
  return `${Math.floor(s / 86400)}d ago`;
}

// How a reading got here, for the tooltip; the line itself names the computer.
const SOURCES = {
  statusline: "Claude Code's status line",
  "usage-cache": "Claude /usage",
  "codex-app-server": "Codex",
  relay: "another computer, through sync",
  demo: "sample data",
};

// "Claude Code · 2m ago"; amber once the numbers are over an hour old.
function metaHtml(a) {
  if (!a.data_at) return `<span class="meta"></span>`;
  const old = Date.now() - new Date(a.data_at) > 3600 * 1000;
  // Which computer: this one by its name (or "This computer"), another one
  // by the name it was given (or "Other computer"). Sample data says so.
  const src = a.source === "demo" ? "Sample data"
    : a.source === "relay" ? a.device || "Other computer"
    : snap.device_name || "This computer";
  const how = SOURCES[a.source] || a.source || "";
  return `<span class="meta${old ? " old" : ""}" title="${esc(how ? `From ${how}` : "")}">${esc(`${src} · ${agoText(a.data_at)}`)}</span>`;
}

function render() {
  const cards = document.getElementById("cards");
  const status = document.getElementById("status");
  const panel = document.getElementById("panel");
  if (!snap || !snap.updated_at) {
    status.textContent = "Checking usage…";
  } else {
    cards.innerHTML = snap.accounts.length
      ? snap.accounts.map((a) => cardHtml(a, snap.thresholds)).join("")
      : `<article class="card setup"><div class="notice"><b>No accounts yet</b>Connect Claude Code or Codex in Settings. Their numbers show up here after your next message there.<button class="first-settings">Open settings</button></div></article>`;
    const age = (Date.now() - new Date(snap.updated_at)) / 1000;
    panel.classList.toggle("stale", age > snap.poll_seconds * 3);
    status.textContent = snap.paused ? snap.paused : snap.sync_error ? `⚠ ${snap.sync_error}` : `Updated ${agoText(snap.updated_at)}`;
  }
  panel.classList.toggle("paused", !!(snap && snap.paused));
  fitLabels();
  fitWindow();
}

// Long aliases (up to 12 characters) shrink to fit under the icon.
function fitLabels() {
  for (const el of document.querySelectorAll(".brand .label")) {
    el.style.fontSize = "";
    const room = el.parentElement.clientWidth;
    if (el.scrollWidth <= room) continue;
    // First guess from the ratio, then step down: fonts differ per system
    // (macOS's is wider than Windows'), so the ratio alone can still overflow.
    let size = Math.max(8, Math.floor((15 * room) / el.scrollWidth));
    el.style.fontSize = `${size}px`;
    while (el.getBoundingClientRect().width > room && size > 8) {
      size -= 0.5;
      el.style.fontSize = `${size}px`;
    }
  }
}

// Resize the native window to the panel's height.
function fitWindow() {
  if (!T) return;
  const h = Math.ceil(document.getElementById("panel").getBoundingClientRect().height);
  if (h && h !== lastHeight) {
    lastHeight = h;
    T.window.getCurrentWindow().setSize(new T.dpi.LogicalSize(PANEL_WIDTH, h)).catch(() => {});
  }
}

async function refreshNow() {
  const btn = document.getElementById("refresh");
  btn.innerHTML = '<span class="spin">↻</span>';
  try {
    if (T) await T.core.invoke("refresh_now");
  } finally {
    btn.textContent = "↻";
  }
}

// Sample data for the browser preview and the README's pictures: one
// developer's day (the same "Work" account as stats.html's preview).
function demoSnapshot() {
  const at = (mins) => new Date(Date.now() + mins * 60000).toISOString();
  const ago = (secs) => new Date(Date.now() - secs * 1000).toISOString();
  const w = (left, mins) => ({ left, resets_at: at(mins) });
  return {
    updated_at: new Date().toISOString(),
    poll_seconds: 60,
    thresholds: { green: 50, red: 20 },
    accounts: [
      { id: "claude-own", label: "Work", provider: "claude", status: "ok", source: "statusline", data_at: ago(40), session: w(62, 110), weekly: w(38, 4310) },
      { id: "claude-second", label: "Personal", provider: "claude", status: "ok", source: "relay", device: "Home PC", data_at: ago(720), session: w(87, 200), weekly: w(71, 7290) },
      { id: "codex", label: "Codex", provider: "codex", status: "ok", source: "codex-app-server", data_at: ago(95), session: w(44, 100), weekly: w(17, 3260), free_resets: { available: 1, expires: [new Date(Date.now() + 13 * 86400e3).toISOString()] } },
    ],
  };
}

// index.html#states: every card state at once, to check that sizes match.
function statesSnapshot() {
  const s = demoSnapshot();
  const ago = (mins) => new Date(Date.now() - mins * 60000).toISOString();
  s.accounts = [
    { ...s.accounts[1], source: "statusline", data_at: ago(2), session: null, warning: "Session reset" },
    { ...s.accounts[0], source: "relay", data_at: ago(240), session: null, warning: "Session reset" },
    { ...s.accounts[2], session: { left: 100, resets_at: s.accounts[2].session.resets_at }, weekly: { left: 100, resets_at: s.accounts[2].weekly.resets_at } },
    { id: "x", label: "CLD2", provider: "claude", status: "setup", message: "Waiting for the first reading" },
    { id: "z", label: "Claude 12345", provider: "claude", status: "ok", source: "statusline", data_at: ago(1), session: s.accounts[0].session, weekly: s.accounts[0].weekly },
    { id: "y", label: "GPT", provider: "codex", status: "error", message: "can't start codex: program not found (a long message that has to be cut)" },
  ];
  return s;
}

// Pause / resume: no provider checks and no sync while paused.
function showInfo() {
  const b = document.getElementById("pause");
  b.innerHTML = info.paused ? ICONS.play : ICONS.pause;
  b.title = info.paused ? "Resume checks" : "Pause checks";
  b.classList.toggle("on", info.paused);
  document.getElementById("brandbar").innerHTML = TKN_LOGO + (info.dev ? `<span class="dev-tag" title="${esc(info.name)}: the test copy">DEV</span>` : "");
}

function showUpdate() {
  const b = document.getElementById("update");
  b.hidden = !(upd.enabled && upd.available);
  b.disabled = !!upd.installing;
  b.textContent = upd.installing ? "Updating…" : "Update";
  b.title = upd.available ? `Install version ${upd.available} and restart` : "";
}

async function init() {
  document.getElementById("refresh").addEventListener("click", refreshNow);
  document.getElementById("quit").addEventListener("click", () => T && T.core.invoke("quit"));
  document.getElementById("lock").addEventListener("click", () => setPinned(!pinned));
  showInfo(); // the logo (on trial, user 2026-12-11), with DEV on the test copy
  document.getElementById("pause").addEventListener("click", () => {
    if (T) T.core.invoke("set_paused_cmd", { paused: !info.paused });
  });
  document.getElementById("update").addEventListener("click", () => {
    if (T && !upd.installing) T.core.invoke("install_update").catch(() => {});
  });
  document.getElementById("move").innerHTML = ICONS.hand;
  document.getElementById("settings").innerHTML = ICONS.gear;
  document.getElementById("feedback").innerHTML = ICONS.bubble;
  document.getElementById("feedback").addEventListener("click", () => T && T.core.invoke("open_feedback"));
  document.getElementById("settings").addEventListener("click", () => T && T.core.invoke("open_settings"));
  document.getElementById("cards").addEventListener("click", (e) => {
    if (e.target.closest(".first-settings") && T) return T.core.invoke("open_settings");
    // A card opens its account's stats.
    const card = e.target.closest(".card[data-id]");
    if (card && T) T.core.invoke("open_stats", { account: card.dataset.id });
  });
  document.getElementById("move").addEventListener("mousedown", (e) => {
    if (e.button === 0 && T) T.window.getCurrentWindow().startDragging();
  });
  showPinned();
  document.addEventListener("keydown", (e) => {
    if (e.key !== "Escape" || !T) return;
    if (pinned) setPinned(false); // also closes the panel
    else T.window.getCurrentWindow().hide();
  });

  if (T) {
    info = await T.core.invoke("app_info");
    showInfo();
    await T.event.listen("app-info", (e) => { info = e.payload; showInfo(); });
    upd = await T.core.invoke("get_update");
    showUpdate();
    await T.event.listen("update", (e) => { upd = e.payload; showUpdate(); });
    snap = await T.core.invoke("get_snapshot");
    await T.event.listen("snapshot", (e) => { snap = e.payload; render(); });
    // Shown again means it was closed, so it is unlocked.
    await T.event.listen("panel-shown", () => { pinned = false; showPinned(); render(); });
  } else {
    document.body.classList.add("preview");
    snap = location.hash.includes("states") ? statesSnapshot() : demoSnapshot();
    if (location.hash.includes("pinned")) { pinned = true; showPinned(); }
  }
  render();
  setInterval(render, 1000); // tick countdowns and "updated Xs ago"
}

init();
