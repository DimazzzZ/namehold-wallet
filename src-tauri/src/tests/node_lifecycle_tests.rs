//! Process-lifecycle **integration** tests for `start_hsd` / `stop_hsd` /
//! `resync_hsd_chain` — the paths the unit-test suite deliberately leaves
//! uncovered because they spawn a real OS process, wait on it, kill it, and
//! move chain files on disk.
//!
//! The seam: `node.rs` resolves the hsd binary from the `hsd_path` setting
//! (`configured_hsd_path` → `hsd_binary_to_run`, which accepts an absolute
//! path to an executable file) and the data dir from `hsd_prefix`. We point `hsd_path` at a **fake hsd** shell script we
//! generate into a tempdir and `hsd_prefix` at that same tempdir. The fake
//! answers `--version` (so the minimum-version gate passes) and, when spawned
//! as the node, behaves per a baked-in mode:
//!   - `stay-alive`: sleeps, so the child stays running (exercises the spawn →
//!     wait-loop → RPC-probe path; RPC is mocked with mockito).
//!   - `die-lock`: prints a data-dir-LOCK line to stdout and exits non-zero
//!     (hsd's stdout/stderr are redirected to `namehold-hsd.log` by `start_hsd`,
//!     so this drives the "already running on this data dir" branch).
//!   - `die-error`: prints a generic error and exits non-zero (the
//!     "hsd exited on startup" branch + log-tail surfacing).
//!
//! These tests are `#[cfg(unix)]`: the fake binary is a `/bin/sh` script and we
//! rely on POSIX kill/wait semantics. The production code they exercise is the
//! same on macOS and Linux CI.
#![cfg(unix)]

use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use serial_test::serial;
use tauri::test::{mock_builder, mock_context, noop_assets};
use tauri::Manager;

use crate::commands::node::{resync_hsd_chain, start_hsd, stop_hsd};
use crate::db;
use crate::noncustodial::network::Network;
use crate::AppState;

/// Behavior of the fake hsd when spawned as the node (not `--version`).
enum FakeMode {
    /// Sleep so the child stays alive; the node "runs".
    StayAlive,
    /// Print a data-dir LOCK line and exit non-zero.
    DieLock,
    /// Print a generic error line and exit non-zero.
    DieError,
    /// Print hsd's real data-dir lock error, then exit non-zero a moment
    /// later, so another writer of the log has time to append behind it.
    DieLockSlowly,
}

/// A tempdir that cleans itself up on drop. Holds the fake binary + data dir.
struct Harness {
    dir: PathBuf,
    binary: PathBuf,
}

impl Drop for Harness {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Harness {
    /// Create a unique tempdir and write a fake-hsd `/bin/sh` script into it
    /// with the given spawn behavior. `version` controls the `--version` reply
    /// (so we can also exercise the too-old-version gate).
    fn new(mode: FakeMode, version: &str) -> Self {
        // Uniqueness must not depend on clock resolution: two threads entering
        // this function within the same coarse `SystemTime` tick would otherwise
        // compute the SAME dir, and the last writer's script/drop would clobber
        // the other test's binary — silently swapping version + spawn behavior.
        // A process-global atomic counter guarantees a distinct dir per harness.
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let unique = format!("namehold-fakehsd-{}-{seq}", std::process::id());
        let dir = std::env::temp_dir().join(unique);
        std::fs::create_dir_all(&dir).unwrap();
        // A mainnet node that has synced before: these tests are about the
        // process, and a first start is refused on a disk with less room than
        // a mainnet chain needs, which the machine running them may have.
        std::fs::create_dir_all(dir.join("chain")).unwrap();

        let spawn_body = match mode {
            // Sleep long enough that the test finishes and kills us; if the test
            // forgets to kill, the tempdir drop + process exit still bound it.
            FakeMode::StayAlive => "sleep 60\n",
            FakeMode::DieLock => {
                "echo 'Error: could not obtain lock: Resource temporarily unavailable (LOCK)'\nexit 1\n"
            }
            FakeMode::DieError => "echo 'Error: something went wrong during startup'\nexit 1\n",
            FakeMode::DieLockSlowly => {
                "echo 'Error: IO error: lock blocks/index/LOCK: Resource temporarily unavailable'\n\
                 sleep 0.4\nexit 1\n"
            }
        };

        let script = format!(
            "#!/bin/sh\n\
             # Fake hsd for integration tests.\n\
             if [ \"$1\" = \"--version\" ]; then\n\
             \techo '{version}'\n\
             \texit 0\n\
             fi\n\
             # Record the HSD_* environment of a node spawn (where the api-key\n\
             # goes), BEFORE the argv: a test that has seen the argv reads a\n\
             # finished env record.\n\
             env | grep '^HSD_' > \"$(dirname \"$0\")/fake-hsd-env.log\"\n\
             umask > \"$(dirname \"$0\")/fake-hsd-umask.log\"\n\
             # Record the full argv of a node spawn so tests can assert which\n\
             # network flag (--regtest/--testnet/...) and --prefix hsd was told\n\
             # to use. Written next to the binary; one line, space-joined.\n\
             echo \"$@\" > \"$(dirname \"$0\")/fake-hsd-argv.log\"\n\
             {spawn_body}",
        );

        let binary = dir.join("fake-hsd");
        {
            let mut f = std::fs::File::create(&binary).unwrap();
            f.write_all(script.as_bytes()).unwrap();
        }
        let mut perms = std::fs::metadata(&binary).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&binary, perms).unwrap();

        Harness { dir, binary }
    }

    fn data_dir(&self) -> &Path {
        &self.dir
    }

    /// Read back the argv the fake hsd recorded on its last node spawn.
    /// Returns `None` if the fake was only asked for `--version` (no spawn),
    /// or if the script hasn't been invoked as a node yet.
    fn recorded_argv(&self) -> Option<String> {
        // An EMPTY read is not a recording. The fake hsd records with
        // `echo "$@" > log`, and the shell creates and truncates that file
        // before `echo` writes a byte into it — so between the two syscalls
        // the file exists and is empty. Returning `Some("")` there ended the
        // caller's poll loop on the first tick and left it asserting against
        // an empty argv, which is the flake this helper caused: about one run
        // in twenty, with a message claiming hsd was never told its network.
        let s = std::fs::read_to_string(self.dir.join("fake-hsd-argv.log")).ok()?;
        if s.trim().is_empty() {
            return None;
        }
        Some(s)
    }

