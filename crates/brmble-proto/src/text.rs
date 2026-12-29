//! The text of messages. On the wire it is HTML, whatever the server allows, and people only see plain
//! text.
//!
//! Anybody on the server can have written it. So nothing of the HTML is ever used: tags go, and what they
//! would have hidden comes out. All of this takes time and memory in proportion to the text.

/// Longest text that comes out of [`from_html`], in bytes.
pub const MAX_SHOWN: usize = 16 * 1024;

/// Longest link that is shown next to its text, in bytes.
const MAX_LINK: usize = 2048;

/// What people see of a message.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlainText {
    /// Without control characters, except line breaks, and without anything that turns the direction of
    /// the text around it.
    pub text: String,
    /// Pictures that were in between. They are not in the text.
    pub pictures: u32,
    /// There was more than [`MAX_SHOWN`].
    pub cut: bool,
}

/// Makes plain text of a message or of the welcome text of a server.
///
/// A link that says something else than where it goes gets that behind it, so nobody is led astray.
pub fn from_html(html: &str) -> PlainText {
    let mut out = Writer::default();
    let mut rest = html;
    let mut link = None;
    // Without this, a row of "<" would be searched to its end for each of them.
    let mut tags_end = true;
    while !out.plain.cut {
        let Some(at) = rest.find(['<', '&']) else {
            out.write(rest);
            break;
        };
        out.write(&rest[..at]);
        rest = &rest[at..];
        if rest.starts_with('&') {
            let (character, length) = entity(rest).unwrap_or(('&', 1));
            out.push(character);
            rest = &rest[length..];
            continue;
        }
        match if tags_end { tag(rest) } else { Tag::None } {
            Tag::None => {
                out.push('<');
                rest = &rest[1..];
            }
            Tag::Unfinished => tags_end = false,
            Tag::Comment(length) => rest = &rest[length..],
            Tag::Whole {
                name,
                closes,
                inside,
                length,
            } => {
                rest = &rest[length..];
                match (name.to_ascii_lowercase().as_str(), closes) {
                    ("style" | "script" | "head" | "title", false) => rest = after_end(rest, name),
                    ("img", false) => out.plain.pictures = out.plain.pictures.saturating_add(1),
                    ("a", _) => {
                        out.end_link(link.take());
                        if !closes {
                            link = address(inside).map(|address| (address, out.plain.text.len()));
                        }
                    }
                    ("br", _) => out.break_line(true),
                    (
                        "p" | "div" | "li" | "tr" | "ul" | "ol" | "table" | "blockquote" | "pre"
                        | "hr" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6",
                        _,
                    ) => out.break_line(false),
                    _ => {}
                }
            }
        }
    }
    out.end_link(link);
    let mut plain = out.plain;
    plain.text.truncate(plain.text.trim_end().len());
    let start = plain.text.len() - plain.text.trim_start().len();
    plain.text.drain(..start);
    plain
}

/// Makes HTML of plain text, for [`TextMessage`](crate::control::messages::TextMessage). Without `tags`
/// there are none in it, for a server that allows no HTML: it would read and write such a text anew.
pub fn to_html(text: &str, tags: bool) -> String {
    let mut html = String::with_capacity(text.len() + 64);
    let mut rest = text;
    while tags && let Some((at, length)) = find_link(rest) {
        escape(&rest[..at], tags, &mut html);
        let link = &rest[at..][..length];
        html.push_str("<a href=\"");
        escape(link, tags, &mut html);
        html.push_str("\">");
        escape(link, tags, &mut html);
        html.push_str("</a>");
        rest = &rest[at + length..];
    }
    escape(rest, tags, &mut html);
    html
}

fn escape(text: &str, tags: bool, html: &mut String) {
    for character in text.chars().filter_map(allowed) {
        match character {
            '&' => html.push_str("&amp;"),
            '<' => html.push_str("&lt;"),
            '>' => html.push_str("&gt;"),
            '"' => html.push_str("&quot;"),
            '\'' => html.push_str("&#39;"),
            // Mumble needs the tag. The Brmble server takes tags out and keeps the other one.
            '\n' if tags => html.push_str("<br/>\n"),
            character => html.push(character),
        }
    }
}

