//! Writes HTML and SVG that is also well-formed XML. Labels, arguments and notes can hold anything,
//! so text and attribute values are always escaped here. Names of elements and attributes must be
//! known when compiling, so they cannot come from data.
use std::fmt::Display;

/// Characters that XML forbids, and those that reverse the order of the text after them, which
/// can make a command look like another one.
fn is_harmful(c: char) -> bool {
    matches!(
        c,
        '\0'..='\x08'
            | '\x0b'..='\x1f'
            | '\x7f'..='\u{9f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}'
            | '\u{fffe}'
            | '\u{ffff}'
    )
}

fn escape(text: &str, out: &mut String) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c if is_harmful(c) => out.push(char::REPLACEMENT_CHARACTER),
            c => out.push(c),
        }
    }
}

pub type Attribute = (&'static str, &'static str);

#[derive(Clone, Debug, Default)]
pub struct Markup(String);

/// An element whose start is written, but not finished.
#[must_use]
pub struct Tag<'a> {
    out: &'a mut Markup,
    name: &'static str,
}

impl Markup {
    pub fn tag(&mut self, name: &'static str) -> Tag<'_> {
        self.0.push('<');
        self.0.push_str(name);
        Tag { out: self, name }
    }

    pub fn text(&mut self, text: impl Display) {
        escape(&text.to_string(), &mut self.0);
    }

    /// Written as it is. For parts of this program only, such as a style sheet.
    pub fn constant(&mut self, text: &'static str) {
        self.0.push_str(text);
    }

    pub fn append(&mut self, other: &Markup) {
        self.0.push_str(&other.0);
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Tag<'_> {
    pub fn set(self, name: &'static str, value: impl Display) -> Self {
        let out = &mut self.out.0;
        out.push(' ');
        out.push_str(name);
        out.push_str("=\"");
        escape(&value.to_string(), out);
        out.push('"');
        self
    }

    pub fn with(self, attributes: &[Attribute]) -> Self {
        attributes.iter().fold(self, |tag, (name, value)| tag.set(name, value))
    }

    /// Without content. In HTML only for elements that never have any, such as `meta`.
    pub fn empty(self) {
        self.out.0.push_str("/>");
    }

    pub fn text(self, text: impl Display) {
        self.holding(|m| m.text(text));
    }

    pub fn holding(self, content: impl FnOnce(&mut Markup)) {
        self.out.0.push('>');
        content(self.out);
        self.out.0.push_str("</");
        self.out.0.push_str(self.name);
        self.out.0.push('>');
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn written(text: &str) -> String {
        let mut m = Markup::default();
        m.tag("p").set("title", text).with(&[("class", "x")]).holding(|m| {
            m.tag("b").text(text);
            m.tag("br").empty();
        });
        m.as_str().into()
    }

    #[test]
    fn markup_in_text_stays_text() {
        let evil = "\"><script>alert('x')</script>&amp;";
        let out = written(evil);
        assert!(!out.contains("<script") && !out.contains("\">&") && out.contains("&amp;amp;"), "{out}");
        let document = roxmltree::Document::parse(&out).unwrap();
        assert_eq!(document.root_element().attribute("title"), Some(evil));
        assert_eq!(document.root_element().first_element_child().unwrap().text(), Some(evil));
    }

    #[test]
    fn harmful_characters_are_replaced() {
        for c in ['\0', '\x1b', '\r', '\u{85}', '\u{202e}', '\u{2066}', '\u{ffff}'] {
            assert!(written(&format!("a{c}b")).contains("a\u{fffd}b"), "{c:?}");
        }
        assert!(written("tab\tline\nü 漢 \u{1f600}").contains("tab\tline\nü 漢 \u{1f600}"));
    }

    proptest! {
        #[test]
        fn any_text_can_be_read_back(text in any::<String>()) {
            let out = written(&text);
            let document = roxmltree::Document::parse(&out).unwrap();
            let clean: String = text.chars().map(|c| if is_harmful(c) { '\u{fffd}' } else { c }).collect();
            let element = document.root_element().first_element_child().unwrap();
            prop_assert_eq!(element.text().unwrap_or_default(), &clean);
            // XML turns white space in attributes into spaces.
            let line = clean.replace(['\n', '\t'], " ");
            prop_assert_eq!(document.root_element().attribute("title").unwrap(), line);
        }
    }
}
