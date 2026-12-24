//! Codex's session logs: `<CODEX_HOME>/sessions/**/*.jsonl`. A response's
//! tokens appear in a `token_usage_record` and again in the `token_count`
//! event (older logs have only the latter). Both carry the session's
//! running total, so the reply is keyed by session + running total and
//! counted once whichever lines a log has. Limit readings come from
//! `token_count`; session, folder, repo and login from `session_meta`;
//! model and effort from the newest `turn_context`.

use super::project::{self, Project};
use super::{Event, LimitSample, Tokens, WindowUse};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// What a file has said so far, carried from line to line (and between
/// reads of a growing file). Holds the derived project, never the remote
/// address (it can contain a login).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FileContext {
    pub session: String,
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_label: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    /// Codex's id for the login that started the session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub creator: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Line {
    Reply(Event),
    Limits(LimitSample),
    /// A usage or limits line that couldn't be read: a field it relies on
    /// is missing or changed (`stats::health`).
    Unreadable { at: Option<DateTime<Utc>> },
}

fn n(v: &Value) -> u64 {
    v.as_u64().unwrap_or(0)
}

fn s(v: &Value) -> Option<String> {
    v.as_str().filter(|x| !x.is_empty()).map(str::to_string)
}

fn window(v: &Value) -> Option<WindowUse> {
    Some(WindowUse {
        used_percent: v.get("used_percent")?.as_f64()?,
        resets_at: v["resets_at"].as_i64().and_then(|t| DateTime::from_timestamp(t, 0)),
    })
}

/// Codex's input count includes the cached and cache-written parts.
fn tokens(u: &Value) -> Tokens {
    let input = n(&u["input_tokens"]);
    let cached = n(&u["cached_input_tokens"]);
    let written = n(&u["cache_write_input_tokens"]);
    Tokens {
        input: input.saturating_sub(cached).saturating_sub(written),
        output: n(&u["output_tokens"]),
        cache_write_5m: written,
        cache_write_1h: 0,
        cache_read: cached,
        reasoning: n(&u["reasoning_output_tokens"]),
    }
}

fn reply(ctx: &FileContext, at: DateTime<Utc>, session_hint: Option<String>, running_total: &Value, usage: &Value) -> Option<Line> {
    let total = running_total.as_u64()?;
    let session = if ctx.session.is_empty() { session_hint? } else { ctx.session.clone() };
    Some(Line::Reply(Event {
        provider: "codex",
        at,
        key: format!("codex:{session}:{total}"),
        session,
        cwd: ctx.cwd.clone(),
        project: match (&ctx.project_id, &ctx.project_label) {
            (Some(id), Some(label)) => Some(Project { id: id.clone(), label: label.clone() }),
            _ => None,
        },
        model: ctx.model.clone().unwrap_or_default(),
        effort: ctx.effort.clone(),
        tokens: tokens(usage),
    }))
}

