//! Claude Code's session logs: `<config folder>/projects/<project>/<session>.jsonl`.
//! Each assistant reply carries its model, effort, token usage, time and
//! working folder; a `session-owner` line names the login the session ran
//! under (replies themselves don't). Also, to name a session Claude Code
//! left untitled: the names of files it changed (file-history lines), the
//! tools it used (`tools-used`) and its git branch. Only those fields are
//! read; message text never is (the opt-in model title, `stats::namer`,
//! reads first prompts on its own).

use super::{Event, Tokens};
use chrono::{DateTime, Utc};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub enum Line {
    Reply(Event),
    /// Claude Code's own title for a session.
    Title { session: String, title: String },
    /// The login (`accountUuid`) a session ran under.
    Owner { session: String, account_uuid: String },
    /// Files the session changed, as the log names them (no session id on
    /// these lines: the file's own name is the session).
    Files(Vec<String>),
    /// The tools a session has used so far.
    Tools { session: String, tools: Vec<String> },
    /// The git branch a session works on.
    Branch { session: String, branch: String },
    /// A reply that couldn't be read: a field it relies on is missing or
    /// changed (a sign the log format changed, `stats::health`).
    Unreadable { at: Option<DateTime<Utc>> },
}

fn n(v: &Value) -> u64 {
    v.as_u64().unwrap_or(0)
}

fn s(v: &Value) -> Option<String> {
    v.as_str().filter(|x| !x.is_empty()).map(str::to_string)
}

/// The first thing a line says (see `parse_line`).
#[cfg(test)]
pub fn parse(line: &str) -> Option<Line> {
    parse_line(line).into_iter().next()
}

/// Everything a line says: a reply also names its session's branch.
pub fn parse_line(line: &str) -> Vec<Line> {
    let Ok(v) = serde_json::from_str::<Value>(line) else { return vec![] };
    let mut out: Vec<Line> = parse_value(&v).into_iter().collect();
    if out.is_empty() && looks_like_reply(&v) {
        let at = v["timestamp"].as_str().and_then(|t| DateTime::parse_from_rfc3339(t).ok()).map(|d| d.with_timezone(&Utc));
        return vec![Line::Unreadable { at }];
    }
    if let (Some("assistant"), Some(session), Some(branch)) = (v["type"].as_str(), s(&v["sessionId"]), s(&v["gitBranch"])) {
        if !out.is_empty() {
            out.push(Line::Branch { session, branch });
        }
    }
    out
}

/// An assistant line from a model that ran: it should have been read.
fn looks_like_reply(v: &Value) -> bool {
    v["type"] == "assistant" && v["message"].is_object() && !v["message"]["model"].as_str().is_some_and(|m| m.starts_with('<'))
}

