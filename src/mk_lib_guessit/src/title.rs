//! Title extraction cleanup.
//!
//! guessit's title rule is a large heuristic machine; this port keeps the
//! behavior that matters for release names: word separators (`.`, `_`,
//! `,`, ...) become spaces, whitespace collapses, pure-separator tokens
//! (`-`, `(`, `[` fragments left at the title boundary) drop, and the
//! original casing of real words is preserved ("movie name" stays
//! lowercase, "The Matrix" keeps its capitals).

/// Clean a raw title candidate into guessit's title shape, or `None` when
/// nothing title-like remains.
pub(crate) fn clean_title(raw: &str) -> Option<String> {
    // Split on whitespace and guessit's word-separator characters. Hyphens,
    // brackets, and quotes are NOT split characters: "Spider-Man" stays one
    // token, and leftover boundary junk ("-", "(") is dropped as whole
    // tokens below.
    let mut words: Vec<&str> = Vec::new();
    for word in raw.split(|c: char| {
        matches!(
            c,
            '.' | ',' | ';' | ':' | '_' | '*' | '=' | '~' | '#' | '/' | '\\' | '+' | '|'
        ) || c.is_whitespace()
    }) {
        if word.is_empty() {
            continue;
        }
        // Drop tokens that are nothing but separators/junk characters.
        if word
            .chars()
            .all(|c| super::extract::TITLE_TRIM.contains(&c) || !c.is_alphanumeric())
        {
            continue;
        }
        words.push(word);
    }
    if words.is_empty() {
        return None;
    }
    Some(words.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_dots_to_spaces() {
        assert_eq!(clean_title("The.Matrix."), Some("The Matrix".to_string()));
    }

    #[test]
    fn test_underscores_to_spaces() {
        assert_eq!(
            clean_title("no_extension_file"),
            Some("no extension file".to_string())
        );
    }

    #[test]
    fn test_lowercase_preserved() {
        assert_eq!(clean_title("movie.name"), Some("movie name".to_string()));
    }

    #[test]
    fn test_trailing_dash_dropped() {
        assert_eq!(clean_title("Show - "), Some("Show".to_string()));
    }

    #[test]
    fn test_trailing_bracket_dropped() {
        assert_eq!(clean_title("Movie Name ("), Some("Movie Name".to_string()));
    }

    #[test]
    fn test_apostrophe_kept() {
        assert_eq!(
            clean_title("Ocean's.Thirteen"),
            Some("Ocean's Thirteen".to_string())
        );
    }

    #[test]
    fn test_hyphenated_word_kept() {
        assert_eq!(clean_title("Spider-Man"), Some("Spider-Man".to_string()));
    }

    #[test]
    fn test_empty_is_none() {
        assert_eq!(clean_title(""), None);
        assert_eq!(clean_title(" - ( "), None);
    }
}
