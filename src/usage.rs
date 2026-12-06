//! Resource usage of this Phoenix instance. One kernel snapshot supplies both the
//! process tree and its counters; no process handles or external commands are needed.
use anyhow::{Context, Result, ensure};
use ntapi::ntexapi::{NtQuerySystemInformation, SYSTEM_PROCESS_INFORMATION, SystemProcessInformation};
use std::{
    collections::HashMap,
    mem::{align_of, offset_of, size_of, size_of_val},
    path::PathBuf,
    time::Instant,
};
use windows::Win32::{
    Foundation::{NTSTATUS, STATUS_INFO_LENGTH_MISMATCH},
    System::Threading::{ALL_PROCESSOR_GROUPS, GetActiveProcessorCount},
};

#[derive(Clone)]
pub(crate) struct TerminalRoot {
    pub id: u64,
    pub pid: u32,
    pub folder: PathBuf,
    pub tool: &'static str,
}

#[derive(Default, Clone, Copy)]
pub(crate) struct Usage {
    pub cpu: Option<f32>,
    pub bytes: u64,
}

pub(crate) struct Snapshot {
    pub app: Usage,
    pub sessions: Vec<(TerminalRoot, Usage)>,
}

#[derive(Clone, Copy)]
struct Process {
    pid: u32,
    parent: u32,
    born: i64,
    ticks: u64, // Kernel + user time in 100 ns units.
    bytes: u64,
}

#[derive(Default)]
pub(crate) struct Sampler {
    buffer: Vec<u64>,
    processes: Vec<Process>,
    history: History,
}

impl Sampler {
    pub(crate) fn sample(&mut self, roots: Vec<TerminalRoot>) -> Result<Snapshot> {
        read_processes(&mut self.buffer, &mut self.processes)?;
        let now = Instant::now();
        let pid = std::process::id();
        ensure!(
            self.processes.iter().any(|p| p.pid == pid),
            "Process snapshot omitted Phoenix"
        );
        // Unlike process affinity or the calling thread's processor group, this
        // is the capacity of the whole machine, including systems with >64 CPUs.
        let cpus = unsafe { GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) };
        ensure!(cpus != 0, "Windows reported no active processors");
        Ok(self.history.snapshot(&self.processes, roots, pid, now, cpus))
    }
}

fn read_processes(buffer: &mut Vec<u64>, processes: &mut Vec<Process>) -> Result<()> {
    if buffer.is_empty() {
        buffer.resize(64 * 1024, 0);
    }
    let bytes = loop {
        let capacity = u32::try_from(size_of_val(buffer.as_slice()))?;
        let mut length = 0;
        // The buffer is writable and 8-byte aligned, and remains allocated while
        // parsing the variable-length native records below.
        let status = unsafe {
            NtQuerySystemInformation(
                SystemProcessInformation,
                buffer.as_mut_ptr().cast(),
                capacity,
                &mut length,
            )
        };
        if NTSTATUS(status) != STATUS_INFO_LENGTH_MISMATCH {
            NTSTATUS(status)
                .ok()
                .context("Reading Windows process counters")?;
            ensure!(length <= capacity, "Invalid process snapshot size");
            break length as usize;
        }
        let next = length
            .max(capacity)
            .checked_add(64 * 1024)
            .context("Process snapshot too large")?;
        buffer.resize((next as usize).div_ceil(size_of::<u64>()), 0);
    };

    processes.clear();
    let mut offset = 0;
    loop {
        // Only the fixed prefix is needed. The SDK's trailing thread array is
        // variable-length and must not be materialized as a Rust reference.
        let header = offset_of!(SYSTEM_PROCESS_INFORMATION, Threads);
        ensure!(
            bytes - offset >= header && offset % align_of::<SYSTEM_PROCESS_INFORMATION>() == 0,
            "Invalid process record"
        );
        let (next, process) = unsafe {
            let p = buffer
                .as_ptr()
                .cast::<u8>()
                .add(offset)
                .cast::<SYSTEM_PROCESS_INFORMATION>();
            (
                (*p).NextEntryOffset as usize,
                Process {
                    pid: (*p).UniqueProcessId as usize as u32,
                    parent: (*p).InheritedFromUniqueProcessId as usize as u32,
                    born: *(*p).CreateTime.QuadPart(),
                    ticks: (*(*p).KernelTime.QuadPart() + *(*p).UserTime.QuadPart()) as u64,
                    // Resident pages, including shared pages; NOT PrivatePageCount
                    // (commit) or WorkingSetPrivateSize (private resident pages).
                    bytes: (*p).WorkingSetSize as u64,
                },
            )
        };
        processes.push(process);
        if next == 0 {
            return Ok(());
        }
        ensure!(
            (header..=bytes - offset).contains(&next),
            "Invalid process record offset"
        );
        offset += next;
    }
}

