//! Text from other players, made safe to show.

/// `s` without control, format or bidi characters, trimmed and cut to `max` characters.
pub fn clean_text(s: &str, max: usize) -> String {
    let visible: String = s.chars().filter(|c| !is_hidden(*c)).collect();
    visible
        .trim()
        .chars()
        .take(max)
        .collect::<String>()
        .trim_end()
        .to_string()
}

/// `s` without the characters [`clean_text`] removes, apart from line ends and tabs.
pub fn clean_lines(s: &str) -> String {
    s.chars().filter(|c| !is_hidden_in_lines(*c)).collect()
}

/// Whether [`clean_lines`] would change `s`.
pub fn has_hidden_in_lines(s: &str) -> bool {
    s.chars().any(is_hidden_in_lines)
}

fn is_hidden_in_lines(c: char) -> bool {
    !matches!(c, '\n' | '\t') && is_hidden(c)
}

// Invisible characters, and those that reorder the text around them: with these a peer's
// name or title could pass for other text, or for a marker the lobby draws next to it.
fn is_hidden(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{00AD}'
                | '\u{034F}'
                | '\u{061C}'
                | '\u{115F}'
                | '\u{1160}'
                | '\u{17B4}'
                | '\u{17B5}'
                | '\u{180B}'..='\u{180F}'
                | '\u{200B}'..='\u{200F}'
                | '\u{2028}'..='\u{202E}'
                | '\u{2060}'..='\u{206F}'
                | '\u{3164}'
                | '\u{FE00}'..='\u{FE0F}'
                | '\u{FEFF}'
                | '\u{FFA0}'
                | '\u{FFF0}'..='\u{FFFB}'
                | '\u{1BCA0}'..='\u{1BCA3}'
                | '\u{1D173}'..='\u{1D17A}'
                | '\u{E0000}'..='\u{E0FFF}'
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_format_and_bidi_characters_go() {
        assert_eq!(clean_text("Alice\u{202E}dneirf", 30), "Alicedneirf");
        assert_eq!(
            clean_text("\u{2066}a\u{2069}\u{200B}b\u{200F}\u{200E}c\u{FEFF}", 30),
            "abc"
        );
        assert_eq!(
            clean_text("line\nbreak\ttab\u{7}\u{2028}", 30),
            "linebreaktab"
        );
        assert_eq!(clean_text("\u{E0041}tag\u{00AD}", 30), "tag");
        assert_eq!(clean_text("ÄÖÜ äöü ß 日本語 🙂", 30), "ÄÖÜ äöü ß 日本語 🙂");
    }

    #[test]
    fn lines_keep_their_ends_and_tabs() {
        let text = "# A\u{202E}\r\n\n\t- b\u{2028}\u{0}\n";
        assert!(has_hidden_in_lines(text));
        assert_eq!(clean_lines(text), "# A\n\n\t- b\n");
        assert!(!has_hidden_in_lines("# A\n\n\t- b\n"));
    }

    #[test]
    fn text_is_trimmed_and_cut_by_characters() {
        assert_eq!(clean_text("  bob  ", 12), "bob");
        assert_eq!(clean_text("abcdefghijk lmn", 12), "abcdefghijk");
        assert_eq!(clean_text("\u{200B} \u{200B}x", 12), "x");
        assert_eq!(clean_text(&"é".repeat(20), 5), "ééééé");
        assert_eq!(clean_text("\u{202E}\u{202E}", 12), "");
    }
}
