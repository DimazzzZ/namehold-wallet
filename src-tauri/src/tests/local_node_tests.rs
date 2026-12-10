//! Tests for `commands::local_node`: recognising the app's own hsd across
//! sessions by its pid and process start time (spec 2026-10-24 R6).

use crate::commands::local_node::{own_node_pid, process_start_time};
#[cfg(unix)]
use crate::commands::local_node::{write_pid_file, PID_FILE};

/// The start time is read from the OS and does not change while the process
/// lives, so a second read of the same process gives the same value.
#[cfg(unix)]
#[test]
fn a_live_process_has_one_start_time() {
    let me = std::process::id();
    let first = process_start_time(me).expect("this process has a start time");
    assert_eq!(process_start_time(me), Some(first));
    // A real start time is never 0: on Linux that tells field 22 of
    // /proc/<pid>/stat (starttime) from its neighbour 21, which is always 0.
    assert_ne!(first, 0);
}

/// A process that has exited and been reaped has no start time.
#[cfg(unix)]
#[test]
fn an_exited_process_has_no_start_time() {
    let mut child = std::process::Command::new("true").spawn().unwrap();
    let pid = child.id();
    child.wait().unwrap();
    assert_eq!(process_start_time(pid), None);
}

/// Windows: the process handling the own-node record rests on. These run on
/// Windows only (nothing else compiles them).
#[cfg(windows)]
mod on_windows {
    use crate::commands::local_node::{
        kill_hard, own_node_pid, own_node_supported, process_start_time, terminate, write_pid_file,
    };
    use std::process::{Child, Command, Stdio};

