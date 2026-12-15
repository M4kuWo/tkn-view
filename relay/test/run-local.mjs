// Run the relay tests against local relays (no Cloudflare account, nothing
// sent anywhere): one fresh relay set up by the app (claim + pairing), one
// with a RELAY_KEY set by hand (smoke). Needs Node >= 22 (wrangler).
//   node test/run-local.mjs
import { spawn } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { randomBytes } from "node:crypto";
import path from "node:path";

const here = path.dirname(new URL(import.meta.url).pathname.replace(/^\/(\w:)/, "$1"));
const root = path.join(here, "..");
const wrangler = path.join(root, "node_modules", "wrangler", "bin", "wrangler.js");
const state = mkdtempSync(path.join(tmpdir(), "tknview-relay-"));
const env = { ...process.env, WRANGLER_SEND_METRICS: "false" };
// A hand-set key in an older style (short, with "+"), as a person may have typed.
const key = "Hand+Set-Key-0123456789abc";

function relay(port, extra) {
  return spawn(process.execPath, [wrangler, "dev", "--port", String(port), "--persist-to", path.join(state, String(port)), ...extra], { cwd: root, env, stdio: "ignore" });
}
async function up(port) {
  for (let i = 0; i < 120; i++) {
    try { if ((await fetch(`http://127.0.0.1:${port}/health`)).ok) return; } catch {}
    await new Promise((r) => setTimeout(r, 500));
  }
  throw new Error(`relay on ${port} didn't start`);
}
function run(script, extraEnv) {
  return new Promise((res) => {
    const p = spawn(process.execPath, [path.join(here, script)], { env: { ...env, ...extraEnv }, stdio: "inherit" });
    p.on("exit", (c) => res(c));
  });
}

// One after another: relays started in the same instant can claim the same
// internal Durable Object socket ("Address already in use (socket
// direct:1:default)"), seen on macOS with wrangler 4.165.
const procs = [];
let code = 1;
try {
  for (const [port, extra] of [[8788, []], [8789, ["--var", `RELAY_KEY:${key}`]], [8787, ["--var", "RELAY_KEY:short"]]]) {
    procs.push(relay(port, extra));
    await up(port);
  }
  console.log("--- claim and pairing (relay set up by the app)");
  const a = await run("pairing.mjs", { RELAY_URL: "http://127.0.0.1:8788" });
  console.log("--- smoke (relay with a key set by hand)");
  const b = await run("smoke.mjs", { RELAY_URL: "http://127.0.0.1:8789", RELAY_KEY: key });
  console.log("--- a relay with a key set by hand can't be claimed");
  const r = await fetch("http://127.0.0.1:8789/v1/claim", { method: "POST", body: JSON.stringify({ key: randomBytes(32).toString("hex") }) });
  console.log(`${r.status === 409 ? "PASS" : "FAIL"} claim -> 409`);
  const h = { authorization: `Bearer ${key}`, "content-type": "application/json" };
  const p = await fetch("http://127.0.0.1:8789/v1/pair", { method: "POST", headers: h, body: JSON.stringify({ code_hash: "a".repeat(64) }) });
  const q = await fetch("http://127.0.0.1:8789/v1/pair/redeem", { method: "POST", body: JSON.stringify({ code_hash: "a".repeat(64) }) });
  const got = q.ok ? (await q.json()).key : null;
  console.log(`${p.ok && got === key ? "PASS" : "FAIL"} a hand-set key in an older style can pair`);
  console.log("--- a RELAY_KEY that is too short fails closed, never claimable");
  const s1 = await fetch("http://127.0.0.1:8787/v1/claim", { method: "POST", body: JSON.stringify({ key: randomBytes(32).toString("hex") }) });
  console.log(`${s1.status === 503 ? "PASS" : "FAIL"} claim -> 503`);
  code = a || b || (r.status === 409 && p.ok && got === key && s1.status === 503 ? 0 : 1);
} finally {
  for (const p of procs) {
    if (process.platform === "win32") spawn("taskkill", ["/pid", String(p.pid), "/t", "/f"], { stdio: "ignore" });
    else p.kill();
  }
  setTimeout(() => { try { rmSync(state, { recursive: true, force: true }); } catch {} process.exit(code); }, 1500);
}
