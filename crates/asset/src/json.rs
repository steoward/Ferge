//! A minimal, allocation-light JSON reader sufficient for glTF documents.
//!
//! It is deliberately not a general-purpose JSON library: no schemas, no
//! validation beyond well-formedness, no comments, no duplicate-key detection.
//! glTF requires all of that, which is why this covers exactly what the format
//! allows and rejects the rest.
//!
//! Objects are stored as a flat vector of `(key, value)` pairs because glTF
//! objects have few members. Lookup is linear, but for a document with a few
//! thousand small objects that is faster than building a hash map per object.

use std::collections::HashMap;

/// A parsed JSON value.
#[derive(Debug, Clone, PartialEq)]
pub enum JsonValue {
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Vec<JsonValue>),
    Object(Vec<(String, JsonValue)>),
}

/// A JSON error with the byte offset where it was detected.
#[derive(Debug, Clone, PartialEq)]
pub struct JsonError {
    pub message: String,
    pub offset: usize,
}

impl JsonError {
    pub fn new(message: impl Into<String>, offset: usize) -> Self {
        Self {
            message: message.into(),
            offset,
        }
    }
}

impl std::fmt::Display for JsonError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "JSON error at byte {}: {}", self.offset, self.message)
    }
}

impl std::error::Error for JsonError {}

