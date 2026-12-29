use super::system::facts;
use serde::Serialize;
use std::collections::HashSet;
use std::fs::{self, FileType, ReadDir};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Measured,
    /// Nothing exists at the path. This is a fact, so the size is 0 and not unknown.
    Missing,
    /// Some entries could not be read, so the sizes are too small.
    Partial,
    Unreadable,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            State::Measured => "measured",
            State::Missing => "missing",
            State::Partial => "partial",
            State::Unreadable => "unreadable",
        }
    }

    pub fn parse(s: &str) -> Option<State> {
        [State::Measured, State::Missing, State::Partial, State::Unreadable].into_iter().find(|x| x.as_str() == s)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    File,
    Directory,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::File => "file",
            Kind::Directory => "directory",
        }
    }

    pub fn parse(s: &str) -> Option<Kind> {
        [Kind::File, Kind::Directory].into_iter().find(|x| x.as_str() == s)
    }
}

/// What a scan found. The counts do not include the declared directory itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Size {
    pub state: State,
    pub kind: Option<Kind>,
    /// `None` exactly when the state is `Unreadable`.
    pub logical_bytes: Option<u64>,
    pub allocated_bytes: Option<u64>,
    pub files: u64,
    pub directories: u64,
    /// Symbolic links and junctions. They are not followed.
    pub links: u64,
    /// Devices, pipes and sockets.
    pub others: u64,
    /// Further names of files that were already counted.
    pub shared_links: u64,
    pub newest_mtime_ns: Option<i64>,
    pub errors: u64,
    /// Entries that disappeared during the scan.
    pub changed: u64,
    pub scan_ns: u64,
    /// The first error, or why the state is not `Measured`.
    pub detail: Option<String>,
}

pub(super) struct Facts {
    pub logical: u64,
    pub allocated: u64,
    pub modified: Option<SystemTime>,
    /// Set if the file has more than one name.
    pub shared: Option<FileId>,
}

#[derive(PartialEq, Eq, Hash)]
pub(super) struct FileId {
    pub volume: u64,
    pub file: u128,
}

/// Measures a file or everything below a directory. Only the declared path itself may be a
/// link. Never fails: problems are part of the result.
pub fn scan(path: &Path) -> Size {
    let started = Instant::now();
    let mut size = measure(path);
    size.scan_ns = started.elapsed().as_nanos().try_into().unwrap_or(u64::MAX);
    size
}

fn measure(path: &Path) -> Size {
    let meta = match fs::metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == ErrorKind::NotFound => {
            let dangling = fs::symlink_metadata(path).is_ok();
            let detail = dangling.then(|| format!("{}: the link points to nothing", path.display()));
            return Size { detail, ..Size::empty(State::Missing, None) };
        }
        Err(e) => return Size::unreadable(None, about(path, &e)),
    };
    if meta.is_dir() {
        let entries = match fs::read_dir(path) {
            Ok(entries) => entries,
            Err(e) => return Size::unreadable(Some(Kind::Directory), about(path, &e)),
        };
        let mut walk = Walk::new(Kind::Directory);
        walk.list(path, entries);
        while let Some(dir) = walk.pending.pop() {
            match fs::read_dir(&dir) {
                Ok(entries) => walk.list(&dir, entries),
                Err(e) => walk.failed(&dir, &e),
            }
        }
        walk.finish()
    } else if meta.is_file() {
        match facts(path, true) {
            Ok(facts) => {
                let mut walk = Walk::new(Kind::File);
                walk.add(path, facts);
                walk.finish()
            }
            Err(e) => Size::unreadable(Some(Kind::File), about(path, &e)),
        }
    } else {
        Size::unreadable(None, format!("{}: neither a file nor a directory", path.display()))
    }
}

fn about(path: &Path, error: &io::Error) -> String {
    format!("{}: {error}", path.display())
}

fn unix_ns(time: SystemTime) -> Option<i64> {
    match time.duration_since(UNIX_EPOCH) {
        Ok(after) => i64::try_from(after.as_nanos()).ok(),
        Err(before) => i64::try_from(before.duration().as_nanos()).ok().map(|ns| -ns),
    }
}

/// The store keeps signed 64-bit numbers.
fn sum(a: Option<u64>, b: u64) -> Option<u64> {
    a?.checked_add(b).filter(|total| i64::try_from(*total).is_ok())
}

impl Size {
    fn empty(state: State, kind: Option<Kind>) -> Size {
        Size {
            state,
            kind,
            logical_bytes: Some(0),
            allocated_bytes: Some(0),
            files: 0,
            directories: 0,
            links: 0,
            others: 0,
            shared_links: 0,
            newest_mtime_ns: None,
            errors: 0,
            changed: 0,
            scan_ns: 0,
            detail: None,
        }
    }

    fn unreadable(kind: Option<Kind>, detail: String) -> Size {
        Size {
            logical_bytes: None,
            allocated_bytes: None,
            errors: 1,
            detail: Some(detail),
            ..Size::empty(State::Unreadable, kind)
        }
    }
}

struct Walk {
    size: Size,
    seen: HashSet<FileId>,
    pending: Vec<PathBuf>,
}

