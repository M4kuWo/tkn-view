//! Model titles (opt-in, `Config::model_titles`, off by default): a Claude
//! Code session left without a title is named once by a small model, from
//! its first few prompts. The only place the app reads prompt text: only
//! while the option is on, only for this call, never kept.
//!
//! The call: `claude -p --model haiku` with no tools, no MCP servers, no
//! hooks and no saved session, run under the session's own config folder
//! (so the same login pays). Measured 2026-12-14: about 2 s, about $0.0004
//! at list price per title.

use super::{Stats, UNATTRIBUTED};
use chrono::{DateTime, Duration, Utc};
use serde_json::Value;
use std::collections::BTreeMap;

/// A session is named once it has been quiet this long (it may still get
/// Claude Code's own title meanwhile).
pub const QUIET_MINUTES: i64 = 30;
/// Sessions older than this aren't named.
pub const RECENT_DAYS: i64 = 3;
/// At most this many titles a day.
pub const PER_DAY: usize = 40;
/// Prompts sent, and how much of each.
const PROMPTS: usize = 3;
const PROMPT_CHARS: usize = 400;

pub const SYSTEM: &str = "You name coding sessions. You get the first prompts of one session. \
Reply with only a title of 3 to 7 words in sentence case, no quotes, no period, \
in the language of the prompts.";

/// A session to name: its id and the account it ran under.
#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    pub session: String,
    pub account: String,
}

/// This computer's Claude sessions without any title, quiet for
/// `QUIET_MINUTES`, from the last `RECENT_DAYS`, with 2+ replies, not tried
/// before; newest first. Empty once `PER_DAY` were tried in the last day.
pub fn candidates(stats: &Stats, me: &str, now: DateTime<Utc>) -> Vec<Candidate> {
    let tried_today = stats.model_tried.values().filter(|&&at| at > now - Duration::days(1)).count();
    if tried_today >= PER_DAY {
        return vec![];
    }
    // session -> (last slice start, replies, account)
    let mut seen: BTreeMap<&str, (DateTime<Utc>, u64, &str)> = BTreeMap::new();
    for (k, v) in &stats.slices {
        if k.day || k.provider != "claude" || k.computer != me || k.session.is_empty() || k.project == UNATTRIBUTED || k.account.is_empty() {
            continue;
        }
        let e = seen.entry(k.session.as_str()).or_insert((k.start, 0, k.account.as_str()));
        if k.start > e.0 {
            e.0 = k.start;
        }
        e.1 += v.replies;
    }
    let quiet = now - Duration::minutes(QUIET_MINUTES + super::SLICE_MINUTES);
    let oldest = now - Duration::days(RECENT_DAYS);
    let mut out: Vec<(DateTime<Utc>, Candidate)> = seen
        .into_iter()
        .filter(|(s, (last, replies, _))| {
            *replies >= 2
                && *last <= quiet
                && *last >= oldest
                && !stats.titles.contains_key(*s)
                && !stats.model_titles.contains_key(*s)
                && !stats.model_tried.contains_key(*s)
        })
        .map(|(s, (last, _, account))| (last, Candidate { session: s.to_string(), account: account.to_string() }))
        .collect();
    out.sort_by(|a, b| b.0.cmp(&a.0));
    out.into_iter().map(|(_, c)| c).take(PER_DAY - tried_today).collect()
}

/// The first prompts the user typed in a session log: not commands or
/// notes Claude Code adds (they start with "<"), not tool results, not
/// side chains. Each cut to `PROMPT_CHARS`.
pub fn first_prompts(log: &str) -> Vec<String> {
    let mut out = vec![];
    for line in log.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        if v["type"] != "user" || v["isMeta"] == true || v["isSidechain"] == true {
            continue;
        }
        let c = &v["message"]["content"];
        let text = match c {
            Value::String(s) => s.clone(),
            Value::Array(parts) => parts
                .iter()
                .filter(|p| p["type"] == "text")
                .filter_map(|p| p["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n"),
            _ => continue,
        };
        let text = text.trim();
        if text.is_empty() || text.starts_with('<') {
            continue;
        }
        out.push(text.chars().take(PROMPT_CHARS).collect());
        if out.len() == PROMPTS {
            break;
        }
    }
    out
}

/// What goes to the model (on stdin, never in the command line).
pub fn request(prompts: &[String]) -> String {
    let mut s = String::from("First prompts of a coding session:\n");
    for (i, p) in prompts.iter().enumerate() {
        s += &format!("{}. {}\n", i + 1, p.replace('\n', " "));
    }
    s
}

