//! What the single processes of a run used.
use crate::metrics::Quality;

/// Later processes are only counted. Their usage is still part of all totals.
pub const MAX_PROCESSES: usize = 1 << 14;

/// One process. Its usage never includes that of its children.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcessUsage {
    pub pid: u32,
    /// Position in the list, always before the process itself. `None` for the main process, and if
    /// the parent had ended before the process was seen.
    pub parent: Option<usize>,
    /// Without folder and arguments. Programs can choose it freely on some systems.
    pub name: String,
    pub first_ns: u64,
    pub last_ns: u64,
    pub cpu_ns: Option<u64>,
    pub rss_peak: Option<u64>,
    /// Bytes that went through system calls. `None` if they cannot be told apart from those of
    /// other processes.
    pub read_bytes: Option<u64>,
    pub written_bytes: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcessList {
    /// `Sampled` if usage after the last look at a process is missing, and short processes too.
    pub quality: Quality,
    /// The main process first, parents before their children.
    pub processes: Vec<ProcessUsage>,
    /// Processes that were noticed, but are not in the list.
    pub unlisted: u64,
}

impl ProcessList {
    /// Sorts processes that were recorded in any order. `main` is the pid of the main process.
    pub fn new(quality: Quality, recorded: Vec<ProcessUsage>, unlisted: u64, main: Option<u32>) -> ProcessList {
        let mut processes = in_tree_order(recorded, main);
        // Some systems tell the start of a process only roughly.
        for i in 0..processes.len() {
            let parent_start = processes[i].parent.map_or(0, |parent| processes[parent].first_ns);
            let p = &mut processes[i];
            p.first_ns = p.first_ns.max(parent_start);
            p.last_ns = p.last_ns.max(p.first_ns);
        }
        ProcessList { quality, processes, unlisted }
    }

    /// Makes all times relative to the start of the run.
    pub fn relative_to(&mut self, start_ns: u64) {
        for p in &mut self.processes {
            p.first_ns = p.first_ns.saturating_sub(start_ns);
            p.last_ns = p.last_ns.saturating_sub(start_ns);
        }
    }
}

fn in_tree_order(recorded: Vec<ProcessUsage>, main: Option<u32>) -> Vec<ProcessUsage> {
    let age = |i: &usize| (recorded[*i].first_ns, recorded[*i].pid, *i);
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); recorded.len()];
    let mut roots = Vec::new();
    for (i, p) in recorded.iter().enumerate() {
        match p.parent.and_then(|parent| children.get_mut(parent)) {
            Some(siblings) => siblings.push(i),
            None => roots.push(i),
        }
    }
    children.iter_mut().for_each(|c| c.sort_by_key(age));
    roots.sort_by_key(|i| (Some(recorded[*i].pid) != main, age(i)));

    let mut order: Vec<(usize, Option<usize>)> = Vec::with_capacity(recorded.len());
    let mut placed = vec![false; recorded.len()];
    // Processes that are their own ancestors cannot be reached from a root. They would be a
    // mistake, but must not get lost.
    for start in roots.into_iter().chain(0..recorded.len()) {
        let mut next = vec![(start, None)];
        while let Some((i, parent)) = next.pop() {
            if std::mem::replace(&mut placed[i], true) {
                continue;
            }
            let position = order.len();
            order.push((i, parent));
            next.extend(children[i].iter().rev().map(|child| (*child, Some(position))));
        }
    }
    let mut recorded: Vec<Option<ProcessUsage>> = recorded.into_iter().map(Some).collect();
    let take = |(i, parent): (usize, Option<usize>)| recorded[i].take().map(|p| ProcessUsage { parent, ..p });
    order.into_iter().filter_map(take).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn process(pid: u32, parent: Option<usize>, first_ns: u64) -> ProcessUsage {
        ProcessUsage {
            pid,
            parent,
            name: String::new(),
            first_ns,
            last_ns: first_ns,
            cpu_ns: None,
            rss_peak: None,
            read_bytes: None,
            written_bytes: None,
        }
    }

    #[test]
    fn the_main_process_comes_first_and_children_follow_their_parent() {
        let recorded = vec![
            process(9, None, 1),
            process(30, Some(3), 5),
            process(20, Some(3), 9),
            process(7, None, 2),
            process(31, Some(1), 6),
        ];
        let sorted = in_tree_order(recorded, Some(7));
        let found: Vec<_> = sorted.iter().map(|p| (p.pid, p.parent)).collect();
        assert_eq!(found, [(7, None), (30, Some(0)), (31, Some(1)), (20, Some(0)), (9, None)]);
    }

    proptest! {
        #[test]
        fn no_process_is_lost_and_parents_come_first(
            parents in proptest::collection::vec(proptest::option::of(0usize..25), 0..20),
        ) {
            let recorded: Vec<_> =
                parents.iter().enumerate().map(|(i, p)| process(i as u32, *p, i as u64 % 4)).collect();
            let sorted = in_tree_order(recorded, Some(3));
            let mut pids: Vec<_> = sorted.iter().map(|p| p.pid).collect();
            pids.sort();
            prop_assert_eq!(pids, (0..parents.len() as u32).collect::<Vec<_>>());
            prop_assert!(sorted.iter().enumerate().all(|(i, p)| p.parent.is_none_or(|parent| parent < i)));
        }
    }
}
