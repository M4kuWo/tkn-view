# TKN View

A small menu bar (macOS) / tray (Windows) app that shows, for each AI
subscription account, how much is **left** of the 5-hour session and weekly
limits, and when each resets. It works across several computers and several
accounts (e.g. a work and a personal Claude, plus Codex).

<p align="center">
  <img src="screenshots/panel.png" width="400" alt="The panel: one card per account, with the 5-hour (S) and weekly (W) limits left and when each resets">
  &nbsp;
  <img src="screenshots/stats.png" width="400" alt="Stats: this week's share of the weekly limit, by day and by project">
</p>
<p align="center"><sub>Sample data.</sub></p>

## Is it for you?

TKN View is built for people who use their subscription mainly through
**Claude Code in a terminal** and **Codex** (CLI, IDE extension or app), on
one or more computers. It reads its numbers from those tools on your
computer, so:

- If you work mostly in the **Claude app or claude.ai** (chat, desktop or
  phone), TKN View has little to read: the limits it shows refresh only
  when Claude Code runs on one of your computers, and in Stats your chat use
  shows up only as "Outside TKN View".
- **Claude Code in VS Code or the desktop app's Code tab** counts in Stats
  (cost and tokens), but those don't report the limit, so the numbers on the
  cards stay as old as your last Claude Code reply in a terminal.
- Codex is read the same way wherever you use it, its app included.

## What it does

- **One card per account**: session (S) and weekly (W) limits left, with reset
  countdowns, and which computer the numbers came from.
- **In the menu bar or tray**: one click opens the panel. On macOS the
  number next to the icon follows one account you pick, marked S or W for
  its lower window.
- **Stats: where the usage went**: per account, for the 5-hour window, the
  week, a day or longer, split by project, session, model, effort and
  computer, as a share of the limit, an estimated cost at API list prices,
  or tokens. Use from elsewhere (the Claude apps, cloud sessions, computers
  without TKN View) shows up as "Outside TKN View". A heads-up appears when
  a tool's logs change in a way that could make the numbers wrong.
- **Reads only official local sources**: Claude Code's status line and its
  saved `/usage` result, and Codex's `codex app-server`. TKN View holds no
  login of its own, reads no tokens, and never probes a provider to find its
  limits.
- **Syncs between your computers** (optional, all encrypted, none run by us):
  - *Your own sync server*: a tiny server you deploy to your own free
    Cloudflare account (code and a step-by-step guide included).
  - *A shared folder*: any folder your computers already share (OneDrive,
    iCloud Drive, Dropbox, Google Drive, Syncthing). Files are sealed with
    a key that never leaves your computers' credential stores.
  - New computers join with a one-time pairing code.
- **Privacy by default**: accounts are shared as opaque ids, never e-mail
  addresses; each account has its own "share" switch.
- **Settings**: names, order, sharing, hidden accounts, and extra Claude
  config folders.

## Install

Download the latest version from the [Releases](../../releases) page:
the `.exe` installer for Windows, the `.dmg` for macOS. The app updates
itself from then on.

The builds aren't code-signed (yet), so the first install shows a warning:

- **Windows**: SmartScreen says it protected your PC: choose *More info* →
  *Run anyway*.
- **macOS**: drag TKN View to Applications and open it once; macOS says it
  can't check it. Then open *System Settings* → *Privacy & Security*,
  scroll to the message about TKN View, choose *Open Anyway* and confirm
  (on macOS 14 or older, right-click the app → *Open* works too). If macOS
  calls the app *damaged*, run this once in Terminal, then open it again:
  `xattr -dr com.apple.quarantine "/Applications/TKN View.app"`.

## Build from source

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

Updates are signed: an installed copy only accepts a version whose
signature matches the public key built into it. Settings → *About and
updates* shows the version, and each synced computer's version.

## Tests

Every test is a scenario: what to do and what to expect.

```sh
npm test             # Rust unit tests + screen tests (Playwright)
npm run test:e2e     # the real app end to end, through WebDriver (Windows)
```

The end-to-end tests run the real app with sample data and a throwaway
settings folder: they touch no login, provider, or real setting. They
include two copies of the app pairing through their own Settings windows
and syncing through a shared folder.

## How it's built

TKN View is built with [Tauri 2](https://tauri.app) (Rust + a web view).
It's developed with AI coding assistants as pair programmers. Every
security-relevant change (pairing, encryption, editing other apps' config
files) goes through an independent review by a second AI model, and every
change in behaviour comes with automated tests before it ships.

## License

See [LICENSE](LICENSE).
