//! Allocation-free parsers for the small kernel files read on every tick.
//! Malformed input yields `None`; nothing here panics.

/// Parses the leading decimal number, ignoring whitespace before it.
pub fn number(b: &[u8]) -> Option<u64> {
    let b = b.trim_ascii_start();
    let digits = b.iter().take_while(|c| c.is_ascii_digit()).count();
    if digits == 0 {
        return None;
    }
    b[..digits].iter().try_fold(0u64, |n, c| n.checked_mul(10)?.checked_add(u64::from(c - b'0')))
}

/// Finds `key` at the start of a line and returns the number after it.
/// Works for `key 123` (cgroup files) and `key: 123` (`/proc/<pid>/io`).
pub fn keyed(b: &[u8], key: &[u8]) -> Option<u64> {
    b.split(|c| *c == b'\n').find_map(|line| {
        let rest = line.strip_prefix(key)?;
        let rest = rest.strip_prefix(b":").unwrap_or(rest);
        rest.first()?.is_ascii_whitespace().then(|| number(rest))?
    })
}

/// Resident pages: the second field of `/proc/<pid>/statm`.
pub fn statm_resident(b: &[u8]) -> Option<u64> {
    number(b.split(|c| *c == b' ').nth(1)?)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Io {
    pub rchar: u64,
    pub wchar: u64,
    pub syscr: u64,
    pub syscw: u64,
    pub read_bytes: u64,
    pub write_bytes: u64,
}

pub fn io(b: &[u8]) -> Option<Io> {
    Some(Io {
        rchar: keyed(b, b"rchar")?,
        wchar: keyed(b, b"wchar")?,
        syscr: keyed(b, b"syscr")?,
        syscw: keyed(b, b"syscw")?,
        read_bytes: keyed(b, b"read_bytes")?,
        write_bytes: keyed(b, b"write_bytes")?,
    })
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stat {
    pub zombie: bool,
    /// Own CPU time plus that of reaped children, in clock ticks.
    pub cpu_ticks: u64,
    pub threads: u64,
    pub rss_pages: u64,
}

/// Parses `/proc/<pid>/stat`. The command name can contain spaces and
/// parentheses, so fields are counted from the last `)`.
pub fn stat(b: &[u8]) -> Option<Stat> {
    let end = b.iter().rposition(|c| *c == b')')?;
    let mut f = b[end + 1..].split(|c| c.is_ascii_whitespace()).filter(|f| !f.is_empty());
    let state = *f.next()?.first()?; // field 3
    let mut cpu_ticks = 0u64;
    let mut f = f.skip(10); // to field 14
    for _ in 0..4 {
        cpu_ticks = cpu_ticks.checked_add(number(f.next()?)?)?; // utime stime cutime cstime
    }
    let threads = number(f.nth(2)?)?; // field 20
    let rss_pages = number(f.nth(3)?)?; // field 24
    Some(Stat { zombie: matches!(state, b'Z' | b'X'), cpu_ticks, threads, rss_pages })
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn cpu_stat() {
        let b = b"usage_usec 2001610\nuser_usec 1990000\nsystem_usec 11610\nnice_usec 0\n";
        assert_eq!(keyed(b, b"usage_usec"), Some(2_001_610));
        assert_eq!(keyed(b, b"system_usec"), Some(11_610));
        assert_eq!(keyed(b, b"usage"), None);
    }

    #[test]
    fn proc_io() {
        let b = b"rchar: 1\nwchar: 2\nsyscr: 3\nsyscw: 4\nread_bytes: 5\nwrite_bytes: 6\ncancelled_write_bytes: 7\n";
        let want = Io { rchar: 1, wchar: 2, syscr: 3, syscw: 4, read_bytes: 5, write_bytes: 6 };
        assert_eq!(io(b), Some(want));
        assert_eq!(io(b"rchar: 1\n"), None);
    }

    #[test]
    fn stat_with_hostile_name() {
        let b = b"12 (a) R 9 (x) S 1 2 3 4 5 6 7 8 9 10 100 20 3 4 20 0 7 0 5555 9999 321 18446744073709551615 1\n";
        assert_eq!(stat(b), Some(Stat { zombie: false, cpu_ticks: 127, threads: 7, rss_pages: 321 }));
    }

    #[test]
    fn overflow_is_an_error() {
        assert_eq!(number(b"99999999999999999999"), None);
        assert_eq!(number(b"18446744073709551615"), Some(u64::MAX));
    }

    proptest! {
        #[test]
        fn never_panics(b in proptest::collection::vec(any::<u8>(), 0..200)) {
            let _ = (number(&b), keyed(&b, b"rchar"), statm_resident(&b), io(&b), stat(&b));
        }

        #[test]
        fn numbers_round_trip(n in any::<u64>()) {
            prop_assert_eq!(number(format!(" {n}\n").as_bytes()), Some(n));
            prop_assert_eq!(statm_resident(format!("7 {n} 3 1 0 2 0\n").as_bytes()), Some(n));
        }
    }
}
