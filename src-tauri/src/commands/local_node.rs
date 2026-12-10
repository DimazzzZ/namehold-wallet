//! The app's local hsd nodes, one per network (spec 2026-10-24): where each
//! network's chain lives, and which running node is the app's own (R6, R7).
//!
//! A node the app started in an earlier session and left running for the
//! background daemon is no longer a child of this session, and hsd overwrites
//! its own command line (`process.title = 'hsd'`), so neither tells it apart
//! from a user's hsd. The app writes the child's pid and process start time to
//! `<data_dir>/namehold-hsd.pid` when it spawns it; a live process with that
//! pid and that start time is the same process, since a reused pid starts at
//! another time.

use crate::db;
use crate::error::AppError;
use crate::noncustodial::network::Network;
use crate::AppState;

/// The OS's start time of process `pid`, as an opaque value that stays the
/// same for the process's whole life. `None` when there is no such process,
/// or on a platform where it cannot be read (the node then counts as outside,
/// never as own).
#[cfg(target_os = "macos")]
pub(crate) fn process_start_time(pid: u32) -> Option<u64> {
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    let n = unsafe {
        libc::proc_pidinfo(
            pid as libc::c_int,
            libc::PROC_PIDTBSDINFO,
            0,
            (&mut info as *mut libc::proc_bsdinfo).cast(),
            size,
        )
    };
    (n == size).then(|| info.pbi_start_tvsec * 1_000_000 + info.pbi_start_tvusec)
}

/// Field 22 of `/proc/<pid>/stat`, the start time in clock ticks since boot.
/// The process name (field 2) is in parentheses and may hold spaces, so the
/// fields are counted from the last `)`.
#[cfg(target_os = "linux")]
pub(crate) fn process_start_time(pid: u32) -> Option<u64> {
    start_time_from_proc_stat(&std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?)
}

/// [`process_start_time`] from the text of `/proc/<pid>/stat`. A zombie (state
/// `Z`) has exited and only waits for its parent to reap it, so it has no start
/// time: a node killed by the watchdog is gone even before it is reaped, as
/// macOS already reports it.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn start_time_from_proc_stat(stat: &str) -> Option<u64> {
    let mut fields = stat[stat.rfind(')')? + 1..].split_whitespace();
    // After the name: state is field 3, so starttime (22) is the 20th.
    if fields.next()? == "Z" {
        return None;
    }
    fields.nth(18)?.parse().ok()
}

