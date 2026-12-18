// "Report a bug / suggest a feature": a short form sent to the maintainer's
// feedback inbox (src-tauri/src/feedback.rs). Shows exactly what is sent.
// Runs standalone in a browser (preview) with made-up details.

const T = window.__TAURI__;
const WIDTH = 460;
const MAX_HEIGHT = 720;
const CLOSE = `<svg viewBox="0 0 24 24"><path d="M6 6l12 12M18 6L6 18"/></svg>`;
const PLACEHOLDER = {
  bug: "What happened, and what did you expect? Steps to make it happen again help a lot.",
  idea: "What would you like TKN View to do?",
};
let kind = "bug";
let shown = false;
let sending = false;
/** From the app; nothing is shown as "sent" until it answers. In a browser
 *  (preview), made-up values. */
let info = T
  ? { available: true, max_message: 5000, details: "" }
  : {
      available: true,
      max_message: 5000,
      details: "App: TKN View 0.1.4\nSystem: Windows x86_64\nAccounts: 2 Claude, 1 Codex (0 from other computers)\nCards: 3 showing numbers, 0 waiting, 0 with an error\nSync: off\nBackground check: off; checks paused: off",
    };
let ready = !T;

async function call(cmd, args) {
  if (!T) {
    if (cmd === "feedback_info") return info;
    if (cmd === "send_feedback") return location.hash.includes("fail") ? Promise.reject("Couldn't reach the server; check the connection") : 1;
    return null;
  }
  return T.core.invoke(cmd, args);
}

const $ = (id) => document.getElementById(id);

function fit() {
  if (!T) return;
  const h = Math.min(MAX_HEIGHT, Math.ceil($("panel").scrollHeight));
  const win = T.window.getCurrentWindow();
  win.setSize(new T.dpi.LogicalSize(WIDTH, h)).catch(() => {});
  if (!shown) {
    shown = true;
    win.show().then(() => win.setFocus()).catch(() => {});
  }
}

function showError(e) {
  $("error").hidden = !e;
  $("error").textContent = e ? String(e) : "";
}

function render() {
  for (const b of $("kind").querySelectorAll(".seg-b")) b.classList.toggle("on", b.dataset.kind === kind);
  $("message").placeholder = PLACEHOLDER[kind];
  const n = $("message").value.trim().length;
  const over = n > info.max_message;
  $("count").textContent = over ? `${n} / ${info.max_message} characters: please shorten it` : "";
  $("count").classList.toggle("warn", over);
  $("details").textContent = info.details;
  $("details").classList.toggle("off", !$("include").checked);
  $("send-row").hidden = !info.available;
  $("no-inbox").hidden = info.available;
  $("send").disabled = !ready || sending || n === 0 || over;
  $("send").textContent = sending ? "Sending…" : "Send";
  fit();
}

async function send() {
  showError(null);
  sending = true;
  $("sent").hidden = true;
  render();
  const message = $("message").value;
  try {
    await call("send_feedback", {
      kind,
      message,
      contact: $("contact").value,
      includeDetails: $("include").checked,
    });
    // Cleared only if it's still what was sent (not edited while sending).
    if ($("message").value === message) $("message").value = "";
    $("sent").textContent = "Sent. Thank you!";
    $("sent").hidden = false;
  } catch (e) {
    showError(e);
  }
  sending = false;
  render();
}

async function github() {
  showError(null);
  const text = [`${kind === "bug" ? "Bug" : "Idea"}: ${$("message").value.trim()}`, $("include").checked ? `\n${info.details}` : ""].join("\n");
  try {
    await navigator.clipboard.writeText(text);
  } catch {
    // The text stays in the form: say so, then still open the page.
    showError("Couldn't copy your text: select it in the form and copy it yourself.");
  }
  try {
    await call("open_issues");
  } catch (e) {
    showError(e);
  }
}

async function init() {
  $("title").innerHTML = `${TKN_LOGO}<span class="sep">Report a bug or suggest a feature</span>`;
  $("close").innerHTML = CLOSE;
  const close = () => (T ? T.window.getCurrentWindow().close() : null);
  $("close").addEventListener("click", close);
  document.addEventListener("keydown", (e) => e.key === "Escape" && close());
  $("kind").addEventListener("click", (e) => {
    const b = e.target.closest(".seg-b");
    if (!b) return;
    kind = b.dataset.kind;
    render();
    $("message").focus();
  });
  $("message").addEventListener("input", () => {
    $("sent").hidden = true;
    render();
  });
  $("include").addEventListener("change", render);
  $("send").addEventListener("click", send);
  $("github").addEventListener("click", github);
  if (!T) {
    document.body.classList.add("preview");
    if (location.hash.includes("no-inbox")) info.available = false;
  }
  render();
  try {
    info = await call("feedback_info");
    ready = true;
  } catch (e) {
    showError(e);
  }
  render();
  $("message").focus();
}

init();