fn parse_value(v: &Value) -> Option<Line> {
    match v["type"].as_str()? {
        "assistant" => {
            let m = &v["message"];
            let u = &m["usage"];
            if !u.is_object() {
                return None;
            }
            let model = m["model"].as_str()?;
            if model.starts_with('<') {
                return None; // "<synthetic>": written by Claude Code itself, no model ran
            }
            let id = m["id"].as_str()?;
            let at: DateTime<Utc> = DateTime::parse_from_rfc3339(v["timestamp"].as_str()?).ok()?.with_timezone(&Utc);
            let cc = &u["cache_creation"];
            let (w5, w1) = if cc.is_object() {
                (n(&cc["ephemeral_5m_input_tokens"]), n(&cc["ephemeral_1h_input_tokens"]))
            } else {
                (n(&u["cache_creation_input_tokens"]), 0)
            };
            Some(Line::Reply(Event {
                provider: "claude",
                at,
                // The message id alone: copies with and without a request id are one reply.
                key: format!("claude:{id}"),
                session: s(&v["sessionId"]).unwrap_or_default(),
                cwd: s(&v["cwd"]),
                project: None,
                model: model.to_string(),
                effort: s(&v["effort"]),
                tokens: Tokens {
                    input: n(&u["input_tokens"]),
                    output: n(&u["output_tokens"]),
                    cache_write_5m: w5,
                    cache_write_1h: w1,
                    cache_read: n(&u["cache_read_input_tokens"]),
                    reasoning: n(&u["output_tokens_details"]["thinking_tokens"]),
                },
            }))
        }
        "ai-title" => Some(Line::Title { session: s(&v["sessionId"])?, title: s(&v["aiTitle"])? }),
        "session-owner" => Some(Line::Owner { session: s(&v["sessionId"])?, account_uuid: s(&v["accountUuid"])? }),
        "file-history-snapshot" => {
            let files: Vec<String> = v["snapshot"]["trackedFileBackups"].as_object()?.keys().cloned().collect();
            (!files.is_empty()).then_some(Line::Files(files))
        }
        "file-history-delta" => Some(Line::Files(vec![s(&v["trackingPath"])?])),
        "tools-used" => {
            let tools: Vec<String> = v["tools"].as_array()?.iter().filter_map(s).collect();
            Some(Line::Tools { session: s(&v["sessionId"])?, tools })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REPLY: &str = r#"{"type":"assistant","timestamp":"2026-12-13T10:00:05.123Z","sessionId":"s-1","cwd":"/work/sample-app","gitBranch":"main","effort":"medium","requestId":"req_1","message":{"id":"msg_1","model":"claude-opus-5-5","role":"assistant","content":[{"type":"text","text":"never read"}],"usage":{"input_tokens":10,"output_tokens":200,"cache_read_input_tokens":5000,"cache_creation_input_tokens":300,"cache_creation":{"ephemeral_5m_input_tokens":100,"ephemeral_1h_input_tokens":200},"output_tokens_details":{"thinking_tokens":150}}}}"#;

    #[test]
    fn a_reply_gives_its_model_effort_tokens_and_folder() {
        let Some(Line::Reply(e)) = parse(REPLY) else { panic!() };
        assert_eq!(e.key, "claude:msg_1");
        let no_request = REPLY.replace(r#""requestId":"req_1","#, "");
        let Some(Line::Reply(e2)) = parse(&no_request) else { panic!() };
        assert_eq!(e2.key, e.key); // the same reply, however it was copied
        assert_eq!(e.session, "s-1");
        assert_eq!(e.cwd.as_deref(), Some("/work/sample-app"));
        assert_eq!(e.model, "claude-opus-5-5");
        assert_eq!(e.effort.as_deref(), Some("medium"));
        assert_eq!(e.tokens, Tokens { input: 10, output: 200, cache_write_5m: 100, cache_write_1h: 200, cache_read: 5000, reasoning: 150 });
        assert_eq!(e.at.to_rfc3339(), "2026-12-13T10:00:05.123+00:00");
    }

    #[test]
    fn a_reply_missing_a_field_it_relies_on_is_flagged_not_counted() {
        let at = DateTime::parse_from_rfc3339("2026-12-13T10:00:05.123Z").unwrap().with_timezone(&Utc);
        for broken in [
            REPLY.replace(r#""usage":{"#, r#""tokens":{"#),          // usage renamed
            REPLY.replace(r#""id":"msg_1","#, ""),                   // no message id
            REPLY.replace(r#""model":"claude-opus-5-5","#, r#""model":5,"#), // model not a name
        ] {
            assert_eq!(parse_line(&broken), vec![Line::Unreadable { at: Some(at) }], "{broken}");
        }
        let bad_time = REPLY.replace("2026-12-13T10:00:05.123Z", "yesterday");
        assert_eq!(parse_line(&bad_time), vec![Line::Unreadable { at: None }]);
        // Claude Code's own notes ("<synthetic>") ran no model: nothing to flag.
        assert!(parse_line(&REPLY.replace(r#""usage":{"#, r#""tokens":{"#).replace("claude-opus-5-5", "<synthetic>")).is_empty());
    }

    #[test]
    fn older_logs_without_the_cache_split_count_writes_as_5_minutes() {
        let line = REPLY.replace(r#","cache_creation":{"ephemeral_5m_input_tokens":100,"ephemeral_1h_input_tokens":200}"#, "");
        let Some(Line::Reply(e)) = parse(&line) else { panic!() };
        assert_eq!((e.tokens.cache_write_5m, e.tokens.cache_write_1h), (300, 0));
    }

    #[test]
    fn what_a_session_did_is_read_without_its_text() {
        assert_eq!(parse_line(REPLY)[1], Line::Branch { session: "s-1".into(), branch: "main".into() });
        assert_eq!(
            parse(r#"{"type":"file-history-snapshot","messageId":"m","snapshot":{"messageId":"m","trackedFileBackups":{"src/app.rs":{"version":1}},"timestamp":"t"}}"#),
            Some(Line::Files(vec!["src/app.rs".into()]))
        );
        assert_eq!(parse(r#"{"type":"file-history-snapshot","messageId":"m","snapshot":{"trackedFileBackups":{}}}"#), None);
        assert_eq!(parse(r#"{"type":"file-history-delta","trackingPath":"docs/notes.md","backup":{}}"#), Some(Line::Files(vec!["docs/notes.md".into()])));
        assert_eq!(
            parse(r#"{"type":"tools-used","tools":["Bash","mcp__claude_ai_Slack__slack_read_thread"],"sessionId":"s-1"}"#),
            Some(Line::Tools { session: "s-1".into(), tools: vec!["Bash".into(), "mcp__claude_ai_Slack__slack_read_thread".into()] })
        );
    }

    #[test]
    fn titles_are_read_and_everything_else_is_skipped() {
        assert_eq!(
            parse(r#"{"type":"ai-title","sessionId":"s-1","aiTitle":"Fix the tray icon"}"#),
            Some(Line::Title { session: "s-1".into(), title: "Fix the tray icon".into() })
        );
        assert_eq!(
            parse(r#"{"type":"session-owner","sessionId":"s-1","accountUuid":"uuid-a","organizationUuid":"org"}"#),
            Some(Line::Owner { session: "s-1".into(), account_uuid: "uuid-a".into() })
        );
        assert_eq!(parse(r#"{"type":"session-owner","sessionId":"s-1"}"#), None);
        assert_eq!(parse(r#"{"type":"user","message":{"role":"user","content":"hello"}}"#), None);
        assert_eq!(parse(&REPLY.replace("claude-opus-5-5", "<synthetic>")), None);
        assert_eq!(parse(r#"{"type":"assistant","message":{"id":"m","model":"x"}}"#), Some(Line::Unreadable { at: None })); // no usage: flagged, not counted
        assert_eq!(parse("not json"), None);
        assert_eq!(parse(&REPLY[..REPLY.len() - 3]), None); // a line still being written
    }
}
