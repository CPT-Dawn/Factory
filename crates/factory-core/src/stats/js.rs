//! The few JavaScript behaviours the bun tool's rows depend on: `Date.parse` of an ISO moment,
//! `String.prototype.slice` and its padding (which count UTF-16 units), `Number()` of a JSON
//! value, a `Map`'s order of keys and JavaScript's truthiness.

use std::borrow::Borrow;

use serde_json::Value;

use crate::timestamp::{days_from_civil, days_in_month};

/// `Date.parse(text)` for the ISO forms the logs, the ledger and gh write: a date, or a date and
/// a time with `Z` or a `±HH:MM` offset, the seconds and their fraction optional. None where
/// JavaScript gives NaN, and for a time with no zone, which JavaScript reads in the local zone.
pub fn date_ms(text: &str) -> Option<i64> {
    let (date, rest) = match text.split_once('T') {
        Some((date, rest)) => (date, Some(rest)),
        None => (text, None),
    };
    let mut parts = date.split('-');
    let year = fixed_digits(parts.next()?, 4)?;
    let month = fixed_digits(parts.next()?, 2)?;
    let day = fixed_digits(parts.next()?, 2)?;
    if parts.next().is_some()
        || !(1..=12).contains(&month)
        || !(1..=days_in_month(year, month)).contains(&day)
    {
        return None;
    }
    let days = days_from_civil(year, month, day);
    let Some(rest) = rest else {
        return Some(days * 86_400_000);
    };
    let (clock, offset_ms) = if let Some(clock) = rest.strip_suffix('Z') {
        (clock, 0)
    } else {
        let at = rest.rfind(['+', '-'])?;
        let (clock, zone) = rest.split_at(at);
        let sign = if zone.starts_with('-') { -1 } else { 1 };
        let (hours, minutes) = zone.get(1..)?.split_once(':')?;
        let (hours, minutes) = (fixed_digits(hours, 2)?, fixed_digits(minutes, 2)?);
        if hours > 23 || minutes > 59 {
            return None;
        }
        (clock, sign * (hours * 3600 + minutes * 60) * 1000)
    };
    let (clock, fraction) = clock
        .split_once('.')
        .map_or((clock, None), |(c, f)| (c, Some(f)));
    let mut parts = clock.split(':');
    let hour = fixed_digits(parts.next()?, 2)?;
    let minute = fixed_digits(parts.next()?, 2)?;
    let second = match parts.next() {
        Some(second) => fixed_digits(second, 2)?,
        None if fraction.is_none() => 0,
        None => return None,
    };
    if parts.next().is_some()
        || minute > 59
        || second > 59
        || hour > 24
        || (hour == 24 && (minute, second) != (0, 0))
    {
        return None;
    }
    let millis = match fraction {
        None => 0,
        Some(fraction) if !fraction.is_empty() && fraction.bytes().all(|b| b.is_ascii_digit()) => {
            fraction
                .bytes()
                .take(3)
                .chain(std::iter::repeat(b'0'))
                .take(3)
                .fold(0, |n, b| n * 10 + i64::from(b - b'0'))
        }
        Some(_) => return None,
    };
    Some(days * 86_400_000 + ((hour * 60 + minute) * 60 + second) * 1000 + millis - offset_ms)
}

/// `Math.floor(ms / 1000)`: the second a moment falls in.
pub fn seconds(ms: i64) -> i64 {
    ms.div_euclid(1000)
}

fn fixed_digits(text: &str, width: usize) -> Option<i64> {
    (text.len() == width && text.bytes().all(|b| b.is_ascii_digit())).then(|| text.parse().ok())?
}

/// `text.slice(0, units)`: the longest start of `text` that is at most `units` UTF-16 units long.
pub fn slice16(text: &str, units: usize) -> &str {
    let mut used = 0;
    for (at, c) in text.char_indices() {
        used += c.len_utf16();
        if used > units {
            return &text[..at];
        }
    }
    text
}

/// `text.length`: the UTF-16 units of `text`.
pub fn units(text: &str) -> usize {
    text.encode_utf16().count()
}

/// `s.padEnd(width)`.
pub fn pad_end(s: &str, width: usize) -> String {
    format!("{s}{}", " ".repeat(width.saturating_sub(units(s))))
}

/// `s.padStart(width)`.
pub fn pad_start(s: &str, width: usize) -> String {
    format!("{}{s}", " ".repeat(width.saturating_sub(units(s))))
}

/// The value kept under `key`, an empty one added for a key not seen before: keys stay in the
/// order they were first seen, as a JavaScript `Map` keeps them.
pub fn slot<'a, K, Q, V>(kept: &'a mut Vec<(K, V)>, key: &Q) -> &'a mut V
where
    K: Borrow<Q>,
    Q: PartialEq + ToOwned<Owned = K> + ?Sized,
    V: Default,
{
    let found = kept.iter().position(|(k, _)| k.borrow() == key);
    let at = found.unwrap_or_else(|| {
        kept.push((key.to_owned(), V::default()));
        kept.len() - 1
    });
    &mut kept[at].1
}

/// `Number(value)`: NaN for what JavaScript can't read as a number.
pub fn number(value: &Value) -> f64 {
    match value {
        Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
        Value::Bool(b) => f64::from(u8::from(*b)),
        Value::Null => 0.0,
        Value::String(s) => string_number(s),
        Value::Array(_) | Value::Object(_) => f64::NAN,
    }
}

