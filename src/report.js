// The exported report as a page (report.html): drawn from the report the
// app made (`report_data`), then the app prints it to the PDF file
// (`report_drawn` says it's ready). Opened in a browser it shows sample
// numbers.

const T = window.__TAURI__;
// The Stats window's project colours (stats.js), checked on white too.
const COLORS = ["#338ced", "#e76624", "#00a888", "#d28e05"];
const OTHER = "#9aa0aa";
const TOOL = { claude: "Claude Code", codex: "Codex" };
const MEASURE_NAME = { percent: "% of the weekly limit", cost: "list price", tokens: "tokens" };

function esc(s) {
  return String(s ?? "").replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]);
}

function tokensText(n) {
  if (n >= 1e9) return `${(n / 1e9).toFixed(n >= 1e10 ? 0 : 2)}B`;
  if (n >= 1e6) return `${(n / 1e6).toFixed(n >= 1e8 ? 0 : 1)}M`;
  if (n >= 1e3) return `${(n / 1e3).toFixed(n >= 1e5 ? 0 : 1)}k`;
  return String(Math.round(n));
}
function dollars(x) {
  if (x >= 100) return `$${Math.round(x).toLocaleString("en-US")}`;
  return `$${x.toFixed(2)}`;
}
function pct(x) {
  if (x == null) return "—";
  return `${x >= 10 || x === 0 ? Math.round(x) : x.toFixed(1)}%`;
}
const count = (n) => Number(n).toLocaleString("en-US");
/** "1 session", "2 sessions". */
const many = (n, one, more = `${one}s`) => `${count(n)} ${n === 1 ? one : more}`;

function day(iso, withYear) {
  return new Date(iso).toLocaleDateString("en-US", { month: "short", day: "numeric", ...(withYear ? { year: "numeric" } : {}) });
}
function when(iso) {
  return new Date(iso).toLocaleString("en-US", { weekday: "short", month: "short", day: "numeric", hour: "numeric", minute: "2-digit" });
}
function clock(iso) {
  return new Date(iso).toLocaleTimeString("en-US", { hour: "numeric", minute: "2-digit" });
}
// "Dec 1 – Dec 18, 2026" from local dates ("2026-12-01").
function datesText(from, to) {
  const d = (s) => new Date(`${s}T12:00:00`);
  const a = d(from), b = d(to);
  const same = a.getFullYear() === b.getFullYear();
  const f = a.toLocaleDateString("en-US", { month: "short", day: "numeric", ...(same ? {} : { year: "numeric" }) });
  const t = b.toLocaleDateString("en-US", { month: "short", day: "numeric", year: "numeric" });
  return from === to ? t : `${f} – ${t}`;
}
function duration(minutes) {
  const d = Math.floor(minutes / 1440), h = Math.floor((minutes % 1440) / 60), m = minutes % 60;
  if (d) return `${d} d ${h} h`;
  if (h) return `${h} h${m ? ` ${m} m` : ""}`;
  return `${m} m`;
}

// The chosen numbers of a total, as table cells (and their headings).
function numberCols(r, a) {
  const cols = [];
  if (r.numbers.percent && a.can_percent) cols.push({ head: "Share", cell: (t) => pct(t.share) });
  if (r.numbers.cost) cols.push({ head: "List price", cell: (t) => (t.cost || !t.unpriced ? dollars(t.cost) : "—") });
  if (r.numbers.tokens) cols.push({ head: "Tokens", cell: (t) => tokensText(t.total_tokens) });
  cols.push({ head: "Replies", cell: (t) => count(t.replies) });
  return cols;
}

const MARK = `<svg viewBox="0 0 32 22" aria-hidden="true"><rect x="1" y="2" width="30" height="7" rx="3.5" fill="#c9ccd3"/><rect x="1" y="2" width="22" height="7" rx="3.5" fill="#2fbf6c"/><rect x="1" y="13" width="30" height="7" rx="3.5" fill="#c9ccd3"/><rect x="1" y="13" width="14" height="7" rx="3.5" fill="#e0a21a"/></svg>`;