pub fn parse(line: &str, ctx: &mut FileContext) -> Vec<Line> {
    let Ok(v) = serde_json::from_str::<Value>(line) else { return vec![] };
    let p = &v["payload"];
    let at = DateTime::parse_from_rfc3339(v["timestamp"].as_str().unwrap_or("")).ok().map(|d| d.with_timezone(&Utc));
    match v["type"].as_str().unwrap_or("") {
        "session_meta" => {
            ctx.session = s(&p["id"]).unwrap_or_default();
            ctx.cwd = s(&p["cwd"]);
            let proj = s(&p["git"]["repository_url"]).as_deref().and_then(project::from_url);
            ctx.project_id = proj.as_ref().map(|x| x.id.clone());
            ctx.project_label = proj.map(|x| x.label);
            ctx.creator = s(&p["creator_account_id"]);
            vec![]
        }
        "turn_context" => {
            if let Some(m) = s(&p["model"]) {
                ctx.model = Some(m);
            }
            ctx.effort = s(&p["effort"]);
            if let Some(cwd) = s(&p["cwd"]) {
                ctx.cwd = Some(cwd);
            }
            vec![]
        }
        "token_usage_record" => {
            let Some(at) = at else { return vec![Line::Unreadable { at: None }] };
            vec![reply(ctx, at, s(&p["session_id"]), &p["thread_token_usage"]["total_tokens"], &p["usage"]).unwrap_or(Line::Unreadable { at: Some(at) })]
        }
        "event_msg" if p["type"] == "token_count" => {
            let Some(at) = at else { return vec![] };
            let mut out = vec![];
            let info = &p["info"];
            if info.is_object() {
                match reply(ctx, at, None, &info["total_token_usage"]["total_tokens"], &info["last_token_usage"]) {
                    Some(l) => out.push(l),
                    None => out.push(Line::Unreadable { at: Some(at) }),
                }
            }
            // Which reading is which window: by its length, not its position.
            // Only Codex's own limit (`limit_id` "codex", or none said): another
            // limit's lower numbers would look like usage falling.
            let r = &p["rate_limits"];
            static NONE: Value = Value::Null;
            let r = if r["limit_id"].as_str().is_none_or(|id| id == "codex") { r } else { &NONE };
            let (mut session, mut weekly) = (None, None);
            for w in [&r["primary"], &r["secondary"]] {
                let Some(use_) = window(w) else { continue };
                match w["window_minutes"].as_i64() {
                    Some(m) if m <= 24 * 60 => session = Some(use_),
                    Some(_) => weekly = Some(use_),
                    None => {}
                }
            }
            if session.is_none() && weekly.is_none() && r["primary"].is_object() {
                out.push(Line::Unreadable { at: Some(at) });
            }
            if session.is_some() || weekly.is_some() {
                let plan = r["plan_type"].as_str().filter(|p| !p.is_empty()).map(str::to_string);
                out.push(Line::Limits(LimitSample { provider: "codex", at, session, weekly, plan }));
            }
            out
        }
        _ => vec![],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const META: &str = r#"{"timestamp":"2026-12-13T09:00:00Z","type":"session_meta","payload":{"id":"th-1","cwd":"/work/sample-app","creator_account_id":"cx-a","git":{"branch":"main","repository_url":"https://user:token@example.com/someone/sample-app.git"}}}"#;
    const TURN: &str = r#"{"timestamp":"2026-12-13T09:00:01Z","type":"turn_context","payload":{"model":"gpt-sample","effort":"high","cwd":"/work/sample-app"}}"#;
    const USAGE: &str = r#"{"timestamp":"2026-12-13T09:00:30Z","type":"token_usage_record","payload":{"response_id":"resp_1","session_id":"th-1","usage":{"input_tokens":1000,"cached_input_tokens":700,"cache_write_input_tokens":100,"output_tokens":50,"reasoning_output_tokens":30,"total_tokens":1050},"thread_token_usage":{"total_tokens":1050}}}"#;
    const COUNT: &str = r#"{"timestamp":"2026-12-13T09:00:30Z","type":"event_msg","payload":{"type":"token_count","info":{"last_token_usage":{"input_tokens":1000,"cached_input_tokens":700,"cache_write_input_tokens":100,"output_tokens":50,"reasoning_output_tokens":30},"total_token_usage":{"total_tokens":1050}},"rate_limits":{"primary":{"used_percent":12.5,"window_minutes":300,"resets_at":1797152400},"secondary":{"used_percent":40.0,"window_minutes":10080,"resets_at":1797670800}}}}"#;

    fn ctx_after_meta() -> FileContext {
        let mut ctx = FileContext::default();
        assert!(parse(META, &mut ctx).is_empty());
        assert!(parse(TURN, &mut ctx).is_empty());
        ctx
    }

    #[test]
    fn a_response_takes_the_session_project_model_and_effort_before_it() {
        let mut ctx = ctx_after_meta();
        let [Line::Reply(e)] = &parse(USAGE, &mut ctx)[..] else { panic!() };
        assert_eq!(e.key, "codex:th-1:1050");
        assert_eq!(e.cwd.as_deref(), Some("/work/sample-app"));
        assert_eq!(e.project, Some(Project { id: "example.com/someone/sample-app".into(), label: "sample-app".into() }));
        assert_eq!((e.model.as_str(), e.effort.as_deref()), ("gpt-sample", Some("high")));
        assert_eq!(e.tokens, Tokens { input: 200, output: 50, cache_write_5m: 100, cache_write_1h: 0, cache_read: 700, reasoning: 30 });
        assert_eq!(ctx.creator.as_deref(), Some("cx-a"));
        // the remote address (with its login) is not kept
        assert!(!serde_json::to_string(&ctx).unwrap().contains("token"));
    }

    #[test]
    fn both_lines_of_one_response_give_the_same_reply() {
        let mut ctx = ctx_after_meta();
        let [Line::Reply(from_record)] = &parse(USAGE, &mut ctx)[..] else { panic!() };
        let lines = parse(COUNT, &mut ctx);
        let [Line::Reply(from_count), Line::Limits(l)] = &lines[..] else { panic!() };
        assert_eq!(from_count, from_record);
        assert_eq!(l.session.as_ref().unwrap().used_percent, 12.5);
        assert_eq!(l.weekly.as_ref().unwrap().used_percent, 40.0);
        assert_eq!(l.session.as_ref().unwrap().resets_at.unwrap().timestamp(), 1797152400);
    }

    #[test]
    fn usage_or_limits_missing_a_field_they_rely_on_are_flagged() {
        let mut ctx = ctx_after_meta();
        let at = Some(DateTime::parse_from_rfc3339("2026-12-13T09:00:30Z").unwrap().with_timezone(&Utc));
        let no_total = COUNT.replace(r#""total_token_usage":{"total_tokens":1050}"#, r#""total_token_usage":{}"#);
        assert_eq!(parse(&no_total, &mut ctx)[0], Line::Unreadable { at });
        let renamed = COUNT.replace("used_percent", "percent_used");
        let lines = parse(&renamed, &mut ctx);
        assert!(matches!(lines[..], [Line::Reply(_), Line::Unreadable { .. }]), "{lines:?}");
        let record = USAGE.replace(r#""thread_token_usage":{"total_tokens":1050}"#, r#""thread_usage":{}"#);
        assert_eq!(parse(&record, &mut ctx), vec![Line::Unreadable { at }]);
        // No limits at all (an API-key login) is no sign of a change.
        let none = COUNT.replace(r#""rate_limits":{"#, r#""rate_limits":null,"x":{"#);
        assert!(parse(&none, &mut ctx).iter().all(|l| matches!(l, Line::Reply(_))));
    }

    #[test]
    fn only_codex_own_limit_is_read() {
        let mut ctx = ctx_after_meta();
        let own = COUNT.replace(r#""rate_limits":{"#, r#""rate_limits":{"limit_id":"codex","#);
        assert!(matches!(parse(&own, &mut ctx).last(), Some(Line::Limits(_))));
        // Another limit (say, one model's own) moves on its own: its numbers
        // aren't Codex's 5-hour and weekly usage.
        let other = COUNT.replace(r#""rate_limits":{"#, r#""rate_limits":{"limit_id":"codex_other","#);
        assert!(parse(&other, &mut ctx).iter().all(|l| matches!(l, Line::Reply(_))));
    }

    #[test]
    fn windows_are_matched_by_length_not_position() {
        let mut ctx = ctx_after_meta();
        let swapped = COUNT.replace("\"primary\"", "\"tmp\"").replace("\"secondary\"", "\"primary\"").replace("\"tmp\"", "\"secondary\"");
        let lines = parse(&swapped, &mut ctx);
        let Some(Line::Limits(l)) = lines.last() else { panic!() };
        assert_eq!(l.weekly.as_ref().unwrap().used_percent, 40.0);
    }

    #[test]
    fn lines_without_a_time_or_running_total_give_no_reply() {
        let mut ctx = ctx_after_meta();
        // Not counted; flagged as unreadable (`stats::health`).
        let at = Some(DateTime::parse_from_rfc3339("2026-12-13T09:00:30Z").unwrap().with_timezone(&Utc));
        assert_eq!(parse(&USAGE.replace(r#","thread_token_usage":{"total_tokens":1050}"#, ""), &mut ctx), vec![Line::Unreadable { at }]);
        assert_eq!(parse(&USAGE.replace(r#""timestamp":"2026-12-13T09:00:30Z","#, ""), &mut ctx), vec![Line::Unreadable { at: None }]);
        assert!(parse(&USAGE[..40], &mut ctx).is_empty());
        let no_limits = COUNT.replace(r#","rate_limits":{"primary":{"used_percent":12.5,"window_minutes":300,"resets_at":1797152400},"secondary":{"used_percent":40.0,"window_minutes":10080,"resets_at":1797670800}}"#, "");
        assert_eq!(parse(&no_limits, &mut ctx).len(), 1); // the reply only
    }
}
