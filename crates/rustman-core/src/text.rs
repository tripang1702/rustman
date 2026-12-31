//! Small text helpers shared by the app, the CLI and the formats.

use std::borrow::Cow;

/// The longest prefix of `text` that fits in `max_bytes` and ends on a char
/// boundary. Slicing a `str` mid-character panics, and release builds abort
/// on panic, so every byte-budget cut goes through this.
pub fn head_capped(text: &str, max_bytes: usize) -> &str {
    let mut end = max_bytes.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// `text` with `//` line comments removed. A `//` inside a JSON string is
/// kept, and line endings are left in place so error line and column numbers
/// still point at the original text. Returns the input unchanged when it has
/// no comments.
pub fn strip_json_comments(text: &str) -> Cow<'_, str> {
    let bytes = text.as_bytes();
    let mut out: Option<String> = None;
    let mut copied = 0;
    let mut i = 0;
    let mut in_string = false;
    let mut escaped = false;
    while i < bytes.len() {
        let byte = bytes[i];
        if in_string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
            i += 1;
            continue;
        }
        if byte == b'"' {
            in_string = true;
            i += 1;
        } else if byte == b'/' && bytes.get(i + 1) == Some(&b'/') {
            let buf = out.get_or_insert_with(|| String::with_capacity(text.len()));
            buf.push_str(&text[copied..i]);
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' && bytes[i] != b'\r' {
                i += 1;
            }
            copied = i;
        } else {
            i += 1;
        }
    }
    match out {
        Some(mut buf) => {
            buf.push_str(&text[copied..]);
            Cow::Owned(buf)
        }
        None => Cow::Borrowed(text),
    }
}

/// Whether `text` parses as a JSON object or array: the shape of a JSON body.
/// `//` comments are ignored.
pub fn is_json_document(text: &str) -> bool {
    let stripped = strip_json_comments(text);
    let trimmed = stripped.trim_start();
    trimmed.starts_with(['{', '['])
        && serde_json::from_str::<serde::de::IgnoredAny>(trimmed).is_ok()
}

/// The JSON syntax error in `text` ("expected `:` at line 3 column 7"), or
/// `None` when it parses. An empty, whitespace-only or comment-only body is
/// not an error; `//` comments are ignored.
pub fn json_error(text: &str) -> Option<String> {
    let stripped = strip_json_comments(text);
    if stripped.trim().is_empty() {
        return None;
    }
    serde_json::from_str::<serde::de::IgnoredAny>(stripped.as_ref())
        .err()
        .map(|err| err.to_string())
}

/// `text` re-indented as JSON, or `None` when it isn't JSON.
pub fn pretty_json(text: &str, use_tabs: bool) -> Option<String> {
    let value = serde_json::from_str::<serde_json::Value>(text).ok()?;
    Some(pretty_value(&value, use_tabs))
}

/// `value` printed one member per line, indented by two spaces or a tab.
pub fn pretty_value(value: &serde_json::Value, use_tabs: bool) -> String {
    if !use_tabs {
        return serde_json::to_string_pretty(value).expect("a JSON value always serializes");
    }
    let mut buf = Vec::new();
    let formatter = serde_json::ser::PrettyFormatter::with_indent(b"\t");
    serde::Serialize::serialize(
        value,
        &mut serde_json::Serializer::with_formatter(&mut buf, formatter),
    )
    .expect("a JSON value always serializes");
    String::from_utf8(buf).expect("serde_json writes UTF-8")
}

/// A byte count for display: `512 B`, `1.5 KB`, `5.0 MB`.
pub fn human_size(bytes: usize) -> String {
    const KB: usize = 1024;
    const MB: usize = 1024 * KB;
    if bytes < KB {
        format!("{bytes} B")
    } else if bytes < MB {
        format!("{:.1} KB", bytes as f64 / KB as f64)
    } else {
        format!("{:.1} MB", bytes as f64 / MB as f64)
    }
}

/// The first `shown` of `items` joined with `; `, then how many are left
/// out: `a; b; c; and 2 more`.
pub fn listed(items: &[String], shown: usize) -> String {
    let mut out = items
        .iter()
        .take(shown)
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join("; ");
    if items.len() > shown {
        out.push_str(&format!("; and {} more", items.len() - shown));
    }
    out
}