/// The first web address in the text: where it starts and its length.
fn find_link(text: &str) -> Option<(usize, usize)> {
    let mut from = 0;
    loop {
        let at = from + text[from..].find("http")?;
        let link = &text[at..];
        let scheme = ["https://", "http://"]
            .into_iter()
            .find(|scheme| link.starts_with(scheme));
        if let Some(scheme) = scheme {
            let ends = |c: char| c.is_whitespace() || c.is_control() || "<>\"')]".contains(c);
            let end = link.find(ends).unwrap_or(link.len());
            let link = link[..end].trim_end_matches(['.', ',', ';', ':', '!', '?']);
            if link.len() > scheme.len() {
                return Some((at, link.len()));
            }
        }
        from = at + 4;
    }
}

/// What stays of a character, if anything.
fn allowed(character: char) -> Option<char> {
    match character {
        '\n' | '\u{85}' | '\u{2028}' | '\u{2029}' => Some('\n'),
        '\t' | '\u{a0}' => Some(' '),
        // These change the direction of what follows, also after the end of the message.
        '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => None,
        character if character.is_control() => None,
        character => Some(character),
    }
}

#[derive(Default)]
struct Writer {
    plain: PlainText,
    /// The line ended by a tag, and nothing came after that. A line break in the source is then the same one.
    broken: bool,
}

impl Writer {
    fn write(&mut self, source: &str) {
        for character in source.chars() {
            if self.plain.cut {
                return;
            }
            self.push(character);
        }
    }

    fn push(&mut self, character: char) {
        let Some(character) = allowed(character) else {
            return;
        };
        if character == '\n' && (self.broken || self.plain.text.ends_with("\n\n")) {
            return;
        }
        if self.plain.text.len() + character.len_utf8() > MAX_SHOWN {
            self.plain.cut = true;
            return;
        }
        self.broken = false;
        self.plain.text.push(character);
    }

    /// `again` also ends a line with nothing in it.
    fn break_line(&mut self, again: bool) {
        let text = &self.plain.text;
        if again || !(text.is_empty() || text.ends_with('\n')) {
            self.broken = false;
            self.push('\n');
        }
        self.broken = true;
    }

    fn end_link(&mut self, link: Option<(String, usize)>) {
        let Some((address, start)) = link else {
            return;
        };
        let says = self.plain.text[start..].trim();
        if says.trim_end_matches('/') != address.trim_end_matches('/') {
            let empty = says.is_empty();
            self.write(if empty { "" } else { " (" });
            self.write(&address);
            self.write(if empty { "" } else { ")" });
        }
    }
}

/// The character that a text like `&lt;` or `&#60;` stands for, and the length of that text.
fn entity(text: &str) -> Option<(char, usize)> {
    let name = text.strip_prefix('&')?;
    let end = name.bytes().take(11).position(|byte| byte == b';')?;
    let name = &name[..end];
    let character = match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => ' ',
        _ => {
            let number = name.strip_prefix('#')?;
            let number = match number.strip_prefix(['x', 'X']) {
                Some(hexadecimal) => u32::from_str_radix(hexadecimal, 16),
                None => number.parse(),
            };
            char::from_u32(number.ok()?)?
        }
    };
    Some((character, 1 + end + 1))
}

enum Tag<'a> {
    /// Only a "<".
    None,
    /// There is no end, also not for a later one.
    Unfinished,
    /// Or a document type.
    Comment(usize),
    Whole {
        name: &'a str,
        closes: bool,
        /// What comes after the name.
        inside: &'a str,
        length: usize,
    },
}

/// `text` starts with "<".
fn tag(text: &str) -> Tag<'_> {
    if let Some(comment) = text.strip_prefix("<!--") {
        return match comment.find("-->") {
            Some(at) => Tag::Comment(4 + at + 3),
            None => Tag::Unfinished,
        };
    }
    if text.starts_with("<!") || text.starts_with("<?") {
        return match text.find('>') {
            Some(at) => Tag::Comment(at + 1),
            None => Tag::Unfinished,
        };
    }
    let closes = text.starts_with("</");
    let start = if closes { 2 } else { 1 };
    if !text[start..].starts_with(|c: char| c.is_ascii_alphabetic()) {
        return Tag::None;
    }
    let mut quote = None;
    let end = text.bytes().position(|byte| match quote {
        Some(open) => {
            quote = quote.filter(|_| byte != open);
            false
        }
        None => {
            quote = Some(byte).filter(|byte| matches!(byte, b'"' | b'\''));
            byte == b'>'
        }
    });
    let Some(end) = end else {
        return Tag::Unfinished;
    };
    let content = &text[start..end];
    let name = content.find(|c: char| !c.is_ascii_alphanumeric());
    let (name, inside) = content.split_at(name.unwrap_or(content.len()));
    Tag::Whole {
        name,
        closes,
        inside,
        length: end + 1,
    }
}

