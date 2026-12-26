// The Stats window: where one account's usage went, by project (and its
// sessions), model, effort and computer, for this 5-hour window, this week,
// today, longer periods or chosen dates. For the 5-hour and weekly windows
// the main number is each project's share of the limit; elsewhere an
// estimated cost at list price (tokens when nothing has a price). A chart
// shows the period over time. Numbers come from the coding tools' own logs.
// Runs standalone in a browser with sample data.

const T = window.__TAURI__;
// One size for every tab (user 2026-12-14): switching ranges never resizes
// the window; a longer tab scrolls inside it.
const WIDTH = 460;
const HEIGHT = 720;

const ICON = {
  close: `<svg viewBox="0 0 24 24"><path d="M6 6l12 12M18 6L6 18"/></svg>`,
  chevron: `<svg viewBox="0 0 24 24"><path d="M9 6l6 6-6 6"/></svg>`,
  down: `<svg viewBox="0 0 24 24"><path d="M6 9l6 6 6-6"/></svg>`,
  left: `<svg viewBox="0 0 24 24"><path d="M15 6l-6 6 6 6"/></svg>`,
  export: `<svg viewBox="0 0 24 24"><path d="M12 4v11M7 10l5 5 5-5M5 19h14"/></svg>`,
};

const SHORT = [
  { id: "session", short: "5-hour window" },
  { id: "week", short: "This week" },
  { id: "today", short: "Today" },
];
const LONGER = [
  { id: "30d", short: "30 days" },
  { id: "90d", short: "90 days" },
  { id: "365d", short: "12 months" },
  { id: "all", short: "All time" },
  { id: "custom", short: "Dates…" },
];
const SPLITS = [
  { id: "models", short: "Model" },
  { id: "efforts", short: "Effort" },
  { id: "computers", short: "Computer" },
];
const TOOL = { claude: "Claude Code", codex: "Codex" };
// Chart and list colours of the top projects (validated as a set on the
// card colour: lightness, chroma, colour-blind separation, contrast), then
// one grey for all the others.
const COLORS = ["#338ced", "#e76624", "#00a888", "#d28e05"];
const OTHER = "#6b7280";

let range = localStorage.getItem("stats-range") || "week";
let custom = JSON.parse(localStorage.getItem("stats-custom") || "null") || { from: "", to: "" };
let split = "models";
// What the numbers are in: "percent" (of the limit), "cost" or "tokens".
let measure = localStorage.getItem("stats-measure") || "percent";
// For the 5-hour and weekly ranges: how many windows back (◀ ▶).
let back = 0;
let reply = null;
let menuOpen = false;
// The account switch in the title (user 2026-12-19).
let switchOpen = false;
// "stats" or "export" (the Export report screen).
let screen = "stats";
const open = new Set(); // project ids whose sessions are shown
let shown = false;

function esc(s) {
  return String(s ?? "").replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]);
}

function call(cmd, args) {
  return T ? T.core.invoke(cmd, args) : Promise.resolve(previewCall(cmd, args));
}

function tokensText(n) {
  if (n < 1000) return String(Math.round(n));
  if (n < 1e6) return `${(n / 1e3).toFixed(n < 1e4 ? 1 : 0)}k`;
  if (n < 1e9) return `${(n / 1e6).toFixed(n < 1e7 ? 1 : 0)}M`;
  return `${(n / 1e9).toFixed(1)}B`;
}

function dollars(x) {
  if (x === 0) return "$0";
  if (x < 0.01) return "<$0.01";
  return x < 100 ? `$${x.toFixed(2)}` : `$${Math.round(x)}`;
}

function costText(t) {
  return t.cost === 0 && t.unpriced ? "no price" : dollars(t.cost);
}

function shareText(p) {
  if (p < 0.5) return p > 0 ? "<1%" : "0%";
  return `≈ ${Math.round(p)}%`;
}

/** The number a row leads with, in the chosen measure. */
function mainValue(t, v) {
  if (v.measure === "percent") return shareText(t.share || 0);
  if (v.measure === "cost") return costText(t);
  return `${tokensText(t.total_tokens)} tokens`;
}

function tokenTitle(t, v) {
  const k = t.tokens;
  const parts = [
    `${tokensText(k.input || 0)} input`,
    `${tokensText(k.output || 0)} output${k.reasoning ? ` (${tokensText(k.reasoning)} thinking)` : ""}`,
    `${tokensText((k.cache_write_5m || 0) + (k.cache_write_1h || 0))} cache write`,
    `${tokensText(k.cache_read || 0)} cache read`,
  ];
  let s = `${parts.join(" · ")} · ${t.replies} ${t.replies === 1 ? "reply" : "replies"}`;
  if (v && v.measure !== "cost" && t.cost > 0) s += ` · ≈ ${dollars(t.cost)} at list price`;
  if (v && v.measure !== "percent" && t.share != null) s += ` · ${shareText(t.share)} of the ${v.limit?.window === "session" ? "5-hour" : "weekly"} limit`;
  if (t.unpriced && t.cost > 0) s += ` · ${t.unpriced} without a price (not in the cost)`;
  return s;
}

function timeText(iso, withDay) {
  const d = new Date(iso);
  const time = d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
  if (!withDay) return time;
  return `${dateText(iso)} ${time}`;
}

function dateText(iso, withYear) {
  return new Date(iso).toLocaleDateString([], { day: "numeric", month: "short", ...(withYear ? { year: "numeric" } : {}) });
}

function whenText(iso) {
  return new Date(iso).toLocaleString([], { day: "numeric", month: "short", hour: "numeric", minute: "2-digit" });
}

function sameDay(a, b) {
  return new Date(a).toDateString() === new Date(b).toDateString();
}

const longRange = () => LONGER.some((r) => r.id === range);
const rangeName = (id) => [...SHORT, ...LONGER].find((r) => r.id === id)?.short || id;

function periodText(v) {
  if (v.approximate) {
    return range === "session"
      ? "The last 5 hours: this window's start isn't known yet (no reading of it)."
      : "The last 7 days: this week's window start isn't known yet (no reading of it).";
  }
  const longAgo = (iso) => new Date(iso).getFullYear() !== new Date().getFullYear();
  if (back > 0 && range === "session") return `${dateText(v.from)} ${timeText(v.from)}–${timeText(v.to, !sameDay(v.from, v.to))}: an earlier 5-hour window.`;
  if (back > 0 && range === "week") return `${dateText(v.from, longAgo(v.from))} – ${dateText(v.to, longAgo(v.to))}: an earlier weekly window.`;
  switch (range) {
    case "session": return `Since ${timeText(v.from, !sameDay(v.from, v.to))}: this 5-hour window.`;
    case "week": return `Since ${timeText(v.from, true)}: this week's window.`;
    case "today": return "Today, since midnight.";
    case "30d": return "The last 30 days.";
    case "90d": return "The last 90 days.";
    case "365d": return "The last 12 months.";
    case "all": return `Everything kept, since ${dateText(v.from, longAgo(v.from))}.`;
    case "custom": {
      const last = new Date(new Date(v.to).getTime() - 1).toISOString();
      return sameDay(v.from, last) ? `${dateText(v.from, longAgo(v.from))}.` : `${dateText(v.from, longAgo(v.from))} – ${dateText(last, longAgo(last))}.`;
    }
  }
  return "";
}