function header(r, a) {
  const tool = TOOL[a.provider] || a.provider;
  const plan = a.plan ? ` · ${esc(a.plan[0].toUpperCase() + a.plan.slice(1))}` : "";
  return `<header>
    <div>
      <div class="brand">${MARK}TKN View</div>
      <h1>Usage report</h1>
      <div class="meta">${esc(a.label)} · ${esc(tool)}${plan} · ${esc(datesText(r.from_day, r.to_day))}</div>
    </div>
    <div class="made">Made ${esc(when(r.made_at))}<br/>From ${esc(tool)} on ${a.computers > 1 ? `${a.computers} computers` : "1 computer"}${r.sample ? "<br/>Sample numbers" : ""}</div>
  </header>`;
}

function tiles(r, a) {
  const out = [];
  const ran = a.weeks.filter((w) => w.ran_out);
  const early = ran.filter((w) => w.full_at).map((w) => (new Date(w.resets_at) - new Date(w.full_at)) / 60000);
  const avg = early.length ? Math.round(early.reduce((x, y) => x + y, 0) / early.length) : null;
  if (a.weeks.length) {
    out.push(["Weekly limit", ran.length ? `Ran out ${ran.length}×` : "Never ran out", `in ${a.weeks.length} ${a.weeks.length === 1 ? "week" : "weeks"}${avg != null ? `, ${ran.length > 1 ? "each time " : ""}≈ ${duration(avg)} before the reset` : ""}`]);
  } else {
    out.push(["Weekly limit", "—", "no readings of the limit in these dates"]);
  }
  const extra = a.extra?.spent != null ? `; ${a.provider === "claude" ? "Claude" : "the provider"} says ${dollars(a.extra.spent)} of extra usage this month` : "";
  out.push(["Past the limit", a.past_limit ? `≈ ${dollars(a.past_limit)}` : "$0", `at list price, while a limit was used up${extra}`]);
  if (r.numbers.cost) out.push(["At list price", dollars(a.total.cost), "what this work would cost on the API"]);
  if (r.numbers.tokens) out.push(["Tokens", tokensText(a.total.total_tokens), `${many(a.total.replies, "reply", "replies")} · ${many(a.sessions, "session")}`]);
  else out.push(["Replies", count(a.total.replies), many(a.sessions, "session")]);
  return `<div class="tiles">${out.map(([k, v, s]) => `<div class="tile"><div class="k">${esc(k)}</div><div class="v">${esc(v)}</div><div class="s">${esc(s)}</div></div>`).join("")}</div>`;
}

function weeksTable(r, a) {
  if (!a.weeks.length) return `<h2>Weekly limit, week by week</h2><p class="empty">No readings of the weekly limit in these dates.</p>`;
  const rows = a.weeks.map((w) => {
    const used = Math.min(100, w.used);
    const ran = w.ran_out
      ? w.full_at
        ? `${esc(when(w.full_at))} <span class="tag">${esc(duration(Math.round((new Date(w.resets_at) - new Date(w.full_at)) / 60000)))} early</span>`
        : "yes"
      : "—";
    const notes = [];
    if (w.before) notes.push(`<span class="tag">began before ${esc(day(`${r.from_day}T12:00:00`))}</span>`);
    if (w.current) notes.push(`<span class="tag">so far</span>`);
    if (w.raised_at) notes.push(`<span class="tag raised">Limit raised ${esc(when(w.raised_at))}</span>`);
    for (const r of w.resets_used || []) notes.push(`<span class="tag reset" title="${r.guessed ? "Seen from the usage alone" : ""}">Free reset used ${esc(when(r.at))}${r.guessed ? " (estimated)" : ""}</span>`);
    return `<tr><td>${esc(day(w.start))} – ${esc(day(w.resets_at))}</td><td class="n"><span class="used"><i style="width:${used}%"></i></span>${esc(pct(w.used))}</td><td>${ran}</td><td class="n">${w.past_limit ? esc(dollars(w.past_limit)) : "—"}</td><td>${notes.join(" ")}</td></tr>`;
  });
  const f = a.five_hour;
  const five = f.windows
    ? `5-hour limit: ran out ${many(f.ran_out, "time")} in ${many(f.windows, "window")}${f.at_limit_minutes ? `, ${duration(f.at_limit_minutes)} at the limit in all` : ""}.`
    : "";
  return `<section><h2>Weekly limit, week by week</h2>
    <table><thead><tr><th>Week</th><th class="n">Used</th><th>Ran out</th><th class="n">Past the limit</th><th>Note</th></tr></thead><tbody>${rows.join("")}</tbody></table>
    ${five ? `<div class="line">${esc(five)}</div>` : ""}</section>`;
}

