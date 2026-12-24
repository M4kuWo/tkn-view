//! A report (`report`) as a file: a CSV (the day rows alone) or an Excel
//! workbook (one sheet per part). Times are local, as the computer's clock
//! shows them. Text that a spreadsheet would run as a formula (a project
//! named "=1+1") is written so it stays text.

use super::report::{AccountReport, Numbers, Report, Row};
use super::view::Total;
use chrono::{DateTime, FixedOffset, Utc};
use rust_xlsxwriter::{Format as Cell, Workbook, Worksheet, XlsxError};

/// A heading and how each row fills it.
struct Col<'a, T> {
    name: &'static str,
    get: Box<dyn Fn(&T) -> Value + 'a>,
}

enum Value {
    Text(String),
    Number(f64),
    Empty,
}

fn col<'a, T>(name: &'static str, get: impl Fn(&T) -> Value + 'a) -> Col<'a, T> {
    Col { name, get: Box::new(get) }
}

fn text(s: &str) -> Value {
    Value::Text(s.to_string())
}

fn round(x: f64, places: i32) -> f64 {
    let p = 10f64.powi(places);
    (x * p).round() / p
}

/// The chosen numbers of a total, as columns.
fn number_cols<'a, T: 'a>(n: &Numbers, can_percent: bool, total: &'a dyn Fn(&T) -> &Total) -> Vec<Col<'a, T>> {
    let mut cols = vec![];
    if n.percent && can_percent {
        cols.push(col("% of weekly limit", move |x: &T| total(x).share.map_or(Value::Empty, |s| Value::Number(round(s, 2)))));
    }
    if n.cost {
        cols.push(col("List price ($)", move |x: &T| Value::Number(round(total(x).cost, 2))));
    }
    if n.tokens {
        cols.push(col("Input tokens", move |x: &T| Value::Number(total(x).tokens.input as f64)));
        cols.push(col("Output tokens", move |x: &T| Value::Number(total(x).tokens.output as f64)));
        cols.push(col("Cache write tokens", move |x: &T| Value::Number((total(x).tokens.cache_write_5m + total(x).tokens.cache_write_1h) as f64)));
        cols.push(col("Cache read tokens", move |x: &T| Value::Number(total(x).tokens.cache_read as f64)));
        cols.push(col("Total tokens", move |x: &T| Value::Number(total(x).total_tokens as f64)));
    }
    cols.push(col("Replies", move |x: &T| Value::Number(total(x).replies as f64)));
    cols
}

/// A day row as a total, for the same number columns.
fn row_total(r: &Row) -> Total {
    Total { replies: r.replies, tokens: r.tokens, total_tokens: r.tokens.total(), cost: r.cost, unpriced: r.unpriced, share: r.share, part: 0.0 }
}

fn day_cols<'a>(n: &Numbers, can_percent: bool) -> Vec<Col<'a, (Row, Total)>> {
    let mut cols: Vec<Col<(Row, Total)>> = vec![
        col("Date", |x: &(Row, Total)| text(&x.0.date)),
        col("Account", |x: &(Row, Total)| text(&x.0.account)),
        col("Project", |x: &(Row, Total)| text(&x.0.project)),
        col("Model", |x: &(Row, Total)| text(&x.0.model)),
        col("Effort", |x: &(Row, Total)| text(&x.0.effort)),
        col("Computer", |x: &(Row, Total)| text(&x.0.computer)),
    ];
    static GET: fn(&(Row, Total)) -> &Total = |x| &x.1;
    cols.extend(number_cols(n, can_percent, &GET));
    cols
}

fn day_rows(r: &Report) -> Vec<(Row, Total)> {
    r.accounts.iter().flat_map(|a| a.rows.iter().map(|row| (row.clone(), row_total(row)))).collect()
}

/// Keeps a cell from being read as a formula by a spreadsheet that opens
/// the CSV.
fn csv_cell(s: &str) -> String {
    let s = if s.starts_with(['=', '+', '-', '@', '\t', '\r']) { format!("'{s}") } else { s.to_string() };
    if s.contains([',', '"', '\n', '\r']) { format!("\"{}\"", s.replace('"', "\"\"")) } else { s }
}

/// The day rows of every account, one table.
pub fn csv(r: &Report) -> String {
    let can_percent = r.accounts.iter().any(|a| a.can_percent);
    let cols = day_cols(&r.numbers, can_percent);
    let mut out = String::new();
    out.push_str(&cols.iter().map(|c| csv_cell(c.name)).collect::<Vec<_>>().join(","));
    out.push_str("\r\n");
    for row in day_rows(r) {
        let cells: Vec<String> = cols
            .iter()
            .map(|c| match (c.get)(&row) {
                Value::Text(s) => csv_cell(&s),
                Value::Number(x) => format!("{x}"),
                Value::Empty => String::new(),
            })
            .collect();
        out.push_str(&cells.join(","));
        out.push_str("\r\n");
    }
    out
}

fn local(t: DateTime<Utc>, offset: FixedOffset) -> String {
    t.with_timezone(&offset).format("%Y-%m-%d %H:%M").to_string()
}

fn sheet<'a, T>(wb: &'a mut Workbook, name: &str, cols: &[Col<T>], rows: &[T]) -> Result<&'a mut Worksheet, XlsxError> {
    let ws = wb.add_worksheet();
    ws.set_name(name)?;
    let bold = Cell::new().set_bold();
    for (i, c) in cols.iter().enumerate() {
        ws.write_string_with_format(0, i as u16, c.name, &bold)?;
    }
    for (r, row) in rows.iter().enumerate() {
        for (i, c) in cols.iter().enumerate() {
            let (r, i) = (r as u32 + 1, i as u16);
            match (c.get)(row) {
                // (Written as text: never run as a formula.)
                Value::Text(s) => ws.write_string(r, i, s)?,
                Value::Number(x) => ws.write_number(r, i, x)?,
                Value::Empty => ws,
            };
        }
    }
    ws.set_freeze_panes(1, 0)?;
    ws.autofit();
    Ok(ws)
}

