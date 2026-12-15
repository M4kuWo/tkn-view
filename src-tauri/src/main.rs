// Hide the console window on Windows release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // `tknview hook statusline` / `hook codex-notify`: run by Claude Code /
    // Codex (Settings > Connect), then exit without starting the app.
    if let Some(code) = tknview_lib::run_hook() {
        std::process::exit(code);
    }
    tknview_lib::run()
}