/** Colour of a project: its chart colour if it has one, else the "others" grey. */
function colorOf(v, id) {
  const i = v.chart.keys.indexOf(id);
  return i >= 0 && i < COLORS.length && id ? COLORS[i] : OTHER;
}

function bar(part, color) {
  const style = `width:${Math.max(0, Math.min(100, part * 100)).toFixed(1)}%${color ? `;background:${color}` : ""}`;
  return `<span class="sbar"><i style="${style}"></i></span>`;
}

function sessionRow(s, v) {
  // Older than 35 days only the days are kept (UTC days), not the times.
  const lastDay = new Date(new Date(s.end).getTime() - 1).toISOString();
  const utcDate = (iso) => new Date(iso).toLocaleDateString([], { day: "numeric", month: "short", timeZone: "UTC" });
  const name = s.title ? esc(s.title) : s.whole_days ? `Session on ${esc(utcDate(s.start))}` : `Session at ${esc(timeText(s.start, true))}`;
  const when = s.whole_days
    ? (utcDate(s.start) === utcDate(lastDay) ? utcDate(s.start) : `${utcDate(s.start)} – ${utcDate(lastDay)}`)
    : sameDay(s.start, s.end) ? `${timeText(s.start, true)}–${timeText(s.end)}` : `${timeText(s.start, true)} – ${timeText(s.end, true)}`;
  return `<div class="srow" title="${esc(tokenTitle(s.total, v))}">
    <div class="sname"><span class="n">${name}</span><span class="when">${esc(when)}</span></div>
    <span class="val">${esc(mainValue(s.total, v))}</span>
  </div>`;
}

function projectRow(p, v) {
  const isOpen = open.has(p.id);
  const sessions = isOpen && p.sessions.length ? `<div class="sessions">${p.sessions.map((s) => sessionRow(s, v)).join("")}</div>` : "";
  const color = colorOf(v, p.id);
  return `<div class="prow-wrap${isOpen ? " open" : ""}">
    <button class="prow" data-id="${esc(p.id)}" title="${esc(tokenTitle(p.total, v))}" ${p.sessions.length ? "" : "disabled"}>
      <span class="chev">${ICON.chevron}</span>
      <span class="pname"><i class="dot" style="background:${color}"></i>${esc(p.label)}</span>
      ${bar(p.total.part, color)}
      <span class="val">${esc(mainValue(p.total, v))}</span>
    </button>
    ${sessions}
  </div>`;
}

// What can use a provider's limit without any computer running TKN View
// seeing it: the short list on the row, and the tooltip's full one.
const OUTSIDE = {
  claude: ["Claude apps, cloud sessions, untracked computers", "the Claude apps (claude.ai in a browser, the desktop app's chat, the phone app), Claude Code on the web and other cloud sessions"],
  codex: ["Codex cloud, untracked computers", "Codex on the web and in the ChatGPT apps, Codex cloud tasks and code reviews"],
};

// Heads-ups that a change on the provider's side may be spoiling the numbers.
function noticesHtml(reply) {
  const list = reply?.notices || [];
  if (!list.length) return "";
  return `<section class="group notices" role="status">${list.map((n) => `<p class="notice">${esc(n)}</p>`).join("")}</section>`;
}

function unattributedRow(v, provider) {
  const u = v.limit?.unattributed || 0;
  if (v.measure !== "percent") return "";
  const [short, apps] = OUTSIDE[provider] || ["apps, cloud, untracked computers", "the provider's own apps and cloud"];
  const why = `Use of this limit that none of your computers running TKN View saw: ${apps}, a computer that doesn't send its stats, or use from before TKN View began keeping readings. After a break with no reading, it can also hold part of your own replies' use, when there isn't yet enough to estimate it from.`;
  const est = v.limit.estimated || 0;
  const note = est >= 0.05
    ? `<div class="xnote muted" title="After a break, no reading was taken just before your replies. They get what that much use usually moves this limit, learned from your recent readings; the rest stays outside.">${esc(shareText(est))} of the projects' share is estimated (replies after a break)</div>`
    : "";
  if (u < 0.05) return note;
  return `<div class="xrow unattributed" title="${esc(why)}">
    <span class="pname"><i class="dot hatch"></i>${UNSEEN} <span class="muted">(${esc(short)})</span></span>
    <span class="sbar"><i class="hatch" style="width:${Math.min(100, (u / v.limit.used) * 100).toFixed(1)}%"></i></span>
    <span class="val">${esc(shareText(u))}</span>
  </div>${note}`;
}

function splitRows(rows, v) {
  return rows
    .map((r) => `<div class="xrow" title="${esc(tokenTitle(r.total, v))}">
      <span class="pname">${esc(r.name)}${r.me ? ` <span class="muted">(this computer)</span>` : ""}</span>
      ${bar(r.total.part)}
      <span class="val">${esc(mainValue(r.total, v))}</span>
    </div>`)
    .join("");
}

/** The used part of the limit as one bar: projects, then Unattributed, then what's left. */
function limitBar(v) {
  // After a free reset a window can use more than one limit's worth: the
  // bar is then all of what it used.
  const whole = Math.max(100, v.limit.used);
  const w = (x) => `${((x / whole) * 100).toFixed(2)}%`;
  const segs = v.projects
    .filter((p) => (p.total.share || 0) > 0)
    .map((p) => `<i style="width:${w(p.total.share)};background:${colorOf(v, p.id)}" title="${esc(`${p.label}: ${shareText(p.total.share)}`)}"></i>`);
  if (v.limit.unattributed > 0) segs.push(`<i class="hatch" style="width:${w(v.limit.unattributed)}" title="${UNSEEN}: ${esc(shareText(v.limit.unattributed))}"></i>`);
  return `<div class="limitbar" role="img" aria-label="${Math.round(v.limit.used)}% of the limit used">${segs.join("")}</div>`;
}

const isWindow = () => range === "session" || range === "week";

/** % · $ · T: what the numbers are in. A choice this range can't show is off. */
function measureSwitch(v) {
  const b = (id, text, ok, why) =>
    `<button data-measure="${id}" class="${v.measure === id ? "on" : ""}" ${ok ? "" : "disabled"} title="${esc(ok ? why[0] : why[1])}">${text}</button>`;
  return `<div class="measure" role="group" aria-label="Show numbers in">
    ${b("percent", "%", v.can_percent, ["Share of the limit", "No readings of the limit in this period"])}
    ${b("cost", "$", v.can_cost, ["Estimated cost at list price", "Nothing here has a price"])}
    ${b("tokens", "T", true, ["Tokens", ""])}
  </div>`;
}

// "Free reset used, Mon 22 Dec 10:40: the 5-hour and weekly limits started over".
function limitMarkText(m) {
  if (m.kind !== "reset") return `Limit raised, ${timeText(m.at, true)}: usage started over`;
  const which = m.five_hour && m.weekly ? "the 5-hour and weekly limits" : m.five_hour ? "the 5-hour limit" : "the weekly limit";
  return `Free reset used, ${timeText(m.at, true)}: ${which} started over`
    + (m.guessed ? " (seen from the usage alone: the count of free resets wasn't read then)" : "");
}

