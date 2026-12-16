//! The little JSON the command-line tools print, without a library: strings
//! quoted and escaped, numbers that are always valid JSON.

/// A JSON string literal.
pub fn quote(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if u32::from(c) < 0x20 => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// A number, or `null` for one JSON cannot hold (infinite or not a number).
pub fn number(v: f64) -> String {
    if v.is_finite() {
        format!("{v}")
    } else {
        "null".to_owned()
    }
}

/// `null` or the value.
pub fn optional<T: std::fmt::Display>(v: Option<T>) -> String {
    v.map_or_else(|| "null".to_owned(), |v| v.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strings_are_escaped() {
        assert_eq!(quote("wlp0s20f3"), r#""wlp0s20f3""#);
        assert_eq!(quote("Café \"Home\"\\5G"), r#""Café \"Home\"\\5G""#);
        assert_eq!(quote("a\nb\tc\u{1}"), r#""a\nb\tc\u0001""#);
    }

    #[test]
    fn numbers_are_valid_json() {
        assert_eq!(number(1.5), "1.5");
        assert_eq!(number(1e21), "1000000000000000000000");
        assert_eq!(number(f64::NAN), "null");
        assert_eq!(number(f64::INFINITY), "null");
        assert_eq!(optional(Some(3u32)), "3");
        assert_eq!(optional::<u32>(None), "null");
    }
}
