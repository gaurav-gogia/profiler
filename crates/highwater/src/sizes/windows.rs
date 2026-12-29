use super::scan::{Facts, FileId};
use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_INFO, FILE_INFO_BY_HANDLE_CLASS,
    FILE_READ_ATTRIBUTES, FILE_STANDARD_INFO, FileIdInfo, FileStandardInfo, GetFileInformationByHandleEx,
};

/// Asks the file itself. A directory listing can show an old size for a file with several names.
pub fn facts(path: &Path, follow: bool) -> io::Result<Facts> {
    let link = if follow { 0 } else { FILE_FLAG_OPEN_REPARSE_POINT };
    // Reading attributes alone works even while another program has the file open exclusively.
    let file = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | link)
        .open(path)?;
    // SAFETY: the class matches the type.
    let standard: FILE_STANDARD_INFO = unsafe { query(&file, FileStandardInfo)? };
    let shared = if standard.NumberOfLinks > 1 {
        // SAFETY: the class matches the type.
        let id: FILE_ID_INFO = unsafe { query(&file, FileIdInfo)? };
        Some(FileId { volume: id.VolumeSerialNumber, file: u128::from_le_bytes(id.FileId.Identifier) })
    } else {
        None
    };
    Ok(Facts {
        logical: standard.EndOfFile.try_into().map_err(io::Error::other)?,
        allocated: standard.AllocationSize.try_into().map_err(io::Error::other)?,
        modified: file.metadata()?.modified().ok(),
        shared,
    })
}

/// # Safety
/// `T` must be the plain structure that Windows fills for `class`.
unsafe fn query<T>(file: &File, class: FILE_INFO_BY_HANDLE_CLASS) -> io::Result<T> {
    // SAFETY: the caller guarantees that `T` is a plain structure, for which zeros are valid.
    let mut info: T = unsafe { std::mem::zeroed() };
    // SAFETY: the handle is open, and the size is that of `info`.
    let ok = unsafe {
        GetFileInformationByHandleEx(file.as_raw_handle(), class, (&raw mut info).cast(), size_of::<T>() as u32)
    };
    if ok == 0 { Err(io::Error::last_os_error()) } else { Ok(info) }
}