impl JsonValue {
    /// Reads a member from an object, returning `None` if this is not an object
    /// or the key is absent.
    ///
    /// glTF forbids duplicate keys, but a hostile document can still repeat
    /// one; the first occurrence wins here and in
    /// [`JsonValue::to_map`](JsonValue::to_map), so the two accessors never
    /// disagree about which value a key names.
    pub fn get(&self, key: &str) -> Option<&JsonValue> {
        match self {
            JsonValue::Object(pairs) => pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    /// Object member lookup with a `usize` default for optional numeric fields.
    pub fn get_usize(&self, key: &str, default: usize) -> usize {
        self.get(key).and_then(JsonValue::as_usize).unwrap_or(default)
    }

    pub fn get_str(&self, key: &str) -> Option<&str> {
        self.get(key).and_then(JsonValue::as_str)
    }

    pub fn get_array(&self, key: &str) -> Option<&[JsonValue]> {
        self.get(key).and_then(JsonValue::as_array)
    }

    pub fn get_object(&self, key: &str) -> Option<&JsonValue> {
        self.get(key).filter(|v| matches!(v, JsonValue::Object(_)))
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            JsonValue::String(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            JsonValue::Number(n) => Some(*n),
            _ => None,
        }
    }

    /// Value narrowed to `f32`, rejecting anything that cannot be represented
    /// finitely.
    ///
    /// A finite `f64` can still exceed the `f32` range; the raw cast would
    /// silently turn it into an infinity that poisons every downstream
    /// transform or material factor.
    pub fn as_f32(&self) -> Option<f32> {
        let n = self.as_f64()?;
        let narrowed = n as f32;
        if !n.is_finite() || !narrowed.is_finite() {
            return None;
        }
        Some(narrowed)
    }

    /// Non-negative integral value as `usize`.
    ///
    /// Rejects NaN, infinities, negatives, fractions and values that would
    /// saturate the cast: a hostile document must not turn `1e300` into
    /// `usize::MAX` and drive an unchecked multiply downstream.
    ///
    /// Exactness is limited to 2^53: larger integers were already rounded
    /// when the document was parsed into `f64`.
    pub fn as_usize(&self) -> Option<usize> {
        let n = self.as_f64()?;
        if !n.is_finite() || n < 0.0 || n.fract() != 0.0 || n >= usize::MAX as f64 {
            return None;
        }
        Some(n as usize)
    }

    /// Non-negative integral value as `u32`, with the same strictness as
    /// [`JsonValue::as_usize`].
    pub fn as_u32(&self) -> Option<u32> {
        let n = self.as_f64()?;
        if !n.is_finite() || n < 0.0 || n.fract() != 0.0 || n > u32::MAX as f64 {
            return None;
        }
        Some(n as u32)
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            JsonValue::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[JsonValue]> {
        match self {
            JsonValue::Array(a) => Some(a),
            _ => None,
        }
    }

    /// Reads an array of numbers, ignoring anything that is not a number.
    pub fn number_array(&self) -> Vec<f64> {
        match self {
            JsonValue::Array(items) => items.iter().filter_map(JsonValue::as_f64).collect(),
            _ => Vec::new(),
        }
    }

    pub fn object_pairs(&self) -> Option<&[(String, JsonValue)]> {
        match self {
            JsonValue::Object(p) => Some(p),
            _ => None,
        }
    }

    /// Object members as a map, for the rare case where order is irrelevant.
    ///
    /// A repeated key resolves to its first occurrence, matching
    /// [`JsonValue::get`]: collecting in reverse order makes the first pair
    /// the last insert, and a `HashMap` keeps the last insert.
    pub fn to_map(&self) -> HashMap<String, JsonValue> {
        match self {
            JsonValue::Object(pairs) => pairs.iter().rev().cloned().collect(),
            _ => HashMap::new(),
        }
    }
}

struct Parser<'a> {
    bytes: &'a [u8],
    pos: usize,
    depth: usize,
}

/// Maximum container nesting the recursive-descent parser accepts.
///
/// glTF and the engine's UI documents nest a handful of levels; the limit
/// exists so a crafted `[[[[...` document cannot overflow the stack.
const MAX_DEPTH: usize = 256;

impl<'a> Parser<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            bytes: input.as_bytes(),
            pos: 0,
            depth: 0,
        }
    }

    fn err<T>(&self, message: impl Into<String>) -> Result<T, JsonError> {
        Err(JsonError::new(message, self.pos))
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn bump(&mut self) -> Option<u8> {
        let b = self.peek();
        if b.is_some() {
            self.pos += 1;
        }
        b
    }

    fn skip_whitespace(&mut self) {
        while matches!(self.peek(), Some(b' ') | Some(b'\t') | Some(b'\n') | Some(b'\r')) {
            self.pos += 1;
        }
    }

    fn parse_value(&mut self) -> Result<JsonValue, JsonError> {
        if self.depth >= MAX_DEPTH {
            return self.err("JSON nesting is too deep");
        }
        self.depth += 1;
        let value = self.parse_value_inner();
        self.depth -= 1;
        value
    }

    fn parse_value_inner(&mut self) -> Result<JsonValue, JsonError> {
        self.skip_whitespace();
        match self.peek() {
            Some(b'{') => self.parse_object(),
            Some(b'[') => self.parse_array(),
            Some(b'"') => Ok(JsonValue::String(self.parse_string()?)),
            Some(b't') => self.parse_literal("true", JsonValue::Bool(true)),
            Some(b'f') => self.parse_literal("false", JsonValue::Bool(false)),
            Some(b'n') => self.parse_literal("null", JsonValue::Null),
            Some(b'-') | Some(b'0'..=b'9') => self.parse_number(),
            Some(_) => self.err("unexpected character"),
            None => self.err("unexpected end of input"),
        }
    }

    fn parse_literal(&mut self, literal: &str, value: JsonValue) -> Result<JsonValue, JsonError> {
        if self.bytes[self.pos..].starts_with(literal.as_bytes()) {
            self.pos += literal.len();
            Ok(value)
        } else {
            self.err(format!("expected '{}'", literal))
        }
    }

    fn parse_number(&mut self) -> Result<JsonValue, JsonError> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        while matches!(self.peek(), Some(b'0'..=b'9') | Some(b'.') | Some(b'e') | Some(b'E') | Some(b'+') | Some(b'-')) {
            self.pos += 1;
        }
        let text = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| JsonError::new("invalid UTF-8 in number", start))?;
        let value: f64 = text
            .parse()
            .map_err(|_| JsonError::new(format!("invalid number '{}'", preview(text)), start))?;
        // JSON has no infinity literal, but an overflowing exponent parses to
        // one; carrying it into the document would poison every consumer.
        if !value.is_finite() {
            return Err(JsonError::new(
                format!("number '{}' is out of range", preview(text)),
                start,
            ));
        }
        Ok(JsonValue::Number(value))
    }

    fn parse_string(&mut self) -> Result<String, JsonError> {
        // Consumes the opening quote.
        if self.bump() != Some(b'"') {
            return self.err("expected '\"'");
        }

        let mut out = String::new();
        loop {
            match self.bump() {
                None => return self.err("unterminated string"),
                Some(b'"') => return Ok(out),
                Some(b'\\') => match self.bump() {
                    Some(b'"') => out.push('"'),
                    Some(b'\\') => out.push('\\'),
                    Some(b'/') => out.push('/'),
                    Some(b'b') => out.push('\u{0008}'),
                    Some(b'f') => out.push('\u{000C}'),
                    Some(b'n') => out.push('\n'),
                    Some(b'r') => out.push('\r'),
                    Some(b't') => out.push('\t'),
                    Some(b'u') => {
                        let hex = self
                            .bytes
                            .get(self.pos..self.pos + 4)
                            .and_then(|s| std::str::from_utf8(s).ok())
                            .ok_or_else(|| JsonError::new("truncated \\u escape", self.pos))?;
                        let code = hex4(hex)
                            .ok_or_else(|| JsonError::new("invalid \\u escape", self.pos))?;
                        self.pos += 4;
                        // Handle surrogate pairs.
                        if (0xD800..0xDC00).contains(&code) {
                            // A high surrogate is only valid when immediately
                            // followed by a low-surrogate escape. Everything is
                            // range-checked: a truncated `\u12` must not panic,
                            // and `\u0041` after a high surrogate must not
                            // underflow the pair math.
                            let low = self
                                .bytes
                                .get(self.pos..self.pos + 2)
                                .filter(|b| b.starts_with(b"\\u"))
                                .and_then(|_| self.bytes.get(self.pos + 2..self.pos + 6))
                                .and_then(|s| std::str::from_utf8(s).ok())
                                .and_then(hex4)
                                .filter(|low| (0xDC00..0xE000).contains(low));
                            if let Some(low) = low {
                                self.pos += 6;
                                let c = 0x10000 + ((code - 0xD800) << 10) + (low - 0xDC00);
                                if let Some(ch) = char::from_u32(c) {
                                    out.push(ch);
                                    continue;
                                }
                            }
                            out.push('\u{FFFD}');
                        } else if let Some(ch) = char::from_u32(code) {
                            out.push(ch);
                        } else {
                            out.push('\u{FFFD}');
                        }
                    }
                    _ => return self.err("invalid escape sequence"),
                },
                Some(b) if b < 0x20 => return self.err("control character in string"),
                Some(b) => {
                    // Copy this byte plus any UTF-8 continuation bytes. `bump`
                    // already advanced past the first byte, so it lives at
                    // `pos - 1`; reading from `self.pos` would overshoot by one
                    // byte and swallow the following character.
                    let start = self.pos - 1;
                    let len = utf8_len(b);
                    let end = (start + len).min(self.bytes.len());
                    if let Ok(s) = std::str::from_utf8(&self.bytes[start..end]) {
                        out.push_str(s);
                    }
                    self.pos = end;
                }
            }
        }
    }

    fn parse_array(&mut self) -> Result<JsonValue, JsonError> {
        self.pos += 1; // '['
        let mut items = Vec::new();
        self.skip_whitespace();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(JsonValue::Array(items));
        }
        loop {
            let value = self.parse_value()?;
            items.push(value);
            self.skip_whitespace();
            match self.bump() {
                Some(b',') => continue,
                Some(b']') => return Ok(JsonValue::Array(items)),
                _ => return self.err("expected ',' or ']'"),
            }
        }
    }

    fn parse_object(&mut self) -> Result<JsonValue, JsonError> {
        self.pos += 1; // '{'
        let mut pairs: Vec<(String, JsonValue)> = Vec::new();
        self.skip_whitespace();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(JsonValue::Object(pairs));
        }
        loop {
            self.skip_whitespace();
            let key = self.parse_string()?;
            self.skip_whitespace();
            if self.bump() != Some(b':') {
                return self.err("expected ':'");
            }
            let value = self.parse_value()?;
            pairs.push((key, value));
            self.skip_whitespace();
            match self.bump() {
                Some(b',') => continue,
                Some(b'}') => return Ok(JsonValue::Object(pairs)),
                _ => return self.err("expected ',' or '}'"),
            }
        }
    }
}

