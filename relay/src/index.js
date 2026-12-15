// TKN View relay. Each computer PUTs its latest usage snapshot; every computer
// (and the desk display) GETs all of them. The relay never sees logins or
// prompts: only what the app sends (usage percentages, opaque account ids).
//
//   GET    /health                  -> "ok" (no key needed)
//   PUT    /v1/devices/:device      body: JSON snapshot (<= 16 KB)
//   GET    /v1/devices              -> { now, devices: [{ device, received_at, snapshot }] }
//   DELETE /v1/devices/:device
//
//   PUT    /v1/stats/:device        body: JSON stats of that computer (<= 512 KB):
//                                   its replies by project and 15 minutes, no prompts
//   GET    /v1/stats                -> { now, entries: [{ slot, received_at, stats }] }
//   DELETE /v1/stats/:device
//
//   POST   /v1/claim                { key } -> the first computer gives a new,
//                                   empty relay its key (no key needed; once;
//                                   the same key again is fine)
//   POST   /v1/pair                 { code_hash } -> hold the caller's key for
//                                   a pairing code, 10 minutes, one use
//   POST   /v1/pair/cancel          { code_hash } -> cancel it
//   POST   /v1/pair/redeem          { code_hash } -> { key } (no key needed)
//
// Other /v1 calls need "Authorization: Bearer <key>": either the RELAY_KEY
// Worker secret (relays set up by hand) or the claimed key, of which only a
// SHA-256 hash is kept.

import { DurableObject } from "cloudflare:workers";

const MAX_BODY = 16 * 1024;
const MAX_STATS_BODY = 512 * 1024;
const MAX_DEVICES = 32;
const DEVICE_RE = /^[A-Za-z0-9_-]{1,64}$/;
const HASH_RE = /^[0-9a-f]{64}$/;
const KEY_RE = /^[A-Za-z0-9_-]{32,128}$/;
const PAIR_TTL_MS = 10 * 60 * 1000;
const MAX_PAIRINGS = 3;
/** Wrong codes allowed per minute; past this, redeeming pauses for the rest of that minute. */
const MAX_BAD_REDEEMS = 20;
const BAD_WINDOW_MS = 60 * 1000;

async function sha256Hex(text) {
  const d = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(text));
  return [...new Uint8Array(d)].map((b) => b.toString(16).padStart(2, "0")).join("");
}

const json = (data, status = 200) =>
  new Response(JSON.stringify(data), { status, headers: { "content-type": "application/json", "cache-control": "no-store" } });

// Compare without returning early on the first different byte.
function sameKey(a, b) {
  const enc = new TextEncoder();
  const x = enc.encode(a), y = enc.encode(b);
  let diff = x.length ^ y.length;
  for (let i = 0; i < Math.max(x.length, y.length); i++) diff |= (x[i] ?? 0) ^ (y[i] ?? 0);
  return diff === 0;
}

export default {
  async fetch(request, env) {
    const url = new URL(request.url);
    if (url.pathname === "/health") return new Response("ok");
    if (!url.pathname.startsWith("/v1/")) return json({ error: "not found" }, 404);
    const stub = env.RELAY.get(env.RELAY.idFromName("default"));
    // A RELAY_KEY secret that is set but too short fails closed: it never
    // opens the relay to being claimed.
    if (env.RELAY_KEY !== undefined && env.RELAY_KEY.length < 24) return json({ error: "RELAY_KEY is too short (24+ characters)" }, 503);
    const envKey = env.RELAY_KEY || null;
    // A body is read only up to its route's size, in bytes, and for calls
    // that need the key only once the key is checked.
    const stats = url.pathname.startsWith("/v1/stats/");
    const limit = stats ? MAX_STATS_BODY : MAX_BODY;
    const readBody = async () => {
      if (request.method !== "PUT" && request.method !== "POST") return { body: null };
      if (Number(request.headers.get("content-length") || 0) > limit) return { tooBig: true };
      const bytes = new Uint8Array(await request.arrayBuffer());
      if (bytes.length > limit) return { tooBig: true };
      return { body: new TextDecoder().decode(bytes) };
    };
    const tooBig = () => json({ error: stats ? "body over 512 KB" : "body over 16 KB" }, 413);

    // The two calls a computer makes before it has the key.
    if (request.method === "POST" && (url.pathname === "/v1/claim" || url.pathname === "/v1/pair/redeem")) {
      const { body, tooBig: big } = await readBody();
      if (big) return tooBig();
      if (url.pathname === "/v1/pair/redeem") return stub.redeem(body);
      if (envKey) return json({ error: "this relay already has a key" }, 409);
      return stub.claim(body);
    }

    const auth = request.headers.get("authorization") || "";
    const given = auth.startsWith("Bearer ") ? auth.slice(7) : "";
    let ok = false;
    if (envKey) ok = sameKey(given, envKey);
    else {
      const stored = await stub.keyHash();
      if (!stored) return json({ error: "relay not set up yet: start syncing from TKN View" }, 503);
      ok = given.length > 0 && sameKey(await sha256Hex(given), stored);
    }
    if (!ok) return json({ error: "unauthorized" }, 401);
    if (envKey) await stub.markHandSet();
    const { body, tooBig: big } = await readBody();
    if (big) return tooBig();
    return stub.handle(request.method, url.pathname, body, given);
  },
};

