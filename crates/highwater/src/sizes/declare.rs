//! Paths that the user names as inputs or outputs with `[NAME=]PATH`.
use serde::Serialize;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Input,
    Output,
}

impl Role {
    /// Also the name of the first path of this role that has none.
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Input => "input",
            Role::Output => "output",
        }
    }

    pub fn parse(s: &str) -> Option<Role> {
        [Role::Input, Role::Output].into_iter().find(|r| r.as_str() == s)
    }
}

/// The text after `--input` or `--output`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Argument {
    name: Option<String>,
    path: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Declared {
    pub name: String,
    pub role: Role,
    /// What replaces `{NAME}`: relative paths stay relative, as the program expects them.
    pub typed: PathBuf,
    /// Absolute, seen from the directory of the program.
    pub path: PathBuf,
}

impl Argument {
    pub fn named(name: &str, path: PathBuf) -> Argument {
        Argument { name: Some(name.into()), path }
    }
}

/// Whether `{s}` can be a placeholder.
pub fn is_name(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_alphabetic()) && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// A path that itself looks like `name=rest` needs `./` in front.
pub fn argument(text: OsString) -> Result<Argument, String> {
    let bytes = text.as_encoded_bytes();
    let split = bytes.iter().position(|b| *b == b'=');
    let name = split.and_then(|i| str::from_utf8(&bytes[..i]).ok()).filter(|n| is_name(n));
    let (name, path) = match (name, split) {
        (Some(name), Some(i)) => {
            // SAFETY: the text is cut directly after a '=', which is ASCII.
            let path = unsafe { OsStr::from_encoded_bytes_unchecked(&bytes[i + 1..]) };
            (Some(name.to_string()), path.into())
        }
        _ => (None, PathBuf::from(&text)),
    };
    if path.as_os_str().is_empty() { Err("the path is empty".into()) } else { Ok(Argument { name, path }) }
}

/// Resolves links in the part of the path that exists, so that two spellings compare equal.
fn real(path: &Path) -> PathBuf {
    for existing in path.ancestors() {
        if let (Ok(real), Ok(rest)) = (fs::canonicalize(existing), path.strip_prefix(existing)) {
            // Joining an empty rest would add a separator.
            return if rest.as_os_str().is_empty() { real } else { real.join(rest) };
        }
    }
    path.into()
}

/// Names and resolves the paths. `cwd` is the directory of the program if it is not the current one.
pub fn declare(inputs: &[Argument], outputs: &[Argument], cwd: Option<&Path>) -> Result<Vec<Declared>, String> {
    let mut all: Vec<Declared> = Vec::new();
    let arguments =
        inputs.iter().map(|a| (Role::Input, a)).chain(outputs.iter().map(|a| (Role::Output, a))).collect::<Vec<_>>();
    for (role, argument) in arguments {
        let name = argument.name.clone().unwrap_or_else(|| role.as_str().into());
        if all.iter().any(|d| d.name == name) {
            return Err(match argument.name {
                Some(_) => format!("the name '{name}' is used for two paths"),
                None => format!("give '{}' a name: --{} NAME=PATH", argument.path.display(), role.as_str()),
            });
        }
        let seen_by_program = cwd.map_or_else(|| argument.path.clone(), |c| c.join(&argument.path));
        let path = std::path::absolute(&seen_by_program)
            .map_err(|e| format!("cannot resolve '{}': {e}", seen_by_program.display()))?;
        all.push(Declared { name, role, typed: argument.path.clone(), path });
    }
    let real: Vec<PathBuf> = all.iter().map(|d| real(&d.path)).collect();
    for (i, a) in all.iter().enumerate() {
        for (j, b) in all.iter().enumerate() {
            if i != j && real[i].starts_with(&real[j]) {
                let relation = if real[i] == real[j] { "is the same path as" } else { "lies inside" };
                return Err(format!(
                    "{} '{}' {relation} {} '{}', so its size would count twice",
                    a.role.as_str(),
                    a.typed.display(),
                    b.role.as_str(),
                    b.typed.display()
                ));
            }
        }
    }
    all.sort_by(|a, b| (a.role, &a.name).cmp(&(b.role, &b.name)));
    Ok(all)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn parse(texts: &[&str]) -> Vec<Argument> {
        texts.iter().map(|t| argument(t.into()).unwrap()).collect()
    }

    fn names(inputs: &[&str], outputs: &[&str]) -> Result<Vec<String>, String> {
        let all = declare(&parse(inputs), &parse(outputs), None)?;
        Ok(all.into_iter().map(|d| d.name).collect())
    }

    #[test]
    fn names_are_optional() {
        for (text, name, path) in [
            ("data.bin", None, "data.bin"),
            ("db=./db", Some("db"), "./db"),
            ("db=a=b", Some("db"), "a=b"),
            ("./db=x", None, "./db=x"),
            (r"C:\a=b", None, r"C:\a=b"),
            ("1st=x", None, "1st=x"),
            ("=x", None, "=x"),
        ] {
            let expected = Argument { name: name.map(Into::into), path: path.into() };
            assert_eq!(argument(text.into()), Ok(expected), "{text}");
        }
        assert!(argument("".into()).is_err());
        assert!(argument("db=".into()).is_err());
    }

    #[test]
    fn every_path_gets_one_name() {
        assert_eq!(names(&["a"], &["b", "log=c"]).unwrap(), ["input", "log", "output"]);
        assert!(names(&["a", "b"], &[]).unwrap_err().contains("--input NAME=PATH"));
        assert!(names(&["x=a"], &["x=b"]).unwrap_err().contains("used for two paths"));
        assert!(names(&["output=a"], &["b"]).unwrap_err().contains("--output NAME=PATH"));
    }

    #[test]
    fn a_path_is_never_counted_twice() {
        assert!(names(&["a"], &["a/b"]).unwrap_err().contains("lies inside"));
        assert!(names(&["a/b"], &["a"]).unwrap_err().contains("lies inside"));
        assert!(names(&["a"], &["./a"]).unwrap_err().contains("is the same path as"));
        assert!(names(&["a"], &["ab"]).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn links_do_not_hide_a_nested_path() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("real")).unwrap();
        std::os::unix::fs::symlink(dir.path().join("real"), dir.path().join("link")).unwrap();
        let path = |name: &str| dir.path().join(name).display().to_string();
        assert!(names(&[&path("real")], &[&path("link/new")]).unwrap_err().contains("lies inside"));
    }

    #[test]
    fn paths_are_seen_from_the_directory_of_the_program() {
        let dir = tempfile::tempdir().unwrap();
        let all = declare(&parse(&["data"]), &[], Some(dir.path())).unwrap();
        assert_eq!((&all[0].typed, &all[0].path), (&PathBuf::from("data"), &dir.path().join("data")));
    }

    proptest! {
        #[test]
        fn parsing_loses_nothing(text in "\\PC*") {
            if let Ok(a) = argument(text.clone().into()) {
                let name = a.name.map(|n| format!("{n}=")).unwrap_or_default();
                prop_assert_eq!(format!("{name}{}", a.path.display()), text);
            }
        }
    }
}
