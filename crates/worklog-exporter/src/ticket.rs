//! Jira-style ticket keys (`PROJ-881`) found in titles, commit subjects and branch names
//! (schema 1.2, Stage 12.3).
//!
//! A key is an uppercase letter, one or more uppercase letters or digits, a hyphen and
//! one or more digits (`[A-Z][A-Z0-9]+-\d+`). It must not be glued to a letter or digit
//! on either side, so `feature/PROJ-1-x`, `PROJ-1_x` and `(PROJ-1)` match while
//! `xPROJ-1`, `PROJ-1a` and lowercase `proj-1` do not. A few names of standards that
//! look like keys (`UTF-8`, `SHA-256`, `ISO-8601`, `CVE-2024-...`) are never keys.
//!
//! Keys are only what the text says: nothing checks that the ticket exists.

/// Prefixes that look like ticket keys but name standards.
const NOT_TICKETS: &[&str] = &["UTF", "SHA", "ISO", "CVE"];

/// The ticket keys in `texts`, in order of first appearance, each once.
#[must_use]
pub fn ticket_keys<'a>(texts: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut keys: Vec<String> = Vec::new();
    for text in texts {
        for key in keys_in(text) {
            if !keys.iter().any(|k| k == key) {
                keys.push(key.to_owned());
            }
        }
    }
    keys
}

/// Every key in `text`, left to right.
fn keys_in(text: &str) -> Vec<&str> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let glued = i > 0 && bytes[i - 1].is_ascii_alphanumeric();
        if !glued
            && bytes[i].is_ascii_uppercase()
            && let Some(end) = key_end(bytes, i)
        {
            let key = &text[i..end];
            let project = &key[..key.find('-').unwrap_or(key.len())];
            if !NOT_TICKETS.contains(&project) {
                out.push(key);
            }
            i = end;
            continue;
        }
        i += 1;
    }
    out
}

/// The end of the key starting at `start` (an uppercase letter), if one does.
fn key_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut i = start + 1;
    while i < bytes.len() && (bytes[i].is_ascii_uppercase() || bytes[i].is_ascii_digit()) {
        i += 1;
    }
    if i == start + 1 || bytes.get(i) != Some(&b'-') {
        return None;
    }
    let digits = i + 1;
    let mut end = digits;
    while end < bytes.len() && bytes[end].is_ascii_digit() {
        end += 1;
    }
    let glued = bytes.get(end).is_some_and(u8::is_ascii_alphanumeric);
    (end > digits && !glued).then_some(end)
}

#[cfg(test)]
mod tests {
    use super::ticket_keys;

    fn keys(text: &str) -> Vec<String> {
        ticket_keys([text])
    }

    #[test]
    fn branch_styles_give_the_key() {
        for branch in [
            "feature/PROJ-1-export",
            "PROJ-1_export",
            "PROJ-1",
            "bugfix/PROJ-1",
            "users/me/PROJ-1/export",
            "fix-PROJ-1",
            "fix_PROJ-1",
        ] {
            assert_eq!(keys(branch), ["PROJ-1"], "{branch}");
        }
    }

    #[test]
    fn titles_and_subjects_give_every_key_once_in_order() {
        assert_eq!(
            keys("PROJ-881 Fix export (see AB2-12, PROJ-881)"),
            ["PROJ-881", "AB2-12"]
        );
        assert_eq!(keys("[WL-7] Merge WL-8: WL-7 again"), ["WL-7", "WL-8"]);
        assert_eq!(
            ticket_keys(["PROJ-2 title", "feature/PROJ-1-x", "PROJ-2"]),
            ["PROJ-2", "PROJ-1"]
        );
    }

    #[test]
    fn lookalikes_are_not_keys() {
        for text in [
            "proj-1 lowercase",
            "Proj-1 mixed case",
            "P-1 one letter",
            "xPROJ-1 glued before",
            "1PROJ-1 digit before",
            "PROJ-1a glued after",
            "PROJ- no number",
            "PROJ-x no number",
            "PROJ_1 underscore",
            "Read files as UTF-8",
            "Hash with SHA-256",
            "Dates in ISO-8601",
            "Patch CVE-2024-3094",
            "",
        ] {
            assert!(keys(text).is_empty(), "{text}: {:?}", keys(text));
        }
    }

    #[test]
    fn a_key_can_follow_a_rejected_one_and_non_ascii_text() {
        assert_eq!(keys("ABC-DEF-12"), ["DEF-12"]);
        assert_eq!(keys("Überarbeitung PROJ-5 – fertig"), ["PROJ-5"]);
        assert_eq!(keys("PROJ-1/PROJ-2"), ["PROJ-1", "PROJ-2"]);
    }
}