export class Relay extends DurableObject {
  constructor(ctx, env) {
    super(ctx, env);
    this.sql = ctx.storage.sql;
    this.sql.exec(`CREATE TABLE IF NOT EXISTS devices (
      device TEXT PRIMARY KEY, received_at INTEGER NOT NULL, snapshot TEXT NOT NULL)`);
    this.sql.exec(`CREATE TABLE IF NOT EXISTS meta (name TEXT PRIMARY KEY, value TEXT NOT NULL)`);
    this.sql.exec(`CREATE TABLE IF NOT EXISTS stats (
      slot TEXT PRIMARY KEY, received_at INTEGER NOT NULL, body TEXT NOT NULL)`);
    this.sql.exec(`CREATE TABLE IF NOT EXISTS pairings (
      code_hash TEXT PRIMARY KEY, key TEXT NOT NULL, expires_at INTEGER NOT NULL)`);
  }

  meta(name) {
    const r = this.sql.exec("SELECT value FROM meta WHERE name = ?", name).toArray();
    return r.length ? r[0].value : null;
  }

  setMeta(name, value) {
    this.sql.exec("INSERT INTO meta (name, value) VALUES (?, ?) ON CONFLICT(name) DO UPDATE SET value = excluded.value", name, String(value));
  }

  async keyHash() {
    return this.meta("key_hash");
  }

  /** Used once with a RELAY_KEY secret: never claimable afterwards, even if
   *  the secret is later removed (its numbers stay stored). */
  async markHandSet() {
    if (!this.meta("hand_set")) this.setMeta("hand_set", 1);
  }

  /** First computer: store the hash of its key. Only on a relay that never
   *  had a key or any data; the same key again succeeds (a retry). */
  async claim(body) {
    let key;
    try { ({ key } = JSON.parse(body || "{}")); } catch { return json({ error: "body is not JSON" }, 400); }
    if (typeof key !== "string" || !KEY_RE.test(key)) return json({ error: "bad key" }, 400);
    const hash = await sha256Hex(key); // before the check: no await between check and write
    const current = this.meta("key_hash");
    if (current) return current === hash ? json({ ok: true }) : json({ error: "this relay already has a key" }, 409);
    const hasData = this.sql.exec("SELECT COUNT(*) AS n FROM devices").one().n > 0;
    if (this.meta("hand_set") || hasData) return json({ error: "this relay already has a key" }, 409);
    this.setMeta("key_hash", hash);
    return json({ ok: true });
  }

  purgePairings() {
    this.sql.exec("DELETE FROM pairings WHERE expires_at < ?", Date.now());
  }

  /** Delete codes the moment they expire, even if nobody calls again. */
  async alarm() {
    this.purgePairings();
    const next = this.sql.exec("SELECT MIN(expires_at) AS t FROM pairings").one().t;
    if (next) await this.ctx.storage.setAlarm(next + 1000);
  }

  /** A pairing code's hash -> the key, once, within 10 minutes. */
  async redeem(body) {
    let code_hash;
    try { ({ code_hash } = JSON.parse(body || "{}")); } catch { return json({ error: "body is not JSON" }, 400); }
    if (typeof code_hash !== "string" || !HASH_RE.test(code_hash)) return json({ error: "bad code" }, 400);
    this.purgePairings();
    const now = Date.now();
    let since = Number(this.meta("bad_since") || 0), bad = Number(this.meta("bad_redeems") || 0);
    if (now - since > BAD_WINDOW_MS) { since = now; bad = 0; this.setMeta("bad_since", now); this.setMeta("bad_redeems", 0); }
    if (bad >= MAX_BAD_REDEEMS) return json({ error: "too many wrong codes; wait a minute" }, 429);
    const r = this.sql.exec("SELECT key FROM pairings WHERE code_hash = ?", code_hash).toArray();
    if (!r.length) {
      this.setMeta("bad_redeems", bad + 1);
      return json({ error: "unknown or expired code" }, 404);
    }
    this.sql.exec("DELETE FROM pairings WHERE code_hash = ?", code_hash);
    return json({ key: r[0].key });
  }