/// One sheet per part asked for (a Summary first).
pub fn xlsx(r: &Report, offset: FixedOffset) -> Result<Vec<u8>, String> {
    xlsx_inner(r, offset).map_err(|e| e.to_string())
}

fn xlsx_inner(r: &Report, offset: FixedOffset) -> Result<Vec<u8>, XlsxError> {
    let mut wb = Workbook::new();
    let n = &r.numbers;
    let can_percent = r.accounts.iter().any(|a| a.can_percent);
    if r.parts.summary {
        let rows = summary_rows(r);
        let ws = wb.add_worksheet();
        ws.set_name("Summary")?;
        let bold = Cell::new().set_bold();
        ws.write_string_with_format(0, 0, "", &bold)?;
        for (i, a) in r.accounts.iter().enumerate() {
            ws.write_string_with_format(0, i as u16 + 1, &a.label, &bold)?;
        }
        for (k, (name, values)) in rows.iter().enumerate() {
            let k = k as u32 + 1;
            ws.write_string_with_format(k, 0, *name, &bold)?;
            for (i, v) in values.iter().enumerate() {
                match v {
                    Value::Text(s) => ws.write_string(k, i as u16 + 1, s)?,
                    Value::Number(x) => ws.write_number(k, i as u16 + 1, *x)?,
                    Value::Empty => ws,
                };
            }
        }
        ws.autofit();
    }
    if r.parts.weeks {
        let rows: Vec<(String, super::report::WeekRow)> = r.accounts.iter().flat_map(|a| a.weeks.iter().map(|w| (a.label.clone(), w.clone()))).collect();
        type W = (String, super::report::WeekRow);
        let cols: Vec<Col<W>> = vec![
            col("Account", |x: &W| text(&x.0)),
            col("Week began", move |x: &W| text(&local(x.1.start, offset))),
            col("Resets", move |x: &W| text(&local(x.1.resets_at, offset))),
            col("Used (%)", |x: &W| Value::Number(round(x.1.used, 1))),
            col("Ran out", move |x: &W| match (x.1.ran_out, x.1.full_at) {
                (true, Some(t)) => text(&local(t, offset)),
                (true, None) => text("yes"),
                _ => Value::Empty,
            }),
            col("Hours before the reset", |x: &W| match (x.1.ran_out, x.1.full_at) {
                (true, Some(t)) => Value::Number(round((x.1.resets_at - t).num_minutes() as f64 / 60.0, 1)),
                _ => Value::Empty,
            }),
            col("Limit raised", move |x: &W| x.1.raised_at.map_or(Value::Empty, |t| text(&local(t, offset)))),
            col("Free reset used", move |x: &W| {
                let all: Vec<String> = x.1.resets_used.iter().map(|r| format!("{}{}", local(r.at, offset), if r.guessed { " (estimated)" } else { "" })).collect();
                if all.is_empty() { Value::Empty } else { text(&all.join("; ")) }
            }),
            col("Past the limit, list price ($)", |x: &W| Value::Number(round(x.1.past_limit, 2))),
            col("Note", |x: &W| {
                let mut notes = vec![];
                if x.1.before {
                    notes.push("began before the first day");
                }
                if x.1.current {
                    notes.push("so far");
                }
                text(&notes.join("; "))
            }),
        ];
        sheet(&mut wb, "Weeks", &cols, &rows)?;
    }
    if r.parts.days {
        sheet(&mut wb, "Days", &day_cols(n, can_percent), &day_rows(r))?;
    }
    if r.parts.projects {
        type P = (String, super::report::ProjectRow);
        let rows: Vec<P> = r.accounts.iter().flat_map(|a| a.projects.iter().map(|p| (a.label.clone(), p.clone()))).collect();
        let mut cols: Vec<Col<P>> = vec![col("Account", |x: &P| text(&x.0)), col("Project", |x: &P| text(&x.1.label))];
        static GET: fn(&P) -> &Total = |x| &x.1.total;
        cols.extend(number_cols(n, can_percent, &GET));
        cols.push(col("Sessions", |x: &P| Value::Number(x.1.sessions.len() as f64)));
        sheet(&mut wb, "Projects", &cols, &rows)?;
    }
    if r.parts.sessions {
        type S = (String, String, super::report::SessionRow);
        let rows: Vec<S> = r
            .accounts
            .iter()
            .flat_map(|a| a.projects.iter().flat_map(move |p| p.sessions.iter().map(move |s| (a.label.clone(), p.label.clone(), s.clone()))))
            .collect();
        let mut cols: Vec<Col<S>> = vec![
            col("Account", |x: &S| text(&x.0)),
            col("Project", |x: &S| text(&x.1)),
            col("Session", |x: &S| text(x.2.title.as_deref().unwrap_or(""))),
            col("Started", move |x: &S| text(&if x.2.whole_days { x.2.start.format("%Y-%m-%d").to_string() } else { local(x.2.start, offset) })),
            col("Last reply", move |x: &S| text(&if x.2.whole_days { x.2.end.format("%Y-%m-%d").to_string() } else { local(x.2.end, offset) })),
        ];
        static GET: fn(&S) -> &Total = |x| &x.2.total;
        cols.extend(number_cols(n, can_percent, &GET));
        sheet(&mut wb, "Sessions", &cols, &rows)?;
    }
    type X = (String, super::report::SplitRow);
    let splits: [(bool, &str, &str, fn(&AccountReport) -> &Vec<super::report::SplitRow>); 3] = [
        (r.parts.models, "Models", "Model", |a| &a.models),
        (r.parts.efforts, "Effort", "Effort", |a| &a.efforts),
        (r.parts.computers, "Computers", "Computer", |a| &a.computer_rows),
    ];
    for (on, sheet_name, heading, of) in splits {
        if !on {
            continue;
        }
        let rows: Vec<X> = r.accounts.iter().flat_map(|a| of(a).iter().map(|s| (a.label.clone(), s.clone()))).collect();
        let heading: &'static str = heading;
        let mut cols: Vec<Col<X>> = vec![col("Account", |x: &X| text(&x.0)), col(heading, |x: &X| text(&x.1.name))];
        static GET: fn(&X) -> &Total = |x| &x.1.total;
        cols.extend(number_cols(n, can_percent, &GET));
        sheet(&mut wb, sheet_name, &cols, &rows)?;
    }
    wb.save_to_buffer()
}

