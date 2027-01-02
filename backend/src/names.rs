//! What a name somebody types may hold: one is compared, logged and shown, in either direction.

/// The first character of `name` nobody sees, its ends trimmed as they are stored: a control
/// character, or one that hides, splits or reorders the text around it. Two names a reader
/// takes for one would differ by it. The joiners, the variation selectors and the tags pass,
/// since Persian, Hindi and emoji are written with them.
pub fn invisible_in(name: &str) -> Option<char> {
    name.trim().chars().find(|c| {
        c.is_control()
            || matches!(
                c,
                '\u{00AD}'
                    | '\u{061C}'
                    | '\u{200B}'
                    | '\u{200E}'
                    | '\u{200F}'
                    | '\u{2028}'..='\u{202E}'
                    | '\u{2060}'..='\u{206F}'
                    | '\u{FEFF}'
                    | '\u{FFF9}'..='\u{FFFB}'
            )
    })
}

/// `c` as a refusal names it, since printing it would show nothing: `U+202E`.
pub fn code_point(c: char) -> String {
    format!("U+{:04X}", u32::from(c))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_character_nobody_sees_is_found_and_named() {
        for (name, found) in [
            ("a\0b", "U+0000"),
            ("two\nlines", "U+000A"),
            ("Kids \u{202E}emina", "U+202E"),
            ("Kids\u{200B}", "U+200B"),
            ("\u{FEFF}Kids", "U+FEFF"),
            ("\u{2068}Kids\u{2069}", "U+2068"),
            ("Ki\u{00AD}ds", "U+00AD"),
        ] {
            assert_eq!(invisible_in(name).map(code_point).as_deref(), Some(found), "{name:?}");
        }
    }

    /// The Persian joiner, the emoji one with its variation selector, and the tags of a flag.
    #[test]
    fn what_a_language_or_an_emoji_is_written_with_is_not_refused() {
        for name in [
            "Animé japonais → anime",
            "أنمي (4K)",
            "فیلم\u{200C}ها",
            "👨\u{200D}👩\u{200D}👧 Family ❤\u{FE0F}",
            "\u{1F3F4}\u{E0067}\u{E0062}\u{E0065}\u{E006E}\u{E0067}\u{E007F} British",
            " trimmed when stored\n",
        ] {
            assert_eq!(invisible_in(name), None, "{name:?}");
        }
    }
}
