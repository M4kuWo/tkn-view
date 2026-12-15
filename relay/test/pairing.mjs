// Claim and pairing, against a local relay started WITHOUT a RELAY_KEY
// secret (`npx wrangler dev --port 8788`, fresh state). Each check: what is
// done, what must come back.
import { createHash, randomBytes } from "node:crypto";
const base = process.env.RELAY_URL || "http://127.0.0.1:8788";
const check = (name, ok, extra = "") => { console.log(`${ok ? "PASS" : "FAIL"} ${name} ${extra}`); if (!ok) process.exitCode = 1; };
const post = (path, body, key) =>
  fetch(base + path, { method: "POST", headers: { "content-type": "application/json", ...(key ? { authorization: `Bearer ${key}` } : {}) }, body: JSON.stringify(body) });
const hash = (s) => createHash("sha256").update(s).digest("hex");
const key = randomBytes(32).toString("hex");

let r = await fetch(`${base}/v1/devices`, { headers: { authorization: `Bearer ${key}` } });
check("before setup: not set up -> 503", r.status === 503);
r = await post("/v1/claim", { key: "short" }); check("claim with a weak key -> 400", r.status === 400);
const other = randomBytes(32).toString("hex");
const both = await Promise.all([post("/v1/claim", { key }), post("/v1/claim", { key: other })]);
check("two claims at once: exactly one wins", both.filter((x) => x.ok).length === 1);
const winner = both[0].ok ? key : other;
r = await post("/v1/claim", { key: winner }); check("the same key again is fine (a retry)", r.ok);
if (winner !== key) { console.log("FAIL the test's own key lost the race; rerun"); process.exit(1); }
r = await post("/v1/claim", { key: randomBytes(32).toString("hex") }); check("another key's claim -> 409", r.status === 409);
r = await fetch(`${base}/v1/devices`, { headers: { authorization: `Bearer ${key}` } }); check("the claimed key works", r.ok);
r = await fetch(`${base}/v1/devices`, { headers: { authorization: `Bearer ${randomBytes(32).toString("hex")}` } }); check("another key -> 401", r.status === 401);

const code = "7Q4MK2XP9RWD";
r = await post("/v1/pair", { code_hash: hash(code) }); check("pairing without the key -> 401", r.status === 401);
r = await post("/v1/pair", { code_hash: hash(code) }, key); check("pair", r.ok);
check("answers are never cached", r.headers.get("cache-control") === "no-store");
r = await post("/v1/pair/redeem", { code_hash: hash("WRONGCODE000") }); check("wrong code -> 404", r.status === 404);
r = await post("/v1/pair/redeem", { code_hash: hash(code) }); const got = r.ok ? (await r.json()).key : null;
check("redeem gives the key", got === key);
r = await post("/v1/pair/redeem", { code_hash: hash(code) }); check("a code works once", r.status === 404);

r = await post("/v1/pair", { code_hash: hash("CANCELME0000") }, key); check("pair again", r.ok);
r = await post("/v1/pair/cancel", { code_hash: hash("CANCELME0000") }, key); check("cancel (code in the body, not the URL)", r.ok);
r = await post("/v1/pair/redeem", { code_hash: hash("CANCELME0000") }); check("a cancelled code is gone", r.status === 404);

for (const c of ["A", "B", "C"]) await post("/v1/pair", { code_hash: hash(c) }, key);
r = await post("/v1/pair", { code_hash: hash("D") }, key); check("at most 3 codes waiting -> 429", r.status === 429);
// 3 wrong codes were tried above in this same minute; 15 more stays under 20.
for (let i = 0; i < 15; i++) await post("/v1/pair/redeem", { code_hash: hash("guess" + i) });
r = await post("/v1/pair/redeem", { code_hash: hash("A") }); check("a real code still works among wrong guesses", r.ok);
for (let i = 0; i < 5; i++) await post("/v1/pair/redeem", { code_hash: hash("more" + i) });
r = await post("/v1/pair/redeem", { code_hash: hash("B") }); check("past 20 wrong codes a minute, redeeming pauses", r.status === 429);
