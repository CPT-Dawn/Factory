//! The adb servers running beside the lab's own (#214). A command that runs adb with
//! `ANDROID_ADB_SERVER_PORT` at a port nothing answers on (a lease's adb proxy after the lease
//! ended, say) makes adb fork a real server there. That server claims every phone's USB
//! interface, so the lab's server on its own port sees none; it outlives the command, too. Each
//! adb server of the lab's user on a port other than the lab's is a stray.

use crate::hook::Process;

/// One adb server on a port other than the lab's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stray {
    pub pid: u32,
    pub port: u16,
}

/// The port the adb server `process` runs listens on; none for a process that is no adb server,
/// or one whose command line doesn't say its port (`-L tcp:<port>` or `-P <port>`).
pub fn server_port(process: &Process) -> Option<u16> {
    let mut args = process.cmdline.split_whitespace();
    let exe = args.next()?;
    if process.name != "adb" || exe.rsplit('/').next() != Some("adb") {
        return None;
    }
    let args: Vec<&str> = args.collect();
    // `fork-server server` is the server an adb client starts; `server nodaemon` one run in front.
    let serves =
        args.contains(&"server") && (args.contains(&"fork-server") || args.contains(&"nodaemon"));
    if !serves {
        return None;
    }
    args.windows(2).find_map(|pair| match pair {
        ["-L", spec] => spec.strip_prefix("tcp:")?.rsplit(':').next()?.parse().ok(),
        ["-P", port] => port.parse().ok(),
        _ => None,
    })
}

/// The adb servers among `processes` that user `uid` runs on a port other than `ours`, by pid.
pub fn strays(processes: &[Process], uid: u32, ours: u16) -> Vec<Stray> {
    let mut found: Vec<Stray> = processes
        .iter()
        .filter(|p| p.uid == uid)
        .filter_map(|p| {
            let port = server_port(p)?;
            (port != ours).then_some(Stray { pid: p.pid, port })
        })
        .collect();
    found.sort_by_key(|s| s.pid);
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn process(pid: u32, uid: u32, name: &str, cmdline: &str) -> Process {
        Process {
            pid,
            ppid: 1,
            pgid: pid,
            uid,
            real_uid: uid,
            name: name.to_owned(),
            cmdline: cmdline.to_owned(),
            cgroup: String::new(),
        }
    }

    #[test]
    fn a_forked_server_on_a_proxy_port_is_a_stray_and_the_labs_own_is_not() {
        let table = [
            process(
                900,
                1000,
                "adb",
                "adb -L tcp:5037 fork-server server --reply-fd 4",
            ),
            process(
                1200,
                1000,
                "adb",
                "adb -L tcp:33419 fork-server server --reply-fd 4",
            ),
        ];
        assert_eq!(
            strays(&table, 1000, 5037),
            [Stray {
                pid: 1200,
                port: 33419
            }]
        );
    }

    #[test]
    fn a_server_is_read_by_its_full_path_and_by_dash_p_and_a_host_in_dash_l() {
        let table = [
            process(
                7,
                1000,
                "adb",
                "/opt/android-sdk/platform-tools/adb -P 41000 fork-server server",
            ),
            process(8, 1000, "adb", "adb -L tcp:localhost:41001 server nodaemon"),
        ];
        assert_eq!(
            strays(&table, 1000, 5037),
            [
                Stray {
                    pid: 7,
                    port: 41000
                },
                Stray {
                    pid: 8,
                    port: 41001
                }
            ]
        );
    }

    #[test]
    fn adb_clients_other_programs_other_users_and_unsaid_ports_are_no_strays() {
        let table = [
            process(1, 1000, "adb", "adb -P 33419 devices"),
            process(2, 1000, "adb", "adb -s FAKEPHONE01 shell getprop"),
            process(
                3,
                1000,
                "bash",
                "bash -c adb -L tcp:33419 fork-server server",
            ),
            process(4, 1001, "adb", "adb -L tcp:33420 fork-server server"),
            process(5, 1000, "adb", "adb fork-server server"),
        ];
        assert_eq!(strays(&table, 1000, 5037), []);
    }
}
