//! A Claude session priced from its log. Every expected amount is worked out by hand from the
//! prices at https://platform.claude.com/docs/en/about-claude/pricing.md, read 2026-12-22.

use factory_core::stats::prices::{Usage, cost, priced_as};
use factory_core::stats::session::{SessionMeta, SessionRow, parse_session};
use serde_json::{Value, json};

#[cfg(test)]
fn row(requests: &[Value]) -> SessionRow {
    let text: Vec<String> = requests
        .iter()
        .enumerate()
        .map(|(i, message)| {
            json!({"type": "assistant", "requestId": format!("r{i}"), "message": message})
                .to_string()
        })
        .collect();
    let meta = SessionMeta {
        id: "s".to_owned(),
        parent: None,
        file: "/s.jsonl".to_owned(),
        size: 1,
        mtime: 1,
    };
    parse_session(&text.join("\n"), &meta).row
}

/// One API request's message: its model and its tokens, the cache writes split by lifetime.
#[cfg(test)]
fn request(model: &str, input: i64, read: i64, (w5m, w1h): (i64, i64), output: i64) -> Value {
    json!({"model": model, "content": [], "usage": {
        "input_tokens": input, "cache_read_input_tokens": read,
        "cache_creation_input_tokens": w5m + w1h, "output_tokens": output,
        "cache_creation": {"ephemeral_5m_input_tokens": w5m, "ephemeral_1h_input_tokens": w1h},
    }})
}

#[cfg(test)]
fn usage(row: &SessionRow) -> Vec<Usage> {
    serde_json::from_str(row.usage.as_deref().unwrap()).unwrap()
}

#[cfg(test)]
fn dollars(requests: &[Value]) -> String {
    format!("{:.2}", cost(&usage(&row(requests))))
}

#[test]
fn a_session_on_three_models_prices_to_the_cent() {
    let opus = request(
        "claude-opus-5-6",
        100_000,
        2_000_000,
        (40_000, 30_000),
        50_000,
    );
    let sonnet = request(
        "claude-sonnet-5-6",
        200_000,
        3_000_000,
        (100_000, 50_000),
        80_000,
    );
    let haiku = request("claude-haiku-5-5", 20_000, 60_000, (20_000, 0), 400_000);
    let long_haiku = request("claude-haiku-5-5", 100_000, 900_000, (0, 200_000), 100_000);

    // 0.40 + 0.40 + 0.20 + 0.24 + 1.00
    assert_eq!(dollars(std::slice::from_ref(&opus)), "2.24");
    // 0.40 + 0.30 + 0.25 + 0.20 + 0.80
    assert_eq!(dollars(std::slice::from_ref(&sonnet)), "1.95");
    // 0.002 + 0.0006 + 0.0025 + 0.20: 100K is not over 100K
    assert_eq!(dollars(std::slice::from_ref(&haiku)), "0.21");
    // 0.05 + 0.045 + 0.20 + 0.25
    assert_eq!(dollars(std::slice::from_ref(&long_haiku)), "0.55");
    // 2.24 + 1.95 + 0.2051 + 0.545
    assert_eq!(dollars(&[opus, sonnet, haiku, long_haiku]), "4.94");
}

#[test]
fn only_haiku_costs_more_over_100k() {
    for (model, want) in [
        ("claude-fable-5-2", "8.00"),
        ("claude-opus-5-5", "4.00"),
        ("claude-sonnet-5-5", "2.00"),
        ("claude-haiku-5-5", "0.50"),
    ] {
        assert_eq!(
            dollars(&[request(model, 1_000_000, 0, (0, 0), 0)]),
            want,
            "{model}"
        );
    }
}

#[test]
fn a_model_is_priced_as_itself_its_familys_newest_or_opus() {
    for (model, name, own) in [
        ("claude-opus-5-5", "Opus 5.5", true),
        ("claude-opus-5-6-20261221", "Opus 5.6", true),
        ("claude-fable-5-2[1m]", "Fable 5.2", true),
        ("claude-opus-5-60", "Opus 5.6", false),
        ("claude-haiku-4-5", "Haiku 5.5", false),
        ("claude-fable-6", "Fable 5.2", false),
        ("claude-sonnet-5-7", "Sonnet 5.6", false),
        ("claude-lyric-1", "Opus 5.6", false),
        ("", "Opus 5.6", false),
    ] {
        assert_eq!(priced_as(model), (name, own), "{model:?}");
    }
}

/// A log from before Claude Code split the writes by lifetime names only their sum.
#[test]
fn cache_writes_with_no_split_are_five_minute_ones() {
    let message = json!({"model": "claude-opus-5-6", "content": [], "usage": {
        "input_tokens": 1, "cache_creation_input_tokens": 90, "output_tokens": 2}});
    let row = row(&[message.clone(), message]);
    assert_eq!(row.cache_write, 180);
    let usage = usage(&row);
    assert_eq!(usage.len(), 1);
    assert_eq!((usage[0].cache_write_5m, usage[0].cache_write_1h), (180, 0));
}