impl Walk {
    fn new(kind: Kind) -> Walk {
        Walk { size: Size::empty(State::Measured, Some(kind)), seen: HashSet::new(), pending: Vec::new() }
    }

    fn list(&mut self, dir: &Path, entries: ReadDir) {
        for entry in entries {
            match entry {
                Ok(entry) => self.visit(entry.path(), entry.file_type()),
                Err(e) => {
                    self.failed(dir, &e);
                    // Some systems would report the same error forever.
                    break;
                }
            }
        }
    }

    fn visit(&mut self, path: PathBuf, kind: io::Result<FileType>) {
        match kind {
            Ok(kind) if kind.is_symlink() => self.size.links += 1,
            Ok(kind) if kind.is_dir() => {
                self.size.directories += 1;
                self.pending.push(path);
            }
            Ok(kind) if kind.is_file() => match facts(&path, false) {
                Ok(facts) => self.add(&path, facts),
                Err(e) => self.failed(&path, &e),
            },
            Ok(_) => self.size.others += 1,
            Err(e) => self.failed(&path, &e),
        }
    }

    fn add(&mut self, path: &Path, facts: Facts) {
        if facts.shared.is_some_and(|id| !self.seen.insert(id)) {
            self.size.shared_links += 1;
            return;
        }
        let logical = sum(self.size.logical_bytes, facts.logical);
        let allocated = sum(self.size.allocated_bytes, facts.allocated);
        if logical.is_none() || allocated.is_none() {
            return self.failed(path, &io::Error::other("the total size is too large to count"));
        }
        self.size.logical_bytes = logical;
        self.size.allocated_bytes = allocated;
        self.size.files += 1;
        self.size.newest_mtime_ns = self.size.newest_mtime_ns.max(facts.modified.and_then(unix_ns));
    }

    fn failed(&mut self, path: &Path, error: &io::Error) {
        if error.kind() == ErrorKind::NotFound {
            self.size.changed += 1;
        } else {
            self.size.errors += 1;
            self.size.state = State::Partial;
            self.size.detail.get_or_insert_with(|| about(path, error));
        }
    }

