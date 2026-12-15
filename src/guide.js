// The relay setup guide: steps to deploy the user's own relay, with the
// relay's files saved from the app and the commands ready to copy.
// Runs standalone in a browser (preview) with a made-up folder.

const T = window.__TAURI__;
const WIDTH = 460;
const MAX_HEIGHT = 720;
const CLOSE = `<svg viewBox="0 0 24 24"><path d="M6 6l12 12M18 6L6 18"/></svg>`;
let folder = null;
let shown = false;
/** This program and the files' folder, for the AI instructions (preview values until the app answers). */
let info = { exe: "C:\\Users\\you\\AppData\\Local\\TKN View\\tknview.exe", folder: "C:\\Users\\you\\Downloads\\TKN View sync server", windows: true };

/** What to paste into an AI coding assistant: steps 2 to 4, with limits. */
function aiInstructions() {
  return `Help me set up my TKN View sync server: a "relay", a small Cloudflare Worker on my own free Cloudflare account that my computers use to share their AI usage numbers. Do these steps on this computer, one at a time, and tell me what you are doing:

1. Check that Node.js 22 or newer is installed (node -v). If it is missing or older, tell me and ask before installing it.
2. Save the server's files: run the program ${info.exe} with the arguments: relay save
   It prints the folder it saved them in (normally ${info.folder}).
3. In that folder run: npm install
   Then: npx wrangler login
   It opens my browser; I approve it myself, in my personal Cloudflare account.
   Then: npx wrangler deploy
   If it asks for a workers.dev subdomain name, ask me which one I want.
4. Tell me the https://...workers.dev address the deploy printed.

Rules: change nothing else on this computer or in Cloudflare; never print, save or ask me for tokens or keys; don't create accounts. If a step fails, show me the error and stop.

When you're done, I'll paste the address in TKN View: Settings > Sync > Your own sync server > Start syncing.`;
}

function esc(s) {
  return String(s ?? "").replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]);
}

async function call(cmd, args) {
  if (!T) return cmd === "save_relay_files" ? info.folder : cmd === "guide_info" ? info : null;
  return T.core.invoke(cmd, args);
}

function commands() {
  const cd = folder ? [`cd "${folder}"`] : [];
  return cd.concat(["npm install", "npx wrangler login", "npx wrangler deploy"]);
}

function render() {
  document.getElementById("terminal-how").textContent = info.windows
    ? "on Windows: click the folder's address bar, type cmd, press Enter"
    : "on a Mac: right-click the folder, Services → New Terminal at Folder";
  document.getElementById("ai-text").textContent = aiInstructions();
  document.getElementById("cmds").innerHTML = commands()
    .map((c) => `<div class="cmd"><code>${esc(c)}</code><button class="btn copy" data-cmd="${esc(c)}">Copy</button></div>`)
    .join("");
  const saved = document.getElementById("saved");
  saved.hidden = !folder;
  saved.textContent = folder ? `Saved in ${folder}` : "";
  fit();
}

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

function showError(e) {
  const b = document.getElementById("error");
  b.hidden = !e;
  b.textContent = e ? String(e) : "";
}

function init() {
  document.getElementById("title").innerHTML = `${TKN_LOGO}<span class="sep">Set up your sync server</span>`;
  document.getElementById("close").innerHTML = CLOSE;
  const close = () => (T ? T.window.getCurrentWindow().close() : null);
  document.getElementById("close").addEventListener("click", close);
  document.addEventListener("keydown", (e) => e.key === "Escape" && close());

  document.getElementById("panel").addEventListener("click", async (e) => {
    const b = e.target.closest("button");
    if (!b) return;
    showError(null);
    try {
      if (b.dataset.link) await call("open_guide_link", { name: b.dataset.link });
      else if (b.id === "copy-ai") {
        await navigator.clipboard.writeText(aiInstructions());
        b.textContent = "Copied";
        setTimeout(() => (b.textContent = "Copy instructions"), 1500);
      } else if (b.id === "show-ai") {
        const t = document.getElementById("ai-text");
        t.hidden = !t.hidden;
        b.textContent = t.hidden ? "Show them" : "Hide them";
        fit();
      } else if (b.id === "save") {
        folder = await call("save_relay_files");
        render();
      } else if (b.classList.contains("copy")) {
        await navigator.clipboard.writeText(b.dataset.cmd);
        b.textContent = "Copied";
        setTimeout(() => (b.textContent = "Copy"), 1500);
      }
    } catch (err) {
      showError(err);
    }
  });
  if (!T) document.body.classList.add("preview");
  render();
  call("guide_info").then((i) => {
    if (i) info = i;
    render();
  });
}

init();
