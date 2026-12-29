//! Placeholders in the arguments of the measured program.
use super::declare::Declared;
use std::ffi::{OsStr, OsString};

/// A name and what stands for it.
pub type Replacement = (String, OsString);

/// Declared paths as they were typed.
pub fn replacements(declared: &[Declared]) -> Vec<Replacement> {
    declared.iter().map(|d| (d.name.clone(), d.typed.clone().into())).collect()
}

/// Replaces `{NAME}` by what stands for it, and `{{NAME}}` by a literal `{NAME}`. Only known
/// names count, so braces that belong to the program stay as they are.
pub fn expand(argument: &OsStr, names: &[Replacement]) -> OsString {
    let bytes = argument.as_encoded_bytes();
    let mut out = OsString::with_capacity(bytes.len());
    let mut copy = |from: usize, to: usize, then: &OsStr| {
        // SAFETY: the text is only cut next to braces, which are ASCII, or at its ends.
        out.push(unsafe { OsStr::from_encoded_bytes_unchecked(&bytes[from..to]) });
        out.push(then);
    };
    let (mut copied, mut at) = (0, 0);
    while at < bytes.len() {
        match placeholder(&bytes[at..], names) {
            Some((length, replacement)) => {
                copy(copied, at, &replacement);
                at += length;
                copied = at;
            }
            None => at += 1,
        }
    }
    copy(copied, bytes.len(), OsStr::new(""));
    out
}

/// The placeholder at the start of `text`: its length and what replaces it.
fn placeholder(text: &[u8], names: &[Replacement]) -> Option<(usize, OsString)> {
    if text.first() != Some(&b'{') {
        return None;
    }
    names.iter().find_map(|(name, replacement)| {
        let simple = format!("{{{name}}}");
        let escaped = format!("{{{simple}}}");
        if text.starts_with(escaped.as_bytes()) {
            Some((escaped.len(), simple.into()))
        } else if text.starts_with(simple.as_bytes()) {
            Some((simple.len(), replacement.clone()))
        } else {
            None
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sizes::declare::Role;
    use proptest::prelude::*;

    fn declared() -> Vec<Replacement> {
        let one = |name: &str, role, path: &str| Declared {
            name: name.into(),
            role,
            typed: path.into(),
            path: "/unused".into(),
        };
        replacements(&[one("input", Role::Input, "in put"), one("db", Role::Output, "{input}")])
    }

    #[test]
    fn only_declared_names_are_replaced() {
        for (text, expected) in [
            ("{input}", "in put"),
            ("--in={input},{input}!", "--in=in put,in put!"),
            ("{{input}}", "{input}"),
            ("{{{input}}}", "{{input}}"),
            ("{{input}", "{in put"),
            ("{input}}", "in put}"),
            // The result is not searched again.
            ("{db}", "{input}"),
            ("{}", "{}"),
            ("{{.ID}}", "{{.ID}}"),
            ("{other} {Input} {input", "{other} {Input} {input"),
            ("ü{input}ü", "üin putü"),
            ("", ""),
        ] {
            assert_eq!(expand(text.as_ref(), &declared()), OsString::from(expected), "{text}");
        }
        assert_eq!(expand("{input}".as_ref(), &[]), OsString::from("{input}"));
    }

    #[cfg(unix)]
    #[test]
    fn text_that_is_not_unicode_survives() {
        use std::os::unix::ffi::OsStrExt;
        let text = OsStr::from_bytes(b"\xff{input}\xfe");
        assert_eq!(expand(text, &declared()).as_bytes(), b"\xffin put\xfe");
    }

    proptest! {
        #[test]
        fn text_without_a_declared_name_never_changes(text in "[{}a-z.ü ]*") {
            prop_assume!(!text.contains("{input}") && !text.contains("{db}"));
            prop_assert_eq!(expand(text.as_ref(), &declared()), OsString::from(text));
        }

        #[test]
        fn every_part_is_replaced_on_its_own(before in "[a-z{ ]*", after in "[a-z} ]*") {
            // A brace on both sides would escape the placeholder.
            prop_assume!(!before.ends_with('{') || !after.starts_with('}'));
            prop_assume!(!before.contains("{input") && !before.contains("{db"));
            let text = format!("{before}{{input}}{after}");
            prop_assert_eq!(expand(text.as_ref(), &declared()), OsString::from(format!("{before}in put{after}")));
        }
    }
}