/// Whether Windows reserves `stem` for a device (`con`, `nul`, `com1`, …), in
/// which case no file can be named `stem` or `stem.<anything>`.
pub fn is_windows_device_name(stem: &str) -> bool {
    let lower = stem.to_ascii_lowercase();
    matches!(lower.as_str(), "con" | "prn" | "aux" | "nul")
        || matches!(
            lower.as_bytes(),
            [b'c', b'o', b'm', d] | [b'l', b'p', b't', d] if d.is_ascii_digit()
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_documents_are_objects_or_arrays_that_parse() {
        assert!(is_json_document(" {\"a\": [1, 2]}"));
        assert!(is_json_document("[]"));
        assert!(is_json_document("// note\n{\"a\": 1}"));
        assert!(!is_json_document("{oops"));
        assert!(!is_json_document("\"just a string\""));
        assert!(!is_json_document("42"));
    }

    #[test]
    fn json_errors_name_the_line_and_column() {
        assert_eq!(json_error("{\"a\": 1}"), None);
        assert_eq!(json_error(""), None);
        assert_eq!(json_error("  \n "), None);
        let err = json_error("{\n  \"a\": 1,\n  sds: 32\n}").expect("key is unquoted");
        assert!(err.contains("key must be a string"), "{err}");
        assert!(err.contains("line 3"), "{err}");
        assert!(json_error("{\"a\": 1,}").is_some(), "trailing comma");
        assert!(json_error("42").is_none(), "scalars parse as JSON too");
    }

    #[test]
    fn json_comments_are_ignored_but_strings_keep_their_slashes() {
        assert_eq!(strip_json_comments(r#"{"a": 1}"#), r#"{"a": 1}"#);
        let text =
            "{\n  // \"off\": true,\n  \"url\": \"https://x.io/a//b\", // note\n  \"on\": true\n}";
        let expected = "{\n  \n  \"url\": \"https://x.io/a//b\", \n  \"on\": true\n}";
        assert_eq!(strip_json_comments(text), expected);
        assert_eq!(strip_json_comments("// only a comment\n"), "\n");
        assert_eq!(
            strip_json_comments("{\"a\": 1}\r\n// note\r\n"),
            "{\"a\": 1}\r\n\r\n"
        );
        let escaped = r#"{"a": "escaped \" // still a string"}"#;
        assert_eq!(strip_json_comments(escaped), escaped);
    }

    #[test]
    fn json_errors_ignore_comments_without_moving_lines() {
        assert_eq!(
            json_error("{\n  // \"off\": true,\n  \"on\": true // note\n}"),
            None
        );
        assert_eq!(json_error("// just a comment"), None);
        let err = json_error("{\n  // comment\n  sds: 32\n}").expect("key is unquoted");
        assert!(err.contains("key must be a string"), "{err}");
        assert!(err.contains("line 3"), "{err}");
    }

    #[test]
    fn json_is_re_indented_with_spaces_or_tabs() {
        assert_eq!(
            pretty_json("{\"a\":[1]}", false).unwrap(),
            "{\n  \"a\": [\n    1\n  ]\n}"
        );
        assert_eq!(pretty_json("{\"a\":1}", true).unwrap(), "{\n\t\"a\": 1\n}");
        assert_eq!(pretty_json("not json", false), None);
    }

    #[test]
    fn human_size_picks_the_unit() {
        assert_eq!(human_size(0), "0 B");
        assert_eq!(human_size(1023), "1023 B");
        assert_eq!(human_size(1536), "1.5 KB");
        assert_eq!(human_size(5_242_880), "5.0 MB");
    }

    #[test]
    fn a_list_names_the_first_few_and_counts_the_rest() {
        let items: Vec<String> = (1..=5).map(|i| format!("w{i}")).collect();
        assert_eq!(listed(&items[..1], 3), "w1");
        assert_eq!(listed(&items[..3], 3), "w1; w2; w3");
        assert_eq!(listed(&items, 3), "w1; w2; w3; and 2 more");
    }

    #[test]
    fn windows_device_names_are_recognised_in_any_case() {
        for name in ["con", "CON", "Nul", "aux", "prn", "com1", "LPT9"] {
            assert!(is_windows_device_name(name), "{name}");
        }
        for name in ["console", "com", "com10", "lpt", "nul1", "api"] {
            assert!(!is_windows_device_name(name), "{name}");
        }
    }
}