  async handle(method, path, body, key) {
    if (path === "/v1/pair" || path === "/v1/pair/cancel") {
      if (method !== "POST") return json({ error: "method not allowed" }, 405);
      this.purgePairings();
      let code_hash;
      try { ({ code_hash } = JSON.parse(body || "{}")); } catch { return json({ error: "body is not JSON" }, 400); }
      if (typeof code_hash !== "string" || !HASH_RE.test(code_hash)) return json({ error: "bad code" }, 400);
      if (path === "/v1/pair/cancel") {
        this.sql.exec("DELETE FROM pairings WHERE code_hash = ?", code_hash);
        return json({ ok: true });
      }
      if (this.sql.exec("SELECT COUNT(*) AS n FROM pairings").one().n >= MAX_PAIRINGS) return json({ error: "too many pairing codes waiting" }, 429);
      const expires_at = Date.now() + PAIR_TTL_MS;
      // The key handed out is the one this call was made with.
      this.sql.exec("INSERT OR REPLACE INTO pairings (code_hash, key, expires_at) VALUES (?, ?, ?)", code_hash, key, expires_at);
      const alarm = await this.ctx.storage.getAlarm();
      if (!alarm || alarm > expires_at + 1000) await this.ctx.storage.setAlarm(expires_at + 1000);
      return json({ ok: true, expires_at });
    }
    const s = path.match(/^\/v1\/stats(?:\/([^/]+))?$/);
    if (s) return this.stats(method, s[1], body);
    const m = path.match(/^\/v1\/devices(?:\/([^/]+))?$/);
    if (!m) return json({ error: "not found" }, 404);
    const device = m[1];

    if (method === "GET" && !device) {
      const rows = this.sql.exec("SELECT device, received_at, snapshot FROM devices ORDER BY device").toArray();
      return json({
        now: Date.now(),
        devices: rows.map((r) => ({ device: r.device, received_at: r.received_at, snapshot: JSON.parse(r.snapshot) })),
      });
    }
    if (!device || !DEVICE_RE.test(device)) return json({ error: "bad device id" }, 400);

    if (method === "PUT") {
      if (!body) return json({ error: "body missing" }, 400);
      try { JSON.parse(body); } catch { return json({ error: "body is not JSON" }, 400); }
      const known = this.sql.exec("SELECT 1 FROM devices WHERE device = ?", device).toArray().length > 0;
      const count = this.sql.exec("SELECT COUNT(*) AS n FROM devices").one().n;
      if (!known && count >= MAX_DEVICES) return json({ error: "too many devices" }, 409);
      const now = Date.now();
      this.sql.exec(
        `INSERT INTO devices (device, received_at, snapshot) VALUES (?, ?, ?)
         ON CONFLICT(device) DO UPDATE SET received_at = excluded.received_at, snapshot = excluded.snapshot`,
        device, now, body);
      return json({ ok: true, received_at: now });
    }
    if (method === "DELETE") {
      this.sql.exec("DELETE FROM devices WHERE device = ?", device);
      return json({ ok: true });
    }
    return json({ error: "method not allowed" }, 405);
  }

  /** Each computer's stats, beside its live numbers (same entry names). */
  stats(method, slot, body) {
    if (method === "GET" && !slot) {
      const rows = this.sql.exec("SELECT slot, received_at, body FROM stats ORDER BY slot").toArray();
      return json({ now: Date.now(), entries: rows.map((r) => ({ slot: r.slot, received_at: r.received_at, stats: JSON.parse(r.body) })) });
    }
    if (!slot || !DEVICE_RE.test(slot)) return json({ error: "bad device id" }, 400);
    if (method === "PUT") {
      if (!body) return json({ error: "body missing" }, 400);
      try { JSON.parse(body); } catch { return json({ error: "body is not JSON" }, 400); }
      const known = this.sql.exec("SELECT 1 FROM stats WHERE slot = ?", slot).toArray().length > 0;
      if (!known && this.sql.exec("SELECT COUNT(*) AS n FROM stats").one().n >= MAX_DEVICES) return json({ error: "too many devices" }, 409);
      const now = Date.now();
      this.sql.exec(
        `INSERT INTO stats (slot, received_at, body) VALUES (?, ?, ?)
         ON CONFLICT(slot) DO UPDATE SET received_at = excluded.received_at, body = excluded.body`,
        slot, now, body);
      return json({ ok: true, received_at: now });
    }
    if (method === "DELETE") {
      this.sql.exec("DELETE FROM stats WHERE slot = ?", slot);
      return json({ ok: true });
    }
    return json({ error: "method not allowed" }, 405);
  }
}