/// The title from `claude -p --output-format json`: its `result`, first
/// line, without quotes, marks or a final period; None if it isn't one.
pub fn title_from(stdout: &str) -> Option<String> {
    let v: Value = serde_json::from_str(stdout.trim()).ok()?;
    if v["is_error"] == true {
        return None;
    }
    let line = v["result"].as_str()?.lines().map(str::trim).find(|l| !l.is_empty())?;
    let t = line
        .trim_start_matches(|c: char| c == '#' || c == '*' || c.is_whitespace())
        .trim_matches(|c: char| c == '"' || c == '\'' || c == '*' || c == '`' || c == '“' || c == '”')
        .trim_end_matches('.')
        .trim();
    let words = t.split_whitespace().count();
    let t: String = t.chars().filter(|c| !c.is_control()).take(60).collect();
    let t = t.trim_end().to_string();
    (t.chars().count() >= 3 && (1..=12).contains(&words) && !crate::config::has_email(&t)).then_some(t)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stats::{SliceKey, SliceValue};

    fn t(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
    }

    fn slice(s: &mut Stats, at: &str, computer: &str, session: &str, replies: u64) {
        let k = SliceKey {
            start: t(at),
            provider: "claude".into(),
            account: "acc".into(),
            computer: computer.into(),
            project: "example.com/someone/app".into(),
            session: session.into(),
            model: "claude-haiku-5-5".into(),
            effort: String::new(),
            day: false,
        };
        s.slices.insert(k, SliceValue { replies, ..Default::default() });
    }

    #[test]
    fn only_quiet_recent_untitled_sessions_of_this_computer_are_named_once() {
        let now = t("2026-12-14T12:00:00Z");
        let mut s = Stats::default();
        slice(&mut s, "2026-12-14T10:00:00Z", "pc", "quiet", 3);
        slice(&mut s, "2026-12-14T09:00:00Z", "pc", "older", 3);
        slice(&mut s, "2026-12-14T11:45:00Z", "pc", "busy", 3); // still going
        slice(&mut s, "2026-12-14T10:00:00Z", "pc", "one-reply", 1);
        slice(&mut s, "2026-12-10T10:00:00Z", "pc", "old", 3);
        slice(&mut s, "2026-12-14T10:00:00Z", "laptop", "theirs", 3);
        slice(&mut s, "2026-12-14T10:00:00Z", "pc", "titled", 3);
        s.set_title("titled", "Fix the tray icon");
        slice(&mut s, "2026-12-14T10:00:00Z", "pc", "tried", 3);
        s.model_tried.insert("tried".into(), t("2026-12-14T10:30:00Z"));
        let got: Vec<String> = candidates(&s, "pc", now).into_iter().map(|c| c.session).collect();
        assert_eq!(got, vec!["quiet", "older"]);
        assert_eq!(candidates(&s, "pc", now)[0].account, "acc");
    }

    #[test]
    fn no_more_than_the_daily_number() {
        let now = t("2026-12-14T12:00:00Z");
        let mut s = Stats::default();
        slice(&mut s, "2026-12-14T10:00:00Z", "pc", "quiet", 3);
        for i in 0..PER_DAY {
            s.model_tried.insert(format!("x{i}"), now - Duration::hours(2));
        }
        assert!(candidates(&s, "pc", now).is_empty());
    }

    #[test]
    fn first_prompts_skip_commands_notes_tool_results_and_side_chains() {
        let log = [
            r#"{"type":"user","message":{"role":"user","content":"<command-name>/clear</command-name>"}}"#,
            r#"{"type":"user","isMeta":true,"message":{"role":"user","content":"Caveat: something"}}"#,
            r#"{"type":"user","message":{"role":"user","content":"Make the scrollbar dark"}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"never sent"}]}}"#,
            r#"{"type":"user","message":{"role":"user","content":[{"type":"tool_result","content":"output"}]}}"#,
            r#"{"type":"user","isSidechain":true,"message":{"role":"user","content":"a subagent's task"}}"#,
            r#"{"type":"user","message":{"role":"user","content":[{"type":"text","text":"Also add a test"},{"type":"image"}]}}"#,
            "not json",
        ]
        .join("\n");
        assert_eq!(first_prompts(&log), vec!["Make the scrollbar dark", "Also add a test"]);
        let long = format!(r#"{{"type":"user","message":{{"content":"{}"}}}}"#, "x".repeat(1000));
        assert_eq!(first_prompts(&long)[0].len(), PROMPT_CHARS);
        assert_eq!(request(&["a\nb".into(), "c".into()]), "First prompts of a coding session:\n1. a b\n2. c\n");
    }

    #[test]
    fn the_reply_becomes_a_clean_title_or_nothing() {
        let r = |s: &str| title_from(&serde_json::json!({"result": s, "is_error": false}).to_string());
        assert_eq!(r("Dark theme scrollbar fix for settings").as_deref(), Some("Dark theme scrollbar fix for settings"));
        assert_eq!(r("\"Dark scrollbar.\"\n\nMore text").as_deref(), Some("Dark scrollbar"));
        assert_eq!(r("## **Fix tray icon**").as_deref(), Some("Fix tray icon"));
        assert_eq!(r(""), None);
        assert_eq!(r("ok"), None);
        assert_eq!(r(&"word ".repeat(20)), None);
        assert_eq!(r("Mail someone@example.com"), None);
        assert_eq!(title_from(r#"{"result":"Fine title","is_error":true}"#), None);
        assert_eq!(title_from("not json"), None);
    }
}
