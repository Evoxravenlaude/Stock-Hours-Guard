//! Small helpers shared by the binaries, plus the JavaScript-compatible parsing the
//! HTTP API needs so `/check` answers exactly as the Hono version did.

use alloy::primitives::{Address, U256};
use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Deserializer};
use serde_json::Value;

/// Reason bit names, index = bit position (see `StockGuard.R_*`).
pub const REASONS: [&str; 13] = [
    "UNKNOWN_TOKEN",
    "ASSET_INACTIVE",
    "MARKET_CLOSED",
    "EXTENDED_HOURS",
    "TRADING_HALT",
    "PENDING_CORP_ACT",
    "FEED_STALE",
    "FEED_INVALID",
    "PRICE_DEVIATION",
    "SEQUENCER_DOWN",
    "STATUS_STALE",
    "CLOSING_ONLY",
    "ORACLE_PAUSED",
];

pub const VERDICTS: [&str; 3] = ["Allow", "Warn", "Block"];

pub fn decode_reasons(bits: U256) -> Vec<&'static str> {
    REASONS.iter().enumerate().filter(|(i, _)| bits.bit(*i)).map(|(_, r)| *r).collect()
}

/// `new Date().toISOString()`
pub fn iso_now() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// `BigInt(s)` restricted to what can be ABI-encoded as uint256. `None` where JavaScript
/// would throw or where viem would refuse to encode (negative, too large).
pub fn parse_js_uint(s: &str) -> Option<U256> {
    let t = s.trim();
    if t.is_empty() {
        return Some(U256::ZERO);
    }
    let (radix, digits, negative) = match t.get(..2) {
        Some("0x" | "0X") => (16, &t[2..], false),
        Some("0o" | "0O") => (8, &t[2..], false),
        Some("0b" | "0B") => (2, &t[2..], false),
        _ => match t.strip_prefix('-') {
            Some(rest) => (10, rest, true),
            None => (10, t.strip_prefix('+').unwrap_or(t), false),
        },
    };
    if digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
        return None;
    }
    let n = U256::from_str_radix(digits, u64::from(radix)).ok()?;
    if negative && !n.is_zero() {
        return None;
    }
    Some(n)
}

/// viem's strict `isAddress`: `0x` plus 40 hex digits, either all lowercase or correctly
/// EIP-55 checksummed.
pub fn parse_strict_address(s: &str) -> Option<Address> {
    let hex = s.strip_prefix("0x")?;
    if hex.len() != 40 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let addr: Address = s.parse().ok()?;
    (s.to_ascii_lowercase() == s || addr.to_checksum(None) == s).then_some(addr)
}

/// JavaScript truthiness, for `x || undefined`.
pub fn js_truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// Keeps "present but null" apart from "absent" so passthrough fields serialize as
/// `JSON.stringify` would: absent stays absent, null stays null. Pair with `#[serde(default)]`.
pub fn present<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(d).map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reasons_decode_by_bit() {
        assert_eq!(decode_reasons(U256::ZERO), Vec::<&str>::new());
        assert_eq!(decode_reasons(U256::from(0b101u64)), vec!["UNKNOWN_TOKEN", "MARKET_CLOSED"]);
        assert_eq!(decode_reasons(U256::from(1u64 << 12)), vec!["ORACLE_PAUSED"]);
    }

    #[test]
    fn bigint_like_javascript() {
        assert_eq!(parse_js_uint(""), Some(U256::ZERO));
        assert_eq!(parse_js_uint("  18000000000 "), Some(U256::from(18_000_000_000u64)));
        assert_eq!(parse_js_uint("+150"), Some(U256::from(150u64)));
        assert_eq!(parse_js_uint("0x10"), Some(U256::from(16u64)));
        assert_eq!(parse_js_uint("0b11"), Some(U256::from(3u64)));
        assert_eq!(parse_js_uint("-0"), Some(U256::ZERO));
        assert_eq!(parse_js_uint("-5"), None);
        assert_eq!(parse_js_uint("0x"), None);
        assert_eq!(parse_js_uint("1.5"), None);
        assert_eq!(parse_js_uint("1_000"), None);
        assert_eq!(parse_js_uint("abc"), None);
        assert_eq!(parse_js_uint(&"9".repeat(90)), None);
    }

    #[test]
    fn strict_address_rules() {
        let checksummed = "0xcc2e5173B4b7A025536991be893AE5945A3ba144";
        assert!(parse_strict_address(checksummed).is_some());
        assert!(parse_strict_address(&checksummed.to_ascii_lowercase()).is_some());
        assert!(parse_strict_address("0xCC2E5173B4B7A025536991BE893AE5945A3BA144").is_none());
        assert!(parse_strict_address("0xCc2e5173B4b7A025536991be893AE5945A3ba144").is_none());
        assert!(parse_strict_address("cc2e5173B4b7A025536991be893AE5945A3ba144").is_none());
        assert!(parse_strict_address("0x1234").is_none());
    }

    #[test]
    fn truthiness() {
        assert!(!js_truthy(&Value::Null));
        assert!(!js_truthy(&Value::from("")));
        assert!(!js_truthy(&Value::from(0)));
        assert!(js_truthy(&Value::from("4")));
        assert!(js_truthy(&Value::from(4)));
    }
}
