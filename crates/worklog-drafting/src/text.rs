//! Plain text from untrusted input.

/// Most characters a worklog comment holds.
pub const MAX_COMMENT_CHARS: usize = 1_000;
/// Most characters kept of Claude's reason.
const MAX_REASON_CHARS: usize = 500;
/// Most characters kept of a ticket key that is not one of yours.
const MAX_KEY_CHARS: usize = 40;

/// Invisible characters that reorder or hide text on screen.
const fn is_deceptive(c: char) -> bool {
    matches!(
        c,
        '\u{200B}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2069}' | '\u{FEFF}' | '\u{E0000}'..='\u{E007F}'
    )
}

/// `text` as plain text: line breaks become `\n`, tabs become spaces, every other control
/// character and invisible direction mark is removed, and the ends are trimmed. Not cut:
/// compare with [`MAX_COMMENT_CHARS`].
#[must_use]
pub fn clean_comment(text: &str) -> String {
    text.replace("\r\n", "\n")
        .chars()
        .filter_map(|c| match c {
            '\n' | '\r' | '\u{2028}' | '\u{2029}' => Some('\n'),
            '\t' => Some(' '),
            c if c.is_control() || is_deceptive(c) => None,
            c => Some(c),
        })
        .collect::<String>()
        .trim()
        .to_owned()
}

/// The first `max` characters of `text`, and whether anything was cut.
pub(crate) fn cut(text: &str, max: usize) -> (String, bool) {
    match text.char_indices().nth(max) {
        Some((end, _)) => (text[..end].trim_end().to_owned(), true),
        None => (text.to_owned(), false),
    }
}

/// A short one-line text to show you.
pub(crate) fn one_line(text: &str, max: usize) -> String {
    cut(&clean_comment(text).replace('\n', " "), max).0
}

pub(crate) fn clean_reason(text: &str) -> String {
    one_line(text, MAX_REASON_CHARS)
}

pub(crate) fn clean_key(text: &str) -> String {
    one_line(text, MAX_KEY_CHARS)
}

/// `parts` one per line, each once, empty ones left out.
pub(crate) fn join_distinct<'a>(parts: impl IntoIterator<Item = &'a str>) -> String {
    let mut out: Vec<&str> = Vec::new();
    for part in parts {
        if !part.is_empty() && !out.contains(&part) {
            out.push(part);
        }
    }
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_and_direction_characters_are_removed_and_lines_kept() {
        assert_eq!(
            clean_comment("  Fixed\u{0} a\u{1b}[31m\tbug\r\nand\ranother\u{202e}\u{7}\n"),
            "Fixed a[31m bug\nand\nanother"
        );
        assert_eq!(clean_comment("Überprüfung 🚀 完了"), "Überprüfung 🚀 完了");
        assert_eq!(clean_comment("\u{200b}\u{feff}\n"), "");
    }

    #[test]
    fn cutting_counts_characters_not_bytes() {
        let text = "é".repeat(MAX_COMMENT_CHARS);
        assert_eq!(cut(&text, MAX_COMMENT_CHARS), (text.clone(), false));
        let longer = format!("{text}é");
        assert_eq!(cut(&longer, MAX_COMMENT_CHARS), (text, true));
    }

    #[test]
    fn joining_keeps_each_part_once() {
        assert_eq!(join_distinct(["a", "", "b", "a"]), "a\nb");
    }
}