function keyFill(k, i) {
  if (k.kind === "outside") return "url(#hatch)";
  if (k.kind === "other") return OTHER;
  return COLORS[i % COLORS.length];
}
function keyDot(k, i) {
  if (k.kind === "outside") return `<i class="dot hatch"></i>`;
  return `<i class="dot" style="background:${keyFill(k, i)}"></i>`;
}
function colorOf(a, label) {
  const i = a.chart.keys.findIndex((k) => k.kind === "project" && k.label === label);
  return i >= 0 ? COLORS[i % COLORS.length] : null;
}

function amount(m, x) {
  return m === "percent" ? pct(x) : m === "cost" ? dollars(x) : tokensText(x);
}

function chart(r, a) {
  const c = a.chart;
  if (!c.buckets.length) return "";
  const W = 698, base = 132, top = 22, left = 30;
  const max = Math.max(...c.buckets.map((b) => b.total), 0) || 1;
  const nice = (() => {
    const p = 10 ** Math.floor(Math.log10(max));
    return [1, 2, 2.5, 5, 10].map((m) => m * p).find((v) => v >= max) || max;
  })();
  const y = (v) => (v / nice) * (base - top);
  const step = (W - left) / c.buckets.length;
  const bw = Math.max(2, Math.min(28, step * 0.6));
  let svg = `<defs><pattern id="hatch" width="4" height="4" patternUnits="userSpaceOnUse" patternTransform="rotate(135)"><rect width="4" height="4" fill="#d5d8de"/><rect width="2" height="4" fill="#8b919c"/></pattern></defs>`;
  for (const g of [nice / 2, nice]) {
    svg += `<line x1="${left}" x2="${W}" y1="${base - y(g)}" y2="${base - y(g)}" stroke="#e3e5ea" stroke-dasharray="2 3"/><text x="0" y="${base - y(g) + 3}">${esc(amount(a.measure, g))}</text>`;
  }
  svg += `<line x1="${left}" x2="${W}" y1="${base}" y2="${base}" stroke="#c5c9d1"/>`;
  const every = Math.max(1, Math.ceil(c.buckets.length / 8));
  c.buckets.forEach((b, i) => {
    const x = left + i * step + (step - bw) / 2;
    let yy = base;
    const parts = b.parts.map((v, k) => [v, k]).filter(([v]) => v > 0);
    parts.forEach(([v, k], j) => {
      const h = y(v);
      const y0 = yy - h;
      const last = j === parts.length - 1;
      const r0 = last ? Math.min(3, bw / 2, h) : 0;
      svg += last
        ? `<path d="M${x},${yy} V${y0 + r0} Q${x},${y0} ${x + r0},${y0} H${x + bw - r0} Q${x + bw},${y0} ${x + bw},${y0 + r0} V${yy} Z" fill="${keyFill(c.keys[k], k)}"/>`
        : `<rect x="${x}" y="${y0 + 1}" width="${bw}" height="${Math.max(0, h - 1)}" fill="${keyFill(c.keys[k], k)}"/>`;
      yy = y0;
    });
    if (i % every === 0 || i === c.buckets.length - 1) {
      svg += `<text x="${x + bw / 2}" y="${base + 13}" text-anchor="middle">${esc(c.unit === "hour" ? clock(b.start) : day(b.start))}</text>`;
    }
  });
  // When a limit ran out or was raised, on the time line.
  const from = new Date(r.from).getTime(), to = new Date(r.to).getTime();
  const xOf = (iso) => left + ((new Date(iso).getTime() - from) / (to - from)) * (W - left);
  const marks = [];
  for (const w of a.weeks) {
    if (w.full_at && new Date(w.full_at) >= from && new Date(w.full_at) < to) marks.push([xOf(w.full_at), `ran out ${when(w.full_at)}`, "#16181d"]);
    if (w.raised_at && new Date(w.raised_at) >= from && new Date(w.raised_at) < to) marks.push([xOf(w.raised_at), `limit raised ${when(w.raised_at)}`, "#5b3fd1"]);
    for (const r of w.resets_used || []) {
      if (new Date(r.at) >= from && new Date(r.at) < to) marks.push([xOf(r.at), `free reset used ${when(r.at)}`, "#1f8a6e"]);
    }
  }
  marks.sort((p, q) => p[0] - q[0]);
  let lastEnd = -Infinity;
  for (const [x, label, color] of marks) {
    const room = label.length * 5.2;
    const left = x + 4 + room > W;
    const tx = left ? x - 4 : x + 4;
    const row = (left ? tx - room : tx) < lastEnd ? 1 : 0;
    svg += `<line x1="${x}" x2="${x}" y1="${top - 4 - row * 11}" y2="${base}" stroke="${color}" stroke-dasharray="3 3"/><text x="${tx}" y="${top - 8 - row * 11}" text-anchor="${left ? "end" : "start"}" style="fill:${color};font-weight:700">${esc(label)}</text>`;
    if (!row) lastEnd = left ? x : tx + room;
  }
  const legend = c.keys.map((k, i) => `<span>${keyDot(k, i)}${esc(k.label)}</span>`).join("");
  return `<section class="chart-box"><h2>By ${c.unit === "hour" ? "hour" : c.unit === "week" ? "week" : "day"} <span>· ${esc(MEASURE_NAME[a.measure])}</span></h2>
    <svg class="chart" viewBox="0 -12 ${W} ${base + 30}" role="img" aria-label="Use by ${esc(c.unit)}">${svg}</svg>
    ${c.keys.length > 1 ? `<div class="legend">${legend}</div>` : ""}</section>`;
}