    /// Wait for the argv of the node spawn (see [`Self::recorded_argv`]).
    fn wait_for_argv(&self) -> String {
        for _ in 0..100 {
            if let Some(s) = self.recorded_argv() {
                return s;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        panic!("fake hsd should have recorded its argv");
    }

    /// The umask the fake hsd ran with on its last node spawn. Written before
    /// the argv, like [`Self::recorded_hsd_env`].
    fn recorded_umask(&self) -> u32 {
        let s = std::fs::read_to_string(self.dir.join("fake-hsd-umask.log")).unwrap();
        u32::from_str_radix(s.trim(), 8).unwrap()
    }

    /// The `HSD_*` variables the fake hsd saw on its last node spawn, as
    /// `NAME=value` pairs. The fake writes them before its argv, so read this
    /// once [`Self::wait_for_argv`] returned: an empty record then means the
    /// node got no such variable.
    fn recorded_hsd_env(&self) -> std::collections::HashMap<String, String> {
        std::fs::read_to_string(self.dir.join("fake-hsd-env.log"))
            .unwrap_or_default()
            .lines()
            .filter_map(|l| l.split_once('='))
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }
}

/// In-memory DB wired to the harness: `hsd_path` → fake binary, `hsd_prefix` →
/// data dir, `node_rpc_url` → the given URL (mockito or an unroutable address).
fn conn_for(h: &Harness, node_rpc_url: &str) -> rusqlite::Connection {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
    db::migrations::run(&conn).unwrap();
    db::queries::set_setting(&conn, "hsd_path", h.binary.to_str().unwrap()).unwrap();
    db::queries::set_setting(&conn, "hsd_prefix", h.data_dir().to_str().unwrap()).unwrap();
    db::queries::set_setting(&conn, "node_rpc_url", node_rpc_url).unwrap();
    // `start_hsd` needs an active profile to know which network to launch: it
    // refuses rather than guessing mainnet, since guessing would begin a full
    // mainnet chain sync in the user's data dir. Seed a mainnet one so these
    // process-lifecycle tests exercise the spawn paths, not that guard. Tests
    // that care about another network insert their own and re-point
    // `set_active_profile`.
    db::queries::insert_wallet_profile(
        &conn,
        "lifecycle-default",
        "Lifecycle",
        "watch_only_xpub",
        "mainnet",
        "xpub_placeholder",
        0,
        true,
    )
    .unwrap();
    db::queries::set_active_profile(&conn, "lifecycle-default").unwrap();
    conn
}

fn app_with(conn: rusqlite::Connection) -> tauri::App<tauri::test::MockRuntime> {
    mock_builder()
        .manage(AppState {
            db: std::sync::Mutex::new(conn),
            signer: std::sync::Mutex::new(None),
            secure_prompts: std::sync::Mutex::new(std::collections::HashMap::new()),
            hsd_children: std::sync::Mutex::new(std::collections::HashMap::new()),
            hsd_starting: std::sync::Mutex::new(std::collections::HashSet::new()),
            node_rpc_alive: std::sync::atomic::AtomicBool::new(false),
            sync_status: std::sync::Arc::new(tokio::sync::Mutex::new(
                crate::commands::sync::SyncStatus::default(),
            )),
        })
        .build(mock_context(noop_assets()))
        .expect("mock app")
}

/// An unroutable RPC URL so `probe_node` fails fast and deterministically
/// (port 1 is never listening).
const NO_RPC: &str = "http://127.0.0.1:1";

/// Set up a mockito server whose RPC **fails the first probe, then succeeds**.
///
/// `start_hsd` probes RPC once up front to adopt an already-running node; if
/// that first probe answered we'd never spawn our fake binary (the adoption
/// path returns early). So the first `getblockchaininfo` hit returns HTTP 503
/// (→ `probe_node` yields `None` → we fall through to spawn), and every
/// subsequent hit — the wait-loop probes after the child is up — returns a
/// healthy blockchain-info with the given height.
///
/// Returns the guards (kept alive for the test's duration) and the URL.
async fn spawn_then_up_server(height: i64) -> (mockito::ServerGuard, mockito::Mock, mockito::Mock) {
    spawn_then_up_server_after(1, height).await
}

/// As [`spawn_then_up_server`], with `fails` failed probes before it answers.
async fn spawn_then_up_server_after(
    fails: usize,
    height: i64,
) -> (mockito::ServerGuard, mockito::Mock, mockito::Mock) {
    let mut server = mockito::Server::new_async().await;
    let fail_once = server
        .mock("POST", "/")
        .match_body(mockito::Matcher::Regex("getblockchaininfo".into()))
        .with_status(503)
        .expect(fails)
        .create_async()
        .await;
    let then_up = server
        .mock("POST", "/")
        .match_body(mockito::Matcher::Regex("getblockchaininfo".into()))
        .with_body(format!(
            r#"{{"result":{{"blocks":{height},"headers":{height},"verificationprogress":1.0}},"error":null,"id":1}}"#,
        ))
        .expect_at_least(1)
        .create_async()
        .await;
    (server, fail_once, then_up)
}

// ===========================================================================
// start_hsd: spawn succeeds, RPC comes up → connected, child alive.
// ===========================================================================
#[tokio::test]
#[serial(hsd_home)]
async fn start_hsd_spawns_binary_and_reports_connected_when_rpc_answers() {
    // Fail the adoption probe so we actually spawn, then answer the loop probe.
    let (server, _fail, _up) = spawn_then_up_server(42).await;
    let h = Harness::new(FakeMode::StayAlive, "8.5.0");
    let app = app_with(conn_for(&h, &server.url()));
    let state = app.state::<AppState>();

    let v = start_hsd(app.state()).await.expect("start_hsd ok");

    assert_eq!(v["connected"], serde_json::json!(true));
    assert_eq!(v["process_alive"], serde_json::json!(true));
    assert_eq!(v["height"], serde_json::json!(42));
    // A child WAS spawned this time (unlike the pure-adoption path).
    assert!(!state.hsd_children.lock().unwrap().is_empty());
    assert!(state
        .node_rpc_alive
        .load(std::sync::atomic::Ordering::Relaxed));
    // An audit-log row was written for the spawn.
    {
        let db = state.db.lock().unwrap();
        let n: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM audit_log WHERE action = 'start_hsd'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 1);
    }

    // Clean up the spawned child so it doesn't linger.
    stop_hsd(app.state()).await.expect("stop ok");
}

// ===========================================================================
// start_hsd: a regtest active profile MUST spawn hsd with `--network=regtest`
// (not the silent-mainnet bare `--regtest`). This is the tight red-capable loop
// for the "network selection" bug: if a future refactor drops the network flag,
// or resolves the wrong profile, this assertion fails. We also assert `--prefix`
// is the *un-scoped base* (the `hsd_prefix` setting) — hsd itself appends the
// `regtest` subdir from `--network`, so passing the already-scoped
// `<base>/regtest` here would double-nest to `<base>/regtest/regtest`.
// ===========================================================================
#[tokio::test]
#[serial(hsd_home)]
async fn start_hsd_passes_regtest_flag_and_scoped_prefix_for_regtest_profile() {
    let (server, _fail, _up) = spawn_then_up_server(1).await;
    let h = Harness::new(FakeMode::StayAlive, "8.5.0");
    let conn = conn_for(&h, &server.url());
    // Swap the seeded mainnet profile out for a regtest one.
    db::queries::insert_wallet_profile(
        &conn,
        "p-regtest",
        "Regtest",
        "watch_only_xpub",
        "regtest",
        "xpub_placeholder",
        0,
        true,
    )
    .unwrap();
    db::queries::set_active_profile(&conn, "p-regtest").unwrap();

    let app = app_with(conn);
    let state = app.state::<AppState>();
    // The un-scoped base we configured as `hsd_prefix`; hsd must receive exactly
    // this as `--prefix`, then scope itself via `--network`.
    let base_prefix = h.data_dir().to_str().unwrap().to_string();

    let v = start_hsd(app.state()).await.expect("start_hsd ok");
    assert_eq!(v["network"], serde_json::json!("regtest"));
    assert!(!state.hsd_children.lock().unwrap().is_empty());

    // The child had a moment to run its `echo` before it started sleeping;
    // the RPC probe loop in start_hsd waits until mockito answers, which is
    // more than enough time for our one-line echo. Poll briefly just in case.
    let mut argv: Option<String> = None;
    for _ in 0..50 {
        if let Some(s) = h.recorded_argv() {
            argv = Some(s);
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let argv = argv.expect("fake hsd should have recorded its argv");

    // The two must-have facts for a regtest launch:
    // hsd 8.x only honors the `--network=<name>` form; a bare `--regtest`
    // is ignored and silently falls back to mainnet (the contamination bug).
    assert!(
        argv.contains("--network=regtest"),
        "hsd was NOT told to run on regtest via --network=; argv was: {argv}"
    );
    // The bare positional form must NOT be used — it's the silent-mainnet trap.
    assert!(
        !argv.contains("--regtest"),
        "hsd was spawned with the bare --regtest flag (silent mainnet fallback); argv was: {argv}"
    );
    assert!(
        argv.contains("--prefix="),
        "hsd was spawned without --prefix; argv was: {argv}"
    );
    // The prefix must be the un-scoped *base*, not a hand-scoped
    // `<base>/regtest`: hsd appends the `regtest` subdir itself from
    // `--network=regtest`. Passing `<base>/regtest` here would double-nest the
    // chain to `<base>/regtest/regtest`. Assert the exact base is present and
    // that no `<base>/regtest` prefix token leaked in.
    assert!(
        argv.contains(&format!("--prefix={base_prefix}")),
        "hsd --prefix was not the un-scoped base ({base_prefix}); argv was: {argv}"
    );
    let scoped = std::path::Path::new(&base_prefix).join("regtest");
    assert!(
        !argv.contains(&format!("--prefix={}", scoped.to_str().unwrap())),
        "hsd --prefix was hand-scoped to <base>/regtest (double-nest risk); argv was: {argv}"
    );
    // No cross-network flags leaked in.
    assert!(
        !argv.contains("--network=testnet"),
        "unexpected testnet: {argv}"
    );
    assert!(
        !argv.contains("--network=simnet"),
        "unexpected simnet: {argv}"
    );
    assert!(
        !argv.contains("--network=main"),
        "unexpected mainnet: {argv}"
    );

    stop_hsd(app.state()).await.expect("stop ok");
}

// ===========================================================================
// start_hsd: SPV mode + a testnet profile drive the `--spv` arg branch and the
// `Network::Testnet` match arm (the default full-index/mainnet path is covered
// by the test above). We can't observe the child's argv directly, but running
// these settings through the spawn path executes those otherwise-uncovered
// branches; success (connected) confirms the spawn still works.
// ===========================================================================
#[tokio::test]
#[serial(hsd_home)]
async fn start_hsd_spawns_in_spv_mode_on_testnet() {
    let (server, _fail, _up) = spawn_then_up_server(7).await;
    let h = Harness::new(FakeMode::StayAlive, "8.5.0");
    let conn = conn_for(&h, &server.url());
    // SPV node mode → the `--spv` branch instead of --index-address/--index-tx.
    db::queries::set_setting(&conn, "node_mode", "spv").unwrap();
    // A testnet active profile → the Network::Testnet arm.
    db::queries::insert_wallet_profile(
        &conn,
        "p1",
        "test",
        "watch_only_xpub",
        "testnet",
        "xpub_placeholder",
        0,
        true,
    )
    .unwrap();
    db::queries::set_active_profile(&conn, "p1").unwrap();

    let app = app_with(conn);
    let state = app.state::<AppState>();

    let v = start_hsd(app.state()).await.expect("start_hsd ok");
    assert_eq!(v["connected"], serde_json::json!(true));
    assert_eq!(v["network"], serde_json::json!("testnet"));
    assert!(!state.hsd_children.lock().unwrap().is_empty());

    stop_hsd(app.state()).await.expect("stop ok");
}

// ===========================================================================
// start_hsd: an *unparseable* `--version` output takes the `None` arm of the
// version gate — it warns and proceeds to spawn rather than blocking.
// ===========================================================================
#[tokio::test]
#[serial(hsd_home)]
async fn start_hsd_proceeds_when_version_unparseable() {
    let (server, _fail, _up) = spawn_then_up_server(3).await;
    // A version string with no numeric semver prefix → parse_hsd_version None.
    let h = Harness::new(FakeMode::StayAlive, "hsd-nightly-unknown");
    let app = app_with(conn_for(&h, &server.url()));
    let state = app.state::<AppState>();

    let v = start_hsd(app.state())
        .await
        .expect("start_hsd ok despite bad version");
    assert_eq!(v["connected"], serde_json::json!(true));
    assert!(!state.hsd_children.lock().unwrap().is_empty());

    stop_hsd(app.state()).await.expect("stop ok");
}

// ===========================================================================
// start_hsd: the spawned child dies immediately with a LOCK message → the
// "already running on this data directory" branch, log tail surfaced.
// ===========================================================================
#[tokio::test]
#[serial(hsd_home)]
async fn start_hsd_surfaces_data_dir_lock_when_child_dies_with_lock() {
    let h = Harness::new(FakeMode::DieLock, "8.5.0");
    // No RPC ever answers → the wait-loop notices the child exited.
    let app = app_with(conn_for(&h, NO_RPC));
    let state = app.state::<AppState>();

    let err = start_hsd(app.state())
        .await
        .expect_err("should fail on LOCK");
    let msg = err.to_string();
    assert!(
        msg.contains("already running on this data directory"),
        "expected data-dir-lock message, got: {msg}"
    );
    // The log tail is included in the error.
    assert!(
        msg.contains("LOCK"),
        "expected log tail with LOCK, got: {msg}"
    );
    // The error names the URL this wallet reaches the node at (the global
    // one here, a custom port): the user sees which port the app is on.
    assert!(
        msg.contains("reach its RPC at http://127.0.0.1:1 "),
        "expected the probed URL in the error, got: {msg}"
    );
    // The dead child was reaped from the handle.
    assert!(state.hsd_children.lock().unwrap().is_empty());
}

// ===========================================================================
// start_hsd: an hsd an earlier session left still holds the data dir and
// still writes into `namehold-hsd.log` (its stdout from that spawn). The new
// child dies on the data-dir lock; the error must say so, not show the old
// node's sync lines as the reason.
// ===========================================================================
#[tokio::test]
#[serial(hsd_home)]
async fn start_hsd_surfaces_data_dir_lock_while_an_old_node_writes_the_log() {
    let h = Harness::new(FakeMode::DieLockSlowly, "8.5.0");
    let log = h.data_dir().join("namehold-hsd.log");
    // The old node: stdout opened without append, like `start_hsd` opens it.
    let mut old_node = std::process::Command::new("/bin/sh")
        .arg("-c")
        .arg("while :; do echo '[debug] (wallet) Adding block: 352850.'; sleep 0.02; done")
        .stdout(std::fs::File::create(&log).unwrap())
        .spawn()
        .unwrap();
    let app = app_with(conn_for(&h, NO_RPC));

    let result = start_hsd(app.state()).await;
    let _ = old_node.kill();
    let _ = old_node.wait();

    let msg = result.expect_err("should fail on LOCK").to_string();
    assert!(
        msg.contains("already running on this data directory"),
        "expected data-dir-lock message, got: {msg}"
    );
    assert!(
        msg.contains("Resource temporarily unavailable"),
        "expected the lock error in the log tail, got: {msg}"
    );
}

// ===========================================================================
// start_hsd: the spawned child dies with a generic error → the
// "hsd exited on startup" branch with the log tail.
// ===========================================================================
#[tokio::test]
#[serial(hsd_home)]
async fn start_hsd_surfaces_generic_exit_when_child_dies() {
    let h = Harness::new(FakeMode::DieError, "8.5.0");
    let app = app_with(conn_for(&h, NO_RPC));
    let state = app.state::<AppState>();

    let err = start_hsd(app.state())
        .await
        .expect_err("should fail on exit");
    let msg = err.to_string();
    assert!(
        msg.contains("hsd exited on startup"),
        "expected startup-exit message, got: {msg}"
    );
    assert!(
        msg.contains("something went wrong"),
        "expected log tail in error, got: {msg}"
    );
    assert!(state.hsd_children.lock().unwrap().is_empty());
}

// ===========================================================================
// start_hsd: a too-old hsd version is refused BEFORE any spawn.
// ===========================================================================
#[tokio::test]
#[serial(hsd_home)]
async fn start_hsd_refuses_too_old_version_before_spawn() {
    // Version 7.x < the 8.0.0 minimum. `die-lock` mode would fail loudly if we
    // ever reached spawn — but we must not.
    let h = Harness::new(FakeMode::DieLock, "7.99.0");
    let app = app_with(conn_for(&h, NO_RPC));
    let state = app.state::<AppState>();

    let err = start_hsd(app.state())
        .await
        .expect_err("should refuse old version");
    let msg = err.to_string();
    assert!(
        msg.contains("older than the minimum supported"),
        "expected version-gate message, got: {msg}"
    );
    // No child spawned: we bailed before the spawn.
    assert!(state.hsd_children.lock().unwrap().is_empty());
}

/// A start refused in the background (the autostart loop, a watchdog) has
/// no button to show its error on: Settings shows it as the node's last
/// error, since the refusal comes before hsd writes any log.
#[tokio::test]
#[serial(hsd_home)]
async fn a_background_start_refusal_is_the_nodes_last_error() {
    let h = Harness::new(FakeMode::DieLock, "7.99.0");
    let app = app_with(conn_for(&h, NO_RPC));

    crate::commands::node::autostart_network_node(app.state(), Network::Main)
        .await
        .expect_err("refused");

    let status = crate::commands::node::node_status(app.state())
        .await
        .expect("status");
    let last = status["last_error"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    assert!(
        last.contains("older than the minimum supported"),
        "{status}"
    );
}

/// An exit recorded earlier must not outlive the node started after it: the
/// user's Stop of that new node is not undone by the watchdog.
#[tokio::test]
#[serial(hsd_home)]
async fn an_old_exit_does_not_undo_a_later_stop() {
    let mocks = spawn_then_up_server_after(1, 9).await;
    let h = Harness::new(FakeMode::StayAlive, "8.5.0");
    let app = app_with(conn_for(&h, &mocks.0.url()));
    let mut died = std::process::Command::new("sh")
        .args(["-c", "exit 1"])
        .spawn()
        .unwrap();
    while died.try_wait().unwrap().is_none() {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    app.state::<AppState>()
        .hsd_children
        .lock()
        .unwrap()
        .insert(Network::Main, died);
    // A status read reaps it: the exit is recorded.
    assert!(
        crate::commands::local_node::own_node(&app.state::<AppState>(), Network::Main).is_none()
    );

    start_hsd(app.state()).await.expect("start");
    stop_hsd(app.state()).await.expect("the user stops it");
    // Nothing answers any more: only the stale exit could start a node now.
    drop(mocks);

    let restarted = crate::commands::node::restart_exited_own_node(app.state())
        .await
        .expect("no error");
    assert!(!restarted);
    assert!(!child_alive(&app, Network::Main));
}

// ===========================================================================
// stop_hsd: kills the child we spawned and clears the handle + alive flag.
// ===========================================================================
#[tokio::test]
#[serial(hsd_home)]
async fn stop_hsd_kills_spawned_child_and_clears_handle() {
    let (server, _fail, _up) = spawn_then_up_server(9).await;
    let h = Harness::new(FakeMode::StayAlive, "8.5.0");
    let app = app_with(conn_for(&h, &server.url()));
    let state = app.state::<AppState>();

    start_hsd(app.state()).await.expect("start ok");
    assert!(!state.hsd_children.lock().unwrap().is_empty());
    state
        .node_rpc_alive
        .store(true, std::sync::atomic::Ordering::Relaxed);

    stop_hsd(app.state()).await.expect("stop ok");

    // The child handle was taken + killed.
    assert!(state.hsd_children.lock().unwrap().is_empty());
    // The alive flag was cleared.
    assert!(!state
        .node_rpc_alive
        .load(std::sync::atomic::Ordering::Relaxed));
    // A stop_hsd audit row was written.
    {
        let db = state.db.lock().unwrap();
        let n: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM audit_log WHERE action = 'stop_hsd'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 1);
    }
}

// ===========================================================================
// resync_hsd_chain: moves existing chain artifacts into a timestamped backup
// dir, then respawns hsd. We seed a mainnet chain layout (blocks/chain/tree)
// and assert they end up under a `_noindex-backup-*` dir.
// ===========================================================================
#[tokio::test]
#[serial(hsd_home)]
async fn resync_hsd_chain_backs_up_chain_data_and_respawns() {
    // No node runs before the re-sync: the first two probes (re-sync's
    // outside-node check, then start_hsd's adoption probe) find none, and
    // the respawned node answers after.
    let (server, _fail, _up) = spawn_then_up_server_after(2, 1).await;
    let h = Harness::new(FakeMode::StayAlive, "8.5.0");
    // Mainnet layout: blocks/, chain/, tree/ directly under the prefix — the
    // harness seeds a mainnet profile, and mainnet is the one network whose
    // data dir is the prefix root rather than a subdirectory of it.
    for sub in ["blocks", "chain", "tree"] {
        let p = h.data_dir().join(sub);
        std::fs::create_dir_all(&p).unwrap();
        std::fs::write(p.join("marker"), b"data").unwrap();
    }

    let app = app_with(conn_for(&h, &server.url()));
    let state = app.state::<AppState>();

    let v = resync_hsd_chain(app.state()).await.expect("resync ok");
    // resync delegates to start_hsd, which reports connected via mocked RPC.
    assert_eq!(v["connected"], serde_json::json!(true));

    // The original chain dirs were moved aside.
    assert!(!h.data_dir().join("blocks").exists());
    assert!(!h.data_dir().join("chain").exists());
    assert!(!h.data_dir().join("tree").exists());

    // A backup dir exists containing the moved artifacts.
    let backup = std::fs::read_dir(h.data_dir())
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .find(|p| {
            p.is_dir()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .map(|n| n.starts_with("_noindex-backup-"))
                    .unwrap_or(false)
        })
        .expect("a _noindex-backup-* dir should exist");
    assert!(backup.join("blocks").join("marker").exists());
    assert!(backup.join("chain").exists());
    assert!(backup.join("tree").exists());

    // An audit row records the resync.
    {
        let db = state.db.lock().unwrap();
        let n: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM audit_log WHERE action = 'resync_hsd_chain'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 1);
    }

    stop_hsd(app.state()).await.expect("stop ok");
}

/// `resync_hsd_chain` moves chain data out of the way, so it must know which
/// network's data that is. Without an active profile it refuses, for the same
/// reason `start_hsd` does: guessing mainnet would back up — and then re-sync
/// over — a directory belonging to a network the user is not on.
#[tokio::test]
#[serial(hsd_home)]
async fn resync_hsd_chain_refuses_without_an_active_profile() {
    let (server, _fail, _up) = spawn_then_up_server(1).await;
    let h = Harness::new(FakeMode::StayAlive, "8.5.0");
    let conn = conn_for(&h, &server.url());
    // Drop the profile the harness seeds, leaving the wallet with none.
    db::queries::set_setting(&conn, "active_wallet_profile_id", "").unwrap();
    conn.execute("DELETE FROM wallet_profiles", []).unwrap();

    let app = app_with(conn);
    let err = resync_hsd_chain(app.state())
        .await
        .expect_err("no profile means no chain to re-sync");
    assert!(
        format!("{err}").contains("no active wallet profile"),
        "the refusal should say what is missing, got: {err}"
    );
}

// ===========================================================================
// Spec 2026-10-24 R2: starting a node never rewrites the global URL. The
// global URL is read by every other profile, so a start for regtest must not
// turn the mainnet wallet's default into 14037. A local-node profile already
// reaches its own port (R1) and never asks for a rewrite; a remote-node
// profile whose global URL happens to be another network's loopback default
// is the case the old realign still wrote.
// ===========================================================================
#[tokio::test]
#[serial(hsd_home)]
async fn starting_a_node_leaves_the_global_url_as_it_was() {
    let h = Harness::new(FakeMode::DieError, "8.5.0");
    let conn = conn_for(&h, "http://127.0.0.1:12037");
    db::queries::set_setting(&conn, "chain_source", "remote_node").unwrap();
    db::queries::insert_wallet_profile(
        &conn,
        "p-regtest",
        "Regtest",
        "watch_only_xpub",
        "regtest",
        "xpub_placeholder",
        0,
        true,
    )
    .unwrap();
    db::queries::set_active_profile(&conn, "p-regtest").unwrap();
    let app = app_with(conn);
    let state = app.state::<AppState>();

    // The fake exits at once; whatever the outcome, the setting is the point.
    let _ = start_hsd(app.state()).await;

    let db = state.db.lock().unwrap();
    let url = db::queries::get_settings(&db).unwrap()["node_rpc_url"].clone();
    assert_eq!(url, "http://127.0.0.1:12037");
}

// ===========================================================================
// Spec 2026-10-24 R10: the spawn flags come from the started network's own
// mode. Regtest set to SPV starts `--spv` even while the app-wide mode is
// full, and a network with no mode of its own follows the app-wide one.
// ===========================================================================
#[tokio::test]
#[serial(hsd_home)]
async fn the_networks_mode_picks_the_spawn_flags() {
    let (server, _fail, _up) = spawn_then_up_server(3).await;
    let h = Harness::new(FakeMode::StayAlive, "8.5.0");
    let conn = conn_for(&h, &server.url());
    db::queries::set_setting(&conn, "node_mode", "full").unwrap();
    db::queries::set_setting(&conn, "node_mode.regtest", "spv").unwrap();
    db::queries::insert_wallet_profile(
        &conn,
        "p-regtest",
        "Regtest",
        "watch_only_xpub",
        "regtest",
        "xpub_placeholder",
        0,
        true,
    )
    .unwrap();
    db::queries::set_active_profile(&conn, "p-regtest").unwrap();
    let app = app_with(conn);

    start_hsd(app.state()).await.expect("start_hsd ok");
    let mut argv = None;
    for _ in 0..50 {
        if let Some(s) = h.recorded_argv() {
            argv = Some(s);
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    stop_hsd(app.state()).await.expect("stop ok");

    let argv = argv.expect("fake hsd recorded its argv");
    assert!(argv.contains("--spv"), "{argv}");
    assert!(!argv.contains("--index-address"), "{argv}");
}

// ===========================================================================
// Spec 2026-10-24 R6: the node the app spawns is recorded in the network's
// data directory as its own, and a stop forgets it.
// ===========================================================================
#[tokio::test]
#[serial(hsd_home)]
async fn a_spawned_node_is_recorded_as_own_until_it_is_stopped() {
    let (server, _fail, _up) = spawn_then_up_server(5).await;
    let h = Harness::new(FakeMode::StayAlive, "8.5.0");
    let app = app_with(conn_for(&h, &server.url())); // mainnet: data dir = base
    let state = app.state::<AppState>();

    start_hsd(app.state()).await.expect("start_hsd ok");
    let child_pid = state
        .hsd_children
        .lock()
        .unwrap()
        .values()
        .next()
        .map(|c| c.id());
    assert!(child_pid.is_some());
    assert_eq!(
        crate::commands::local_node::own_node_pid(h.data_dir()),
        child_pid,
        "the child is the network's own node"
    );

    stop_hsd(app.state()).await.expect("stop ok");
    assert!(!h
        .data_dir()
        .join(crate::commands::local_node::PID_FILE)
        .exists());
}

// ===========================================================================
// Spec 2026-10-24 R3/R5: one own node per network. Starting testnet's node
// leaves regtest's running, and stopping testnet's leaves regtest's alone.
// ===========================================================================

fn add_profile_on(conn: &rusqlite::Connection, id: &str, network: &str, url: &str) {
    db::queries::insert_wallet_profile(
        conn,
        id,
        id,
        "watch_only_xpub",
        network,
        "xpub_placeholder",
        0,
        true,
    )
    .unwrap();
    crate::tests::command_helpers::set_profile_override(conn, id, "node_rpc_url", url);
}

fn activate(app: &tauri::App<tauri::test::MockRuntime>, id: &str) {
    let state = app.state::<AppState>();
    let db = state.db.lock().unwrap();
    db::queries::set_active_profile(&db, id).unwrap();
}

fn child_alive(app: &tauri::App<tauri::test::MockRuntime>, network: Network) -> bool {
    let state = app.state::<AppState>();
    let mut children = state.hsd_children.lock().unwrap();
    children
        .get_mut(&network)
        .is_some_and(|c| matches!(c.try_wait(), Ok(None)))
}

#[tokio::test]
#[serial(hsd_home)]
async fn two_networks_run_side_by_side() {
    let (regtest_node, _f1, _u1) = spawn_then_up_server(1).await;
    let (testnet_node, _f2, _u2) = spawn_then_up_server(1).await;
    let h = Harness::new(FakeMode::StayAlive, "8.5.0");
    let conn = conn_for(&h, NO_RPC);
    add_profile_on(&conn, "p-regtest", "regtest", &regtest_node.url());
    add_profile_on(&conn, "p-testnet", "testnet", &testnet_node.url());
    let app = app_with(conn);

    activate(&app, "p-regtest");
    start_hsd(app.state()).await.expect("regtest starts");
    activate(&app, "p-testnet");
    start_hsd(app.state())
        .await
        .expect("testnet starts beside regtest");
    assert!(
        child_alive(&app, Network::Regtest),
        "starting testnet stopped regtest"
    );
    assert!(child_alive(&app, Network::Testnet));

    stop_hsd(app.state()).await.expect("stop testnet");
    assert!(!child_alive(&app, Network::Testnet));
    assert!(
        child_alive(&app, Network::Regtest),
        "stopping testnet stopped regtest"
    );

    activate(&app, "p-regtest");
    stop_hsd(app.state()).await.expect("stop regtest");
}

/// Only this network's own node already running stops a start.
#[tokio::test]
#[serial(hsd_home)]
async fn a_second_start_of_the_same_network_is_refused() {
    let (node, _f, _u) = spawn_then_up_server(1).await;
    let h = Harness::new(FakeMode::StayAlive, "8.5.0");
    let conn = conn_for(&h, NO_RPC);
    add_profile_on(&conn, "p-regtest", "regtest", &node.url());
    let app = app_with(conn);
    activate(&app, "p-regtest");

    start_hsd(app.state()).await.expect("regtest starts");
    let err = start_hsd(app.state()).await.expect_err("already running");
    assert_eq!(err.to_string(), "The regtest node is already running.");
    stop_hsd(app.state()).await.expect("stop");
}

/// Spec 2026-10-24 R6/R7: a node an earlier session started and left for the
/// daemon is still the app's own, so Stop ends it and forgets its record.
#[tokio::test]
#[serial(hsd_home)]
async fn stop_ends_an_own_node_left_by_an_earlier_session() {
    let h = Harness::new(FakeMode::StayAlive, "8.5.0");
    let conn = conn_for(&h, NO_RPC);
    add_profile_on(&conn, "p-regtest", "regtest", NO_RPC);
    let regtest_dir = h.data_dir().join("regtest");
    std::fs::create_dir_all(&regtest_dir).unwrap();
    // The "earlier session's" node: a process this test started itself.
    let mut orphan = std::process::Command::new("sleep")
        .arg("60")
        .spawn()
        .unwrap();
    crate::commands::local_node::write_pid_file(&regtest_dir, orphan.id()).unwrap();
    let app = app_with(conn);
    activate(&app, "p-regtest");

    stop_hsd(app.state()).await.expect("stop the own orphan");

    let status = orphan.wait().unwrap();
    assert!(
        !status.success(),
        "the orphan was terminated, not left to finish"
    );
    // Its record names nothing once it has exited (the next start replaces it).
    assert_eq!(
        crate::commands::local_node::own_node_pid(&regtest_dir),
        None
    );
}

// ===========================================================================
// Spec 2026-10-24 R4/R5: a change of the active wallet names the network
// whose node to start, once per change, and only for a local-node wallet
// whose network starts on its own. The first look (app start) counts as a
// change. Starting it is `start_hsd`'s job, which never stops another
// network's node.
// ===========================================================================
#[test]
fn a_change_of_the_active_wallet_names_the_node_to_start() {
    use crate::commands::node::autostart_on_profile_change;
    let h = Harness::new(FakeMode::StayAlive, "8.5.0");
    let conn = conn_for(&h, NO_RPC); // active: a mainnet local-node wallet
    add_profile_on(&conn, "p-regtest", "regtest", NO_RPC);
    add_profile_on(&conn, "p-remote", "testnet", NO_RPC);
    crate::tests::command_helpers::set_profile_override(
        &conn,
        "p-remote",
        "chain_source",
        "remote_node",
    );
    let mut last = None;

    assert_eq!(
        autostart_on_profile_change(&conn, &mut last),
        Some(Network::Main),
        "app start"
    );
    assert_eq!(
        autostart_on_profile_change(&conn, &mut last),
        None,
        "no change, no start"
    );

    db::queries::set_active_profile(&conn, "p-regtest").unwrap();
    assert_eq!(
        autostart_on_profile_change(&conn, &mut last),
        Some(Network::Regtest)
    );
    assert_eq!(autostart_on_profile_change(&conn, &mut last), None);

    db::queries::set_active_profile(&conn, "p-remote").unwrap();
    assert_eq!(
        autostart_on_profile_change(&conn, &mut last),
        None,
        "a remote node starts nothing"
    );

    db::queries::set_setting(&conn, "autostart_hsd.regtest", "false").unwrap();
    db::queries::set_active_profile(&conn, "p-regtest").unwrap();
    assert_eq!(
        autostart_on_profile_change(&conn, &mut last),
        None,
        "autostart off"
    );
}

// ===========================================================================
// Spec 2026-10-24 R9: quit treats every own node by one rule. With background
// sync on, every own node is left for the daemon with its record; with it
// off, every own node is stopped, an earlier session's included, and its
// record removed.
// ===========================================================================

/// Two own children (regtest, testnet) and an earlier session's own node on
/// mainnet, recorded by its pid file.
async fn app_with_three_own_nodes(
    h: &Harness,
) -> (
    tauri::App<tauri::test::MockRuntime>,
    std::process::Child,
    [mockito::ServerGuard; 2],
) {
    let (regtest_node, _f1, _u1) = spawn_then_up_server(1).await;
    let (testnet_node, _f2, _u2) = spawn_then_up_server(1).await;
    let conn = conn_for(h, NO_RPC);
    add_profile_on(&conn, "p-regtest", "regtest", &regtest_node.url());
    add_profile_on(&conn, "p-testnet", "testnet", &testnet_node.url());
    let orphan = std::process::Command::new("sleep")
        .arg("60")
        .spawn()
        .unwrap();
    crate::commands::local_node::write_pid_file(h.data_dir(), orphan.id()).unwrap();
    let app = app_with(conn);
    activate(&app, "p-regtest");
    start_hsd(app.state()).await.expect("regtest starts");
    activate(&app, "p-testnet");
    start_hsd(app.state()).await.expect("testnet starts");
    (app, orphan, [regtest_node, testnet_node])
}

fn pid_files(h: &Harness) -> [bool; 3] {
    let f = crate::commands::local_node::PID_FILE;
    [
        h.data_dir().join(f).exists(),
        h.data_dir().join("regtest").join(f).exists(),
        h.data_dir().join("testnet").join(f).exists(),
    ]
}

#[tokio::test]
#[serial(hsd_home)]
async fn quit_with_background_sync_leaves_every_own_node() {
    let h = Harness::new(FakeMode::StayAlive, "8.5.0");
    let (app, mut orphan, _servers) = app_with_three_own_nodes(&h).await;
    let pids: Vec<u32> = app
        .state::<AppState>()
        .hsd_children
        .lock()
        .unwrap()
        .values()
        .map(|c| c.id())
        .collect();

    crate::commands::node::release_own_nodes_on_quit(&app.state::<AppState>(), true);

    assert!(
        app.state::<AppState>()
            .hsd_children
            .lock()
            .unwrap()
            .is_empty(),
        "handles let go"
    );
    for pid in &pids {
        assert!(
            crate::commands::local_node::process_start_time(*pid).is_some(),
            "{pid} left running"
        );
    }
    assert!(
        orphan.try_wait().unwrap().is_none(),
        "the earlier session's node left running"
    );
    assert_eq!(
        pid_files(&h),
        [true, true, true],
        "records kept for the next session"
    );
    for pid in pids {
        unsafe { libc::kill(pid as i32, libc::SIGKILL) };
    }
    let _ = orphan.kill();
}

#[tokio::test]
#[serial(hsd_home)]
async fn quit_without_background_sync_stops_every_own_node() {
    let h = Harness::new(FakeMode::StayAlive, "8.5.0");
    let (app, mut orphan, _servers) = app_with_three_own_nodes(&h).await;

    crate::commands::node::release_own_nodes_on_quit(&app.state::<AppState>(), false);

    assert!(app
        .state::<AppState>()
        .hsd_children
        .lock()
        .unwrap()
        .is_empty());
    assert!(
        !orphan.wait().unwrap().success(),
        "the earlier session's node was stopped"
    );
    // The children's records are removed; the earlier session's node's
    // record names nothing now that it has exited.
    assert_eq!(
        pid_files(&h)[1..],
        [false, false],
        "the children's records removed"
    );
    assert_eq!(
        crate::commands::local_node::own_node_pid(h.data_dir()),
        None
    );
}

// ===========================================================================
// Review of the local-node-per-network branch: one rule for "the network's
// own node", used by start, status, the tray, stop and quit.
// ===========================================================================

/// An own node an earlier session left, still loading (alive, RPC silent):
/// a start must not spawn a second hsd over its data directory, nor take its
/// record, or the real node would read as outside and never be stopped.
#[tokio::test]
#[serial(hsd_home)]
async fn a_start_leaves_an_earlier_sessions_own_node_that_is_still_loading() {
    let h = Harness::new(FakeMode::StayAlive, "8.5.0");
    let conn = conn_for(&h, NO_RPC);
    add_profile_on(&conn, "p-regtest", "regtest", NO_RPC);
    let regtest_dir = h.data_dir().join("regtest");
    std::fs::create_dir_all(&regtest_dir).unwrap();
    let mut orphan = std::process::Command::new("sleep")
        .arg("60")
        .spawn()
        .unwrap();
    crate::commands::local_node::write_pid_file(&regtest_dir, orphan.id()).unwrap();
    let app = app_with(conn);
    activate(&app, "p-regtest");

    let err = start_hsd(app.state())
        .await
        .expect_err("its own node already runs");

    assert_eq!(err.to_string(), "The regtest node is already running.");
    assert!(
        app.state::<AppState>()
            .hsd_children
            .lock()
            .unwrap()
            .is_empty(),
        "nothing spawned"
    );
    assert_eq!(
        crate::commands::local_node::own_node_pid(&regtest_dir),
        Some(orphan.id()),
        "its record is kept"
    );
    let _ = orphan.kill();
    let _ = orphan.wait();
}

/// A child of this session that has exited is no own node of its network.
#[test]
#[serial(hsd_home)]
fn an_exited_child_is_no_own_node() {
    let h = Harness::new(FakeMode::StayAlive, "8.5.0");
    let conn = conn_for(&h, NO_RPC);
    let app = app_with(conn);
    let mut child = std::process::Command::new("true").spawn().unwrap();
    let _ = child.wait();
    app.state::<AppState>()
        .hsd_children
        .lock()
        .unwrap()
        .insert(Network::Main, child);

    assert!(
        crate::commands::local_node::own_node(&app.state::<AppState>(), Network::Main).is_none()
    );
    assert!(
        app.state::<AppState>()
            .hsd_children
            .lock()
            .unwrap()
            .is_empty(),
        "reaped"
    );
}

/// The autostart loop names a network and starts it in the background; if the
/// active wallet moved to another network meanwhile, that start is dropped
/// (the next look handles the new wallet), so a network whose autostart is
/// off is never started on another network's behalf.
#[tokio::test]
#[serial(hsd_home)]
async fn an_autostart_for_a_network_the_wallet_left_starts_nothing() {
    let h = Harness::new(FakeMode::StayAlive, "8.5.0");
    let conn = conn_for(&h, NO_RPC);
    add_profile_on(&conn, "p-testnet", "testnet", NO_RPC);
    let app = app_with(conn);
    activate(&app, "p-testnet");

    let out = crate::commands::node::autostart_network_node(app.state(), Network::Regtest)
        .await
        .expect("a skipped start is no error");

    assert!(out.is_none(), "skipped");
    assert!(app
        .state::<AppState>()
        .hsd_children
        .lock()
        .unwrap()
        .is_empty());
}

/// R9 off the pid-file path: a child of this session with no record (its
/// start time could not be read, so none was written) is still stopped at a
/// quit without background sync.
#[test]
#[serial(hsd_home)]
fn quit_without_background_sync_stops_a_child_that_has_no_record() {
    let h = Harness::new(FakeMode::StayAlive, "8.5.0");
    let app = app_with(conn_for(&h, NO_RPC));
    let child = std::process::Command::new("sleep")
        .arg("60")
        .spawn()
        .unwrap();
    let pid = child.id();
    app.state::<AppState>()
        .hsd_children
        .lock()
        .unwrap()
        .insert(Network::Regtest, child);

    crate::commands::node::release_own_nodes_on_quit(&app.state::<AppState>(), false);

    assert!(app
        .state::<AppState>()
        .hsd_children
        .lock()
        .unwrap()
        .is_empty());
    assert_eq!(
        crate::commands::local_node::process_start_time(pid),
        None,
        "stopped and reaped"
    );
}

/// A re-sync stops the network's own node before it moves the chain aside.
#[tokio::test]
#[serial(hsd_home)]
async fn resync_stops_the_networks_own_child_before_moving_its_chain() {
    let (server, _fail, _up) = spawn_then_up_server_after(1, 1).await;
    let h = Harness::new(FakeMode::StayAlive, "8.5.0");
    std::fs::create_dir_all(h.data_dir().join("chain")).unwrap();
    let app = app_with(conn_for(&h, &server.url())); // mainnet: data dir = base
    let own = std::process::Command::new("sleep")
        .arg("60")
        .spawn()
        .unwrap();
    let own_pid = own.id();
    app.state::<AppState>()
        .hsd_children
        .lock()
        .unwrap()
        .insert(Network::Main, own);

    resync_hsd_chain(app.state()).await.expect("resync ok");

    assert_eq!(
        crate::commands::local_node::process_start_time(own_pid),
        None,
        "the own node was stopped (and reaped) first"
    );
    assert!(
        !h.data_dir().join("chain").exists(),
        "then the chain was moved"
    );
    stop_hsd(app.state())
        .await
        .expect("stop the respawned node");
}

/// An own node an earlier session left that ignores SIGTERM: Stop keeps its
/// record (it is still running, so still own, not "outside"), and a re-sync
/// refuses rather than move the chain from under it.
#[tokio::test]
#[serial(hsd_home)]
async fn a_left_node_that_ignores_sigterm_keeps_its_record_and_blocks_a_resync() {
    let h = Harness::new(FakeMode::StayAlive, "8.5.0");
    std::fs::create_dir_all(h.data_dir().join("chain")).unwrap();
    let app = app_with(conn_for(&h, NO_RPC)); // mainnet: data dir = base
    let mut stubborn = std::process::Command::new("sh")
        .args(["-c", "trap '' TERM; exec sleep 60"])
        .spawn()
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(100)); // let the trap install
    crate::commands::local_node::write_pid_file(h.data_dir(), stubborn.id()).unwrap();

    stop_hsd(app.state()).await.expect("a SIGTERM was sent");
    assert_eq!(
        crate::commands::local_node::own_node(&app.state::<AppState>(), Network::Main),
        Some(crate::commands::local_node::OwnNode::Left(stubborn.id())),
        "still running, still own"
    );

    let err = resync_hsd_chain(app.state())
        .await
        .expect_err("not stopped yet");
    assert!(err.to_string().contains("still shutting down"), "{err}");
    assert!(
        h.data_dir().join("chain").exists(),
        "the chain stays where it was"
    );

    let _ = stubborn.kill();
    let _ = stubborn.wait();
}

/// A start of a network whose start is already under way is refused at once,
/// before it touches that network's log, data dir or record.
#[tokio::test]
#[serial(hsd_home)]
async fn a_start_while_one_is_under_way_is_refused() {
    let h = Harness::new(FakeMode::StayAlive, "8.5.0");
    let app = app_with(conn_for(&h, NO_RPC));
    app.state::<AppState>()
        .hsd_starting
        .lock()
        .unwrap()
        .insert(Network::Main);

    let err = start_hsd(app.state())
        .await
        .expect_err("one start at a time");

    assert_eq!(err.to_string(), "The mainnet node is already starting.");
    assert!(
        !h.data_dir().join("namehold-hsd.log").exists(),
        "nothing touched"
    );
}

// ===========================================================================
// The api-key of the node the app starts.
// ===========================================================================

/// A node started with no key configured gets one: the app generates it,
/// stores it as its own node's key and hands it to hsd through the
/// environment, never the command line. hsd turns authentication off by
/// itself on a loopback host when it has no key, so a keyless start was a
/// node anyone on the machine could drive.
#[tokio::test]
#[serial(hsd_home)]
async fn start_hsd_never_spawns_a_node_without_an_api_key() {
    let (server, _fail, _up) = spawn_then_up_server(5).await;
    let h = Harness::new(FakeMode::StayAlive, "8.5.0");
    let app = app_with(conn_for(&h, &server.url()));
    let state = app.state::<AppState>();

    start_hsd(app.state()).await.expect("start_hsd ok");
    let argv = h.wait_for_argv();
    let env = h.recorded_hsd_env();
    stop_hsd(app.state()).await.expect("stop ok");

    let stored = {
        let db = state.db.lock().unwrap();
        db::queries::get_settings(&db)
            .unwrap()
            .get(crate::noncustodial::rpc::managed_node_api_key_setting(
                Network::Main,
            ))
            .cloned()
    }
    .expect("the generated key is stored");
    assert_eq!(stored.len(), 64, "32 random bytes, hex");
    assert_eq!(
        env.get("HSD_API_KEY"),
        Some(&stored),
        "hsd got the stored key through its environment"
    );
    assert!(!argv.contains("api-key"), "no key on argv: {argv}");
    assert!(!argv.contains(&stored), "no key on argv: {argv}");
    assert!(
        argv.split_whitespace().any(|a| a == "--no-auth=false"),
        "{argv}"
    );
    assert!(
        argv.split_whitespace()
            .any(|a| a == "--http-host=127.0.0.1"),
        "the key is sent to 127.0.0.1, so the node listens there: {argv}"
    );
}

/// A configured key is the one the node is started with, through the
/// environment as well; no key is generated then.
#[tokio::test]
#[serial(hsd_home)]
async fn start_hsd_hands_a_configured_key_to_hsd_through_the_environment() {
    let (server, _fail, _up) = spawn_then_up_server(5).await;
    let h = Harness::new(FakeMode::StayAlive, "8.5.0");
    let conn = conn_for(&h, &server.url());
    db::queries::set_setting(&conn, "node_rpc_api_key", "configured-node-key").unwrap();
    let app = app_with(conn);
    let state = app.state::<AppState>();

    start_hsd(app.state()).await.expect("start_hsd ok");
    let argv = h.wait_for_argv();
    let env = h.recorded_hsd_env();
    stop_hsd(app.state()).await.expect("stop ok");

    assert_eq!(
        env.get("HSD_API_KEY").map(String::as_str),
        Some("configured-node-key")
    );
    assert!(!argv.contains("configured-node-key"), "{argv}");
    let db = state.db.lock().unwrap();
    assert!(
        !db::queries::get_settings(&db).unwrap().contains_key(
            crate::noncustodial::rpc::managed_node_api_key_setting(Network::Main,)
        ),
        "no key is generated when one is configured"
    );
}

/// A node on testnet's default port that answers `getblockchaininfo` and keeps
/// every request's `authorization` header. mockito cannot release a fixed port
/// between tests, so this holds it only as long as the test does.
struct NodeOnDefaultPort {
    auth_seen: std::sync::Arc<std::sync::Mutex<Vec<Option<String>>>>,
    accept_loop: tokio::task::JoinHandle<()>,
}

impl Drop for NodeOnDefaultPort {
    fn drop(&mut self) {
        self.accept_loop.abort();
    }
}

impl NodeOnDefaultPort {
    /// `accepts` decides from the `authorization` header: answer, or 401.
    async fn start(accepts: fn(Option<&str>) -> bool) -> Self {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let port = Network::Testnet.default_rpc_port();
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", port))
            .await
            .expect("testnet's default port is free");
        let auth_seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = auth_seen.clone();
        let accept_loop = tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut request = vec![0u8; 16 * 1024];
                let n = socket.read(&mut request).await.unwrap_or(0);
                let request = String::from_utf8_lossy(&request[..n]).to_string();
                let auth = request.lines().find_map(|l| {
                    l.to_ascii_lowercase()
                        .starts_with("authorization:")
                        .then(|| l["authorization:".len()..].trim().to_string())
                });
                let (status, body) = if accepts(auth.as_deref()) {
                    (
                        "200 OK",
                        r#"{"result":{"chain":"testnet","blocks":5,"headers":5,"verificationprogress":1.0},"error":null,"id":1}"#,
                    )
                } else {
                    ("401 Unauthorized", "")
                };
                seen.lock().unwrap().push(auth);
                let reply = format!(
                    "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(reply.as_bytes()).await;
            }
        });
        Self {
            auth_seen,
            accept_loop,
        }
    }

    fn auth_seen(&self) -> Vec<Option<String>> {
        self.auth_seen.lock().unwrap().clone()
    }
}

/// A wallet on testnet's default address, with testnet's generated key stored.
fn testnet_wallet_with_a_generated_key(h: &Harness) -> rusqlite::Connection {
    let conn = conn_for(h, &Network::Testnet.default_rpc_url());
    db::queries::insert_wallet_profile(
        &conn,
        "testnet-wallet",
        "Testnet",
        "watch_only_xpub",
        "testnet",
        "xpub_placeholder",
        0,
        true,
    )
    .unwrap();
    db::queries::set_active_profile(&conn, "testnet-wallet").unwrap();
    db::queries::set_setting(
        &conn,
        crate::noncustodial::rpc::managed_node_api_key_setting(Network::Testnet),
        "testnet-generated-key",
    )
    .unwrap();
    conn
}

/// The `authorization` header that carries testnet's generated key.
const GENERATED_KEY_AUTH: &str = "Basic eDp0ZXN0bmV0LWdlbmVyYXRlZC1rZXk=";

/// The adoption probe sends an outside node no generated key: whatever answers
/// on the port before this app started anything is not the app's node. It is
/// adopted over a keyless probe, and nothing is spawned.
#[tokio::test]
#[serial(hsd_home)]
async fn the_adoption_probe_sends_an_outside_node_no_generated_key() {
    let h = Harness::new(FakeMode::StayAlive, "8.5.0");
    let node = NodeOnDefaultPort::start(|_| true).await;
    let app = app_with(testnet_wallet_with_a_generated_key(&h));

    let reply = start_hsd(app.state()).await.expect("adopted");

    assert_eq!(reply["connected"], serde_json::json!(true), "{reply}");
    let seen = node.auth_seen();
    assert!(!seen.is_empty());
    assert!(
        !seen.iter().flatten().any(|a| a == GENERATED_KEY_AUTH),
        "{seen:?}"
    );
    assert!(
        !h.dir.join("fake-hsd-argv.log").exists(),
        "an adopted node spawns nothing"
    );
}

/// The `authorization` header that carries `key`.
fn auth_header(key: &str) -> String {
    use base64::Engine;
    format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode(format!("x:{key}"))
    )
}

/// The node the app started gets the key hsd was handed, through the pid record
/// the start writes. The listener comes up after the spawn, as hsd's does: one
/// already there stops the start (below).
#[tokio::test]
#[serial(hsd_home)]
async fn the_started_node_is_the_one_that_gets_the_generated_key() {
    let h = Harness::new(FakeMode::StayAlive, "8.5.0");
    let app = app_with(testnet_wallet_with_a_generated_key(&h));

    let (reply, node) = tokio::join!(start_hsd(app.state()), async {
        for _ in 0..500 {
            if h.dir.join("fake-hsd-argv.log").exists() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        NodeOnDefaultPort::start(|_| true).await
    });
    let reply = reply.expect("started");
    let env = h.recorded_hsd_env();
    stop_hsd(app.state()).await.expect("stop ok");

    assert_eq!(reply["connected"], serde_json::json!(true), "{reply}");
    let key = env.get("HSD_API_KEY").expect("hsd got a key");
    assert_ne!(key, "testnet-generated-key", "a new key for this start");
    let seen = node.auth_seen();
    assert_eq!(seen.last().unwrap().as_ref(), Some(&auth_header(key)));
}

/// Something on the node's port that does not answer as a usable node stops the
/// start: hsd would die on its bind only after the wallet had sent the holder
/// the new key. Nothing is spawned, no key is sent, none is generated.
#[tokio::test]
#[serial(hsd_home)]
async fn a_port_held_by_something_else_stops_the_start_and_gets_no_key() {
    let h = Harness::new(FakeMode::StayAlive, "8.5.0");
    let holder = NodeOnDefaultPort::start(|_| false).await;
    let app = app_with(testnet_wallet_with_a_generated_key(&h));
    let state = app.state::<AppState>();

    let err = start_hsd(app.state())
        .await
        .expect_err("refused")
        .to_string();

    assert!(err.contains("13037"), "{err}");
    assert!(
        !h.dir.join("fake-hsd-argv.log").exists(),
        "nothing is spawned"
    );
    let seen = holder.auth_seen();
    assert!(!seen.is_empty(), "the probe before the spawn reached it");
    assert!(
        !seen.iter().flatten().any(|a| a == GENERATED_KEY_AUTH),
        "{seen:?}"
    );
    let db = state.db.lock().unwrap();
    assert_eq!(
        db::queries::get_settings(&db).unwrap()
            [crate::noncustodial::rpc::managed_node_api_key_setting(Network::Testnet)],
        "testnet-generated-key",
        "no key is generated for a start that does not happen"
    );
}

/// A start that fails leaves its key with whatever heard it, so the next start
/// has another one: hsd is handed a new key every time.
#[tokio::test]
#[serial(hsd_home)]
async fn every_start_hands_hsd_a_new_generated_key() {
    let h = Harness::new(FakeMode::DieError, "8.5.0");
    let app = app_with(conn_for(&h, NO_RPC));

    let mut keys = Vec::new();
    for _ in 0..2 {
        start_hsd(app.state()).await.expect_err("the child dies");
        h.wait_for_argv();
        keys.push(h.recorded_hsd_env()["HSD_API_KEY"].clone());
    }

    assert_eq!(keys[0].len(), 64);
    assert_ne!(keys[0], keys[1]);
}

/// What holds a port: a listener on loopback, one on every address, and a socket
/// bound but not listening yet. (That a free port reads free, every start on
/// testnet's port here shows.)
#[tokio::test]
async fn a_held_port_is_seen_however_it_is_held() {
    use crate::commands::node::loopback_port_is_free;
    let loopback = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = loopback.local_addr().unwrap().port();
    assert!(!loopback_port_is_free(port), "a loopback listener");

    let anywhere = std::net::TcpListener::bind(("0.0.0.0", 0)).unwrap();
    let port = anywhere.local_addr().unwrap().port();
    assert!(!loopback_port_is_free(port), "a listener on 0.0.0.0");
    drop(anywhere);

    let bound = tokio::net::TcpSocket::new_v4().unwrap();
    bound.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let port = bound.local_addr().unwrap().port();
    assert!(!loopback_port_is_free(port), "bound, not listening");
}

/// `create_hsd_log` opens an existing log too: it comes out owner-only, whatever
/// its mode was.
#[test]
fn the_hsd_log_is_owner_only_when_it_already_existed() {
    let h = Harness::new(FakeMode::StayAlive, "8.5.0");
    let path = h.dir.join("namehold-hsd.log");
    std::fs::write(&path, "old").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();

    crate::commands::node::create_hsd_log(&path).unwrap();

    assert_eq!(mode_of(&path), 0o600);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "");
}

// ===========================================================================
// What the started hsd writes is its owner's alone, and logs no addresses.
// ===========================================================================

fn mode_of(path: &Path) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

/// hsd runs with umask 077 (its `debug.log`, chain and key are created
/// owner-only), at log level info (no `/coin/address/<address>` paths, no
/// RPC parameters), its stdout log is 0600, and the logs an earlier node left
/// at 0644 are tightened.
#[tokio::test]
#[serial(hsd_home)]
async fn the_started_hsd_writes_owner_only_files_and_logs_at_info() {
    let (server, _fail, _up) = spawn_then_up_server(5).await;
    let h = Harness::new(FakeMode::StayAlive, "8.5.0");
    // Logs an earlier node left, world-readable (mainnet: data dir = base).
    for name in ["debug.log", "debug_1.log", "namehold-hsd.log"] {
        let p = h.data_dir().join(name);
        std::fs::write(
            &p,
            "[debug] (http) Request for method=GET path=/coin/address/x\n",
        )
        .unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
    }
    let app = app_with(conn_for(&h, &server.url()));

    start_hsd(app.state()).await.expect("start_hsd ok");
    let argv = h.wait_for_argv();
    let umask = h.recorded_umask();
    stop_hsd(app.state()).await.expect("stop ok");

    assert_eq!(umask, 0o077, "hsd's own files are created owner-only");
    assert!(
        argv.split_whitespace().any(|a| a == "--log-level=info"),
        "{argv}"
    );
    assert_eq!(mode_of(&h.data_dir().join("namehold-hsd.log")), 0o600);
    for name in ["debug.log", "debug_1.log", "namehold-hsd.log.1"] {
        assert_eq!(mode_of(&h.data_dir().join(name)), 0o600, "{name}");
    }
}

/// A network's data directory the start creates is 0700.
#[tokio::test]
#[serial(hsd_home)]
async fn a_data_dir_the_start_creates_is_owner_only() {
    let (server, _fail, _up) = spawn_then_up_server(5).await;
    let h = Harness::new(FakeMode::StayAlive, "8.5.0");
    let conn = conn_for(&h, &server.url());
    db::queries::insert_wallet_profile(
        &conn,
        "p-regtest",
        "Regtest",
        "watch_only_xpub",
        "regtest",
        "xpub_placeholder",
        0,
        true,
    )
    .unwrap();
    db::queries::set_active_profile(&conn, "p-regtest").unwrap();
    let app = app_with(conn);

    start_hsd(app.state()).await.expect("start_hsd ok");
    h.wait_for_argv();
    stop_hsd(app.state()).await.expect("stop ok");

    assert_eq!(mode_of(&h.data_dir().join("regtest")), 0o700);
    assert_eq!(
        mode_of(&h.data_dir().join("regtest").join("namehold-hsd.log")),
        0o600
    );
}

// ===========================================================================
// The stuck-node watchdog. Seen 2026-11-23: the disk holding the mainnet
// chain dropped for six seconds, hsd's files were revoked, hsd threw and hung
// in its own exit for two days, its process and port alive, answering
// nothing. The app said "Stop it and start it again" and waited for the user.
// ===========================================================================

/// An own mainnet node left by an "earlier session" (a process the test
/// starts from `sh -c script`), recorded as started `started_ago`.
fn left_main_node(
    h: &Harness,
    script: &str,
    started_ago: std::time::Duration,
) -> std::process::Child {
    let node = std::process::Command::new("sh")
        .args(["-c", script])
        .spawn()
        .unwrap();
    // Let a trap in `script` install before anything signals it.
    std::thread::sleep(std::time::Duration::from_millis(100));
    crate::commands::local_node::write_pid_file(h.data_dir(), node.id()).unwrap();
    std::fs::File::options()
        .write(true)
        .open(h.data_dir().join(crate::commands::local_node::PID_FILE))
        .unwrap()
        .set_modified(std::time::SystemTime::now() - started_ago)
        .unwrap();
    node
}

fn audit_count(app: &tauri::App<tauri::test::MockRuntime>, action: &str) -> i64 {
    let state = app.state::<AppState>();
    let db = state.db.lock().unwrap();
    db.query_row(
        "SELECT COUNT(*) FROM audit_log WHERE action = ?1",
        [action],
        |r| r.get(0),
    )
    .unwrap()
}

const TWO_HOURS: std::time::Duration = std::time::Duration::from_secs(2 * 3600);

#[tokio::test]
#[serial(hsd_home)]
async fn the_watchdog_restarts_an_own_node_that_stopped_answering() {
    // The watchdog's own probe and the start's adoption probe find nothing;
    // the new node answers.
    let (server, _fail, _up) = spawn_then_up_server_after(2, 9).await;
    let h = Harness::new(FakeMode::StayAlive, "8.5.0");
    let app = app_with(conn_for(&h, &server.url()));
    let mut stuck = left_main_node(&h, "exec sleep 60", TWO_HOURS);

    let restarted = crate::commands::node::restart_stuck_own_node(app.state())
        .await
        .expect("restart");

    assert!(restarted);
    assert!(
        !stuck.wait().unwrap().success(),
        "the stuck node was ended, not left to finish"
    );
    assert!(child_alive(&app, Network::Main), "a new node runs");
    assert_eq!(audit_count(&app, "restart_stuck_hsd"), 1);
    stop_hsd(app.state()).await.expect("cleanup");
}

/// An own node that exits on its own (hsd threw, the disk dropped) is started
/// again by the watchdog's loop: before, it stayed down until the user came.
#[tokio::test]
#[serial(hsd_home)]
async fn the_watchdog_starts_again_an_own_node_that_exited() {
    let (server, _fail, _up) = spawn_then_up_server_after(2, 9).await;
    let h = Harness::new(FakeMode::StayAlive, "8.5.0");
    let app = app_with(conn_for(&h, &server.url()));
    let mut died = std::process::Command::new("sh")
        .args(["-c", "exit 1"])
        .spawn()
        .unwrap();
    while died.try_wait().unwrap().is_none() {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    app.state::<AppState>()
        .hsd_children
        .lock()
        .unwrap()
        .insert(Network::Main, died);

    let restarted = crate::commands::node::restart_exited_own_node(app.state())
        .await
        .expect("restart");

    assert!(restarted);
    assert!(child_alive(&app, Network::Main), "a new node runs");
    assert_eq!(audit_count(&app, "restart_exited_hsd"), 1);
    stop_hsd(app.state()).await.expect("cleanup");
}

/// A node the user stopped is gone on purpose: it is never started again.
#[tokio::test]
#[serial(hsd_home)]
async fn a_node_the_user_stopped_is_not_restarted() {
    let h = Harness::new(FakeMode::StayAlive, "8.5.0");
    let app = app_with(conn_for(&h, NO_RPC));
    let own = std::process::Command::new("sleep")
        .arg("60")
        .spawn()
        .unwrap();
    app.state::<AppState>()
        .hsd_children
        .lock()
        .unwrap()
        .insert(Network::Main, own);
    stop_hsd(app.state()).await.expect("stop");

    let restarted = crate::commands::node::restart_exited_own_node(app.state())
        .await
        .expect("no error");

    assert!(!restarted);
    assert!(!child_alive(&app, Network::Main));
    assert_eq!(audit_count(&app, "restart_exited_hsd"), 0);
}

#[tokio::test]
#[serial(hsd_home)]
async fn the_watchdog_kills_a_stuck_node_that_ignores_sigterm() {
    let (server, _fail, _up) = spawn_then_up_server_after(2, 9).await;
    let h = Harness::new(FakeMode::StayAlive, "8.5.0");
    let app = app_with(conn_for(&h, &server.url()));
    let mut stuck = left_main_node(&h, "trap '' TERM; exec sleep 60", TWO_HOURS);

    let restarted = crate::commands::node::restart_stuck_own_node(app.state())
        .await
        .expect("restart");

    assert!(restarted);
    let status = stuck.wait().unwrap();
    assert!(!status.success(), "ended by SIGKILL");
    assert!(child_alive(&app, Network::Main), "a new node runs");
    stop_hsd(app.state()).await.expect("cleanup");
}

#[tokio::test]
#[serial(hsd_home)]
async fn the_watchdog_leaves_a_node_still_within_its_start() {
    let h = Harness::new(FakeMode::StayAlive, "8.5.0");
    let app = app_with(conn_for(&h, NO_RPC));
    let mut starting = left_main_node(&h, "exec sleep 60", std::time::Duration::from_secs(60));

    let restarted = crate::commands::node::restart_stuck_own_node(app.state())
        .await
        .expect("no restart");

    assert!(!restarted);
    assert!(matches!(starting.try_wait(), Ok(None)), "left running");
    assert_eq!(audit_count(&app, "restart_stuck_hsd"), 0);
    let _ = starting.kill();
    let _ = starting.wait();
}

#[tokio::test]
#[serial(hsd_home)]
async fn the_watchdog_leaves_a_node_whose_network_does_not_start_on_its_own() {
    let h = Harness::new(FakeMode::StayAlive, "8.5.0");
    let conn = conn_for(&h, NO_RPC);
    db::queries::set_setting(&conn, "autostart_hsd.main", "false").unwrap();
    let app = app_with(conn);
    let mut stuck = left_main_node(&h, "exec sleep 60", TWO_HOURS);

    let restarted = crate::commands::node::restart_stuck_own_node(app.state())
        .await
        .expect("no restart");

    assert!(!restarted);
    assert!(matches!(stuck.try_wait(), Ok(None)), "left running");
    let _ = stuck.kill();
    let _ = stuck.wait();
}

#[tokio::test]
#[serial(hsd_home)]
async fn the_watchdog_leaves_a_node_that_answers() {
    let mut server = mockito::Server::new_async().await;
    let _info = server
        .mock("POST", "/")
        .match_body(mockito::Matcher::Regex("getblockchaininfo".into()))
        .with_body(
            r#"{"result":{"blocks":9,"headers":9,"verificationprogress":1.0},"error":null,"id":1}"#,
        )
        .create_async()
        .await;
    let h = Harness::new(FakeMode::StayAlive, "8.5.0");
    let app = app_with(conn_for(&h, &server.url()));
    let mut node = left_main_node(&h, "exec sleep 60", TWO_HOURS);

    let restarted = crate::commands::node::restart_stuck_own_node(app.state())
        .await
        .expect("no restart");

    assert!(
        !restarted,
        "the loop's probe was stale: the node answers now"
    );
    assert!(matches!(node.try_wait(), Ok(None)), "left running");
    let _ = node.kill();
    let _ = node.wait();
}
