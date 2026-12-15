// Smoke test against a running relay: RELAY_URL (default local) + RELAY_KEY.
const base = process.env.RELAY_URL || "http://127.0.0.1:8787";
const key = process.env.RELAY_KEY;
if (!key) { console.error("set RELAY_KEY"); process.exit(2); }
const h = { authorization: `Bearer ${key}`, "content-type": "application/json" };
const check = (name, ok, extra = "") => { console.log(`${ok ? "PASS" : "FAIL"} ${name} ${extra}`); if (!ok) process.exitCode = 1; };

let r = await fetch(`${base}/health`); check("health", r.ok);
r = await fetch(`${base}/v1/devices`); check("no key -> 401", r.status === 401);
r = await fetch(`${base}/v1/devices`, { headers: { authorization: "Bearer wrong-key-wrong-key-wrong" } }); check("wrong key -> 401", r.status === 401);
const snap = { v: 1, accounts: [{ id: "a1b2c3", session: { used_percent: 12, resets_at: 1 } }] };
r = await fetch(`${base}/v1/devices/test-mac`, { method: "PUT", headers: h, body: JSON.stringify(snap) }); check("put", r.ok);
r = await fetch(`${base}/v1/devices`, { headers: h }); const all = await r.json();
check("get returns it", all.devices.some((d) => d.device === "test-mac" && d.snapshot.accounts[0].id === "a1b2c3"));
r = await fetch(`${base}/v1/devices/bad id!`, { method: "PUT", headers: h, body: "{}" }); check("bad device -> 400", r.status === 400);
r = await fetch(`${base}/v1/devices/test-mac`, { method: "PUT", headers: h, body: "x".repeat(17000) }); check("too big -> 413", r.status === 413);
r = await fetch(`${base}/v1/devices/test-mac`, { method: "DELETE", headers: h }); check("delete", r.ok);
r = await fetch(`${base}/v1/devices`, { headers: h }); check("gone", !(await r.json()).devices.some((d) => d.device === "test-mac"));
// Stats: a bigger body than live numbers, stored beside them by entry name.
const stats = { v: 1, device: "test-mac", from: 0, rev: 1, accounts: [], projects: [], sessions: [], models: [], efforts: [], rows: [], pad: "x".repeat(100000) };
r = await fetch(`${base}/v1/stats/test-mac`, { method: "PUT", headers: h, body: JSON.stringify(stats) }); check("stats put (100 KB)", r.ok);
r = await fetch(`${base}/v1/stats`, { headers: h }); const st = await r.json();
check("stats get returns it", st.entries.some((e) => e.slot === "test-mac" && e.stats.rev === 1));
r = await fetch(`${base}/v1/stats/test-mac`, { method: "PUT", headers: h, body: "x".repeat(530000) }); check("stats too big -> 413", r.status === 413);
r = await fetch(`${base}/v1/stats/bad id!`, { method: "PUT", headers: h, body: "{}" }); check("stats bad device -> 400", r.status === 400);
r = await fetch(`${base}/v1/stats/test-mac`, { method: "PUT", headers: h, body: "not json" }); check("stats not JSON -> 400", r.status === 400);
r = await fetch(`${base}/v1/stats`); check("stats need the key", r.status === 401);
r = await fetch(`${base}/v1/stats/test-mac`, { method: "PUT", body: "x".repeat(600000) }); check("no key: refused before the body counts", r.status === 401);
r = await fetch(`${base}/v1/devices/test-mac`, { method: "PUT", headers: h, body: JSON.stringify({ t: "€".repeat(6000) }) }); check("the cap counts bytes (6000 × 3 bytes)", r.status === 413);
r = await fetch(`${base}/v1/devices/test-mac`, { method: "PUT", headers: h, body: JSON.stringify({ pad: "x".repeat(20000) }) }); check("live numbers keep their 16 KB cap", r.status === 413);
r = await fetch(`${base}/v1/stats/test-mac`, { method: "DELETE", headers: h }); check("stats delete", r.ok);
r = await fetch(`${base}/v1/stats`, { headers: h }); check("stats gone", (await r.json()).entries.length === 0);