/// `Number(text)`: JavaScript's StringToNumber. White space around is dropped, nothing at all
/// is 0, and the rest is a decimal literal, `Infinity` with or without a sign, or a `0x`, `0o`
/// or `0b` integer; anything else is NaN.
pub fn string_number(text: &str) -> f64 {
    let s = trim(text);
    if s.is_empty() {
        return 0.0;
    }
    match s {
        "Infinity" | "+Infinity" => return f64::INFINITY,
        "-Infinity" => return f64::NEG_INFINITY,
        _ => {}
    }
    for (prefix, radix) in [
        ("0x", 16),
        ("0X", 16),
        ("0o", 8),
        ("0O", 8),
        ("0b", 2),
        ("0B", 2),
    ] {
        if let Some(digits) = s.strip_prefix(prefix) {
            if digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
                return f64::NAN;
            }
            return digits.chars().fold(0.0, |n, c| {
                n * f64::from(radix) + f64::from(c.to_digit(radix).unwrap_or(0))
            });
        }
    }
    if decimal_literal(s) {
        s.parse().unwrap_or(f64::NAN)
    } else {
        f64::NAN
    }
}

/// Whether `s` is a StrDecimalLiteral: a sign, digits with an optional point and fraction (or
/// a point and digits), and an optional exponent.
fn decimal_literal(s: &str) -> bool {
    let b = s.as_bytes();
    let mut i = usize::from(matches!(b.first(), Some(b'+' | b'-')));
    let digits = |i: &mut usize| {
        let from = *i;
        while b.get(*i).is_some_and(u8::is_ascii_digit) {
            *i += 1;
        }
        *i - from
    };
    let mut mantissa = digits(&mut i);
    if b.get(i) == Some(&b'.') {
        i += 1;
        mantissa += digits(&mut i);
    }
    if mantissa == 0 {
        return false;
    }
    if matches!(b.get(i), Some(b'e' | b'E')) {
        i += 1;
        if matches!(b.get(i), Some(b'+' | b'-')) {
            i += 1;
        }
        if digits(&mut i) == 0 {
            return false;
        }
    }
    i == b.len()
}

/// `value ?? 0` added as a number: what `n += x ?? 0` adds for a count in a log.
pub fn count(value: Option<&Value>) -> f64 {
    match value {
        None | Some(Value::Null) => 0.0,
        Some(value) => number(value),
    }
}

/// Whether JavaScript reads the value as true.
pub fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(_) | Value::Object(_)) => true,
    }
}

/// JavaScript's white space and line terminators, which its `\\s` and `trim` know, as ranges:
/// Unicode's Zs, the ASCII spaces and line breaks, U+2028, U+2029 and U+FEFF, but not U+0085,
/// which Rust's `char::is_whitespace` and regex's `\\s` take. Defined here only (#262).
const SPACE: [(char, char); 10] = [
    ('\t', '\r'),
    (' ', ' '),
    ('\u{a0}', '\u{a0}'),
    ('\u{1680}', '\u{1680}'),
    ('\u{2000}', '\u{200a}'),
    ('\u{2028}', '\u{2029}'),
    ('\u{202f}', '\u{202f}'),
    ('\u{205f}', '\u{205f}'),
    ('\u{3000}', '\u{3000}'),
    ('\u{feff}', '\u{feff}'),
];

/// Whether `c` is JavaScript white space.
pub fn is_space(c: char) -> bool {
    SPACE.iter().any(|(from, to)| (*from..=*to).contains(&c))
}

/// JavaScript's white space as the inside of a regex class, such as `[{space_class()}]`.
pub fn space_class() -> String {
    SPACE
        .iter()
        .map(|(from, to)| {
            if from == to {
                format!("\\x{{{:X}}}", u32::from(*from))
            } else {
                format!("\\x{{{:X}}}-\\x{{{:X}}}", u32::from(*from), u32::from(*to))
            }
        })
        .collect()
}

/// `text.trim()`: JavaScript's white space and line terminators off both ends.
pub fn trim(text: &str) -> &str {
    text.trim_matches(is_space)
}

/// `String(value)` of a JSON number, as JavaScript writes it for the integers logs hold.
pub fn show_number(n: &serde_json::Number) -> String {
    match (n.as_i64(), n.as_f64()) {
        (Some(i), _) => i.to_string(),
        (None, Some(f)) if f.fract() == 0.0 && f.abs() < 1e21 => format!("{f:.0}"),
        (None, Some(f)) => f.to_string(),
        (None, None) => n.to_string(),
    }
}

/// `String(value)` for the values logs hold: text as it is, numbers and booleans written out.
pub fn show(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Number(n) => show_number(n),
        Value::Bool(b) => b.to_string(),
        Value::Null => "null".to_owned(),
        Value::Array(_) => "".to_owned(),
        Value::Object(_) => "[object Object]".to_owned(),
    }
}

/// A string field, or None for a missing or non-string one.
pub fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn white_space_is_javascripts_and_its_regex_class_matches_the_same() {
        let class = regex::Regex::new(&format!("^[{}]$", space_class())).expect("a class");
        for c in [
            '\t', '\n', '\u{b}', '\u{c}', '\r', ' ', '\u{a0}', '\u{2007}', '\u{2029}', '\u{feff}',
        ] {
            assert!(is_space(c) && class.is_match(&c.to_string()), "{c:?}");
        }
        for c in ['\u{85}', '\u{200b}', '\u{180e}', 'a', '\u{1f}'] {
            assert!(!is_space(c) && !class.is_match(&c.to_string()), "{c:?}");
        }
        assert_eq!(trim("\u{feff} a b\u{3000}\u{85}"), "a b\u{3000}\u{85}");
    }
}