function summary(v, tool) {
  const which = v.limit?.window === "session" ? "5-hour" : "weekly";
  const sub = [
    v.measure !== "percent" && v.limit
      ? v.limit.used >= 100 && !isWindow() ? `${(v.limit.used / 100).toFixed(1)} weekly limits' worth` : `${shareText(v.limit.used)} of the ${which} limit`
      : null,
    v.measure !== "cost" && v.total.cost > 0 ? `≈ ${dollars(v.total.cost)} at list price` : null,
    v.measure !== "tokens" ? `${tokensText(v.total.total_tokens)} tokens` : null,
    `${v.total.replies} ${v.total.replies === 1 ? "reply" : "replies"}`,
    `${v.projects.length} ${v.projects.length === 1 ? "project" : "projects"}`,
    v.plan ? `plan: ${v.plan}` : null,
  ].filter(Boolean).join(" · ");
  let big;
  if (v.measure === "percent" && isWindow()) {
    big = `<div class="big"><span class="num">${Math.round(v.limit.used)}%</span><span class="unit">of the ${which} limit used</span></div>${limitBar(v)}`;
  } else if (v.measure === "percent") {
    // Several windows can add up to more than one limit's worth.
    const used = v.limit.used;
    big = used >= 100
      ? `<div class="big"><span class="num">${(used / 100).toFixed(1)}</span><span class="unit">weekly limits' worth used</span></div>`
      : `<div class="big"><span class="num">${esc(shareText(used))}</span><span class="unit">of a weekly limit used</span></div>`;
  } else if (v.measure === "cost") {
    big = `<div class="big"><span class="num">≈ ${esc(dollars(v.total.cost))}</span><span class="unit">at list price</span></div>`;
  } else {
    big = `<div class="big"><span class="num">${esc(tokensText(v.total.total_tokens))}</span><span class="unit">tokens</span></div>`;
  }
  const noReadings = isWindow() && !v.approximate && !v.limit
    ? `<p class="hint">No reading of this window's limit yet, so each project's share isn't known; ${v.can_cost ? "cost" : "tokens"} instead.</p>`
    : "";
  // Before the first reading of the limit, use can only be Unattributed: say
  // when the history begins (to the minute inside a window).
  const begun = v.limit && (v.limit.history_from || v.limit.since);
  const partly = v.measure === "percent" && begun && new Date(begun) > new Date(v.from)
    ? `<p class="hint history-from">Limit history starts ${esc(isWindow() ? whenText(begun) : dateText(begun, true))}: ${isWindow()
      ? "use before that has no share, so it shows as Unattributed."
      : "days before have no share."}</p>`
    : "";
  // A free reset used in the range: shares after it count from there.
  const resets = (v.marks || []).filter((m) => m.kind === "reset");
  const resetNote = resets.length
    ? `<p class="hint resets-used">${resets.map((m) => esc(limitMarkText(m))).join(". ")}.</p>`
    : "";
  // Days merged (older than 5 weeks) by 0.1.8 or earlier don't say which
  // window their share belongs to: it's left out of this one's projects.
  const daysNote = v.days_unsplit && v.measure === "percent"
    ? `<p class="hint days-unsplit">Some of this window's days were merged into whole days before TKN View kept each window's part, so their use isn't split among its projects.</p>`
    : "";
  // Days older than 5 weeks keep no times: a window holding part of one
  // counts all of it in replies, tokens and cost (shown in every measure;
  // its percent is its own part).
  const wholeNote = v.whole_days
    ? `<p class="hint whole-days">Older than 5 weeks, only whole days are kept: this window's replies, tokens and cost include all of the days it starts or ends in.</p>`
    : "";
  const nav = isWindow() && (v.prev || v.next)
    ? `<button class="wnav" id="prev" ${v.prev ? "" : "disabled"} title="The window before" aria-label="The window before">${ICON.left}</button>`
    : "";
  const navNext = isWindow() && (v.prev || v.next)
    ? `<button class="wnav" id="next" ${v.next ? "" : "disabled"} title="The window after" aria-label="The window after">${ICON.chevron}</button>`
    : "";
  return `<section class="group summary" title="${esc(tokenTitle(v.total, v))}">
    ${measureSwitch(v)}
    ${big}
    <div class="sub">${esc(sub)}</div>
    <div class="period-row">${nav}<p class="hint period">${esc(periodText(v))}</p>${navNext}</div>
    ${noReadings}${partly}${resetNote}${daysNote}${wholeNote}
  </section>`;
}

// ------------------------------------------------------------------ chart

const UNIT_TITLE = { quarter: "By 15 minutes", hour: "By hour", day: "By day", week: "By week" };

function bucketLabel(iso, unit, long) {
  const d = new Date(iso);
  if (unit === "quarter" || unit === "hour") return d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
  if (unit === "week") return `Week of ${dateText(iso)}`;
  return long ? d.toLocaleDateString([], { weekday: "short", day: "numeric", month: "short" }) : dateText(iso);
}

function amountText(x, v) {
  if (v.measure === "percent") return x > 0 && x < 10 ? `${x.toFixed(1)}%` : `${Math.round(x)}%`;
  return v.measure === "cost" ? dollars(x) : `${tokensText(x)} tokens`;
}

const UNATTRIBUTED = "~unattributed";
/** The label of use no computer running TKN View saw ("~unattributed" in the data). */
const UNSEEN = "Outside TKN View";
const keyFill = (c, k) => (c.keys[k] === UNATTRIBUTED ? "url(#hatch)" : c.keys[k] ? COLORS[k] : OTHER);
const keyName = (v, id) => (id === UNATTRIBUTED ? UNSEEN : id ? v.projects.find((p) => p.id === id)?.label || id : "Other projects");

