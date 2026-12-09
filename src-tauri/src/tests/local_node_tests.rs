//! Tests for `commands::local_node`: recognising the app's own hsd across
//! sessions by its pid and process start time (spec 2026-10-24 R6).

use crate::commands::local_node::{own_node_pid, process_start_time, write_pid_file, PID_FILE};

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
/// These tests run on macOS and Linux, where it can.
#[test]
fn a_node_can_be_run_where_a_process_start_time_can_be_read() {
    use crate::commands::local_node::own_node_supported;
    assert_eq!(
        own_node_supported(),
        process_start_time(std::process::id()).is_some()
    );
    assert_eq!(
        own_node_supported(),
        cfg!(any(target_os = "macos", target_os = "linux"))
    );
}