    fn finish(self) -> Size {
        self.size
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use tempfile::{TempDir, tempdir};

    /// 3 files with 6 bytes in 2 directories.
    fn tree() -> TempDir {
        let dir = tempdir().unwrap();
        fs::create_dir_all(dir.path().join("a/b")).unwrap();
        fs::write(dir.path().join("one"), "1").unwrap();
        fs::write(dir.path().join("a/two"), "22").unwrap();
        fs::write(dir.path().join("a/b/three"), "333").unwrap();
        dir
    }

    #[cfg(unix)]
    fn link(target: &Path, link: &Path) {
        std::os::unix::fs::symlink(target, link).unwrap();
    }

    /// A junction, because creating a symbolic link needs special rights on Windows.
    #[cfg(windows)]
    fn link(target: &Path, link: &Path) {
        let done = std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(link).arg(target).output();
        assert!(done.unwrap().status.success());
    }

    #[test]
    fn a_directory_is_the_sum_of_its_files() {
        let dir = tree();
        let size = scan(dir.path());
        assert_eq!((size.state, size.kind), (State::Measured, Some(Kind::Directory)));
        assert_eq!((size.logical_bytes, size.files, size.directories), (Some(6), 3, 2));
        assert_eq!((size.links, size.others, size.shared_links, size.errors, size.changed), (0, 0, 0, 0, 0));
        assert_eq!(size.detail, None);
    }

    #[test]
    fn a_file_and_an_empty_directory() {
        let dir = tree();
        let file = scan(&dir.path().join("a/two"));
        assert_eq!((file.kind, file.logical_bytes, file.files), (Some(Kind::File), Some(2), 1));

        let empty = tempdir().unwrap();
        let size = scan(empty.path());
        assert_eq!((size.state, size.logical_bytes, size.files), (State::Measured, Some(0), 0));
        assert_eq!(size.newest_mtime_ns, None);
    }

    #[test]
    fn a_missing_path_has_no_bytes_but_is_not_measured() {
        let dir = tempdir().unwrap();
        let size = scan(&dir.path().join("nothing"));
        assert_eq!((size.state, size.kind, size.logical_bytes), (State::Missing, None, Some(0)));
        assert_eq!((size.errors, size.detail), (0, None));
    }

    #[test]
    fn links_are_counted_but_not_followed() {
        let (dir, elsewhere) = (tree(), tree());
        link(elsewhere.path(), &dir.path().join("link"));
        // `mklink` would take a forward slash for an option.
        link(dir.path(), &dir.path().join("a").join("loop"));
        let size = scan(dir.path());
        assert_eq!((size.logical_bytes, size.files, size.directories, size.links), (Some(6), 3, 2, 2));
    }

    #[test]
    fn a_declared_link_is_followed() {
        let (dir, target) = (tempdir().unwrap(), tree());
        let declared = dir.path().join("link");
        link(target.path(), &declared);
        assert_eq!(scan(&declared).logical_bytes, Some(6));

        drop(target);
        let dangling = scan(&declared);
        assert_eq!(dangling.state, State::Missing);
        assert!(dangling.detail.unwrap().contains("points to nothing"));
    }

    #[test]
    fn a_file_with_two_names_is_counted_once() {
        let dir = tree();
        fs::hard_link(dir.path().join("a/two"), dir.path().join("again")).unwrap();
        let size = scan(dir.path());
        assert_eq!((size.logical_bytes, size.files, size.shared_links), (Some(6), 3, 1));
    }

    /// The listing of the second name still has the old size on NTFS.
    #[test]
    fn a_file_changed_through_its_other_name_has_its_new_size() {
        let (dir, other) = (tempdir().unwrap(), tempdir().unwrap());
        fs::write(other.path().join("file"), "1").unwrap();
        fs::hard_link(other.path().join("file"), dir.path().join("name")).unwrap();
        fs::write(other.path().join("file"), "12345").unwrap();
        assert_eq!(scan(dir.path()).logical_bytes, Some(5));
    }

    #[test]
    fn a_sparse_file_has_its_full_logical_size() {
        const SIZE: u64 = 64 << 20;
        let dir = tempdir().unwrap();
        let path = dir.path().join("sparse");
        let file = File::create(&path).unwrap();
        #[cfg(windows)]
        assert!(
            std::process::Command::new("fsutil")
                .args(["sparse", "setflag"])
                .arg(&path)
                .output()
                .unwrap()
                .status
                .success()
        );
        file.set_len(SIZE).unwrap();
        drop(file);
        let size = scan(&path);
        assert_eq!(size.logical_bytes, Some(SIZE));
        assert!(size.allocated_bytes.unwrap() < SIZE / 2, "{size:?}");
    }

    #[test]
    fn the_newest_file_decides_the_time() {
        let dir = tree();
        let set = |name: &str, seconds| {
            let time = UNIX_EPOCH + std::time::Duration::from_secs(seconds);
            File::options().write(true).open(dir.path().join(name)).unwrap().set_modified(time).unwrap();
        };
        set("one", 1_000);
        set("a/two", 3_000);
        set("a/b/three", 2_000);
        assert_eq!(scan(dir.path()).newest_mtime_ns, Some(3_000_000_000_000));
    }

    #[test]
    fn a_file_that_vanishes_is_a_change_and_not_an_error() {
        let dir = tree();
        let file = dir.path().join("one");
        let kind = fs::symlink_metadata(&file).unwrap().file_type();
        fs::remove_file(&file).unwrap();
        let mut walk = Walk::new(Kind::Directory);
        walk.visit(file, Ok(kind));
        let size = walk.finish();
        assert_eq!((size.state, size.changed, size.errors, size.files), (State::Measured, 1, 0, 0));
    }

    #[test]
    fn a_total_that_cannot_be_stored_is_an_error() {
        let facts = |logical| Facts { logical, allocated: 0, modified: None, shared: None };
        let mut walk = Walk::new(Kind::Directory);
        walk.add(Path::new("a"), facts(i64::MAX as u64));
        walk.add(Path::new("b"), facts(1));
        let size = walk.finish();
        assert_eq!((size.state, size.errors, size.files), (State::Partial, 1, 1));
        assert_eq!(size.logical_bytes, Some(i64::MAX as u64));
    }

    /// Takes the right to list a directory away until it is dropped.
    struct Locked(PathBuf);

    impl Locked {
        fn new(path: PathBuf) -> Locked {
            Locked::set(&path, true);
            Locked(path)
        }

        #[cfg(unix)]
        fn set(path: &Path, locked: bool) {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(if locked { 0o000 } else { 0o755 })).unwrap();
        }

        #[cfg(windows)]
        fn set(path: &Path, locked: bool) {
            const EVERYONE: &str = "*S-1-1-0";
            let mut icacls = std::process::Command::new("icacls");
            icacls.arg(path);
            if locked {
                icacls.args(["/deny", &format!("{EVERYONE}:(RD)")]);
            } else {
                icacls.args(["/remove:d", EVERYONE]);
            }
            assert!(icacls.output().unwrap().status.success());
        }
    }

    impl Drop for Locked {
        fn drop(&mut self) {
            Locked::set(&self.0, false);
        }
    }

    #[test]
    fn an_unreadable_directory_is_never_an_empty_one() {
        let dir = tree();
        let locked = Locked::new(dir.path().join("a"));
        if fs::read_dir(&locked.0).is_ok() {
            eprintln!("skipped: this user may read everything");
            return;
        }
        let around = scan(dir.path());
        assert_eq!((around.state, around.logical_bytes, around.errors), (State::Partial, Some(1), 1));
        assert!(around.detail.is_some());

        let itself = scan(&locked.0);
        assert_eq!((itself.state, itself.logical_bytes, itself.allocated_bytes), (State::Unreadable, None, None));
    }

    #[cfg(unix)]
    #[test]
    fn a_device_has_no_size() {
        let size = scan(Path::new("/dev/null"));
        assert_eq!((size.state, size.logical_bytes), (State::Unreadable, None));
    }
}