/** Stacked bars over time: the top projects in their colours, the rest grey. */
function chartSvg(v) {
  const c = v.chart;
  const W = 412, H = 120, TOP = 14, BASE = H - 18;
  const max = Math.max(...c.buckets.map((b) => b.total));
  const n = c.buckets.length;
  const slot = W / n;
  const gap = n > 60 ? 1 : 2;
  const bw = Math.max(1, Math.min(slot - gap, 22)); // thin marks, even with few days
  const y = (x) => ((BASE - TOP) * x) / max;
  const bars = c.buckets.map((b, i) => {
    const x = i * slot + (slot - bw) / 2;
    let top = BASE;
    const segs = [];
    const filled = b.parts.map((p, k) => [p, k]).filter(([p]) => p > 0);
    filled.forEach(([p, k], j) => {
      const h = y(p);
      const last = j === filled.length - 1;
      const sh = Math.max(0.5, h - (last ? 0 : Math.min(2, h / 2))); // 2px card-colour gap between segments
      const yy = top - sh;
      const r = last ? Math.min(3, bw / 2, sh) : 0;
      const d = r
        ? `M${x},${top}V${yy + r}Q${x},${yy} ${x + r},${yy}H${x + bw - r}Q${x + bw},${yy} ${x + bw},${yy + r}V${top}Z`
        : `M${x},${top}V${yy}H${x + bw}V${top}Z`;
      segs.push(`<path d="${d}" fill="${keyFill(c, k)}"/>`);
      top -= h;
    });
    // The whole column is the hover target, not just the bar.
    return `<g class="col" data-i="${i}">${segs.join("")}<rect class="hit" x="${i * slot}" y="0" width="${slot}" height="${BASE}" fill="transparent"/></g>`;
  });
  const label = (i, anchor) => `<text x="${anchor === "end" ? W : anchor === "middle" ? (i + 0.5) * slot : 0}" y="${H - 4}" text-anchor="${anchor}">${esc(bucketLabel(c.buckets[i].start, c.unit))}</text>`;
  const xs = n > 2 ? [label(0, "start"), label(Math.floor(n / 2), "middle"), label(n - 1, "end")] : [label(0, "start")];
  // Plan changes: a dashed line where the account moved to another plan
  // (a percent is of a different limit after it).
  const t0 = new Date(c.buckets[0].start).getTime();
  const step = n > 1 ? new Date(c.buckets[1].start).getTime() - t0 : new Date(v.to).getTime() - t0;
  const marks = (v.plans || []).map((m) => {
    const x = Math.max(1, Math.min(W - 1, ((new Date(m.at).getTime() - t0) / (step * n)) * W));
    const what = `Plan: ${m.before ? `${m.before} → ` : ""}${m.plan}, ${timeText(m.at, true)}`;
    return `<g class="planmark"><title>${esc(what)}</title><line x1="${x}" x2="${x}" y1="${TOP - 2}" y2="${BASE}"/><text x="${x + 3}" y="${TOP + 9}">${esc(m.plan)}</text></g>`;
  });
  // A free reset used or the limit raised: usage started over there.
  for (const m of v.marks || []) {
    const x = Math.max(1, Math.min(W - 1, ((new Date(m.at).getTime() - t0) / (step * n)) * W));
    marks.push(`<g class="limitmark ${m.kind === "reset" ? "reset" : "raised"}"><title>${esc(limitMarkText(m))}</title><line x1="${x}" x2="${x}" y1="${TOP - 2}" y2="${BASE}"/><text x="${x + 3}" y="${TOP + 20}">${m.kind === "reset" ? "reset" : "raised"}</text></g>`);
  }
  return `<svg class="chart" viewBox="0 0 ${W} ${H}" width="${W}" height="${H}" role="img" aria-label="${esc(UNIT_TITLE[c.unit])}">
    <defs><pattern id="hatch" width="5" height="5" patternUnits="userSpaceOnUse" patternTransform="rotate(45)"><rect width="5" height="5" fill="#4a4f59"/><rect width="2" height="5" fill="#8b919c"/></pattern></defs>
    <line class="grid" x1="0" x2="${W}" y1="${TOP}" y2="${TOP}"/>
    <text class="ymax" x="0" y="${TOP - 4}">${esc(amountText(max, v))}</text>
    <line class="base" x1="0" x2="${W}" y1="${BASE + 0.5}" y2="${BASE + 0.5}"/>
    ${bars.join("")}
    ${marks.join("")}
    ${xs.join("")}
  </svg>`;
}

function chartSection(v) {
  const c = v.chart;
  if (!c.buckets.some((b) => b.total > 0)) return "";
  const dot = (k) => (c.keys[k] === UNATTRIBUTED ? `<i class="dot hatch"></i>` : `<i class="dot" style="background:${keyFill(c, k)}"></i>`);
  const legend = c.keys.length > 1
    ? `<div class="legend">${c.keys.map((id, k) => `<span>${dot(k)}${esc(keyName(v, id))}</span>`).join("")}</div>`
    : "";
  const unit = { percent: `% of the ${v.limit?.window === "session" ? "5-hour" : "weekly"} limit`, cost: "estimated cost", tokens: "tokens" }[v.measure];
  return `<section class="group chart-group">
    <h2>${esc(UNIT_TITLE[c.unit])} <span class="muted">· ${esc(unit)}</span></h2>
    <div class="chart-wrap">${chartSvg(v)}<div class="tip" id="tip" hidden></div></div>
    ${legend}
  </section>`;
}

function showTip(i) {
  const v = reply.view;
  const c = v.chart;
  const b = c.buckets[i];
  const tip = document.getElementById("tip");
  if (!b || !tip) return;
  const rows = b.parts
    .map((p, k) => [p, k])
    .filter(([p]) => p > 0)
    .sort((a, z) => z[0] - a[0])
    .map(([p, k]) => `<div class="tr">${c.keys[k] === UNATTRIBUTED ? `<i class="dot hatch"></i>` : `<i class="dot" style="background:${keyFill(c, k)}"></i>`}<span>${esc(keyName(v, c.keys[k]))}</span><b>${esc(amountText(p, v))}</b></div>`)
    .join("");
  tip.innerHTML = `<div class="th">${esc(bucketLabel(b.start, c.unit, true))}</div><div class="tt">${b.total > 0 ? esc(amountText(b.total, v)) : "Nothing"}</div>${rows}`;
  tip.hidden = false;
  const wrap = tip.parentElement.getBoundingClientRect();
  const col = document.querySelector(`.col[data-i="${i}"] .hit`).getBoundingClientRect();
  const left = Math.min(Math.max(0, col.left - wrap.left + col.width / 2 - tip.offsetWidth / 2), wrap.width - tip.offsetWidth);
  tip.style.left = `${left}px`;
  document.querySelectorAll(".col.on").forEach((e) => e.classList.remove("on"));
  document.querySelector(`.col[data-i="${i}"]`).classList.add("on");
}

function hideTip() {
  const tip = document.getElementById("tip");
  if (tip) tip.hidden = true;
  document.querySelectorAll(".col.on").forEach((e) => e.classList.remove("on"));
}

// ------------------------------------------------------------------ page

function tabsHtml() {
  const longer = longRange() ? rangeName(range).replace("…", "") : "Longer";
  const menu = menuOpen
    ? `<div class="menu" role="menu">${LONGER.map((r) => `<button role="menuitem" class="${r.id === range ? "on" : ""}" data-range="${r.id}">${r.short}</button>`).join("")}</div>`
    : "";
  const customRow = range === "custom"
    ? `<form class="custom" id="custom-form">
        <label>From <input type="date" id="from" value="${esc(custom.from)}" required></label>
        <label>To <input type="date" id="to" value="${esc(custom.to)}" required></label>
        <button type="submit">Show</button>
      </form>`
    : "";
  return `<div class="seg" role="tablist">
      ${SHORT.map((r) => `<button class="${r.id === range ? "on" : ""}" data-range="${r.id}">${r.short}</button>`).join("")}
      <button class="more${longRange() ? " on" : ""}" id="more" aria-haspopup="menu" aria-expanded="${menuOpen}">${esc(longer)} ${ICON.down}</button>
      ${menu}
    </div>${customRow}`;
}