function sessionName(s) {
  if (s.title) return s.title;
  return s.whole_days ? `Session, ${day(s.start)}` : `Session, ${when(s.start)}`;
}

function projectsTable(r, a) {
  const cols = numberCols(r, a);
  const rows = [];
  for (const p of a.projects) {
    const color = colorOf(a, p.label);
    rows.push(`<tr><td class="name">${color ? `<i class="dot" style="background:${color}"></i>` : `<i class="dot" style="background:${OTHER}"></i>`}${esc(p.label)}</td>${cols.map((c) => `<td class="n">${esc(c.cell(p.total))}</td>`).join("")}<td class="n">${p.sessions.length || ""}</td></tr>`);
    if (r.parts.sessions) {
      for (const s of p.sessions) {
        rows.push(`<tr class="session"><td class="name">${esc(sessionName(s))}</td>${cols.map((c) => `<td class="n">${esc(c.cell(s.total))}</td>`).join("")}<td></td></tr>`);
      }
    }
  }
  if (a.outside && r.numbers.percent && a.can_percent) {
    rows.push(`<tr class="outside"><td class="name"><i class="dot hatch"></i>Outside TKN View <span class="tag">${a.provider === "claude" ? "Claude apps, other tools" : "other tools"}</span></td>${cols.map((c) => `<td class="n">${c.head === "Share" ? esc(pct(a.outside)) : "—"}</td>`).join("")}<td></td></tr>`);
  }
  if (!rows.length) return `<h2>Projects</h2><p class="empty">No replies in these dates.</p>`;
  return `<section><h2>Projects${r.parts.sessions ? " <span>· with their sessions</span>" : ""}</h2><table><thead><tr><th>Project</th>${cols.map((c) => `<th class="n">${c.head}</th>`).join("")}<th class="n">Sessions</th></tr></thead><tbody>${rows.join("")}</tbody></table></section>`;
}

