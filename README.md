<p align="center">
  <img src="screenshots/banner.png" width="800" alt="TKN View: how much of your Claude and Codex limits is left, in your menu bar or tray.">
</p>

<p align="center">
  <a href="../../releases/latest"><img src="https://img.shields.io/github/v/release/M4kuWo/tkn-view?style=flat-square&label=download&color=5cf096&labelColor=1a1d23" alt="Latest release"></a>
  <img src="https://img.shields.io/badge/Windows%20%7C%20macOS-ffbf3c?style=flat-square&label=runs%20on&labelColor=1a1d23" alt="Runs on Windows and macOS">
  <a href="LICENSE"><img src="https://img.shields.io/badge/MIT-a9afba?style=flat-square&label=license&labelColor=1a1d23" alt="MIT license"></a>
</p>

<p align="center">
  <img src="screenshots/tray.gif" width="400" alt="Clicking the tray icon on Windows opens the panel: one card per account, with the 5-hour (S) and weekly (W) limits left and when each resets">
  &nbsp;
  <img src="screenshots/stats.gif" width="400" alt="Stats: the week by day and by project, switching between share of the limit, cost and tokens, and opening a project's sessions">
</p>
<p align="center"><sub>Sample data.</sub></p>

TKN View shows, for every Claude and Codex account you use, how much is
**left** of the 5-hour and weekly limits and when each resets, across all
your computers. Stats shows where the usage went: by project, session,
model and computer.

## Download

| | |
|---|---|
| **Windows** 10 or 11, 64-bit | the `.exe` installer from the [latest release](../../releases/latest) |
| **macOS**, Apple silicon or Intel | the `.dmg` from the [latest release](../../releases/latest) |

After the first install, TKN View updates itself (each update is signed and
checked before it installs).

<details>
<summary><b>First launch: the builds aren't code-signed yet</b></summary>

- **Windows**: SmartScreen says it protected your PC: choose *More info* →
  *Run anyway*.
- **macOS**: drag TKN View to Applications and open it once; macOS says it
  can't check it. Open *System Settings* → *Privacy & Security*, scroll to
  the message about TKN View, choose *Open Anyway* and confirm (on macOS 14
  or older, right-click the app → *Open* works too). If macOS calls the app
  *damaged*, run this once in Terminal, then open it again:
  `xattr -dr com.apple.quarantine "/Applications/TKN View.app"`.

</details>

Then open *Settings* → *Connections* and connect Claude Code and Codex: a
card appears after your next message.

## Is it for you?

TKN View is for people who use their subscription mainly through **Claude
Code in a terminal** and **Codex** (CLI, IDE extension or app), on one or
more computers. It reads its numbers from those tools, so:

- If you work mostly in the **Claude app or claude.ai**, there is little to
  read: the limits refresh only when Claude Code runs on one of your
  computers, and in Stats your chat use shows up as "Outside TKN View".
- **Claude Code in VS Code or the desktop app's Code tab** counts in Stats,
  but doesn't report the limits, so the cards stay as old as your last
  Claude Code reply in a terminal.
- **Codex** is read the same way wherever you use it.

## Features

- **One card per account**: a work and a personal Claude, plus Codex, each
  with its 5-hour (S) and weekly (W) limit left, the time to each reset,
  and which computer the numbers came from.
- **Always at hand**: one click on the menu bar or tray icon. On macOS the
  number next to the icon follows the account you pick.
- **All your computers**: use Claude Code on your laptop, see it on your
  desktop. A new computer joins with a one-time pairing code.
- **Stats**: the 5-hour window, the week, a day or longer, as a share of
  the limit, a cost at API list prices, or tokens; split by project,
  session, model, effort and computer. A heads-up appears when a tool's
  logs change in a way that could make the numbers wrong.
- **Private by design**: no login of its own, no tokens read, nothing sent
  to us (see below).

## How it works

```mermaid
%%{init: {"theme": "base", "themeVariables": {"primaryColor": "#1a1d23", "primaryTextColor": "#f4f5f7", "primaryBorderColor": "#5cf096", "lineColor": "#ffbf3c", "fontFamily": "system-ui, sans-serif"}}}%%
flowchart LR
  CC["Claude Code<br/>status line"] --> APP
  CX["Codex<br/>app-server"] --> APP
  LOGS["Claude Code and Codex<br/>logs on this computer"] -- Stats --> APP
  APP["TKN View"] -- encrypted --> SYNC[("Your own relay<br/>or a shared folder")]
  SYNC -- encrypted --> OTHER["TKN View on<br/>your other computers"]
```