function render() {
  const body = document.getElementById("body");
  const banner = document.getElementById("error");
  banner.hidden = !reply?.problem;
  banner.textContent = reply?.problem || "";
  const acct = reply?.account;
  document.getElementById("panel").dataset.provider = acct?.provider || "";
  titleBar(acct);
  if (screen === "export" && acct) return renderExport();
  if (!acct) {
    body.innerHTML = `<section class="group"><p class="hint">Click an account's card to see where its usage went.</p></section>`;
    return fit();
  }
  const tabs = tabsHtml();
  const tool = TOOL[acct.provider] || acct.provider;
  const v = reply.view;
  if (!reply.scanned_at) {
    body.innerHTML = `${tabs}<section class="group"><p class="hint reading">Reading your ${esc(tool)} logs for the first time… This can take a moment.</p></section>`;
    return fit();
  }
  if (!v) {
    body.innerHTML = `${tabs}${range === "custom" ? `<section class="group"><p class="hint">Choose the first and last day, then Show.</p></section>` : ""}`;
    return fit();
  }
  const unmatched = v.unmatched
    ? `<p class="hint">${v.unmatched} ${v.unmatched === 1 ? "reply" : "replies"} on this computer from ${tool} sessions not yet matched to an account aren't counted here.</p>`
    : "";
  if (!v.total.replies && !v.limit) {
    body.innerHTML = `${tabs}<section class="group"><p class="hint">No ${esc(tool)} activity for this account in this period.</p>${unmatched}</section>`;
    return fit();
  }
  const old = Date.now() - new Date(v.from).getTime() > 35 * 86400e3
    ? " Activity older than 35 days is kept by day (UTC), with its sessions but not their times."
    : "";
  body.innerHTML = `
    ${tabs}
    ${noticesHtml(reply)}
    ${summary(v, tool)}
    ${chartSection(v)}
    <section class="group">
      <h2>Projects</h2>
      <div class="plist">${v.projects.map((p) => projectRow(p, v)).join("")}${unattributedRow(v, acct.provider)}</div>
    </section>
    <section class="group">
      <div class="h2tabs">${SPLITS.map((s) => `<button class="${s.id === split ? "on" : ""}" data-split="${s.id}">${s.short}</button>`).join("")}</div>
      <div class="xlist">${splitRows(v[split] || [], v)}</div>
    </section>
    ${reply.sync_note ? `<p class="hint sync-note">Other computers: ${esc(reply.sync_note)}</p>` : ""}
    <p class="hint stats-foot">From ${esc(tool)}'s logs on ${v.computers.length > 1 ? "your computers" : "this computer"}.${v.measure === "percent" ? " A share is the rise in the limit between two readings, split over the replies made between them." : ""}${v.measure === "cost" ? " Cost is an estimate at API list prices; your subscription doesn't bill per token." : ""}${v.plans?.length ? " After a plan change, a percent is of a different limit." : ""}${old}${reply.sample ? " Sample numbers." : ""}</p>
    ${unmatched}`;
  fit();
}

// The title: TKN View | Stats | the account, which switches to another one
// when there are others.
function titleBar(acct) {
  const others = (reply?.accounts || []).length > 1;
  const name = acct ? `${LOGOS[acct.provider] || ""}<span>${esc(acct.label)}</span>` : "";
  let who = "";
  if (acct && screen === "export") {
    who = "";
  } else if (acct && others) {
    const menu = switchOpen
      ? `<div class="menu acct-menu" role="menu">${reply.accounts
          .map((a) => `<button role="menuitemradio" aria-checked="${a.id === acct.id}" class="${a.id === acct.id ? "on" : ""}" data-account="${esc(a.id)}">${LOGOS[a.provider] || ""}<span>${esc(a.label)}</span></button>`)
          .join("")}</div>`
      : "";
    who = `<span class="who-wrap"><button class="who-title switch" id="switch" title="Switch account" aria-haspopup="menu" aria-expanded="${switchOpen}">${name}${ICON.down}</button>${menu}</span>`;
  } else if (acct) {
    who = `<span class="who-title">${name}</span>`;
  }
  const title = document.getElementById("title");
  title.innerHTML = screen === "export" && acct
    ? `<button class="icon back" id="back" title="Back to Stats">${ICON.left}</button><span>Export report</span>`
    : `${TKN_LOGO}<span class="sep">Stats</span>${who}`;
  const exp = document.getElementById("export");
  exp.hidden = !acct || screen === "export";
}

// ------------------------------------------------------------ export a report
// One account or several, any dates, PDF / Excel / CSV, and what goes in
// (user 2026-12-19). The app makes the file (`export_report`).

const PERIODS = [
  { id: "week", short: "This week" },
  { id: "lastweek", short: "Last week" },
  { id: "30d", short: "Last 30 days" },
  { id: "month", short: "This month" },
  { id: "lastmonth", short: "Last month" },
];
const FORMATS = [
  { id: "pdf", short: "PDF", sub: "to read or send" },
  { id: "xlsx", short: "Excel", sub: "one sheet a part" },
  { id: "csv", short: "CSV", sub: "one table" },
];
const ALL_PARTS = { summary: true, weeks: true, days: true, projects: true, sessions: true, models: true, efforts: true, computers: true };
const PRESETS = {
  everything: { parts: ALL_PARTS, numbers: { percent: true, cost: true, tokens: true }, no_titles: false },
  work: {
    parts: { summary: true, weeks: true, days: false, projects: true, sessions: false, models: false, efforts: false, computers: false },
    numbers: { percent: true, cost: true, tokens: false },
    no_titles: true,
  },
};
const PART_NAMES = [
  ["summary", "Summary"],
  ["weeks", "Limits, week by week", "when it ran out, what was used past it"],
  ["days", "By day"],
  ["projects", "Projects"],
];
const SPLIT_NAMES = [["models", "Models"], ["efforts", "Effort"], ["computers", "Computers"]];
const NUMBER_NAMES = [["percent", "% of the limit"], ["cost", "List price"], ["tokens", "Tokens"]];

function defaultExport() {
  return { period: "month", from: "", to: "", format: "pdf", preset: "everything", ...JSON.parse(JSON.stringify(PRESETS.everything)), hide_names: false };
}
let exp = { ...defaultExport(), ...(JSON.parse(localStorage.getItem("stats-export") || "null") || {}) };
// Per visit: the accounts (the one shown), the projects chosen (all).
let expAccounts = [];
let expProjects = null;
let choosing = false;
let outline = null;
let expState = {};

function saveExport() {
  localStorage.setItem("stats-export", JSON.stringify(exp));
}

