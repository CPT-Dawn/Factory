//! A process by pid and start time, as `/proc/<pid>/stat` shows it, and whether the one they
//! name is known to have exited.

/// The fields of a process's `/proc/<pid>/stat` that factory reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stat {
    pub comm: String,
    pub ppid: i64,
    pub session: i64,
    /// Field 22, the start time in clock ticks since boot: with the pid, it names one process.
    pub start: String,
    /// It exited and waits for its parent to reap it (state `Z`, or `X` on its way out).
    pub exited: bool,
}

impl Stat {
    /// The fields of `stat`, a `/proc/<pid>/stat`'s text; none when it doesn't read as one.
    pub fn parse(stat: &str) -> Option<Stat> {
        let open = stat.find('(')?;
        let close = stat.rfind(')')?;
        let comm = stat.get(open + 1..close)?.to_owned();
        // rest[0] is field 3 (state); field n is rest[n - 3].
        let rest: Vec<&str> = stat.get(close + 2..)?.split(' ').collect();
        Some(Stat {
            comm,
            ppid: rest.get(1)?.parse().ok()?,
            session: rest.get(3)?.parse().ok()?,
            start: (*rest.get(19)?).to_owned(),
            exited: matches!(*rest.first()?, "Z" | "X"),
        })
    }
}

/// What reading a pid's `/proc/<pid>/stat` gave.
#[derive(Debug, Clone, Copy)]
pub enum Read<'a> {
    Text(&'a str),
    /// No such file: no process has the pid.
    Missing,
    /// It could not be read for another reason, such as no file descriptor left.
    Unreadable,
}

/// Whether the process that started at `start` is known to have exited, from what reading its
/// pid's stat gave: the pid names no process, another process, or a zombie. A stat that can't
/// be read or parsed says nothing, so the process is not taken for gone.
pub fn gone(read: Read<'_>, start: &str) -> bool {
    match read {
        Read::Missing => true,
        Read::Unreadable => false,
        Read::Text(text) => {
            Stat::parse(text).is_some_and(|stat| stat.start != start || stat.exited)
        }
    }
}