    /// A process that stays for half a minute unless ended.
    fn sleeper() -> Child {
        Command::new("ping")
            .args(["-n", "30", "127.0.0.1"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("ping is part of Windows")
    }

    fn dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("namehold_win_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_live_process_has_one_start_time_and_another_process_another() {
        let me = std::process::id();
        let mine = process_start_time(me).expect("this process has a start time");
        assert_eq!(process_start_time(me), Some(mine));
        assert_ne!(mine, 0);
        let mut other = sleeper();
        let theirs = process_start_time(other.id()).expect("a running child has one");
        // Started later, in 100 ns steps since 1601.
        assert!(theirs > mine, "{theirs} <= {mine}");
        other.kill().unwrap();
        other.wait().unwrap();
        assert!(own_node_supported());
    }

    /// The id of a process that has exited stays valid while its handle is
    /// held, as the app holds its child's: it must still read as gone.
    #[test]
    fn a_process_that_exited_has_no_start_time_while_its_handle_is_held() {
        let mut child = Command::new("cmd").args(["/C", "exit 3"]).spawn().unwrap();
        let pid = child.id();
        assert_eq!(child.wait().unwrap().code(), Some(3));
        // `child` is alive as a value: its handle is open.
        assert_eq!(process_start_time(pid), None);
        drop(child);
        assert_eq!(process_start_time(pid), None);
    }

    #[test]
    fn an_id_no_process_has_names_nothing() {
        assert_eq!(process_start_time(0), None);
        assert_eq!(process_start_time(u32::MAX - 3), None);
    }

    /// The record names the node while it runs and nothing once it is ended,
    /// by either of the two ways the app ends a node an earlier session left.
    #[test]
    fn the_own_node_record_follows_the_process_through_its_end() {
        for (tag, end) in [
            ("term", terminate as fn(u32)),
            ("kill", kill_hard as fn(u32)),
        ] {
            let dir = dir(tag);
            let mut node = sleeper();
            let pid = node.id();
            write_pid_file(&dir, pid).unwrap();
            assert_eq!(own_node_pid(&dir), Some(pid), "{tag}");
            end(pid);
            // Ended from outside: it is gone well before its half minute.
            let status = node.wait().unwrap();
            assert_eq!(status.code(), Some(1), "{tag}: the code it was ended with");
            assert_eq!(own_node_pid(&dir), None, "{tag}");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// Another process that happens to get a recorded id later is not the node:
    /// its start time differs.
    #[test]
    fn a_record_with_another_start_time_names_nothing() {
        let dir = dir("stale");
        let mut node = sleeper();
        let pid = node.id();
        let start = process_start_time(pid).unwrap();
        std::fs::write(
            dir.join(crate::commands::local_node::PID_FILE),
            format!("{pid} {}\n", start - 1),
        )
        .unwrap();
        assert_eq!(own_node_pid(&dir), None);
        node.kill().unwrap();
        node.wait().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}

fn data_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("namehold_hsd_pid_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The pid file of a live process names that process.
#[cfg(unix)]
#[test]
fn a_pid_file_of_a_live_process_names_it() {
    let dir = data_dir("live");
    let me = std::process::id();
    write_pid_file(&dir, me).unwrap();
    assert_eq!(own_node_pid(&dir), Some(me));
    assert!(dir.join(PID_FILE).exists(), "a live record stays");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A pid file whose start time is not the live process's (the pid was reused
/// by another process), whose process is gone, or that cannot be read names
/// nothing. Reading it leaves it in place: a status read never changes a data
/// directory.
#[cfg(unix)]
#[test]
fn a_stale_pid_file_names_nothing_and_is_left_alone() {
    let me = std::process::id();
    let mut child = std::process::Command::new("true").spawn().unwrap();
    let dead = child.id();
    child.wait().unwrap();
    for (tag, text) in [
        ("reused", format!("{me} 1\n")),
        ("dead", format!("{dead} 1\n")),
        ("garbage", "not a pid file".to_string()),
    ] {
        let dir = data_dir(tag);
        std::fs::write(dir.join(PID_FILE), text).unwrap();
        assert_eq!(own_node_pid(&dir), None, "{tag}");
        assert!(dir.join(PID_FILE).exists(), "{tag}: a read leaves it");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// No pid file, no own node.
#[test]
fn no_pid_file_names_nothing() {
    let dir = data_dir("none");
    assert_eq!(own_node_pid(&dir), None);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A data dir chosen for a first start often does not exist yet: the free
/// space is read on the disk its nearest existing parent lives on.
#[cfg(unix)]
#[test]
fn free_bytes_reads_the_nearest_existing_parent() {
    let missing = std::env::temp_dir()
        .join(format!("namehold-free-bytes-{}", std::process::id()))
        .join("b")
        .join("c");
    assert!(!missing.exists());
    let free = crate::commands::local_node::free_bytes(&missing);
    assert!(free.is_some_and(|f| f > 0), "{free:?}");
}

/// Only a first start is refused, and only on a disk known to be too small:
/// a node with a chain already keeps running, and a disk whose free space
/// cannot be read never blocks a start.
#[test]
fn disk_too_small_only_on_a_first_start() {
    use crate::commands::local_node::disk_too_small;
    assert!(disk_too_small(Some(1), 10, false));
    assert!(!disk_too_small(Some(1), 10, true));
    assert!(!disk_too_small(None, 10, false));
    assert!(!disk_too_small(Some(10), 10, false));
}

/// A data dir has chain data when it holds a chain, or the backup a re-sync
/// moved it into: a re-sync is no first start, and refusing it after the move
/// would leave the user with no node at all.
#[test]
fn has_chain_data_counts_a_resync_backup() {
    use crate::commands::local_node::has_chain_data;
    let dir = std::env::temp_dir().join(format!("namehold-chain-data-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    assert!(!has_chain_data(&dir), "empty");
    std::fs::create_dir_all(dir.join("_noindex-backup-1700000000")).unwrap();
    assert!(has_chain_data(&dir), "a re-sync backup");
    std::fs::remove_dir_all(dir.join("_noindex-backup-1700000000")).unwrap();
    std::fs::create_dir_all(dir.join("chain")).unwrap();
    assert!(has_chain_data(&dir), "a chain");
    assert!(!has_chain_data(&dir.join("missing")), "no dir");
    let _ = std::fs::remove_dir_all(&dir);
}

/// An exit is restarted at most three times in thirty minutes: a node that
/// dies at once (a full disk, a bad data dir) must not spin.
#[test]
fn exited_node_is_restarted_at_most_three_times_in_thirty_minutes() {
    use crate::commands::local_node::exit_restart_due;
    use std::time::{Duration, Instant};
    let now = Instant::now() + Duration::from_secs(3600);
    let recent = [now - Duration::from_secs(60); 3];
    let old = [now - Duration::from_secs(31 * 60); 3];
    assert!(!exit_restart_due(false, &[], now), "no exit");
    assert!(exit_restart_due(true, &[], now), "first exit");
    assert!(exit_restart_due(true, &recent[..2], now), "third restart");
    assert!(
        !exit_restart_due(true, &recent, now),
        "fourth in the window"
    );
    assert!(exit_restart_due(true, &old, now), "the window has passed");
}

/// hsd's data directory defaults to `.hsd` in the user's home. `HOME` names
/// it on macOS and Linux; Windows sets `USERPROFILE` instead, and without it
/// the directory was `./.hsd`, wherever the app was started from. An empty
/// variable is not a home.
#[test]
fn the_default_data_dir_is_in_the_home_that_the_system_names() {
    use crate::commands::local_node::default_base;
    use std::path::Path;
    let home = |h: &str| Path::new(h).join(".hsd").to_string_lossy().into_owned();
    // The separator is the system's own, so the expectation is built the same way.
    assert_eq!(default_base(Some("/home/u".into()), None), home("/home/u"));
    #[cfg(unix)]
    assert_eq!(home("/home/u"), "/home/u/.hsd");
    assert_eq!(
        default_base(None, Some(r"C:\Users\u".into())),
        home(r"C:\Users\u")
    );
    assert_eq!(
        default_base(Some("  ".into()), Some(r"C:\Users\u".into())),
        home(r"C:\Users\u")
    );
    // `HOME` wins where both are set (Git Bash and the like on Windows).
    assert_eq!(
        default_base(Some("/home/u".into()), Some(r"C:\Users\u".into())),
        home("/home/u")
    );
    assert_eq!(default_base(None, None), home("."));
}

/// Namehold runs a node of its own only where it can read a process's start
/// time, which is how it tells its node from a stranger on the same port.
/// It can on macOS, Linux and Windows.
#[test]
fn a_node_can_be_run_where_a_process_start_time_can_be_read() {
    use crate::commands::local_node::own_node_supported;
    assert_eq!(
        own_node_supported(),
        process_start_time(std::process::id()).is_some()
    );
    assert_eq!(
        own_node_supported(),
        cfg!(any(target_os = "macos", target_os = "linux", windows))
    );
}

/// Seen on Windows 2026-12-10: a node the app started kept the app's
/// redirected stderr open for two days (Windows hands every inheritable
/// handle to a child), so the file could not be written again. After the
/// app's start no child inherits its standard handles.
#[cfg(windows)]
#[test]
fn no_child_inherits_the_apps_standard_handles() {
    use windows_sys::Win32::Foundation::{GetHandleInformation, HANDLE_FLAG_INHERIT};
    use windows_sys::Win32::System::Console::{
        GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    };
    crate::commands::local_node::keep_std_handles_from_children();
    for which in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: plain reads of this process's own standard handles.
        let h = unsafe { GetStdHandle(which) };
        if h == 0 || h == -1 {
            continue;
        }
        let mut flags = 0u32;
        // SAFETY: `h` is a live handle of this process; `flags` is ours.
        assert_ne!(unsafe { GetHandleInformation(h, &mut flags) }, 0);
        assert_eq!(
            flags & HANDLE_FLAG_INHERIT,
            0,
            "handle {which} is still inheritable"
        );
    }
}