function ymd(d) {
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`;
}

// The local dates of a period, both included.
function periodDates(id) {
  const t = new Date();
  t.setHours(12, 0, 0, 0);
  const add = (d, n) => {
    const x = new Date(d);
    x.setDate(x.getDate() + n);
    return x;
  };
  const monday = add(t, -((t.getDay() + 6) % 7));
  switch (id) {
    case "week":
      return [ymd(monday), ymd(t)];
    case "lastweek":
      return [ymd(add(monday, -7)), ymd(add(monday, -1))];
    case "30d":
      return [ymd(add(t, -29)), ymd(t)];
    case "lastmonth":
      return [ymd(new Date(t.getFullYear(), t.getMonth() - 1, 1)), ymd(new Date(t.getFullYear(), t.getMonth(), 0))];
    default:
      return [ymd(new Date(t.getFullYear(), t.getMonth(), 1)), ymd(t)];
  }
}

function openExport() {
  screen = "export";
  switchOpen = false;
  menuOpen = false;
  expAccounts = reply?.account ? [reply.account.id] : [];
  expProjects = null;
  choosing = false;
  expState = {};
  if (exp.period !== "custom" || !exp.from || !exp.to) [exp.from, exp.to] = periodDates(exp.period === "custom" ? "month" : exp.period);
  loadOutline();
  render();
}

let outlineAsked = 0;
async function loadOutline() {
  const me = ++outlineAsked;
  if (!expAccounts.length || !exp.from || !exp.to || exp.to < exp.from) {
    outline = null;
    return renderExport();
  }
  try {
    const o = await call("report_outline", { accounts: expAccounts, from: exp.from, to: exp.to });
    if (me !== outlineAsked) return;
    outline = o;
    // Chosen projects that aren't in these dates any more drop out.
    if (expProjects) {
      const ids = new Set(o.projects.map((p) => p.id));
      expProjects = expProjects.filter((id) => ids.has(id));
      if (!expProjects.length) expProjects = null;
    }
  } catch (e) {
    if (me !== outlineAsked) return;
    outline = { error: String(e) };
  }
  renderExport();
}

function exportRequest() {
  return {
    accounts: expAccounts,
    from: exp.from,
    to: exp.to,
    format: exp.format,
    parts: exp.parts,
    numbers: exp.numbers,
    projects: expProjects,
    hide_names: exp.hide_names,
    no_titles: exp.no_titles,
  };
}

// Why Export can't run yet (or "").
function exportBlocked() {
  if (!expAccounts.length) return "Choose at least one account.";
  if (!exp.from || !exp.to) return "Choose the first and last day.";
  if (exp.to < exp.from) return "The last day is before the first.";
  if (!Object.values(exp.numbers).some(Boolean)) return "Choose at least one kind of number.";
  if (exp.format !== "csv" && !Object.entries(exp.parts).some(([k, v]) => v && k !== "sessions")) return "Choose at least one part to put in.";
  return "";
}

function check(attr, key, on, label, extra = "", disabled = false) {
  return `<label class="check"><input type="checkbox" ${attr}="${esc(key)}" ${on ? "checked" : ""} ${disabled ? "disabled" : ""} /><span class="box"></span>${label}${extra}</label>`;
}

function outlineHint() {
  if (!outline) return "";
  if (outline.error) return `<p class="hint warn">${esc(outline.error)}</p>`;
  const w = outline.weeks;
  const weeks = w ? `${w} weekly ${w === 1 ? "window" : "windows"}.` : "No readings of the weekly limit in these dates.";
  const before = outline.before ? " The first began before the first day: it's shown in full, marked." : "";
  const none = outline.replies ? "" : " No replies in these dates.";
  return `<p class="hint" id="exp-outline">${esc(weeks + before + none)}</p>`;
}

function projectsRow() {
  const list = outline?.projects || [];
  if (!list.length) return "";
  const chosen = expProjects ? expProjects.length : list.length;
  const head = `<div class="proj-row"><span>Projects: ${expProjects ? `${chosen} of ${list.length}` : `all ${list.length}`}</span>
    ${expProjects ? `<button class="link" id="exp-all">All</button>` : ""}
    <button class="link" id="exp-choose" aria-expanded="${choosing}">${choosing ? "Done" : "Choose…"}</button></div>`;
  if (!choosing) return head;
  const on = (id) => !expProjects || expProjects.includes(id);
  return `${head}<div class="proj-list">${list
    .map((p) => check("data-exp-project", p.id, on(p.id), esc(p.label), p.account ? ` <span class="muted">· ${esc(p.account)}</span>` : ""))
    .join("")}</div>`;
}

function statusLine() {
  if (expState.busy) return `<p class="hint reading" id="exp-status">Making the report…</p>`;
  if (expState.error) return `<p class="error" id="exp-status">${esc(expState.error)}</p>`;
  if (expState.done?.print_window) return `<p class="hint" id="exp-status">In the print window, choose Save as PDF.</p>`;
  if (expState.done) return `<p class="hint ok" id="exp-status">Saved “${esc(expState.done.name)}”. <button class="link" id="exp-show">Show in folder</button></p>`;
  return `<p class="hint" id="exp-status">You pick where it's saved. Nothing is sent anywhere.</p>`;
}

function renderExport() {
  if (screen !== "export") return;
  const body = document.getElementById("body");
  const accounts = reply?.accounts || [];
  const csv = exp.format === "csv";
  const blocked = exportBlocked();
  body.innerHTML = `
    <section class="group" id="exp-accounts">
      <h2>Accounts</h2>
      ${accounts.map((a) => check("data-exp-account", a.id, expAccounts.includes(a.id), `<span class="acc-logo">${LOGOS[a.provider] || ""}</span>${esc(a.label)}`)).join("")}
    </section>
    <section class="group" id="exp-period">
      <h2>Period</h2>
      <div class="pills">${PERIODS.map((p) => `<button class="${exp.period === p.id ? "on" : ""}" data-period="${p.id}">${p.short}</button>`).join("")}</div>
      <div class="dates"><label>From <input type="date" id="exp-from" value="${esc(exp.from)}" /></label><label>to <input type="date" id="exp-to" value="${esc(exp.to)}" /></label></div>
      ${outlineHint()}
    </section>
    <section class="group">
      <h2>Format</h2>
      <div class="fmt" role="radiogroup">${FORMATS.map((f) => `<button role="radio" aria-checked="${exp.format === f.id}" class="${exp.format === f.id ? "on" : ""}" data-format="${f.id}">${f.short}<small>${f.sub}</small></button>`).join("")}</div>
    </section>
    <section class="group" id="exp-parts">
      <h2>What goes in</h2>
      <div class="presets">${[["everything", "Everything"], ["work", "Short, for work"], ["custom", "Custom"]]
        .map(([id, name]) => `<button class="${exp.preset === id ? "on" : ""}" data-preset="${id}" ${csv ? "disabled" : ""}>${name}</button>`)
        .join("")}</div>
      ${PART_NAMES.map(([k, name, sub]) => check("data-exp-part", k, exp.parts[k], name, sub ? ` <span class="muted">· ${sub}</span>` : "", csv)).join("")}
      <div class="sub-checks">${check("data-exp-part", "sessions", exp.parts.sessions, "with their sessions", "", csv || !exp.parts.projects)}</div>
      <div class="row3">${SPLIT_NAMES.map(([k, name]) => check("data-exp-part", k, exp.parts[k], name, "", csv)).join("")}</div>
      ${csv ? `<p class="hint">A CSV is one table: a row per day, project, model, effort and computer.</p>` : ""}
      <div class="sect">Numbers</div>
      <div class="row3">${NUMBER_NAMES.map(([k, name]) => check("data-exp-number", k, exp.numbers[k], name)).join("")}</div>
    </section>
    <section class="group" id="exp-privacy">
      <h2>Privacy</h2>
      ${projectsRow()}
      ${check("data-exp-flag", "hide_names", exp.hide_names, "Hide project names", ` <span class="muted">(Project A, B…)</span>`)}
      ${check("data-exp-flag", "no_titles", exp.no_titles, "Leave out session titles")}
    </section>
    <div class="go">
      <button class="primary" id="do-export" ${blocked || expState.busy ? "disabled" : ""}>Export…</button>
      ${blocked ? `<p class="hint warn" id="exp-status">${esc(blocked)}</p>` : statusLine()}
    </div>`;
  fit();
}

async function doExport() {
  if (exportBlocked() || expState.busy) return;
  expState = { busy: true };
  renderExport();
  try {
    const r = await call("export_report", { request: exportRequest() });
    expState = r ? { done: r } : {};
  } catch (e) {
    expState = { error: String(e) };
  }
  renderExport();
}