/// The process's creation time, in 100 ns steps since 1601. A process that
/// has exited keeps its id for as long as anyone holds a handle to it (the
/// app does, to its own child), so one with an exit code is gone.
#[cfg(windows)]
#[cfg_attr(coverage_nightly, coverage(off))]
pub(crate) fn process_start_time(pid: u32) -> Option<u64> {
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME};
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    /// `GetExitCodeProcess` of a process that still runs.
    const STILL_ACTIVE: u32 = 259;
    const ZERO: FILETIME = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    // SAFETY: the handle is checked, used for these calls only and closed;
    // every out-pointer is to a local that outlives its call.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle == 0 {
            return None;
        }
        let (mut created, mut exited, mut kernel, mut user) = (ZERO, ZERO, ZERO, ZERO);
        let mut code = 0u32;
        let read = GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user) != 0
            && GetExitCodeProcess(handle, &mut code) != 0;
        CloseHandle(handle);
        (read && code == STILL_ACTIVE)
            .then(|| (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
pub(crate) fn process_start_time(_pid: u32) -> Option<u64> {
    None
}

/// The file name of the executable process `pid` runs. `None` when there is no
/// such process, or it cannot be read.
#[cfg(target_os = "macos")]
pub(crate) fn process_executable_name(pid: u32) -> Option<String> {
    let mut path = [0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    let n = unsafe {
        libc::proc_pidpath(
            pid as libc::c_int,
            path.as_mut_ptr().cast(),
            path.len() as u32,
        )
    };
    if n <= 0 {
        return None;
    }
    let path = String::from_utf8_lossy(&path[..n as usize]);
    Some(path.rsplit('/').next()?.to_string())
}

/// The file name of `/proc/<pid>/exe`, without the ` (deleted)` an update of a
/// running binary leaves on it. A release build's process is not dumpable, which
/// makes its `exe` link unreadable to its own user, so `comm` (the name, readable
/// by everyone, cut at 15 bytes) answers then.
#[cfg(target_os = "linux")]
pub(crate) fn process_executable_name(pid: u32) -> Option<String> {
    match std::fs::read_link(format!("/proc/{pid}/exe")) {
        Ok(path) => {
            let path = path.to_string_lossy();
            let path = path.strip_suffix(" (deleted)").unwrap_or(&path);
            Some(path.rsplit('/').next()?.to_string())
        }
        Err(_) => Some(
            std::fs::read_to_string(format!("/proc/{pid}/comm"))
                .ok()?
                .trim_end()
                .to_string(),
        ),
    }
}

/// The pid file's name inside a network's data directory.
pub(crate) const PID_FILE: &str = "namehold-hsd.pid";

/// Record `pid`, with its start time, as the app's own node of `data_dir`.
/// Written at spawn; a process whose start time cannot be read is not
/// recorded, so it can never be taken for own later.
pub(crate) fn write_pid_file(data_dir: &std::path::Path, pid: u32) -> std::io::Result<()> {
    let Some(start) = process_start_time(pid) else {
        return Ok(());
    };
    std::fs::write(data_dir.join(PID_FILE), format!("{pid} {start}\n"))
}

/// Forget the own node of `data_dir` (it was stopped).
pub(crate) fn remove_pid_file(data_dir: &std::path::Path) {
    let _ = std::fs::remove_file(data_dir.join(PID_FILE));
}

/// The pid of the app's own node of `data_dir`, when its pid file names a
/// live process with the recorded start time. A file that names a process
/// that is gone, a reused pid (another start time) or that cannot be read is
/// stale and names nothing. Reading never touches the file: a status read
/// must not change a data directory, so a stale record is replaced by the
/// next start and removed by the next stop or quit of that network's node.
pub(crate) fn own_node_pid(data_dir: &std::path::Path) -> Option<u32> {
    let text = std::fs::read_to_string(data_dir.join(PID_FILE)).ok()?;
    let mut fields = text.split_whitespace();
    let record = (|| {
        let pid: u32 = fields.next()?.parse().ok()?;
        let start: u64 = fields.next()?.parse().ok()?;
        Some((pid, start))
    })();
    match record {
        Some((pid, start)) if process_start_time(pid) == Some(start) => Some(pid),
        _ => None,
    }
}

/// Ask process `pid` to exit (SIGTERM, so hsd closes its chain cleanly).
/// Called only for a pid `own_node_pid` vouched for.
#[cfg(unix)]
#[cfg_attr(coverage_nightly, coverage(off))]
pub(crate) fn terminate(pid: u32) {
    unsafe {
        libc::kill(pid as libc::pid_t, libc::SIGTERM);
    }
}

/// Windows has no SIGTERM for a process without a window: the node is ended,
/// as this session's own child is on every system (`Child::kill`). hsd's
/// databases are written to survive that.
#[cfg(windows)]
#[cfg_attr(coverage_nightly, coverage(off))]
pub(crate) fn terminate(pid: u32) {
    kill_hard(pid);
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn terminate(_pid: u32) {}

/// Network-scoped data dir. hsd isolates non-mainnet chains *inside* a single
/// prefix (`<prefix>/regtest`, `<prefix>/testnet`), while mainnet writes
/// `blocks/chain/tree` at the prefix root — so one shared prefix lets a mainnet
/// chain at the root sit beside a regtest subdir, the exact overlap that let a
/// mainnet chain end up driving a regtest wallet.
///
/// The fix gives each network its own data-dir *root*: mainnet keeps the base
/// unchanged (so existing mainnet data is never moved), and every other network
/// gets `<base>/<network>`. That is the directory the log, RPC, and migration
/// treat as the chain root. Note this is the *data dir*, not the hsd
/// `--prefix`: `start_hsd` passes hsd the un-scoped base as `--prefix` and lets
/// `--network` create exactly this `<base>/<network>` subdir — so hsd's chain
/// root coincides with this data dir instead of nesting a second time.
pub(crate) fn resolve_data_dir_for_network(
    state: &AppState,
    network: Network,
) -> Result<String, AppError> {
    let base = resolve_configured_base(state)?;
    Ok(network_scoped_data_dir(&base, network))
}

/// Pure path rule: mainnet → `base` unchanged; any other network → its own
/// top-level root `base/<network>`. Kept pure (no IO, no state) so the layout
/// is unit-testable without a filesystem.
pub(crate) fn network_scoped_data_dir(base: &str, network: Network) -> String {
    match network {
        Network::Main => base.to_string(),
        other => std::path::Path::new(base)
            .join(other.as_str())
            .to_string_lossy()
            .into_owned(),
    }
}

/// The configured, un-scoped base prefix (`hsd_prefix` setting, else `~/.hsd`).
/// Split out from [`resolve_data_dir_for_network`] so the migration can reason
/// about the base independent of the network scoping.
pub(crate) fn resolve_configured_base(state: &AppState) -> Result<String, AppError> {
    let db = state.db.lock().map_err(|e| AppError::Lock(e.to_string()))?;
    Ok(configured_base(&db::queries::get_settings(&db)?))
}

/// [`resolve_configured_base`] from a settings map.
pub(crate) fn configured_base(settings: &std::collections::HashMap<String, String>) -> String {
    let configured = settings.get("hsd_prefix").map_or("", |p| p.trim());
    if !configured.is_empty() {
        return configured.to_string();
    }
    default_base(
        std::env::var("HOME").ok(),
        std::env::var("USERPROFILE").ok(),
    )
}

/// hsd's default data directory, `.hsd` in the user's home: `home` (the `HOME`
/// variable) where it is set, else `user_profile` (`USERPROFILE`, which is
/// what Windows sets). With `HOME` alone the directory was `./.hsd` on
/// Windows: wherever the app happened to be started from.
pub(crate) fn default_base(home: Option<String>, user_profile: Option<String>) -> String {
    let set = |v: Option<String>| v.filter(|s| !s.trim().is_empty());
    let home = set(home)
        .or_else(|| set(user_profile))
        .unwrap_or_else(|| ".".to_string());
    std::path::Path::new(&home)
        .join(".hsd")
        .to_string_lossy()
        .into_owned()
}

/// Whether Namehold can start and manage a node on this system. It has to
/// tell its own node from whatever else holds the port, and does so by the
/// process's start time ([`process_start_time`]), which it can read on macOS,
/// Linux and Windows. Elsewhere it starts no node of its own: the connection
/// screens say so instead of offering one.
pub(crate) fn own_node_supported() -> bool {
    process_start_time(std::process::id()).is_some()
}

/// The pid of `network`'s own node an earlier session left, if any (R6).
pub(crate) fn own_node_pid_of(state: &AppState, network: Network) -> Option<u32> {
    // A data dir that cannot be resolved (the settings cannot be read) holds
    // no record we could read: no own node is known there.
    let data_dir = resolve_data_dir_for_network(state, network).ok()?;
    own_node_pid(std::path::Path::new(&data_dir))
}

/// Free space a first mainnet full-node start asks for: the data measured on
/// 2026-12-04 at height 358,650 (tree 56 + chain with indexes 38 + blocks
/// 31 GB = 125 GB), plus a fifth to grow.
pub(crate) const MAINNET_NODE_DISK_BYTES: u64 = 150 * 1_000_000_000;

/// Bytes free to an unprivileged user on the disk holding `path`, read on
/// its nearest existing ancestor (a first start's data dir may not exist
/// yet). `None` when no ancestor can be read.
#[cfg(unix)]
pub(crate) fn free_bytes(path: &std::path::Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let existing = path.ancestors().find(|p| p.exists())?;
    let c_path = std::ffi::CString::new(existing.as_os_str().as_bytes()).ok()?;
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: a valid NUL-terminated path and a zeroed out-struct.
    if unsafe { libc::statvfs(c_path.as_ptr(), &mut st) } != 0 {
        return None;
    }
    #[allow(clippy::unnecessary_cast)] // the field widths differ by platform
    Some(st.f_bavail as u64 * st.f_frsize as u64)
}

/// shortcut: no free-space read on Windows, so the check never blocks there;
/// add `GetDiskFreeSpaceExW` if Windows users hit full disks.
#[cfg(not(unix))]
pub(crate) fn free_bytes(_path: &std::path::Path) -> Option<u64> {
    None
}

/// Whether `data_dir` holds chain data: a chain, or the backup a re-sync
/// moved one into (`_noindex-backup-*`). Only a dir with neither is a first
/// start.
pub(crate) fn has_chain_data(data_dir: &std::path::Path) -> bool {
    data_dir.join("chain").exists()
        || std::fs::read_dir(data_dir).is_ok_and(|entries| {
            entries.filter_map(Result::ok).any(|e| {
                e.file_name()
                    .to_str()
                    .is_some_and(|n| n.starts_with("_noindex-backup-"))
            })
        })
}

/// Whether a start must be refused for want of disk: only a first start
/// (no chain yet) on a disk known to hold less than `need`.
pub(crate) fn disk_too_small(free: Option<u64>, need: u64, chain_exists: bool) -> bool {
    !chain_exists && free.is_some_and(|f| f < need)
}

/// How long an own node may go without answering its RPC and still count as
/// starting. hsd answers within a minute or two of its start, its chain
/// opening included; a node silent much longer is not starting but stuck
/// (a node whose data disk went away kept its process and port for days).
pub(crate) const NODE_START_GRACE: std::time::Duration = std::time::Duration::from_secs(10 * 60);

/// How long ago `network`'s own node was started: the age of its pid file,
/// which is written at every spawn. `None` when there is no record or its
/// time cannot be read.
pub(crate) fn own_node_age(state: &AppState, network: Network) -> Option<std::time::Duration> {
    let data_dir = resolve_data_dir_for_network(state, network).ok()?;
    let written = std::fs::metadata(std::path::Path::new(&data_dir).join(PID_FILE))
        .ok()?
        .modified()
        .ok()?;
    std::time::SystemTime::now().duration_since(written).ok()
}

/// When this app last heard each own node answer its RPC, keyed by the node's
/// data dir and pid: a restarted node is another process, so it starts with no
/// answer heard. Kept in memory only: after an app restart a node's silence
/// counts from its start again.
static LAST_ANSWER: std::sync::Mutex<
    Option<std::collections::HashMap<(std::path::PathBuf, u32), std::time::SystemTime>>,
> = std::sync::Mutex::new(None);

/// Record that the node with `pid` over `data_dir` answered at `at`.
pub(crate) fn note_answer(data_dir: &std::path::Path, pid: u32, at: std::time::SystemTime) {
    let mut guard = match LAST_ANSWER.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    guard
        .get_or_insert_with(Default::default)
        .insert((data_dir.to_path_buf(), pid), at);
}

/// When the node with `pid` over `data_dir` last answered, if this app heard it.
fn last_answer(data_dir: &std::path::Path, pid: u32) -> Option<std::time::SystemTime> {
    let guard = match LAST_ANSWER.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    guard.as_ref()?.get(&(data_dir.to_path_buf(), pid)).copied()
}

/// The pid of `network`'s own node, whichever kind it is.
pub(crate) fn own_node_process_id(state: &AppState, network: Network) -> Option<u32> {
    match own_node(state, network)? {
        OwnNode::Left(pid) => Some(pid),
        OwnNode::Child => {
            let children = match state.hsd_children.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            children.get(&network).map(std::process::Child::id)
        }
    }
}

/// Record that `network`'s own node answered just now. No own node: nothing
/// to record.
pub(crate) fn note_own_node_answered(state: &AppState, network: Network) {
    let Some(pid) = own_node_process_id(state, network) else {
        return;
    };
    let Ok(data_dir) = resolve_data_dir_for_network(state, network) else {
        return;
    };
    note_answer(
        std::path::Path::new(&data_dir),
        pid,
        std::time::SystemTime::now(),
    );
}

/// How long `network`'s own node has been silent: since its last answer this
/// app heard, else since its start. `None` when there is no own node or its
/// start cannot be read.
pub(crate) fn own_node_silence(state: &AppState, network: Network) -> Option<std::time::Duration> {
    Some(own_node_silence_and_answered(state, network)?.0)
}

/// [`own_node_silence`], and whether this app heard the node answer at all.
pub(crate) fn own_node_silence_and_answered(
    state: &AppState,
    network: Network,
) -> Option<(std::time::Duration, bool)> {
    let age = own_node_age(state, network)?;
    let heard = own_node_process_id(state, network).and_then(|pid| {
        let data_dir = resolve_data_dir_for_network(state, network).ok()?;
        last_answer(std::path::Path::new(&data_dir), pid)
    });
    Some(match heard {
        // A clock that went back makes the answer "now": silent for nothing.
        Some(at) => (
            age.min(
                std::time::SystemTime::now()
                    .duration_since(at)
                    .unwrap_or_default(),
            ),
            true,
        ),
        None => (age, false),
    })
}

/// Whether `network`'s own node, if its RPC is silent, may still come back on
/// its own: within its start, or within the same grace of its last answer. No
/// record of its start (it cannot be judged) counts as not stuck.
pub(crate) fn own_node_may_still_be_starting(state: &AppState, network: Network) -> bool {
    own_node_silence(state, network).is_none_or(|silence| silence <= NODE_START_GRACE)
}

/// Send SIGKILL to process `pid`: for an own node that neither answers nor
/// exits on SIGTERM. Called only for a pid `own_node_pid` vouched for.
#[cfg(unix)]
#[cfg_attr(coverage_nightly, coverage(off))]
pub(crate) fn kill_hard(pid: u32) {
    unsafe {
        libc::kill(pid as libc::pid_t, libc::SIGKILL);
    }
}

/// End process `pid` (`TerminateProcess`). Called only for a pid
/// `own_node_pid` vouched for.
#[cfg(windows)]
#[cfg_attr(coverage_nightly, coverage(off))]
pub(crate) fn kill_hard(pid: u32) {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};
    // SAFETY: the handle is checked, used for this call only and closed.
    unsafe {
        let handle = OpenProcess(PROCESS_TERMINATE, 0, pid);
        if handle != 0 {
            TerminateProcess(handle, 1);
            CloseHandle(handle);
        }
    }
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn kill_hard(_pid: u32) {}

/// Why Stop refuses a node it did not start (spec 2026-10-24 R7).
pub(crate) const OUTSIDE_NODE_NOT_STOPPED: &str =
    "This node was not started by Namehold, so Namehold does not stop it.";

/// Which own node a network has (spec 2026-10-24 R6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OwnNode {
    /// A live child of this session.
    Child,
    /// A node an earlier session started and left, named by its pid file.
    Left(u32),
}

/// How many times in [`EXIT_RESTART_WINDOW`] the watchdog starts again an
/// own node that exited on its own, before leaving it to the user.
pub(crate) const EXIT_RESTARTS_MAX: usize = 3;
pub(crate) const EXIT_RESTART_WINDOW: std::time::Duration = std::time::Duration::from_secs(30 * 60);

/// Per network: whether this session's own node exited on its own since the
/// watchdog last looked, and when the watchdog started one again. In memory
/// only, like [`LAST_ANSWER`]: a stop removes the child before it exits, so
/// only an exit nobody asked for is recorded.
#[derive(Default)]
struct Exits {
    pending: bool,
    restarts: Vec<std::time::Instant>,
}

static EXITS: std::sync::Mutex<Option<std::collections::HashMap<Network, Exits>>> =
    std::sync::Mutex::new(None);

fn with_exits<T>(network: Network, f: impl FnOnce(&mut Exits) -> T) -> T {
    let mut guard = match EXITS.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    f(guard
        .get_or_insert_with(Default::default)
        .entry(network)
        .or_default())
}

/// Whether an exit is to be followed by a start: one is pending and fewer
/// than [`EXIT_RESTARTS_MAX`] restarts happened in the last
/// [`EXIT_RESTART_WINDOW`].
pub(crate) fn exit_restart_due(
    pending: bool,
    restarts: &[std::time::Instant],
    now: std::time::Instant,
) -> bool {
    pending
        && restarts
            .iter()
            .filter(|t| now.saturating_duration_since(**t) < EXIT_RESTART_WINDOW)
            .count()
            < EXIT_RESTARTS_MAX
}

/// Forget `network`'s pending exit: a node was started or stopped since, so
/// the exit no longer describes the network's node.
pub(crate) fn forget_exit(network: Network) {
    with_exits(network, |e| e.pending = false);
}

/// Why the last start of each network's node was refused, until a start
/// succeeds. A refusal comes before hsd writes its log, and a start the
/// autostart loop or a watchdog made has no button to show its error on.
static START_FAILURE: std::sync::Mutex<Option<std::collections::HashMap<Network, String>>> =
    std::sync::Mutex::new(None);

pub(crate) fn note_start_result(network: Network, failure: Option<String>) {
    let mut guard = match START_FAILURE.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    let map = guard.get_or_insert_with(Default::default);
    match failure {
        Some(msg) => map.insert(network, msg),
        None => map.remove(&network),
    };
}

/// Networks whose node the user stopped, until the next start. The log of a
/// node that ran holds lines hsd writes at the error level while it works
/// (a light wallet's rollback fails its own RPC calls for a minute or two);
/// under a node the user stopped they say nothing about a start.
static STOPPED_BY_USER: std::sync::Mutex<Option<std::collections::HashSet<Network>>> =
    std::sync::Mutex::new(None);

pub(crate) fn note_stopped(network: Network, stopped: bool) {
    let mut guard = match STOPPED_BY_USER.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    let set = guard.get_or_insert_with(Default::default);
    if stopped {
        set.insert(network);
    } else {
        set.remove(&network);
    }
}

pub(crate) fn stopped_by_user(network: Network) -> bool {
    let guard = match STOPPED_BY_USER.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    guard.as_ref().is_some_and(|s| s.contains(&network))
}

pub(crate) fn start_failure(network: Network) -> Option<String> {
    let guard = match START_FAILURE.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    guard.as_ref()?.get(&network).cloned()
}

/// Take `network`'s pending exit: `Some(true)` when a start is due (and is
/// counted now), `Some(false)` when one exited but the limit is reached,
/// `None` when none exited.
pub(crate) fn take_exit_restart(network: Network) -> Option<bool> {
    with_exits(network, |e| {
        if !e.pending {
            return None;
        }
        e.pending = false;
        let now = std::time::Instant::now();
        let due = exit_restart_due(true, &e.restarts, now);
        if due {
            e.restarts
                .retain(|t| now.saturating_duration_since(*t) < EXIT_RESTART_WINDOW);
            e.restarts.push(now);
        }
        Some(due)
    })
}

/// The one rule for "`network`'s own node", read by start, status, the tray,
/// stop and quit alike: a live child of this session (a child that has
/// exited is reaped and does not count), else the node a pid file names.
pub(crate) fn own_node(state: &AppState, network: Network) -> Option<OwnNode> {
    {
        let mut children = match state.hsd_children.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        if let Some(child) = children.get_mut(&network) {
            match child.try_wait() {
                Ok(None) => return Some(OwnNode::Child),
                // Still in the map, so nobody stopped it: it exited on its own.
                Ok(Some(_)) => with_exits(network, |e| e.pending = true),
                Err(_) => {}
            }
            children.remove(&network);
        }
    }
    own_node_pid_of(state, network).map(OwnNode::Left)
}

/// What [`stop_own_node`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stopped {
    /// The network has no own node: nothing was touched (R7).
    NoOwnNode,
    /// This session's child was killed and its record removed.
    Child,
    /// The node an earlier session left was sent SIGTERM. Its record stays
    /// while it runs, so it is still own; once it exits the record names
    /// nothing, and the next start replaces it.
    Signalled,
}

/// Stop `network`'s own node, per [`own_node`]: kill this session's child, or
/// SIGTERM the node an earlier session left. Never waits, so a stop or a quit
/// is never held up by a node; a caller that must know the node is gone
/// (re-sync) waits with [`until_no_own_node`].
pub(crate) fn stop_own_node(state: &AppState, network: Network) -> Stopped {
    let found = own_node(state, network);
    // A stop is the user's (or the app's) word on this network's node.
    forget_exit(network);
    match found {
        None => Stopped::NoOwnNode,
        Some(OwnNode::Child) => {
            let child = match state.hsd_children.lock() {
                Ok(mut g) => g.remove(&network),
                Err(poisoned) => poisoned.into_inner().remove(&network),
            };
            if let Some(mut child) = child {
                let _ = child.kill();
                let _ = child.wait();
            }
            // Best-effort: with no data dir to resolve there is no record.
            if let Ok(dir) = resolve_data_dir_for_network(state, network) {
                remove_pid_file(std::path::Path::new(&dir));
            }
            Stopped::Child
        }
        Some(OwnNode::Left(pid)) => {
            terminate(pid);
            Stopped::Signalled
        }
    }
}

/// How long [`until_no_own_node`] waits for a node to exit after SIGTERM.
/// hsd closes its chain first, which takes seconds; tests use a short wait.
#[cfg(not(test))]
const STOP_WAIT: std::time::Duration = std::time::Duration::from_secs(15);
#[cfg(test)]
const STOP_WAIT: std::time::Duration = std::time::Duration::from_secs(1);

/// Wait (without blocking the runtime) until `network` has no own node, up
/// to [`STOP_WAIT`]; `false` if one still runs then.
pub(crate) async fn until_no_own_node(state: &AppState, network: Network) -> bool {
    let step = std::time::Duration::from_millis(100);
    let mut waited = std::time::Duration::ZERO;
    while own_node(state, network).is_some() {
        if waited >= STOP_WAIT {
            return false;
        }
        tokio::time::sleep(step).await;
        waited += step;
    }
    true
}

/// Keep this process's standard handles from its children. Windows hands a
/// child every inheritable handle of its parent, and a parent whose output is
/// redirected to a file holds it as an inheritable handle: the node the app
/// starts then kept that file open for as long as it ran (seen 2026-12-10,
/// two days). A child gets its own standard handles from `Stdio` anyway.
/// Elsewhere children get only what they are given.
#[cfg(windows)]
pub(crate) fn keep_std_handles_from_children() {
    use windows_sys::Win32::Foundation::{SetHandleInformation, HANDLE_FLAG_INHERIT};
    use windows_sys::Win32::System::Console::{
        GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    };
    for which in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: reads and flags this process's own standard handles; a
        // missing (0) or invalid (-1) one is left alone.
        unsafe {
            let h = GetStdHandle(which);
            if h != 0 && h != -1 {
                SetHandleInformation(h, HANDLE_FLAG_INHERIT, 0);
            }
        }
    }
}

#[cfg(not(windows))]
pub(crate) fn keep_std_handles_from_children() {}

#[cfg(test)]
mod proc_stat_tests {
    use super::start_time_from_proc_stat;

    /// A `/proc/<pid>/stat` line with `state` and starttime 4242; the name
    /// holds a space and a `)` to pin parsing from the last `)`.
    fn stat_line(state: &str) -> String {
        let mut fields = vec!["0"; 19];
        fields[18] = "4242";
        format!("123 (hs d) x) {state} {}", fields.join(" "))
    }

    #[test]
    fn a_running_process_has_its_start_time() {
        assert_eq!(start_time_from_proc_stat(&stat_line("S")), Some(4242));
    }

    #[test]
    fn a_zombie_has_no_start_time() {
        assert_eq!(start_time_from_proc_stat(&stat_line("Z")), None);
    }
}