#[derive(Clone, Copy)]
enum Group {
    Outside,
    App,
    Session(usize),
}

struct Previous {
    born: i64,
    ticks: u64,
    session: Option<u64>,
}

#[derive(Default)]
struct History {
    last: Option<Instant>,
    owned: HashMap<u32, Previous>,
    // Pin the first observation of each shell registration. A PID already absent
    // on that first snapshot must not attach to an unrelated future process.
    root_births: HashMap<u64, (u32, Option<i64>)>,
}

impl History {
    fn snapshot(
        &mut self,
        rows: &[Process],
        roots: Vec<TerminalRoot>,
        app: u32,
        now: Instant,
        cpus: u32,
    ) -> Snapshot {
        let capacity = self
            .last
            .replace(now)
            .map(|last| now.duration_since(last).as_secs_f64() * f64::from(cpus) * 10_000_000.0)
            .filter(|&ticks| ticks > 0.0);
        let by_pid: HashMap<_, _> = rows.iter().enumerate().map(|(i, p)| (p.pid, i)).collect();
        let sessions: HashMap<_, _> = roots.iter().enumerate().map(|(i, r)| (r.id, i)).collect();
        self.root_births.retain(|id, (pid, _)| {
            sessions.get(id).is_some_and(|&i| roots[i].pid == *pid)
        });
        let mut terminals = HashMap::with_capacity(roots.len());
        for (i, root) in roots.iter().enumerate() {
            let born = by_pid.get(&root.pid).map(|&index| rows[index].born);
            let (_, first) = self.root_births.entry(root.id).or_insert((root.pid, born));
            if born.is_some() && *first == born {
                terminals.insert(root.pid, i);
            }
        }

        let mut result = Snapshot {
            app: Usage::default(),
            sessions: roots
                .into_iter()
                .map(|root| (root, Usage::default()))
                .collect(),
        };
        let mut groups = vec![None; rows.len()];
        let mut trail = Vec::new();
        let mut owned = HashMap::with_capacity(self.owned.len());
        for start in 0..rows.len() {
            let mut cursor = start;
            let mut group = loop {
                if let Some(group) = groups[cursor] {
                    break group;
                }
                groups[cursor] = Some(Group::Outside); // Also terminates malformed parent cycles.
                trail.push(cursor);
                let p = rows[cursor];
                if p.pid == app {
                    break Group::App;
                }
                if let Some(&parent) = by_pid.get(&p.parent)
                    && p.parent != 0
                    && rows[parent].born <= p.born
                {
                    cursor = parent;
                    continue;
                }
                // Children can outlive their parent on Windows. Keep proven
                // ownership, but never follow a parent PID into a newer process.
                break match self.owned.get(&p.pid).filter(|old| old.born == p.born) {
                    Some(old) => old
                        .session
                        .and_then(|id| sessions.get(&id).copied())
                        .map_or(Group::App, Group::Session),
                    None => Group::Outside,
                };
            };
            for index in trail.drain(..).rev() {
                let p = rows[index];
                if !matches!(group, Group::Outside)
                    && p.pid != app
                    && let Some(&session) = terminals.get(&p.pid)
                {
                    group = Group::Session(session);
                }
                groups[index] = Some(group);
                let (usage, session) = match group {
                    Group::Outside => continue,
                    Group::App => (&mut result.app, None),
                    Group::Session(i) => {
                        let (root, usage) = &mut result.sessions[i];
                        (usage, Some(root.id))
                    }
                };
                usage.bytes += p.bytes;
                if let Some(capacity) = capacity
                    && let Some(old) = self.owned.get(&p.pid).filter(|old| old.born == p.born)
                    && let Some(delta) = p.ticks.checked_sub(old.ticks)
                {
                    let percent = usage.cpu.get_or_insert(0.0);
                    *percent = (*percent + (100.0 * delta as f64 / capacity) as f32).min(100.0);
                }
                owned.insert(p.pid, Previous {
                    born: p.born,
                    ticks: p.ticks,
                    session,
                });
            }
        }
        self.owned = owned;
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn root(id: u64, pid: u32) -> TerminalRoot {
        TerminalRoot {
            id,
            pid,
            folder: PathBuf::from("project"),
            tool: "shell",
        }
    }

    fn process(pid: u32, parent: u32, born: i64, ticks: u64, bytes: u64) -> Process {
        Process { pid, parent, born, ticks, bytes }
    }

    #[test]
    fn charges_each_process_to_its_nearest_owned_root() {
        let mut history = History::default();
        let now = Instant::now();
        let mut rows = [
            process(5, 4, 5, 400, 160), // Nested terminal's worker.
            process(9, 8, 9, 20, 900),  // Unrelated terminal registration.
            process(1, 0, 1, 90, 10),   // Phoenix.
            process(2, 1, 2, 30, 20),   // Phoenix helper.
            process(4, 3, 4, 50, 80),   // Nested terminal.
            process(3, 1, 3, 70, 40),   // Outer terminal.
            process(6, 3, 6, 10, 320),  // Outer terminal's worker.
        ];
        let roots = || vec![root(44, 4), root(33, 3), root(99, 9), root(77, 7)];
        let first = history.snapshot(&rows, roots(), 1, now, 4);
        assert_eq!(first.app.bytes, 30);
        assert_eq!(first.app.cpu, None);
        assert!(first.sessions.iter().all(|(_, u)| u.cpu.is_none()));
        rows[0].ticks += 3_000_000;
        rows[1].ticks += 30_000_000;
        rows[2].ticks += 4_000_000;
        rows[3].ticks += 2_000_000;
        rows[4].ticks += 1_000_000;
        rows[6].ticks += 8_000_000;
        let second = history.snapshot(&rows, roots(), 1, now + Duration::from_secs(1), 4);
        assert_eq!(second.app.cpu, Some(15.0));
        let sessions: Vec<_> = second.sessions.iter()
            .map(|(r, u)| (r.id, u.bytes, u.cpu))
            .collect();
        assert_eq!(
            sessions,
            [(44, 240, Some(10.0)), (33, 360, Some(20.0)), (99, 0, None), (77, 0, None)]
        );
    }

    #[test]
    fn keeps_known_orphans_without_trusting_recycled_process_ids() {
        let mut history = History::default();
        let now = Instant::now();
        let app = process(1, 0, 1, 10, 100);
        let child = process(3, 2, 3, 90, 300);
        history.snapshot(
            &[app, process(2, 1, 2, 50, 200), child],
            vec![root(22, 2)], 1, now, 1,
        );
        let later = now + Duration::from_secs(1);
        let missing = history.snapshot(&[app, child], vec![root(22, 2)], 1, later, 1);
        assert_eq!(missing.sessions[0].1.bytes, 300);
        let replaced = history.snapshot(&[
            app, process(2, 1, 20, 1_000_000, 250), child,
            process(4, 2, 4, 100, 400), // Unknown orphan, older than the new parent.
            process(5, 3, 21, 10, 500), // New child of the known orphan.
        ], vec![root(22, 2)], 1, later + Duration::from_secs(1), 1);
        assert_eq!((replaced.app.bytes, replaced.app.cpu), (350, Some(0.0)));
        assert_eq!(
            (replaced.sessions[0].1.bytes, replaced.sessions[0].1.cpu),
            (800, Some(0.0))
        );
        let reused = history.snapshot(
            &[app, process(3, 88, 40, 20_000_000, 999)],
            vec![root(22, 2)], 1, later + Duration::from_secs(2), 1,
        );
        assert_eq!(reused.app.bytes, 100);
        assert_eq!((reused.sessions[0].1.bytes, reused.sessions[0].1.cpu), (0, None));
    }

    #[test]
    fn new_processes_do_not_inherit_a_cpu_baseline_or_a_missing_shell_registration() {
        let mut history = History::default();
        let now = Instant::now();
        let app = process(1, 0, 1, 30, 10);
        history.snapshot(
            &[app, process(3, 1, 3, 200, 64)],
            vec![root(40, 4)], 1, now, 2,
        );
        let snapshot = history.snapshot(
            &[app, process(3, 1, 20, 5_000_000, 16), process(4, 1, 21, 90, 32)],
            vec![root(30, 3), root(40, 4)], 1, now + Duration::from_secs(1), 2,
        );
        assert_eq!((snapshot.app.bytes, snapshot.app.cpu), (42, Some(0.0)));
        assert_eq!((snapshot.sessions[0].1.bytes, snapshot.sessions[0].1.cpu), (16, None));
        assert_eq!((snapshot.sessions[1].1.bytes, snapshot.sessions[1].1.cpu), (0, None));
    }
}