// A change on the export screen (a click or a box ticked).
function exportClick(e) {
  const t = e.target;
  if (t.closest("#do-export")) return doExport();
  if (t.closest("#exp-show")) return call("show_export").catch((err) => ((expState = { error: String(err) }), renderExport()));
  const per = t.closest("[data-period]");
  if (per) {
    exp.period = per.dataset.period;
    [exp.from, exp.to] = periodDates(exp.period);
    saveExport();
    expState = {};
    return loadOutline();
  }
  const f = t.closest("[data-format]");
  if (f) {
    exp.format = f.dataset.format;
    saveExport();
    expState = {};
    return renderExport();
  }
  const pre = t.closest("[data-preset]");
  if (pre && !pre.disabled) {
    exp.preset = pre.dataset.preset;
    if (PRESETS[exp.preset]) Object.assign(exp, JSON.parse(JSON.stringify(PRESETS[exp.preset])));
    saveExport();
    return renderExport();
  }
  if (t.closest("#exp-choose")) {
    choosing = !choosing;
    return renderExport();
  }
  if (t.closest("#exp-all")) {
    expProjects = null;
    return renderExport();
  }
}

function exportChange(e) {
  const t = e.target;
  if (t.id === "exp-from" || t.id === "exp-to") {
    exp[t.id === "exp-from" ? "from" : "to"] = t.value;
    exp.period = "custom";
    saveExport();
    expState = {};
    return loadOutline();
  }
  if (t.dataset.expAccount) {
    const id = t.dataset.expAccount;
    expAccounts = t.checked ? [...new Set([...expAccounts, id])] : expAccounts.filter((x) => x !== id);
    // (In the cards' order.)
    expAccounts = (reply?.accounts || []).map((a) => a.id).filter((x) => expAccounts.includes(x));
    expProjects = null;
    return loadOutline();
  }
  if (t.dataset.expPart) {
    exp.parts = { ...exp.parts, [t.dataset.expPart]: t.checked };
    exp.preset = "custom";
  } else if (t.dataset.expNumber) {
    exp.numbers = { ...exp.numbers, [t.dataset.expNumber]: t.checked };
    exp.preset = "custom";
  } else if (t.dataset.expFlag) {
    exp[t.dataset.expFlag] = t.checked;
    if (t.dataset.expFlag === "no_titles") exp.preset = "custom";
  } else if (t.dataset.expProject) {
    const all = (outline?.projects || []).map((p) => p.id);
    const now = new Set(expProjects || all);
    t.checked ? now.add(t.dataset.expProject) : now.delete(t.dataset.expProject);
    expProjects = now.size === all.length ? null : all.filter((id) => now.has(id));
  } else {
    return;
  }
  saveExport();
  expState = {};
  renderExport();
}

// Give the native window its one size (shorter on a small screen), then
// show it (first time only).
function windowHeight() {
  const room = (window.screen && window.screen.availHeight) || HEIGHT;
  return Math.max(360, Math.min(HEIGHT, room - 40));
}
function fit() {
  if (!T) return;
  const win = T.window.getCurrentWindow();
  if (!shown) win.setSize(new T.dpi.LogicalSize(WIDTH, windowHeight())).catch(() => {});
  if (!shown) {
    shown = true;
    win.show().then(() => win.setFocus()).catch(() => {});
  }
}

// Only the newest request draws (a slow older one never overwrites it).
let asked = 0;
async function load() {
  const me = ++asked;
  if (range === "custom" && !(custom.from && custom.to)) {
    // Nothing to ask yet: the dates come first.
    reply = { ...(reply || {}), view: null, problem: null };
    if (!reply.account) {
      try {
        const r = await call("get_stats", { range: "week" });
        if (me !== asked) return;
        reply = { ...r, view: null };
      } catch {}
    }
    return render();
  }
  try {
    const args = range === "custom" ? { range, from: custom.from, to: custom.to, measure } : isWindow() ? { range, back, measure } : { range, measure };
    const r = await call("get_stats", args);
    if (me !== asked) return;
    reply = r;
  } catch (e) {
    if (me !== asked) return;
    reply = { ...(reply || {}), problem: String(e) };
  }
  render();
}

function choose(id) {
  range = id;
  back = 0;
  menuOpen = false;
  localStorage.setItem("stats-range", range);
  load();
}

function init() {
  document.getElementById("close").innerHTML = ICON.close;
  document.getElementById("export").innerHTML = ICON.export;
  const close = () => (T ? T.window.getCurrentWindow().close() : null);
  document.getElementById("close").addEventListener("click", close);
  document.getElementById("export").addEventListener("click", openExport);
  document.addEventListener("keydown", (e) => {
    if (e.key !== "Escape") return;
    if (menuOpen || switchOpen) {
      menuOpen = false;
      switchOpen = false;
      return render();
    }
    if (screen === "export") {
      screen = "stats";
      return render();
    }
    close();
  });
  document.getElementById("title").addEventListener("click", (e) => {
    if (e.target.closest("#back")) {
      screen = "stats";
      return render();
    }
    const pick = e.target.closest("[data-account]");
    if (pick) {
      switchOpen = false;
      render();
      if (pick.dataset.account === reply?.account?.id) return;
      // The app shows that account and says so (stats-target).
      return call("open_stats", { account: pick.dataset.account }).then(() => (T ? null : load()));
    }
    if (e.target.closest("#switch")) {
      switchOpen = !switchOpen;
      return render();
    }
  });
  document.addEventListener("click", (e) => {
    if (switchOpen && !e.target.closest(".who-wrap")) {
      switchOpen = false;
      render();
    }
  });
  const body = document.getElementById("body");
  body.addEventListener("change", (e) => {
    if (screen === "export") exportChange(e);
  });
  body.addEventListener("click", (e) => {
    if (screen === "export") return exportClick(e);
    if (e.target.closest("#more")) {
      menuOpen = !menuOpen;
      return render();
    }
    const r = e.target.closest("[data-range]");
    if (r) return choose(r.dataset.range);
    if (menuOpen && !e.target.closest(".menu")) {
      menuOpen = false;
      render();
    }
    const m = e.target.closest("[data-measure]");
    if (m && !m.disabled) {
      measure = m.dataset.measure;
      localStorage.setItem("stats-measure", measure);
      return load();
    }
    if (e.target.closest("#prev:not(:disabled)")) {
      back += 1;
      return load();
    }
    if (e.target.closest("#next:not(:disabled)")) {
      back = Math.max(0, back - 1);
      return load();
    }
    const s = e.target.closest("[data-split]");
    if (s) {
      split = s.dataset.split;
      return render();
    }
    const p = e.target.closest(".prow");
    if (p && !p.disabled) {
      const id = p.dataset.id;
      open.has(id) ? open.delete(id) : open.add(id);
      render();
    }
  });
  body.addEventListener("submit", (e) => {
    if (e.target.id !== "custom-form") return;
    e.preventDefault();
    custom = { from: document.getElementById("from").value, to: document.getElementById("to").value };
    localStorage.setItem("stats-custom", JSON.stringify(custom));
    load();
  });
  body.addEventListener("pointerover", (e) => {
    const col = e.target.closest(".col");
    if (col) showTip(Number(col.dataset.i));
  });
  body.addEventListener("pointerleave", hideTip, true);
  body.addEventListener("pointerout", (e) => {
    if (e.target.closest(".col") && !e.relatedTarget?.closest?.(".col")) hideTip();
  });
  if (T) {
    T.event.listen("stats-changed", load);
    T.event.listen("stats-target", () => {
      open.clear();
      back = 0;
      screen = "stats";
      switchOpen = false;
      load();
    });
  } else {
    document.body.classList.add("preview");
  }
  load();
}