fn utf8_len(first: u8) -> usize {
    if first < 0x80 {
        1
    } else if first >> 5 == 0b110 {
        2
    } else if first >> 4 == 0b1110 {
        3
    } else if first >> 3 == 0b11110 {
        4
    } else {
        1
    }
}

/// Parses exactly four ASCII hex digits.
///
/// `u32::from_str_radix` alone also accepts a leading `+`, which JSON escapes
/// do not allow.
fn hex4(text: &str) -> Option<u32> {
    if text.len() != 4 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(text, 16).ok()
}

/// Shortens attacker-controlled text before it is embedded in an error.
fn preview(text: &str) -> String {
    const MAX: usize = 32;
    if text.len() <= MAX {
        return text.to_string();
    }
    let mut end = MAX;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}

/// Parses a JSON document, rejecting trailing content.
pub fn parse_json(input: &str) -> Result<JsonValue, JsonError> {
    let mut parser = Parser::new(input);
    let value = parser.parse_value()?;
    parser.skip_whitespace();
    if parser.pos != parser.bytes.len() {
        return Err(JsonError::new("trailing content after JSON value", parser.pos));
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncated_low_surrogate_escape_does_not_panic() {
        // The buffer ends inside the low-surrogate escape: slicing
        // `pos + 2 .. pos + 6` used to panic.
        assert!(parse_json(r#""\uD800\u12""#).is_err());
        assert!(parse_json(r#""\uD800\u""#).is_err());
    }

    #[test]
    fn high_surrogate_followed_by_non_surrogate_does_not_underflow() {
        // `low - 0xDC00` used to underflow because 0x0041 is not a low
        // surrogate; the pair must degrade to U+FFFD and keep the text.
        let v = parse_json(r#""\uD800\u0041""#).unwrap();
        assert_eq!(v, JsonValue::String("\u{FFFD}A".to_string()));
        // A valid pair still combines.
        let v = parse_json(r#""\uD83D\uDE00""#).unwrap();
        assert_eq!(v, JsonValue::String("😀".to_string()));
    }

    #[test]
    fn deep_nesting_is_rejected_instead_of_overflowing_the_stack() {
        let input = format!("{}{}", "[".repeat(10_000), "]".repeat(10_000));
        let err = parse_json(&input).unwrap_err();
        assert!(err.message.contains("too deep"), "{}", err);

        // Ordinary documents still parse.
        assert!(parse_json("[[[[]]]]").is_ok());
        let nested_object = format!(
            "{}1{}",
            "{\"a\":".repeat(64),
            "}".repeat(64)
        );
        assert!(parse_json(&nested_object).is_ok());
    }

    #[test]
    fn numeric_casts_reject_hostile_values() {
        assert_eq!(JsonValue::Number(3.0).as_usize(), Some(3));
        assert_eq!(JsonValue::Number(-1.0).as_usize(), None);
        assert_eq!(JsonValue::Number(1.5).as_usize(), None);
        assert_eq!(JsonValue::Number(f64::NAN).as_usize(), None);
        assert_eq!(JsonValue::Number(f64::INFINITY).as_usize(), None);
        assert_eq!(JsonValue::Number(1e300).as_usize(), None);

        assert_eq!(JsonValue::Number(5126.0).as_u32(), Some(5126));
        assert_eq!(JsonValue::Number(1e300).as_u32(), None);
        assert_eq!(JsonValue::Number(-2.0).as_u32(), None);
        assert_eq!(JsonValue::Number(0.5).as_u32(), None);
        assert_eq!(JsonValue::Bool(true).as_u32(), None);
    }

    #[test]
    fn rejects_numbers_that_overflow_f64() {
        assert!(parse_json("1e999").is_err());
        assert!(parse_json("-1e999").is_err());
        assert_eq!(parse_json("1e308").unwrap().as_f64(), Some(1e308));
    }

    #[test]
    fn number_error_preview_is_bounded_for_huge_tokens() {
        let input = format!("{}e", "1".repeat(100_000));
        let err = parse_json(&input).unwrap_err();
        assert!(
            err.message.len() < 100,
            "error message leaked {} bytes",
            err.message.len()
        );
    }

    #[test]
    fn f32_cast_rejects_values_outside_the_f32_range() {
        assert_eq!(JsonValue::Number(0.5).as_f32(), Some(0.5));
        assert_eq!(JsonValue::Number(f32::MAX as f64).as_f32(), Some(f32::MAX));
        // Finite as f64, but the cast would saturate to an infinity.
        assert_eq!(JsonValue::Number(1e300).as_f32(), None);
        assert_eq!(JsonValue::Number(-1e300).as_f32(), None);
        assert_eq!(JsonValue::Number(f64::NAN).as_f32(), None);
        assert_eq!(JsonValue::Number(f64::INFINITY).as_f32(), None);
        // Underflow to zero is ordinary rounding, not a poisoned value.
        assert_eq!(JsonValue::Number(1e-300).as_f32(), Some(0.0));
    }

    #[test]
    fn unicode_escapes_require_exactly_four_hex_digits() {
        assert_eq!(
            parse_json(r#""\u0041""#).unwrap(),
            JsonValue::String("A".to_string())
        );
        // `from_str_radix` accepts a leading '+', which JSON does not.
        assert!(parse_json(r#""\u+041""#).is_err());
        assert!(parse_json(r#""\u-041""#).is_err());
        // The low half of a surrogate pair is validated the same way.
        assert!(parse_json(r#""\uD800\u+DE00""#).is_err());
        assert_eq!(
            parse_json(r#""\uD800\uDE00""#).unwrap(),
            JsonValue::String('\u{10200}'.to_string())
        );
    }

    #[test]
    fn the_nesting_limit_is_exact() {
        let nested = |levels: usize| format!("{}{}", "[".repeat(levels), "]".repeat(levels));
        assert!(parse_json(&nested(MAX_DEPTH)).is_ok());
        let err = parse_json(&nested(MAX_DEPTH + 1)).unwrap_err();
        assert!(err.message.contains("too deep"), "{}", err);

        // An object consumes one level too: one object plus MAX_DEPTH - 1
        // arrays is exactly at the limit.
        let document = format!("{{\"a\":{}}}", nested(MAX_DEPTH - 1));
        assert!(parse_json(&document).is_ok());
        let document = format!("{{\"a\":{}}}", nested(MAX_DEPTH));
        assert!(parse_json(&document).is_err());
    }

    #[test]
    fn duplicate_object_keys_keep_the_first_value() {
        // Invalid glTF, but a hostile document can do it; every accessor must
        // agree on which occurrence wins.
        let v = parse_json(r#"{"a":1,"a":2}"#).unwrap();
        assert_eq!(v.get("a").and_then(JsonValue::as_f64), Some(1.0));
        assert_eq!(v.to_map().get("a").and_then(JsonValue::as_f64), Some(1.0));
    }

    #[test]
    fn a_huge_array_parses_element_by_element() {
        // There is no count field to trust: every element costs at least one
        // input byte, so the allocation follows the input.
        let input = format!("[{}]", vec!["0"; 100_000].join(","));
        let v = parse_json(&input).unwrap();
        assert_eq!(v.as_array().unwrap().len(), 100_000);
    }

    #[test]
    fn raw_multibyte_text_survives_the_byte_copy_path() {
        let v = parse_json("{\"k\":\"é😀z\"}").unwrap();
        assert_eq!(v.get_str("k"), Some("é😀z"));
    }

    /// Deterministic LCG, so the sweep is reproducible without a dependency.
    fn next_random(state: &mut u64) -> u64 {
        *state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        *state
    }

    /// The parser may reject anything, but it must never panic or hang: the
    /// module's promise is a `JsonError` for every input a `&str` can hold.
    #[test]
    fn arbitrary_input_never_panics() {
        let alphabet: Vec<char> =
            "{}[],:\"\\ubfnrt0123456789.eE+-truefalsnul \u{e9}\u{1F600}\u{0}"
                .chars()
                .collect();
        let mut state = 0x2545F4914F6CDD1Du64;
        for _ in 0..2_000 {
            let len = (next_random(&mut state) % 64) as usize;
            let text: String = (0..len)
                .map(|_| alphabet[(next_random(&mut state) as usize) % alphabet.len()])
                .collect();
            let _ = parse_json(&text);
        }

        // Single-character mutations of a valid document reach deeper paths.
        let valid: Vec<char> =
            r#"{"asset":{"version":"2.0"},"nodes":[{"name":"a","mesh":0,"translation":[0,1,2]}],"extras":{"detail_scale":[4,2]}}"#
                .chars()
                .collect();
        for _ in 0..1_000 {
            let mut mutated = valid.clone();
            let index = (next_random(&mut state) as usize) % mutated.len();
            mutated[index] = alphabet[(next_random(&mut state) as usize) % alphabet.len()];
            let text: String = mutated.into_iter().collect();
            let _ = parse_json(&text);
        }
    }
}
