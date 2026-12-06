//! Turns remembered versions into host decorations that respect the host
//! limits (text 100 chars, tooltip 200, no control characters in text).

use ferrocord_plugin_sdk::abi::{Decoration, DecorationKind};

use crate::store::Entry;

/// Host limit for a decoration text, in chars.
pub const TEXT_MAX: usize = 100;
/// Host limit for a decoration tooltip, in chars.
pub const TOOLTIP_MAX: usize = 200;

const PREFIX: &str = "Before: ";
const ELLIPSIS: char = '…';

/// One line of `s`: control characters and runs of whitespace become one
/// space, trimmed.
pub fn flatten(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut space = true;
    for c in s.chars() {
        if c.is_whitespace() || c.is_control() {
            if !space {
                out.push(' ');
                space = true;
            }
        } else {
            out.push(c);
            space = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

/// `s` trimmed, with control characters other than newline and tab removed
/// (the host rejects them in a tooltip).
pub fn clean_multiline(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_control() || *c == '\n' || *c == '\t')
        .collect::<String>()
        .trim()
        .to_owned()
}

/// Cuts `s` to at most `max` chars, ending with `…` when it was cut.
pub fn truncate(s: &str, max: usize) -> String {
    if max == 0 {
        return String::new();
    }
    if s.chars().count() <= max {
        return s.to_owned();
    }
    let mut out: String = s.chars().take(max - 1).collect();
    while out.ends_with(' ') {
        out.pop();
    }
    out.push(ELLIPSIS);
    out
}

/// "Before: <previous text>", at most [`TEXT_MAX`] chars.
pub fn before_line(prev: &str) -> String {
    let flat = flatten(prev);
    let body = if flat.is_empty() {
        "(no text)".to_owned()
    } else {
        flat
    };
    format!(
        "{PREFIX}{}",
        truncate(&body, TEXT_MAX - PREFIX.chars().count())
    )
}

/// Badge text: "edited" after one edit, "edited N×" after more.
pub fn badge_text(edits: u32) -> String {
    if edits <= 1 {
        "edited".into()
    } else {
        format!("edited {edits}×")
    }
}

/// Tooltip with the kept versions (one: the full previous text), at most
/// [`TOOLTIP_MAX`] chars. Newlines are allowed by the host in tooltips.
pub fn tooltip(entry: &Entry) -> String {
    let n = entry.versions.len();
    let hidden = (entry.edits as usize).saturating_sub(n);
    if n == 1 && hidden == 0 {
        return truncate(&clean_multiline(&entry.versions[0]), TOOLTIP_MAX);
    }
    let mut header = String::from("Previous versions, oldest first");
    if hidden > 0 {
        header.push_str(&format!(" ({hidden} older not kept)"));
    }
    header.push(':');
    let used = header.chars().count() + n; // header + one newline per item
    let share = TOOLTIP_MAX.saturating_sub(used) / n.max(1);
    let mut out = header;
    for (i, v) in entry.versions.iter().enumerate() {
        let label = format!("{}. ", i + 1);
        let room = share.saturating_sub(label.chars().count());
        out.push('\n');
        out.push_str(&label);
        out.push_str(&truncate(&flatten(v), room));
    }
    truncate(&out, TOOLTIP_MAX)
}

/// The decorations of an edited message (empty when it was never edited).
pub fn decorations(entry: &Entry) -> Vec<Decoration> {
    let Some(prev) = entry.versions.last() else {
        return Vec::new();
    };
    vec![
        Decoration {
            kind: DecorationKind::Line,
            text: before_line(prev),
            tooltip: None,
        },
        Decoration {
            kind: DecorationKind::Badge,
            text: badge_text(entry.edits),
            tooltip: Some(tooltip(entry)),
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(versions: &[&str], edits: u32) -> Entry {
        Entry {
            content: "now".into(),
            versions: versions.iter().map(|s| s.to_string()).collect(),
            edits,
            dm: false,
            mine: false,
        }
    }

    #[test]
    fn truncate_counts_chars_not_bytes() {
        assert_eq!(truncate("abc", 3), "abc");
        assert_eq!(truncate("abcd", 3), "ab…");
        assert_eq!(truncate("ééééé", 4), "ééé…");
        assert_eq!(truncate("😀😀😀😀", 2), "😀…");
        assert_eq!(truncate("x", 0), "");
        assert_eq!(truncate("ab  cd", 4), "ab…");
    }

    #[test]
    fn flatten_removes_control_characters() {
        assert_eq!(flatten("  a\n\n b\t\tc \r\n"), "a b c");
        assert_eq!(flatten("\n\n"), "");
    }

    #[test]
    fn line_fits_the_host_limit() {
        let long = "word ".repeat(100);
        let l = before_line(&long);
        assert!(l.starts_with("Before: "));
        assert_eq!(l.chars().count(), TEXT_MAX);
        assert!(l.ends_with('…'));
        assert!(!before_line("multi\nline").contains('\n'));
        assert_eq!(before_line(""), "Before: (no text)");
        assert_eq!(before_line("hi"), "Before: hi");
    }

    #[test]
    fn single_edit_tooltip_has_the_full_text_up_to_the_limit() {
        let short = "line one\nline two";
        assert_eq!(tooltip(&entry(&[short], 1)), short);
        let long = "x".repeat(500);
        let t = tooltip(&entry(&[&long], 1));
        assert_eq!(t.chars().count(), TOOLTIP_MAX);
        assert!(t.ends_with('…'));
    }

    #[test]
    fn many_edits_badge_and_tooltip() {
        assert_eq!(badge_text(1), "edited");
        assert_eq!(badge_text(3), "edited 3×");
        let big = "y".repeat(300);
        let e = entry(&[&big, &big, &big], 5);
        let t = tooltip(&e);
        assert!(t.chars().count() <= TOOLTIP_MAX);
        assert!(t.contains("2 older not kept"));
        assert!(t.contains("1. ") && t.contains("2. ") && t.contains("3. "));
        let small = tooltip(&entry(&["a", "b"], 2));
        assert_eq!(small, "Previous versions, oldest first:\n1. a\n2. b");
    }

    #[test]
    fn decorations_respect_host_limits() {
        assert!(decorations(&entry(&[], 0)).is_empty());
        let nasty = "\u{0}a\n".repeat(200);
        let d = decorations(&entry(&[&nasty, &nasty, &nasty], 9));
        assert_eq!(d.len(), 2);
        for x in &d {
            assert!(x.text.chars().count() <= TEXT_MAX);
            assert!(!x.text.chars().any(char::is_control));
            let t = x.tooltip.clone().unwrap_or_default();
            assert!(t.chars().count() <= TOOLTIP_MAX);
            assert!(!t.chars().any(|c| c.is_control() && c != '\n'));
        }
    }
}