/// What comes after the closing tag of this name. Without one there is nothing.
fn after_end<'a>(text: &'a str, name: &str) -> &'a str {
    let mut rest = text;
    while let Some(at) = rest.find("</") {
        rest = &rest[at + 2..];
        let found = rest.get(..name.len());
        if found.is_some_and(|found| found.eq_ignore_ascii_case(name)) {
            return rest.split_once('>').map_or("", |(_, after)| after);
        }
    }
    ""
}

/// Where a link goes, if that is a place on the web.
fn address(inside: &str) -> Option<String> {
    let at = inside
        .as_bytes()
        .windows(5)
        .position(|part| part.eq_ignore_ascii_case(b"href="))?;
    let value = &inside[at + 5..];
    let value = match value.chars().next()? {
        quote @ ('"' | '\'') => value[1..].split(quote).next()?,
        _ => value.split_whitespace().next()?,
    };
    if value.len() > MAX_LINK {
        return None;
    }
    let mut address = String::new();
    let mut rest = value.trim();
    while let Some(character) = rest.chars().next() {
        let (character, length) = entity(rest).unwrap_or((character, character.len_utf8()));
        address.extend(allowed(character).filter(|character| *character != '\n'));
        rest = &rest[length..];
    }
    let on_the_web = |scheme: &str| {
        let start = address.get(..scheme.len());
        start.is_some_and(|start| start.eq_ignore_ascii_case(scheme))
    };
    (on_the_web("https://") || on_the_web("http://")).then_some(address)
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;
    use proptest::prelude::*;

    fn text(html: &str) -> String {
        from_html(html).text
    }

    #[test]
    fn tags_go_and_text_stays() {
        for (html, expected) in [
            ("hello", "hello"),
            ("<b>a</b> &amp; <i class='>'>b</i>", "a & b"),
            (
                "1 &lt; 2 &gt; 0 &quot;x&quot; &#39;y&#x27;",
                "1 < 2 > 0 \"x\" 'y'",
            ),
            ("a < b, and <3", "a < b, and <3"),
            (
                "AT&T &nope; & &#0; &#xffffffff; &",
                "AT&T &nope; &  &#xffffffff; &",
            ),
            ("one<br>two<br/>\nthree<BR />four", "one\ntwo\nthree\nfour"),
            // As the old client sends it.
            ("one\ntwo\n\nthree", "one\ntwo\n\nthree"),
            ("<p>one</p>\n<p>two</p>", "one\ntwo"),
            ("a<br><br><br><br>b", "a\n\nb"),
            ("a<!-- hidden <b> -->b<!DOCTYPE html>c", "abc"),
            (
                "<style>p { color: red }</STYLE>a<script>alert(1)</script>b",
                "ab",
            ),
            ("a<style>never ends", "a"),
            ("  <p> a </p>  ", "a"),
            // Not decoded twice.
            ("&amp;lt;b&amp;gt;", "&lt;b&gt;"),
            ("&lt;script&gt;", "<script>"),
            // Never ends, so it is no tag.
            ("if a<b then &lt;", "if a<b then <"),
        ] {
            assert_eq!(text(html), expected, "{html}");
        }
    }

    #[test]
    fn a_link_tells_where_it_goes() {
        for (html, expected) in [
            (
                "<a href=\"https://a.example/x?b=1&amp;c=2\">https://a.example/x?b=1&amp;c=2</a>",
                "https://a.example/x?b=1&c=2",
            ),
            (
                "<a href='https://a.example/'>https://a.example</a>",
                "https://a.example",
            ),
            (
                "see <a class=x HREF=http://b.example>here</a>!",
                "see here (http://b.example)!",
            ),
            (
                "<a href=\"https://evil.example\">https://good.example</a>",
                "https://good.example (https://evil.example)",
            ),
            (
                "<a href=\"https://a.example\"><img src=x></a>",
                "https://a.example",
            ),
            ("<a href=\"javascript:alert(1)\">x</a>", "x"),
            (
                "<a href=\"https://a.example/;b;&amp;\">x</a>",
                "x (https://a.example/;b;&)",
            ),
            (
                "<a href=\"https://a.example\">never closed",
                "never closed (https://a.example)",
            ),
        ] {
            assert_eq!(text(html), expected, "{html}");
        }
    }

    #[test]
    fn nothing_steers_what_is_around_it() {
        let html = "a\u{202e}b\u{2066}c\u{7}\u{1b}[31md\r\n&#x202e;e&#7;\tf\u{2028}g";
        assert_eq!(text(html), "abc[31md\ne f\ng");
        assert_eq!(to_html("a\u{202e}\u{1b}b\r\nc", true), "ab<br/>\nc");
    }

    #[test]
    fn pictures_are_counted() {
        let html = "look <img src=\"data:image/png;base64,AAAA\"/><IMG src='x'>";
        let expected = PlainText {
            text: "look".into(),
            pictures: 2,
            cut: false,
        };
        assert_eq!(from_html(html), expected);
    }

    #[test]
    fn long_text_is_cut() {
        let plain = from_html(&"é".repeat(MAX_SHOWN));
        assert_eq!((plain.text.len(), plain.cut), (MAX_SHOWN, true));
        assert!(!from_html(&"a".repeat(MAX_SHOWN)).cut);
    }

    #[test]
    fn our_text_becomes_html() {
        for (text, html) in [
            (
                "a <b> & \"c\" 'd'",
                "a &lt;b&gt; &amp; &quot;c&quot; &#39;d&#39;",
            ),
            ("one\ntwo", "one<br/>\ntwo"),
            (
                "see (https://a.example/?x=1&y=2).",
                "see (<a href=\"https://a.example/?x=1&amp;y=2\">https://a.example/?x=1&amp;y=2</a>).",
            ),
            ("http https:// httpx", "http https:// httpx"),
        ] {
            assert_eq!(to_html(text, true), html);
        }
        let without = to_html("https://a.example\n<b>", false);
        assert_eq!(without, "https://a.example\n&lt;b&gt;");
    }

    /// The network thread does this, so no text may take long. A method that looks from each "<" to the
    /// end needs minutes for this much.
    #[test]
    fn hostile_text_takes_no_time() {
        for part in [
            "<",
            "<a",
            "<a href=\"",
            "<!--",
            "<!",
            "&",
            "&#",
            "<style>",
            "</",
            "</style",
            "<a href=http://x>",
            "\n<br>",
            "<p>",
            "\"<b>",
            "\u{202e}",
            "<img src='",
            "http",
            "http://",
        ] {
            let html = part.repeat(256 * 1024 / part.len());
            let start = Instant::now();
            from_html(&html);
            to_html(&html, true);
            assert!(start.elapsed() < Duration::from_secs(2), "{part}");
        }
    }

    proptest! {
        #[test]
        fn our_text_comes_back(text in "[a-z<>&\"';#/:. é😀]{0,60}(https?://[a-z./?&=;]{1,20})?( [a-z<&]{1,9})?") {
            let text = text.trim();
            for tags in [false, true] {
                prop_assert_eq!(from_html(&to_html(text, tags)).text, text);
            }
        }

        #[test]
        fn anything_gives_harmless_text(
            parts in prop::collection::vec(prop_oneof![
                "[<>&;/!\"'=a-z# -]{0,8}", ".{0,8}", Just("<a href=\"https://x\">".into()),
                Just("<br>".into()), Just("&#x202e;".into()), Just("<style>".into()), Just("-->".into()),
            ], 0..40),
        ) {
            let plain = from_html(&parts.concat());
            prop_assert!(plain.text.len() <= MAX_SHOWN);
            let safe = |c: char| c == '\n' || allowed(c) == Some(c);
            prop_assert!(plain.text.chars().all(safe), "{:?}", plain.text);
        }
    }
}
