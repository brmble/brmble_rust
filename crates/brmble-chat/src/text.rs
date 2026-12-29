//! What of a text from the network gets further than this crate.

use std::fmt;

/// Longest text of one message, in bytes.
pub(crate) const MAX_SHOWN: usize = 16 * 1024;
/// Longest name, in characters.
const MAX_NAME: usize = 100;
/// Matrix allows no longer ids.
const MAX_ID: usize = 255;

/// Text without control characters, except line breaks, and without anything that turns the direction of the text
/// around it.
#[derive(Clone, PartialEq, Eq, Default)]
pub(crate) struct Plain {
    pub text: String,
    /// There was more than [`MAX_SHOWN`].
    pub cut: bool,
}

/// Only how long it is.
impl fmt::Debug for Plain {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Plain").field(&self.text.len()).finish()
    }
}

impl Plain {
    pub fn of(text: &str) -> Self {
        let text = text.trim();
        let mut plain = Self::default();
        let mut letters = text.chars().peekable();
        while let Some(letter) = letters.next() {
            let letter = match letter {
                '\r' if letters.peek() == Some(&'\n') => continue,
                '\r' | '\n' | '\u{85}' | '\u{2028}' | '\u{2029}' => '\n',
                '\t' => ' ',
                '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => continue,
                letter if letter.is_control() => continue,
                letter => letter,
            };
            if plain.text.len() + letter.len_utf8() > MAX_SHOWN {
                plain.cut = true;
                break;
            }
            plain.text.push(letter);
        }
        plain
    }
}

/// A name on one line. `None` if nothing is left of it.
pub(crate) fn name(name: &str) -> Option<String> {
    // Nobody needs the end of a name of a megabyte.
    let start = name.chars().take(4 * MAX_NAME).collect::<String>();
    let name = Plain::of(&start).text.replace('\n', " ");
    let name: String = name.trim().chars().take(MAX_NAME).collect();
    (!name.is_empty()).then_some(name)
}

/// An id of Matrix: `!` is a room, `$` an event and `@` a user.
pub(crate) fn is_id(id: &str, sign: char) -> bool {
    id.len() <= MAX_ID
        && id.len() > 1
        && id.starts_with(sign)
        && !id
            .chars()
            .any(|letter| letter.is_control() || letter.is_whitespace())
}

/// Something that the server wants back later, such as the place in the order of all events.
pub(crate) fn is_token(token: &str) -> bool {
    (1..=1024).contains(&token.len()) && token.bytes().all(|byte| byte.is_ascii_graphic())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_dangerous_stays_in_a_text() {
        let text = " a\u{202e}b\u{2066}c\u{7}\u{1b}[31md\r\ne\rf\tg\u{2028}h\u{200f} ";
        let plain = Plain::of(text);
        assert_eq!(
            (plain.text.as_str(), plain.cut),
            ("abc[31md\ne\nf g\nh\u{200f}", false)
        );
        assert_eq!(name(" a\n\u{202e}b ").as_deref(), Some("a b"));
        assert_eq!(name("\u{202e}\n"), None);
        assert_eq!(name(&"é".repeat(9000)).unwrap().chars().count(), MAX_NAME);
    }

    #[test]
    fn a_long_text_ends_between_two_letters() {
        let plain = Plain::of(&"aé".repeat(MAX_SHOWN));
        assert!(plain.cut && plain.text.len() <= MAX_SHOWN && plain.text.len() > MAX_SHOWN - 2);
        assert!(!Plain::of(&"a".repeat(MAX_SHOWN)).cut);
    }

    #[test]
    fn an_id_has_its_sign_and_a_length() {
        assert!(is_id("$a", '$') && is_id("!room:a.example", '!'));
        let long = format!("${}", "a".repeat(MAX_ID));
        for id in ["", "$", "a", "@a", "$a b", "$a\n", long.as_str()] {
            assert!(!is_id(id, '$'), "{id}");
        }
        assert!(is_token("641") && is_token("s1_2-3"));
        assert!(!is_token("") && !is_token("6 1") && !is_token(&"1".repeat(1025)));
    }
}
