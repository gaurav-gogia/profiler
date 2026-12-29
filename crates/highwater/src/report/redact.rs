//! Removes what can hold secrets or personal names before a report is shared.
use crate::record::RunRecord;
use std::path::Path;

pub const HIDDEN: &str = "(hidden)";

/// Shorter arguments, such as `-n` or `10`, are also normal words in a warning.
const TELLING_LENGTH: usize = 4;

fn hidden(n: usize, what: &str) -> Vec<String> {
    match n {
        0 => Vec::new(),
        1 => vec![format!("(1 {what} hidden)")],
        n => vec![format!("({n} {what}s hidden)")],
    }
}

/// The last part of a path in the style of any system: stores can move between them.
pub fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().filter(|name| !name.is_empty()).unwrap_or(HIDDEN)
}

/// Keeps the file name of the program. Hides arguments, folders, declared paths and the names of
/// environment variables. Labels, tags, notes and reasons of marks stay, because the user chose
/// them for the report. So do the values of factors, but of paths only the last part.
pub fn redact(run: &mut RunRecord) {
    let folder = |p: &str| Path::new(p).parent().map(|d| d.to_string_lossy().into_owned());
    let mut secrets: Vec<String> = run.args.iter().chain(&run.env_names).cloned().collect();
    secrets.extend(run.cwd.iter().cloned());
    secrets.extend(folder(&run.program));
    secrets.extend(run.sizes.iter().map(|p| p.path.clone()));
    secrets.retain(|s| s.chars().count() >= TELLING_LENGTH);

    // A path can also appear in parts, so anything that looks like one is hidden.
    let telling = |text: &str| text.contains(['/', '\\']) || secrets.iter().any(|s| text.contains(s.as_str()));
    let hide = |text: &mut String| {
        if telling(text) {
            *text = "(a warning is hidden, because it can name a path or an argument)".into();
        }
    };
    run.warnings.iter_mut().for_each(hide);
    for size in run.sizes.iter_mut().flat_map(|p| [&mut p.before, &mut p.after]) {
        if size.detail.is_some() {
            size.detail = Some(HIDDEN.into());
        }
    }
    run.sizes.iter_mut().for_each(|p| p.path = HIDDEN.into());
    for level in run.factors.iter_mut().map(|f| &mut f.level) {
        level.text = file_name(&level.text).into();
    }
    run.program = file_name(&run.program).into();
    run.args = hidden(run.args.len(), "argument");
    run.env_names = hidden(run.env_names.len(), "name");
    if run.cwd.is_some() {
        run.cwd = Some(HIDDEN.into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::experiment::{Factor, Level};
    use crate::sizes::{PathSizes, Role, scan};

    #[test]
    fn nothing_telling_is_left() {
        let size = scan(Path::new("no such path"));
        let failed = crate::sizes::Size { detail: Some("/home/ada/key: denied".into()), ..size };
        let mut run = RunRecord {
            label: Some("kept".into()),
            program: r"C:\Users\ada\tool.exe".into(),
            args: vec!["--password=hunter2".into(), "x".into()],
            cwd: Some("/home/ada".into()),
            env_names: vec!["ADA_TOKEN".into()],
            warnings: vec![
                "input /home/ada/key changed".into(),
                "used --password=hunter2".into(),
                "3 samples could not be read".into(),
            ],
            sizes: vec![PathSizes {
                name: "input".into(),
                role: Role::Input,
                path: "/home/ada/key".into(),
                before: failed.clone(),
                after: failed,
            }],
            factors: vec![Factor { name: "file".into(), level: Level { text: "/home/ada/big".into(), number: None } }],
            ..Default::default()
        };
        redact(&mut run);
        let text = format!("{run:?}");
        for secret in ["ada", "ADA", "hunter2", "Users"] {
            assert!(!text.contains(secret), "{secret}: {text}");
        }
        assert_eq!((run.program.as_str(), &run.args[..]), ("tool.exe", &["(2 arguments hidden)".to_string()][..]));
        assert_eq!(run.warnings[2], "3 samples could not be read");
        assert_eq!((run.label.as_deref(), run.factors[0].level.text.as_str()), (Some("kept"), "big"));
    }

    #[test]
    fn file_names_of_every_system() {
        for (path, name) in
            [("/usr/bin/zstd", "zstd"), (r"C:\bin\zstd.exe", "zstd.exe"), ("zstd", "zstd"), ("dir/", HIDDEN)]
        {
            assert_eq!(file_name(path), name);
        }
    }
}