function splitTable(r, a, title, head, list) {
  if (!list.length) return "";
  const cols = numberCols(r, a).filter((c) => c.head !== "Tokens" || !r.numbers.cost);
  return `<section><h2>${esc(title)}</h2><table><thead><tr><th>${esc(head)}</th>${cols.map((c) => `<th class="n">${c.head}</th>`).join("")}</tr></thead><tbody>${list
    .map((x) => `<tr><td class="name">${esc(x.name)}</td>${cols.map((c) => `<td class="n">${esc(c.cell(x.total))}</td>`).join("")}</tr>`)
    .join("")}</tbody></table></section>`;
}

function foot(r, a) {
  const notes = [];
  if (r.numbers.percent && a.can_percent) notes.push("A share is TKN View's estimate: the rise in the limit between two readings, split over the replies made between them.");
  notes.push("List price is at the API's prices; a subscription doesn't bill per token.");
  notes.push("Past the limit: replies made while the 5-hour or weekly limit was used up, at list price (with extra usage on, extra usage pays for these).");
  if (a.five_hour.windows || a.weeks.length) notes.push("Times are this computer's.");
  return `<div class="foot">${esc(notes.join(" "))}</div>`;
}

function account(r, a) {
  const p = r.parts;
  const note = a.shown_projects < a.all_projects
    ? `<p class="note">Shown: ${a.shown_projects} of ${a.all_projects} projects${a.shown_part != null ? ` (${pct(a.shown_part * 100)} of this account's use)` : ""}. The limit, week by week, is the whole account's.</p>`
    : "";
  return `<article class="account">
    ${header(r, a)}
    ${note}
    ${p.summary ? tiles(r, a) : ""}
    ${p.weeks ? weeksTable(r, a) : ""}
    ${p.days ? chart(r, a) : ""}
    ${p.projects ? projectsTable(r, a) : ""}
    <div class="splits">
      ${p.models ? splitTable(r, a, "Models", "Model", a.models) : ""}
      ${p.efforts ? splitTable(r, a, "Effort", "Effort", a.efforts) : ""}
      ${p.computers ? splitTable(r, a, "Computers", "Computer", a.computer_rows) : ""}
    </div>
    ${foot(r, a)}
  </article>`;
}

function draw(r) {
  document.title = `TKN View report · ${datesText(r.from_day, r.to_day)}`;
  document.getElementById("report").innerHTML = r.accounts.map((a) => account(r, a)).join("");
}

async function init() {
  if (!T) {
    draw(sampleReport());
    return;
  }
  try {
    draw(await T.core.invoke("report_data"));
  } catch (e) {
    document.getElementById("report").textContent = `The report couldn't be drawn: ${e}`;
    return;
  }
  // Fonts, then two frames: the page is laid out before it's printed.
  try {
    await document.fonts.ready;
  } catch {}
  requestAnimationFrame(() => requestAnimationFrame(() => T.core.invoke("report_drawn").catch(() => {})));
}

// ---------------------------------------------------------------- preview
// Opening report.html in a browser: a sample report, no app.