/// The Summary sheet: one line per figure, a column per account.
fn summary_rows(r: &Report) -> Vec<(&'static str, Vec<Value>)> {
    let each = |f: &dyn Fn(&AccountReport) -> Value| r.accounts.iter().map(f).collect::<Vec<_>>();
    let mut rows = vec![
        ("From", each(&|_| text(&r.from_day))),
        ("To", each(&|_| text(&r.to_day))),
        ("Plan", each(&|a| a.plan.as_deref().map_or(Value::Empty, text))),
        ("Replies", each(&|a| Value::Number(a.total.replies as f64))),
        ("Sessions", each(&|a| Value::Number(a.sessions as f64))),
    ];
    if r.numbers.cost {
        rows.push(("List price ($)", each(&|a| Value::Number(round(a.total.cost, 2)))));
    }
    if r.numbers.tokens {
        rows.push(("Tokens", each(&|a| Value::Number(a.total.total_tokens as f64))));
    }
    rows.extend([
        ("Weeks", each(&|a| Value::Number(a.weeks.len() as f64))),
        ("Weeks the limit ran out", each(&|a| Value::Number(a.weekly_ran_out as f64))),
        ("5-hour limit ran out (times)", each(&|a| Value::Number(a.five_hour.ran_out as f64))),
        ("Hours at the 5-hour limit", each(&|a| Value::Number(round(a.five_hour.at_limit_minutes as f64 / 60.0, 1)))),
        ("Past the limit, list price ($)", each(&|a| Value::Number(round(a.past_limit, 2)))),
        ("Extra usage spent this month", each(&|a| a.extra.as_ref().and_then(|x| x.spent).map_or(Value::Empty, |s| Value::Number(round(s, 2))))),
    ]);
    if r.accounts.iter().any(|a| a.shown_projects < a.all_projects) {
        rows.push(("Projects in the report", each(&|a| text(&format!("{} of {}", a.shown_projects, a.all_projects)))));
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::super::report::*;
    use super::*;

    fn report() -> Report {
        let row = |date: &str, project: &str, cost: f64| Row {
            date: date.into(),
            account: "Work".into(),
            project: project.into(),
            model: "claude-opus-5-5".into(),
            effort: "high".into(),
            computer: "Mac".into(),
            share: Some(1.25),
            cost,
            unpriced: 0,
            tokens: super::super::Tokens { input: 10, output: 5, cache_read: 100, ..Default::default() },
            replies: 2,
        };
        Report {
            made_at: Utc::now(),
            from: Utc::now(),
            to: Utc::now(),
            from_day: "2026-12-01".into(),
            to_day: "2026-12-07".into(),
            parts: Parts { summary: true, weeks: true, days: true, projects: true, sessions: true, models: true, efforts: true, computers: true },
            numbers: Numbers { percent: true, cost: true, tokens: true },
            hide_names: false,
            sample: false,
            accounts: vec![AccountReport {
                label: "Work".into(),
                provider: "claude".into(),
                plan: Some("max".into()),
                measure: super::super::view::Measure::Percent,
                can_percent: true,
                total: Total::default(),
                sessions: 0,
                computers: 1,
                shown_projects: 2,
                all_projects: 2,
                shown_part: None,
                outside: None,
                weeks: vec![],
                weekly_ran_out: 0,
                five_hour: FiveHour::default(),
                past_limit: 0.0,
                extra: None,
                chart: ChartOut { unit: "day", keys: vec![], buckets: vec![] },
                projects: vec![],
                models: vec![],
                efforts: vec![],
                computer_rows: vec![],
                rows: vec![row("2026-12-01", "app", 1.5), row("2026-12-02", "=HYPERLINK(\"x\")", 0.25), row("2026-12-02", "a, b", 0.0)],
            }],
        }
    }

    #[test]
    fn a_csv_is_the_day_rows_with_the_chosen_numbers() {
        let mut r = report();
        let out = csv(&r);
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines[0], "Date,Account,Project,Model,Effort,Computer,% of weekly limit,List price ($),Input tokens,Output tokens,Cache write tokens,Cache read tokens,Total tokens,Replies");
        assert_eq!(lines[1], "2026-12-01,Work,app,claude-opus-5-5,high,Mac,1.25,1.5,10,5,0,100,115,2");
        assert!(lines[2].contains(",\"'=HYPERLINK(\"\"x\"\")\","), "a formula stays text: {}", lines[2]);
        assert!(lines[3].contains(",\"a, b\","));
        r.numbers = Numbers { percent: false, cost: true, tokens: false };
        assert_eq!(csv(&r).lines().next().unwrap(), "Date,Account,Project,Model,Effort,Computer,List price ($),Replies");
    }

    #[test]
    fn a_workbook_has_a_sheet_per_part() {
        let names = |bytes: Vec<u8>| {
            let mut z = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
            let mut xml = String::new();
            std::io::Read::read_to_string(&mut z.by_name("xl/workbook.xml").unwrap(), &mut xml).unwrap();
            xml.split("<sheet name=\"").skip(1).map(|s| s.split('"').next().unwrap().to_string()).collect::<Vec<_>>()
        };
        let r = report();
        assert_eq!(names(xlsx(&r, FixedOffset::east_opt(3600).unwrap()).unwrap()), ["Summary", "Weeks", "Days", "Projects", "Sessions", "Models", "Effort", "Computers"]);
        let mut r = report();
        r.parts = Parts { days: true, ..Default::default() };
        assert_eq!(names(xlsx(&r, FixedOffset::east_opt(0).unwrap()).unwrap()), ["Days"]);
        // A formula-like project name is a text cell.
        let mut z = zip::ZipArchive::new(std::io::Cursor::new(xlsx(&r, FixedOffset::east_opt(0).unwrap()).unwrap())).unwrap();
        let mut sheet = String::new();
        std::io::Read::read_to_string(&mut z.by_name("xl/worksheets/sheet1.xml").unwrap(), &mut sheet).unwrap();
        assert!(!sheet.contains("<f>"), "no formulas");
    }
}
