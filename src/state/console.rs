//! The script console's text: each printed line under a tag naming the
//! script that printed it.

use rustman_core::script::{ScriptLog, ScriptSource};
use rustman_core::text::{head_capped, human_size};

use crate::consts::CONSOLE_BYTES;

const SOURCES: [ScriptSource; 11] = [
    ScriptSource::GlobalPreRequest,
    ScriptSource::CollectionPreRequest,
    ScriptSource::FolderPreRequest,
    ScriptSource::PreRequest,
    ScriptSource::GlobalTest,
    ScriptSource::CollectionPostResponse,
    ScriptSource::FolderPostResponse,
    ScriptSource::PostResponse,
    ScriptSource::CollectionTest,
    ScriptSource::FolderTest,
    ScriptSource::Test,
];

fn tag(source: ScriptSource) -> &'static str {
    match source {
        ScriptSource::GlobalPreRequest => "[global pre] ",
        ScriptSource::CollectionPreRequest => "[collection pre] ",
        ScriptSource::FolderPreRequest => "[folder pre] ",
        ScriptSource::PreRequest => "[pre] ",
        ScriptSource::GlobalTest => "[global test] ",
        ScriptSource::CollectionPostResponse => "[collection post] ",
        ScriptSource::FolderPostResponse => "[folder post] ",
        ScriptSource::PostResponse => "[post] ",
        ScriptSource::CollectionTest => "[collection test] ",
        ScriptSource::FolderTest => "[folder test] ",
        ScriptSource::Test => "[test] ",
    }
}

/// Every log as a `[tag] text` line: what Copy takes.
pub fn full_text(logs: &[ScriptLog]) -> String {
    let mut text = String::new();
    for (i, log) in logs.iter().enumerate() {
        if i > 0 {
            text.push('\n');
        }
        text.push_str(tag(log.source));
        text.push_str(&log.text);
    }
    text
}

/// [`full_text`] cut to [`CONSOLE_BYTES`], ending with how much was left out.
pub fn shown_text(logs: &[ScriptLog]) -> String {
    let full = full_text(logs);
    let head = head_capped(&full, CONSOLE_BYTES);
    if head.len() == full.len() {
        return full;
    }
    format!("{head}\n… {} more", human_size(full.len() - head.len()))
}

/// The length of the tag `line` starts with, if it starts with one.
pub fn tag_len(line: &str) -> Option<usize> {
    SOURCES.into_iter().map(tag).find(|tag| line.starts_with(tag)).map(str::len)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn log(source: ScriptSource, text: &str) -> ScriptLog {
        ScriptLog { source, text: text.to_owned() }
    }

    #[test]
    fn each_line_is_tagged_with_the_script_that_printed_it() {
        let logs = [log(ScriptSource::PreRequest, "token"), log(ScriptSource::GlobalTest, "a\nb")];
        assert_eq!(full_text(&logs), "[pre] token\n[global test] a\nb");
        assert_eq!(shown_text(&logs), full_text(&logs));
        assert_eq!(tag_len("[global test] a"), Some("[global test] ".len()));
        assert_eq!(tag_len("b"), None);
    }

    #[test]
    fn a_huge_log_is_cut_for_display_and_says_how_much_more_copy_takes() {
        let logs = [log(ScriptSource::Test, &"x".repeat(CONSOLE_BYTES * 2))];
        let shown = shown_text(&logs);
        let (head, note) = shown.rsplit_once('\n').unwrap();
        assert_eq!(head.len(), CONSOLE_BYTES);
        let rest = full_text(&logs).len() - CONSOLE_BYTES;
        assert_eq!(note, format!("… {} more", human_size(rest)));
    }

    #[test]
    fn collection_scripts_have_their_own_console_tags() {
        let logs = [
            log(ScriptSource::CollectionPreRequest, "a"),
            log(ScriptSource::CollectionPostResponse, "b"),
            log(ScriptSource::CollectionTest, "c"),
        ];
        assert_eq!(
            full_text(&logs),
            "[collection pre] a\n[collection post] b\n[collection test] c"
        );
        assert_eq!(tag_len("[collection test] c"), Some("[collection test] ".len()));
    }
}