function sampleReport() {
  const day0 = new Date();
  day0.setHours(0, 0, 0, 0);
  const days = 18;
  const from = new Date(day0.getTime() - (days - 1) * 86400e3);
  const iso = (t) => new Date(t).toISOString();
  const local = (d) => `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`;
  const tot = (share, cost, tokens, replies) => ({ share, cost, total_tokens: tokens, replies, unpriced: 0, part: 0, tokens: {} });
  const pattern = [[8, 5, 2, 1], [9, 6, 1, 0], [10, 4, 2, 1], [7, 6, 1, 1], [11, 7, 3, 1], [4, 2, 4, 1], [3, 1, 5, 1]];
  const buckets = Array.from({ length: days }, (_, i) => {
    const parts = [...pattern[i % 7].map((v) => v * (0.8 + ((i * 7) % 5) / 10)), 1 + (i % 3) * 0.5];
    return { start: iso(from.getTime() + i * 86400e3), parts, total: parts.reduce((a, b) => a + b, 0) };
  });
  const wk = (startDay, used, fullDay, raisedDay, past, before, current) => ({
    start: iso(from.getTime() + startDay * 86400e3 + 10 * 3600e3),
    resets_at: iso(from.getTime() + (startDay + 7) * 86400e3 + 10 * 3600e3),
    used,
    ran_out: used >= 99.5,
    full_at: fullDay == null ? null : iso(from.getTime() + fullDay * 86400e3 + 14.3 * 3600e3),
    raised_at: raisedDay == null ? null : iso(from.getTime() + raisedDay * 86400e3 + 9 * 3600e3),
    before,
    current,
    past_limit: past,
  });
  const sess = (title, d, share) => ({ title, start: iso(from.getTime() + d * 86400e3 + 10 * 3600e3), end: iso(from.getTime() + d * 86400e3 + 13 * 3600e3), whole_days: false, total: tot(share, share * 13, share * 16e6, Math.round(share * 50)) });
  return {
    made_at: iso(Date.now()),
    from: iso(from),
    to: iso(day0.getTime() + 86400e3),
    from_day: local(from),
    to_day: local(day0),
    parts: { summary: true, weeks: true, days: true, projects: true, sessions: true, models: true, efforts: true, computers: true },
    numbers: { percent: true, cost: true, tokens: true },
    hide_names: false,
    sample: true,
    accounts: [{
      label: "Work",
      provider: "claude",
      plan: "max",
      measure: "percent",
      can_percent: true,
      total: tot(88, 1284, 1.62e9, 5410),
      sessions: 46,
      computers: 2,
      shown_projects: 4,
      all_projects: 4,
      shown_part: null,
      outside: 12,
      weeks: [wk(-3, 100, 1.2, null, 18.4, true, false), wk(4, 100, 9.2, 10, 23.7, false, false), { ...wk(11, 87, null, null, 0, false, true), resets_used: [{ at: iso(from.getTime() + 13 * 86400e3 + 11 * 3600e3) }] }],
      weekly_ran_out: 2,
      five_hour: { windows: 31, ran_out: 9, at_limit_minutes: 400 },
      past_limit: 42.1,
      extra: { currency: "USD", spent: 42.1, limit: 100 },
      chart: { unit: "day", keys: [{ label: "invoice-api", kind: "project" }, { label: "customer-portal", kind: "project" }, { label: "home-automation", kind: "project" }, { label: "dotfiles", kind: "project" }, { label: "Outside TKN View", kind: "outside" }], buckets },
      projects: [
        { label: "invoice-api", total: tot(41, 538, 672e6, 2190), sessions: [sess("Fix the flaky checkout test", 2, 12), sess("Add CSV export to reports", 6, 9), sess(null, 9, 4)] },
        { label: "customer-portal", total: tot(27, 341, 428e6, 1470), sessions: [sess("Dark mode for the dashboard", 3, 15)] },
        { label: "home-automation", total: tot(14, 186, 231e6, 820), sessions: [sess("Porch lights at sunset", 12, 8)] },
        { label: "dotfiles", total: tot(6, 69, 88e6, 310), sessions: [sess("Tidy the shell prompt", 14, 6)] },
      ],
      models: [{ name: "claude-opus-5-5", total: tot(71, 1019, 1.2e9, 3900) }, { name: "claude-sonnet-5-5", total: tot(14, 214, 0.36e9, 1200) }, { name: "claude-haiku-5-5", total: tot(3, 51, 0.06e9, 310) }],
      efforts: [{ name: "high", total: tot(50, 700, 0.9e9, 3000) }, { name: "xhigh", total: tot(25, 420, 0.5e9, 1500) }, { name: "medium", total: tot(13, 164, 0.22e9, 910) }],
      computer_rows: [{ name: "Mac", total: tot(63, 912, 1.1e9, 3800) }, { name: "PC", total: tot(25, 372, 0.52e9, 1610) }],
      rows: [],
    }],
  };
}

init();
