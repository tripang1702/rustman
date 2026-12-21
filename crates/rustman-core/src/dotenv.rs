//! Parsing for `.env` files loaded as the lowest-precedence variable layer.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Parses `KEY=VALUE` lines into a name → value map. Blank lines and lines
/// starting with `#` are skipped, as is an optional `export` prefix. Values
/// may be unquoted with trailing ` # comment` stripped, single-quoted
/// (literal) or double-quoted (with `\n`, `\r`, `\t`, `\\`, `\"` and `\$`
/// escapes). A later line with the same key wins.
pub fn parse(text: &str) -> BTreeMap<String, String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut out = BTreeMap::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = match line.strip_prefix("export") {
            Some(rest) if rest.chars().next().is_some_and(char::is_whitespace) => rest.trim_start(),
            _ => line,
        };
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        if key.is_empty() || key.chars().any(char::is_whitespace) {
            continue;
        }
        out.insert(key.to_owned(), parse_value(value));
    }
    out
}

fn parse_value(raw: &str) -> String {
    let raw = raw.trim_start();
    let Some(first) = raw.chars().next() else {
        return String::new();
    };
    if first == '\'' || first == '"' {
        let mut out = String::new();
        let mut chars = raw[1..].chars();
        while let Some(ch) = chars.next() {
            if ch == first {
                return out;
            }
            if first == '"' && ch == '\\' {
                match chars.next() {
                    Some('n') => out.push('\n'),
                    Some('r') => out.push('\r'),
                    Some('t') => out.push('\t'),
                    Some('\\') => out.push('\\'),
                    Some('"') => out.push('"'),
                    Some('\'') => out.push('\''),
                    Some('$') => out.push('$'),
                    Some(other) => {
                        out.push('\\');
                        out.push(other);
                    }
                    None => out.push('\\'),
                }
            } else {
                out.push(ch);
            }
        }
        return out;
    }
    let mut out = String::new();
    let mut previous_whitespace = false;
    for ch in raw.chars() {
        if ch == '#' && (previous_whitespace || out.is_empty()) {
            break;
        }
        out.push(ch);
        previous_whitespace = ch.is_whitespace();
    }
    out.trim_end().to_owned()
}

/// Resolves a collection's `.env` path setting against `base`; `None` when
/// the setting is blank. Absolute settings are used as written.
pub fn resolve_path(base: &Path, setting: &str) -> Option<PathBuf> {
    let setting = setting.trim();
    if setting.is_empty() {
        return None;
    }
    let path = Path::new(setting);
    Some(if path.is_absolute() {
        path.to_path_buf()
    } else {
        base.join(path)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_comments_quotes_escapes_and_export() {
        let parsed = parse(
            "\u{feff}# comment\n\nbase=https://api.test\nquoted=\"hello world\"\nliteral='a # b'\nexported = value # trailing\nexport OTHER=\"line\\nnext\\t\\\"q\\\"\"\nempty=\n",
        );
        assert_eq!(parsed["base"], "https://api.test");
        assert_eq!(parsed["quoted"], "hello world");
        assert_eq!(parsed["literal"], "a # b");
        assert_eq!(parsed["exported"], "value");
        assert_eq!(parsed["OTHER"], "line\nnext\t\"q\"");
        assert_eq!(parsed["empty"], "");
    }

    #[test]
    fn invalid_lines_are_skipped_and_later_keys_win() {
        let parsed = parse("no equals sign\n=missing\nkey = first\nkey=second\n");
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed["key"], "second");
    }

    #[test]
    fn resolve_path_joins_relative_and_keeps_absolute() {
        let base = Path::new("/tmp/project");
        assert_eq!(resolve_path(base, ""), None);
        assert_eq!(resolve_path(base, " .env "), Some(base.join(".env")));
        assert_eq!(
            resolve_path(base, "/etc/rustman.env"),
            Some(PathBuf::from("/etc/rustman.env"))
        );
    }
}