Claude Code hands its limits to TKN View through a small status-line hook
after each reply; Codex reports them through its own local `app-server`.
Settings → Connections adds the hooks for you, shows exactly what it
changes and keeps a backup. Stats reads the session logs both tools already
keep on your computer.

To share the numbers between computers, TKN View encrypts them and either
sends them through a tiny relay you deploy to your own free Cloudflare
account (code and a step-by-step guide included), or drops them in a
folder your computers already share (OneDrive, iCloud Drive, Dropbox,
Google Drive, Syncthing). The key never leaves your computers' credential
stores.

## Privacy: what it sends, and where

| What | Where to | When |
|---|---|---|
| Your limits and stats, encrypted (accounts as opaque ids, never e-mails) | your own relay or shared folder | only if you turn on sync |
| A check for a newer version | GitHub (this repo's releases) | a minute after start, then every 6 hours |
| Your bug report or idea: your text, a name or e-mail only if you type one, and the technical details shown in the form if you leave them ticked | the maintainer's inbox (a hash of your IP address is kept a day, for the rate limits) | only when you press Send |
| Nothing else | | |

TKN View never reads a login or token, never calls a provider's usage
endpoint, and has no analytics. Codex's `app-server`, which TKN View
starts, asks OpenAI for your limits itself, as Codex always does. One
optional feature, *Name untitled sessions with Claude* (off by default),
asks Claude Code for a short title from the first prompts of an untitled
session; it spends a little of your limit.

## FAQ

**The numbers are old.** Claude Code reports the limits only after a reply
in a terminal; the card shows when its numbers are from. Codex is checked
every few minutes.

**I have two Claude logins on one computer.** Add the second login's config
folder in Settings (*Another Claude login on this computer*).

**Why is a share marked ≈?** The providers report the limit as a whole;
TKN View splits each rise between the replies made in between, so a
project's share is an estimate. Stats keeps time in quarter hours, so it
can be off by a little where a limit resets partway through one.
Computers that sync work out the same split, except for days one of them
missed: while it was away for more than 8 days, or before it joined. The
limits left on the cards come straight from Claude and Codex.

**Is my Stats history safe across updates?** Before a new version first
opens Stats, it keeps a copy of your history exactly as the previous
version left it (the newest three, in a `backups` folder next to
`stats.json`), so nothing an update does to it is lost for good.

**Does it work with the Claude desktop app or claude.ai?** It can't read
them: see [Is it for you?](#is-it-for-you)

<details>
<summary><b>Development</b>: build from source, tests</summary>

Needs Node.js and Rust (1.92 or newer).

```sh
npm install
npm run demo         # sample numbers, touches no logins
npm run dev          # real data, as "TKN View Dev" (a separate test copy)
npm run build        # installable app
```

TKN View Dev has its own name, icon, settings and sync identity, and makes no
calls to the providers while TKN View is checking: pause TKN View first
(tray menu, the panel's pause button, or `tknview pause`).

```sh
tknview pause | resume | status   # also works while the app runs
tknview update                    # check for a newer version and install it
```

Every test is a scenario: what to do and what to expect.

```sh
npm test             # Rust unit tests + screen tests (Playwright)
npm run test:e2e     # the real app end to end, through WebDriver (Windows)
```

The end-to-end tests run the real app with sample data and a throwaway
settings folder: they touch no login, provider or real setting. They
include two copies of the app pairing through their own Settings windows
and syncing through a shared folder.

</details>

## How it's built

TKN View is a [Tauri 2](https://tauri.app) app: a Rust core (reading the
tools' data, sync, encryption, updates) and a small web front end in plain
HTML, CSS and JavaScript, with no framework. The sync relay is a
Cloudflare Worker.

It was built with AI coding assistants as pair programmers: one writes, a
second model reviews every security-relevant change (pairing, encryption,
editing other apps' config files), and no change in behaviour ships
without automated tests in the layer that can check it: Rust unit tests
for the data rules, screen tests for what each window shows, and
end-to-end tests that drive the real app.

## Contributing

Bug reports and ideas are welcome in [Issues](../../issues). For a change
in behaviour, please open an issue first.

## License

[MIT](LICENSE) © 2026 Mathias Kurin (M4kuWo)
