use super::scan::{Facts, FileId};
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

/// `st_blocks` has this unit on Linux and macOS, whatever the block size of the file system is.
const BLOCK: u64 = 512;

pub fn facts(path: &Path, follow: bool) -> io::Result<Facts> {
    let meta = if follow { fs::metadata(path)? } else { fs::symlink_metadata(path)? };
    Ok(Facts {
        logical: meta.len(),
        allocated: meta.blocks().saturating_mul(BLOCK),
        modified: meta.modified().ok(),
        shared: (meta.nlink() > 1).then(|| FileId { volume: meta.dev(), file: meta.ino().into() }),
    })
}
