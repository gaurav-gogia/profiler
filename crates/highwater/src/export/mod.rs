//! Files for other programs and people.
pub mod html;
pub mod json;
pub mod table;
pub mod xlsx;

use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// Writes to a temporary file and renames it, so readers never see half a file.
/// `-` means standard output.
pub fn write(path: &Path, content: &[u8]) -> io::Result<()> {
    if path == Path::new("-") {
        let mut out = io::stdout().lock();
        out.write_all(content)?;
        return out.flush();
    }
    let mut partial = path.as_os_str().to_owned();
    partial.push(format!(".{}.tmp", std::process::id()));
    let partial = PathBuf::from(partial);
    std::fs::write(&partial, content).and_then(|()| std::fs::rename(&partial, path)).inspect_err(|_| {
        let _ = std::fs::remove_file(&partial);
    })
}