// ---------------------------------------------------------------- preview
// Opening stats.html in a browser: sample numbers, no app.

let previewAccount = "a";
const PREVIEW_ACCOUNTS = [
  { id: "a", label: "Work", provider: "claude" },
  { id: "p", label: "Personal", provider: "claude" },
  { id: "c", label: "Codex", provider: "codex" },
];

function previewCall(cmd, args) {
  if (cmd === "open_stats") {
    previewAccount = args.account;
    return null;
  }
  if (cmd === "report_outline") {
    return {
      projects: ["invoice-api", "customer-portal", "home-automation", "dotfiles"].map((label) => ({ id: label, label, account: args.accounts.length > 1 ? "Work" : null })),
      weeks: 3,
      before: true,
      replies: 5410,
    };
  }
  if (cmd === "export_report") return { name: `TKN View report - Work - ${args.request.from} to ${args.request.to}.${args.request.format}`, print_window: false };
  if (cmd !== "get_stats") return null;
  // One developer's "Work" Claude account (Max plan), the same account as
  // the panel's preview: 62% of the week used, 38% of the 5-hour window.
  const now = Date.now();
  const iso = (mins) => new Date(now - mins * 60000).toISOString();
  const range = args.range || "week";
  const measure = args.measure || "percent";
  const windowed = range === "session" || range === "week";
  // Shares are given in the range's own limit: % of the 5-hour window for
  // "session", % of the week otherwise (scaled for longer ranges).
  // About $7.80 of list price, 10M tokens and 34 replies per % of the week;
  // a % of the 5-hour window is about a sixth of that.
  const scale = { session: 1 / 6, week: 1, today: 0.36, "30d": 4.1, "90d": 11.5, "365d": 31, all: 38, custom: 2.2 }[range] || 1;
  const shareOf = (share) => (range === "session" ? share : share * scale);
  const tot = (share, part) => {
    const tokens = Math.round(share * scale * 10.2e6);
    return { replies: Math.max(1, Math.round(share * scale * 34)), cost: share * scale * 7.8, unpriced: 0, part, share: shareOf(share), total_tokens: tokens, tokens: { input: tokens * 0.015, output: tokens * 0.02, cache_write_5m: tokens * 0.06, cache_read: tokens * 0.905 } };
  };
  const projects = [
    { id: "example.com/acme/invoice-api", label: "invoice-api", share: 27, sessions: [
      ["Fix the flaky checkout test", 95, 20, 9],
      ["Add CSV export to reports", 1650, 1490, 11],
      ["Review the payments PR", 2900, 2860, 4],
      [null, 4300, 4280, 3],
    ] },
    { id: "example.com/acme/customer-portal", label: "customer-portal", share: 14, sessions: [
      ["Dark mode for the dashboard", 240, 130, 8],
      ["Speed up the search page", 3050, 2950, 6],
    ] },
    { id: "example.com/me/home-automation", label: "home-automation", share: 8, sessions: [
      ["Porch lights at sunset", 5200, 5130, 5],
      ["Read the boiler's temperature", 1100, 1060, 3],
    ] },
    { id: "example.com/me/dotfiles", label: "dotfiles", share: 4, sessions: [
      ["Tidy the shell prompt", 4400, 4385, 4],
    ] },
  ];
  // The 5-hour window holds only this morning's two sessions.
  const active = range === "session" ? projects.slice(0, 2).map((p) => ({ ...p, share: p === projects[0] ? 20 : 14, sessions: p.sessions.slice(0, 1) })) : projects;
  const projShare = active.reduce((a, p) => a + p.share, 0);
  const days = { session: 0, week: 4, today: 0, "30d": 30, "90d": 90, "365d": 52, all: 60, custom: 10 }[range];
  const unit = { session: "quarter", today: "hour", "365d": "week" }[range] || "day";
  const count = unit === "quarter" ? 13 : unit === "hour" ? 14 : days;
  const step = { quarter: 15, hour: 60, day: 1440, week: 10080 }[unit];
  const inMeasure = (share) => (measure === "cost" ? share * scale * 7.8 : measure === "tokens" ? share * scale * 10.2e6 : shareOf(share));
  // Busy and quiet stretches, by the bucket's own time: nights, lunch and
  // weekends are quiet; the same pattern every time.
  const weight = (i, k, start) => {
    const d = new Date(start);
    const quiet = unit === "day" ? d.getDay() === 0 || d.getDay() === 6 : unit === "hour" ? d.getHours() < 8 || d.getHours() === 12 || d.getHours() > 19 : false;
    const w = [3 + ((i * 7) % 5), 1 + ((i * 3) % 4), (i * 5) % 6 === 2 ? 4 : 0.5, i % 4 === 1 ? 2 : 0][k];
    return quiet ? w * 0.08 : w;
  };
  const starts = Array.from({ length: count }, (_, i) => iso((count - i) * step));
  const sums = active.map((_, k) => starts.map((st, i) => weight(i, k, st)).reduce((a, b) => a + b, 0));
  const buckets = starts.map((start, i) => {
    const parts = active.map((p, k) => (inMeasure(p.share) * weight(i, k, start)) / sums[k]);
    return { start, parts, total: parts.reduce((a, b) => a + b, 0) };
  });
  const tail = (list) => list.map(([name, share]) => ({ name, total: tot(share, share / projShare) }));
  return {
    account: PREVIEW_ACCOUNTS.find((a) => a.id === previewAccount),
    accounts: PREVIEW_ACCOUNTS,
    scanned_at: new Date(now).toISOString(),
    problem: null,
    sample: true,
    view: {
      from: iso(range === "session" ? 190 : days * 1440 || 600),
      to: iso(0),
      approximate: false,
      prev: windowed && (args.back || 0) < 3,
      next: windowed && (args.back || 0) > 0,
      measure,
      can_percent: true,
      can_cost: true,
      unmatched: 3,
      limit: {
        window: range === "session" ? "session" : "weekly",
        used: range === "session" ? 38 : 62 * scale,
        unattributed: range === "session" ? 4 : 9 * scale,
        estimated: range === "session" ? 0 : 3 * scale,
        since: iso(60 * 1440),
      },
      plan: "max",
      plans: days >= 10 ? [{ at: iso(Math.round(days * 0.4) * 1440), plan: "max", before: "pro" }] : [],
      total: tot(projShare, 1),
      projects: active.map((p, k) => ({
        id: p.id,
        label: p.label,
        total: tot(p.share, p.share / projShare),
        sessions: p.sessions.map(([title, start, end, share], j) => ({ id: `s${k}${j}`, title, start: iso(start), end: iso(end), total: tot(share * (p.share / p.sessions.reduce((a, x) => a + x[3], 0)), share / projShare) })),
      })),
      models: tail([["claude-opus-5-5", projShare * 0.78], ["claude-sonnet-5-5", projShare * 0.17], ["claude-haiku-5-5", projShare * 0.05]]),
      efforts: tail([["high", projShare * 0.55], ["xhigh", projShare * 0.25], ["medium", projShare * 0.2]]),
      computers: [
        { name: "This computer", me: true, total: tot(projShare * 0.8, 0.8) },
        { name: "Home PC", total: tot(projShare * 0.2, 0.2) },
      ],
      chart: { unit, keys: active.map((p) => p.id), buckets },
    },
  };
}

init();
