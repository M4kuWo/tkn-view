//! List prices, for the estimated cost shown in Stats. Dollars per million
//! tokens. An estimate only: subscriptions don't bill per token, and a model
//! missing from this table gets no cost at all (never a guessed one).
//! Codex models: OpenAI's standard prices for requests up to 272K input
//! tokens (longer ones cost more per token; a slice can't tell them apart,
//! so they're counted at these). Codex logs one count of cache writes:
//! priced as OpenAI's 30-minute writes.

use super::Tokens;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Price {
    pub input: f64,
    pub output: f64,
    pub cache_write_5m: f64,
    pub cache_write_1h: f64,
    pub cache_read: f64,
}

const fn p(input: f64, output: f64, cache_write_5m: f64, cache_write_1h: f64, cache_read: f64) -> Price {
    Price { input, output, cache_write_5m, cache_write_1h, cache_read }
}

/// Model id -> price. Versioned with the table: change `VERSION` when a
/// price changes.
const TABLE: &[(&str, Price)] = &[
    ("claude-fable-5-2", p(8.0, 40.0, 10.0, 16.0, 0.20)),
    ("claude-mythos-5-2", p(8.0, 40.0, 10.0, 16.0, 0.20)),
    ("claude-fable-5-1", p(10.0, 50.0, 12.5, 20.0, 0.25)),
    ("claude-mythos-5-1", p(10.0, 50.0, 12.5, 20.0, 0.25)),
    ("claude-fable-5", p(10.0, 50.0, 12.5, 20.0, 1.0)),
    ("claude-mythos-5", p(10.0, 50.0, 12.5, 20.0, 1.0)),
    ("claude-opus-5-5", p(4.0, 20.0, 5.0, 8.0, 0.20)),
    ("claude-opus-5", p(5.0, 25.0, 6.25, 10.0, 0.50)),
    ("claude-opus-4-8", p(5.0, 25.0, 6.25, 10.0, 0.50)),
    ("claude-opus-4-7", p(5.0, 25.0, 6.25, 10.0, 0.50)),
    ("claude-opus-4-6", p(5.0, 25.0, 6.25, 10.0, 0.50)),
    ("claude-sonnet-5-5", p(2.0, 10.0, 2.5, 4.0, 0.10)),
    ("claude-sonnet-5", p(2.0, 10.0, 2.5, 4.0, 0.20)),
    ("claude-sonnet-4-6", p(3.0, 15.0, 3.75, 6.0, 0.30)),
    ("claude-haiku-5-5", p(0.10, 0.50, 0.125, 0.20, 0.01)),
    ("claude-haiku-4-5", p(1.0, 5.0, 1.25, 2.0, 0.10)),
    // OpenAI (Codex): input, output, 30-minute write, 12-hour write, cached input.
    ("gpt-6.3-astra", p(8.0, 40.0, 10.0, 20.0, 0.40)),
    ("gpt-6.2-astra", p(8.0, 40.0, 10.0, 20.0, 0.40)),
    ("gpt-6.2-sol", p(2.0, 10.0, 2.5, 5.0, 0.10)),
    // (No write price listed: writes are billed as input.)
    ("gpt-5.3-codex", p(1.75, 14.0, 1.75, 1.75, 0.175)),
];

pub const VERSION: u32 = 2;

/// The model id without what Claude Code adds to it: a context suffix
/// ("[1m]") or a snapshot date ("-20251001").
fn base_id(model: &str) -> String {
    let m = model.trim().to_ascii_lowercase();
    let m = m.split('[').next().unwrap_or("").to_string();
    match m.rsplit_once('-') {
        Some((head, date)) if date.len() == 8 && date.bytes().all(|b| b.is_ascii_digit()) => head.to_string(),
        _ => m,
    }
}

/// Only a model in the table has a price: a newer one ("claude-opus-5-6")
/// gets none rather than an older model's.
pub fn price(model: &str) -> Option<Price> {
    let id = base_id(model);
    TABLE.iter().find(|(m, _)| *m == id).map(|(_, p)| *p)
}

/// Estimated list-price cost in dollars, or None for a model without a price.
/// Reasoning tokens are already part of `output`, so they aren't added again.
pub fn cost(model: &str, t: &Tokens) -> Option<f64> {
    let p = price(model)?;
    let m = 1_000_000.0;
    Some(
        (t.input as f64 * p.input
            + t.output as f64 * p.output
            + t.cache_write_5m as f64 * p.cache_write_5m
            + t.cache_write_1h as f64 * p.cache_write_1h
            + t.cache_read as f64 * p.cache_read)
            / m,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_known_model_ids_have_a_price() {
        assert_eq!(price("claude-opus-5-5").unwrap().input, 4.0);
        assert_eq!(price("claude-opus-5").unwrap().input, 5.0);
        assert_eq!(price("claude-fable-5-2").unwrap().output, 40.0);
        assert_eq!(price("claude-fable-5").unwrap().cache_read, 1.0);
        assert_eq!(price("claude-haiku-4-5-20251001").unwrap().input, 1.0);
        assert_eq!(price("claude-opus-5-5[1m]").unwrap().input, 4.0);
        // "claude-opus-5" must not match "claude-opus-5-5"'s price or the reverse
        assert_ne!(price("claude-opus-5"), price("claude-opus-5-5"));
        assert_eq!(price("gpt-6.2-sol").unwrap().cache_read, 0.10);
        assert_eq!(price("GPT-6.3-Astra").unwrap().output, 40.0);
        assert!(price("gpt-6.3-sol").is_none()); // newer than the table
        assert!(price("gpt-6.2").is_none());
        assert!(price("<synthetic>").is_none());
        assert!(price("claude-opus-55").is_none());
        assert!(price("claude-opus-5-6").is_none()); // newer than the table: no price, not Opus 5's
        assert!(price("claude-opus-5-5-preview").is_none());
    }

    #[test]
    fn cost_counts_every_kind_of_token_once() {
        let t = Tokens { input: 1_000_000, output: 1_000_000, cache_write_5m: 1_000_000, cache_write_1h: 1_000_000, cache_read: 1_000_000, reasoning: 500_000 };
        // 4 + 20 + 5 + 8 + 0.20; reasoning is inside output
        assert!((cost("claude-opus-5-5", &t).unwrap() - 37.2).abs() < 1e-9);
        // 2 + 10 + 2.5 + 5 + 0.10
        assert!((cost("gpt-6.2-sol", &t).unwrap() - 19.6).abs() < 1e-9);
        assert_eq!(cost("gpt-unknown", &t), None);
    }
}
