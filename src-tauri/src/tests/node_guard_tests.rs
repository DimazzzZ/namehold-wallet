//! The node commands' early answers: durations in words, the autostart
//! loop with no wallet, the watchdog with nothing to restart, the old-log
//! sweep of a missing directory and the quit with a poisoned child map.

use std::time::Duration;

use serial_test::serial;
use tauri::test::{mock_builder, mock_context, noop_assets};
use tauri::Manager;

use super::command_helpers::TempDir;
#[cfg(unix)]
use crate::commands::node::release_own_nodes_on_quit;
use crate::commands::node::{
    age_words, autostart_on_profile_change, restart_stuck_own_node, tighten_old_hsd_logs,
};
use crate::{db, AppState};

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

fn migrated() -> rusqlite::Connection {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    db::migrations::run(&conn).unwrap();
    conn
}

#[test]
fn ages_read_in_minutes_then_hours_then_days() {
    let mins = |m: u64| age_words(Duration::from_secs(m * 60));
    assert_eq!(mins(0), "0 minutes");
    assert_eq!(mins(119), "119 minutes");
    assert_eq!(mins(120), "2 hours");
    assert_eq!(mins(48 * 60 - 1), "47 hours");
    assert_eq!(mins(48 * 60), "2 days");
    assert_eq!(mins(10 * 24 * 60 + 5), "10 days");
}

/// No wallet at all is a change seen once, and it starts nothing.
#[test]
fn no_active_wallet_starts_no_node() {
    let conn = migrated();
    let mut last = None;
    assert_eq!(autostart_on_profile_change(&conn, &mut last), None);
    assert_eq!(last.as_deref(), Some(""));
    assert_eq!(autostart_on_profile_change(&conn, &mut last), None);
}

#[test]
fn sweeping_the_logs_of_a_missing_directory_does_nothing() {
    let dir = TempDir::new();
    let missing = dir.path().join("never-made");
    tighten_old_hsd_logs(&missing);
    assert!(!missing.exists());
}

/// The watchdog with nothing to watch: no wallet, or a wallet whose network
/// has no own node (no child, no pid file in its data dir).
#[tokio::test]
#[serial(hsd_home)]
async fn the_watchdog_restarts_nothing_without_an_own_node() {
    let app = app_with(migrated());
    assert!(!restart_stuck_own_node(app.state()).await.unwrap());

    let base = TempDir::new();
    let conn = migrated();
    db::queries::set_setting(&conn, "hsd_prefix", base.path().to_str().unwrap()).unwrap();
    db::queries::insert_wallet_profile(
        &conn,
        "w",
        "W",
        "watch_only_xpub",
        "regtest",
        "xpub_placeholder",
        0,
        true,
    )
    .unwrap();
    db::queries::set_active_profile(&conn, "w").unwrap();
    let app = app_with(conn);
    assert!(!restart_stuck_own_node(app.state()).await.unwrap());
    let state = app.state::<AppState>();
    let db = state.db.lock().unwrap();
    let audits: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM audit_log WHERE action = 'restart_stuck_hsd'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(audits, 0);
}

/// Quitting with background sync on is never blocked by a child map a
/// panicked thread poisoned: the handles are dropped all the same.
// Unix: the test looks at the left process with `kill(pid, 0)`.
#[cfg(unix)]
#[test]
fn quitting_with_background_sync_clears_a_poisoned_child_map() {
    let app = app_with(migrated());
    let state = app.state::<AppState>();
    let child = std::process::Command::new("sleep")
        .arg("30")
        .spawn()
        .unwrap();
    let pid = child.id();
    state
        .hsd_children
        .lock()
        .unwrap()
        .insert(crate::noncustodial::network::Network::Regtest, child);
    std::thread::scope(|s| {
        let _ = s
            .spawn(|| {
                let _guard = state.hsd_children.lock().unwrap();
                panic!("poison the child map");
            })
            .join();
    });
    assert!(state.hsd_children.is_poisoned());

    release_own_nodes_on_quit(&state, true);

    let children = state.hsd_children.lock().unwrap_or_else(|p| p.into_inner());
    assert!(children.is_empty());
    // The process was left running, as quit leaves it for the daemon.
    unsafe {
        assert_eq!(libc::kill(pid as libc::pid_t, 0), 0);
        libc::kill(pid as libc::pid_t, libc::SIGKILL);
    }
}
