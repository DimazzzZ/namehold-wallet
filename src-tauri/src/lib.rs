#![cfg_attr(coverage_nightly, feature(coverage_attribute))]
#![allow(dead_code)]

// COVERAGE: 0% — this file is the Tauri application entrypoint (run(), setup(),
// menu/tray construction, window-event handlers). It cannot be unit-tested
// because it requires a live Tauri runtime with real OS windows, system tray,
// and plugin initialization. All testable logic is extracted into the
// `commands::*`, `noncustodial::*`, `db::*`, and `daemon::*` modules which
// are independently covered. Integration testing of lib.rs would require a
// full E2E harness (e.g. WebDriver + Tauri's test utilities for desktop apps).

pub mod commands;
pub mod daemon;
pub mod db;
pub mod error;
pub mod exchange_io;
mod hsd;
mod http;
pub mod market;
mod models;
mod namebase;
pub mod noncustodial;
mod protected_settings;
mod providers;
pub mod relay_server;
mod security;
pub mod shakedex_jobs;
#[cfg(test)]
mod tests;
mod wallet_delete;

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{Manager, WindowEvent};

use crate::commands::secure_prompt::PendingPrompt;
use crate::commands::sync::SyncStatus;
use crate::noncustodial::session::SignerSession;
use tokio::sync::Mutex as AsyncMutex;

/// Bring the main window back to the foreground: unminimize, show (in case it
/// was hidden to tray), and focus. Used by the tray "Open" menu item and by a
/// left-click on the tray icon. Errors are logged, not propagated — a failed
/// focus should never crash the event loop.
pub(crate) fn show_main_window<R: tauri::Runtime>(app: &tauri::AppHandle<R>) {
    // macOS: restore the Dock icon in case we hid it when the window was
    // closed to tray. No-op on other platforms.
    #[cfg(target_os = "macos")]
    let _ = app.set_dock_visibility(true);

    if let Some(win) = app.get_webview_window("main") {
        let _ = win.unminimize();
        let _ = win.show();
        let _ = win.set_focus();
    }
}

pub struct AppState {
    pub db: Mutex<rusqlite::Connection>,
    /// The currently-unlocked signer session, if any.
    ///
    /// This holds decrypted key material in memory ONLY; it is never persisted.
    /// The sole on-disk form of the secret is the encrypted vault blob. The
    /// session locks (and zeroizes) on lock/expiry/drop.
    pub signer: Mutex<Option<SignerSession>>,
    /// In-flight secure prompts, keyed by prompt id. Holds secret request
    /// material (e.g. a mnemonic to reveal) in memory only, until answered.
    pub secure_prompts: Mutex<HashMap<String, PendingPrompt>>,
    /// Handles to the hsd nodes the app started this session, one per network
    /// (spec 2026-10-24 R3): nodes of different networks run side by side.
    /// Used to report running state and to stop a node. A node left running
    /// by an earlier session is known by its pid file instead (R6).
    pub hsd_children: Mutex<HashMap<crate::noncustodial::network::Network, std::process::Child>>,
    /// Networks whose `start_hsd` is under way: a second start of one of them
    /// is refused at once, before it touches that network's log, data dir or
    /// record (spec 2026-10-24 R3).
    pub hsd_starting: Mutex<std::collections::HashSet<crate::noncustodial::network::Network>>,
    /// Whether the hsd RPC endpoint is currently reachable. Updated by the
    /// backend probe loop (every ~5s) and immediately after start/stop actions.
    /// Read by the tray to determine whether to show "Running" or "Stopped",
    /// independent of whether we spawned the child (adoption case).
    pub node_rpc_alive: std::sync::atomic::AtomicBool,
    /// Persistent sync session progress. Survives page navigation.
    pub sync_status: Arc<AsyncMutex<SyncStatus>>,
}

/// macOS notification sender bundle identifier. Must match `identifier` in
/// `tauri.conf.json` so the OS attributes notifications to Namehold (name +
/// icon) instead of the launching process (e.g. Terminal in dev).
#[cfg(target_os = "macos")]
const NOTIFY_BUNDLE_ID: &str = "org.zhavoronkov.nameholdwallet";

/// The app's Tauri context (config, assets, resolved capabilities). One call
/// site: the macro defines a symbol, so a second expansion would not link.
pub(crate) fn app_context<R: tauri::Runtime>() -> tauri::Context<R> {
    tauri::generate_context!()
}

/// What a release build's process does before anything else: no core dumps
/// ([`security::disable_core_dumps`]). A debug build keeps them for debugging.
/// A failure is logged and the process goes on: it costs a hardening, not a key.
pub fn harden_process() {
    #[cfg(unix)]
    if !cfg!(debug_assertions) {
        if let Err(e) = security::disable_core_dumps() {
            eprintln!("could not disable core dumps: {e}");
        }
    }
}

/// Where the wallet database lives: `~/.namehold/portfolio.db`.
pub(crate) fn db_file_path(app: &tauri::AppHandle) -> std::path::PathBuf {
    // Store everything under ~/.namehold (pairs with the node's ~/.hsd),
    // rather than the OS app-data dir derived from the bundle identifier.
    // The identifier stays reverse-DNS for packaging/signing but no longer
    // dictates where data lives.
    app.path()
        .home_dir()
        .expect("failed to get home dir")
        .join(".namehold")
        .join("portfolio.db")
}

/// Everything setup does once the database is migrated: app state, tray,
/// background tasks, the sync daemon. Runs on the main thread, either inside
/// setup or, after a migration shown on screen, from
/// [`commands::startup::spawn_migrations`].
pub(crate) fn finish_setup(
    app: &tauri::AppHandle,
    conn: rusqlite::Connection,
    db_path: &std::path::Path,
) -> tauri::Result<()> {
    // One-shot backfill for subdomain names (pre-fix imports had just the
    // parent TLD; now we compose {subdomain}.{domain}). Gated by a settings
    // marker so it runs exactly once.
    let needs_backfill = db::queries::get_settings(&conn)
        .ok()
        .map(|s| !s.contains_key("namebase_history_subdomain_name_backfilled_v1"))
        .unwrap_or(true);
    if needs_backfill {
        if let Err(e) = db::namebase_history::backfill_subdomain_names(&conn) {
            eprintln!("warning: subdomain name backfill failed: {}", e);
        } else {
            // Mark it done so we don't run again.
            let _ = db::queries::set_setting(
                &conn,
                "namebase_history_subdomain_name_backfilled_v1",
                "1",
            );
        }
    }

    app.manage(AppState {
        db: Mutex::new(conn),
        signer: Mutex::new(None),
        secure_prompts: Mutex::new(HashMap::new()),
        hsd_children: Mutex::new(HashMap::new()),
        hsd_starting: Mutex::new(std::collections::HashSet::new()),
        node_rpc_alive: std::sync::atomic::AtomicBool::new(false),
        sync_status: Arc::new(AsyncMutex::new(SyncStatus::default())),
    });

    // -----------------------------------------------------------------
    // System tray (menu bar on macOS). Lets the user close the window
    // while the app keeps running (hsd + background daemon stay alive),
    // and reopen it, control the node, and quit — all from the tray.
    // -----------------------------------------------------------------
    {
        let open = MenuItem::with_id(app, "open", "Open Namehold", true, None::<&str>)?;
        // Disabled status label — informational only.
        let status = MenuItem::with_id(app, "status", "Node: …", false, None::<&str>)?;
        let toggle = MenuItem::with_id(app, "toggle_node", "Start node", true, None::<&str>)?;
        let bgsync =
            CheckMenuItem::with_id(app, "bgsync", "Background sync", true, false, None::<&str>)?;
        let sep = PredefinedMenuItem::separator(app)?;
        let quit = MenuItem::with_id(app, "quit", "Quit Namehold", true, None::<&str>)?;
        let menu = Menu::with_items(app, &[&open, &status, &toggle, &bgsync, &sep, &quit])?;

        let tray = TrayIconBuilder::with_id("main-tray")
            .icon(tauri::include_image!("icons/tray-normal.png"))
            // On macOS, treat the icon as a template image so it
            // adapts to light/dark menu bar. On other platforms this
            // is a no-op. State is conveyed via glyph variants
            // (filled / outline / badge) rather than color.
            .icon_as_template(true)
            // Linux writes the icon to a file. Without
            // $XDG_RUNTIME_DIR, tray-icon uses the shared
            // /tmp/tray-icon, which the first user to run the app
            // creates; for any other user setup then failed with
            // "tray icon error: Permission denied" and the app did
            // not start. A directory of this user's own avoids it;
            // the temp dir is only the fallback of a home-less
            // session. Ignored on other platforms.
            .temp_dir_path(
                app.path()
                    .app_cache_dir()
                    .unwrap_or_else(|_| std::env::temp_dir())
                    .join("tray-icon"),
            )
            .menu(&menu)
            // Show the menu on BOTH left and right click. This
            // matches every other macOS menu-bar app (Slack, Docker,
            // 1Password, etc.) and avoids relying on AppKit to
            // deliver a MouseButton::Left / Up event to our handler
            // — that event does not reliably fire when a menu is
            // attached to the NSStatusItem. "Open Namehold" is the
            // first menu item so activating the window is one click
            // away.
            .show_menu_on_left_click(true)
            .on_menu_event(|app, event| {
                let app = app.clone();
                match event.id().as_ref() {
                    "open" => show_main_window(&app),
                    "toggle_node" => {
                        // Start or stop hsd depending on current state,
                        // then refresh the tray. Runs on the async
                        // runtime so we don't block the menu callback.
                        tauri::async_runtime::spawn(async move {
                            let running = {
                                let state = app.state::<AppState>();
                                // Match tray snapshot: reachable RPC OR
                                // a child we spawned counts as running.
                                // Fixes the adopted-node case where hsd
                                // is up but no child of ours runs.
                                state
                                    .node_rpc_alive
                                    .load(std::sync::atomic::Ordering::Relaxed)
                                    || crate::commands::active_profile::active_profile_network_opt(
                                        &state,
                                    )
                                    .is_some_and(|network| {
                                        crate::commands::local_node::own_node(&state, network)
                                            .is_some()
                                    })
                            };
                            let result = if running {
                                commands::node::stop_hsd(app.state::<AppState>())
                                    .await
                                    .map(|_| ())
                            } else {
                                commands::node::start_hsd(app.state::<AppState>())
                                    .await
                                    .map(|_| ())
                            };
                            if let Err(e) = result {
                                eprintln!("tray: toggle node failed: {e}");
                            }
                            commands::tray::refresh_tray(&app);
                        });
                    }
                    "bgsync" => {
                        tauri::async_runtime::spawn(async move {
                            // Flip based on the current persisted value.
                            let currently_on = {
                                let state = app.state::<AppState>();
                                commands::daemon_ctl::is_background_sync_enabled(state)
                                    .await
                                    .unwrap_or(true)
                            };
                            if let Err(e) = commands::daemon_ctl::set_background_sync_enabled(
                                app.state::<AppState>(),
                                !currently_on,
                            )
                            .await
                            {
                                eprintln!("tray: toggle background sync failed: {e}");
                            }
                            commands::tray::refresh_tray(&app);
                        });
                    }
                    "quit" => {
                        commands::tray::REALLY_QUITTING
                            .store(true, std::sync::atomic::Ordering::SeqCst);
                        app.exit(0);
                    }
                    _ => {}
                }
            })
            .build(app)?;

        app.manage(commands::tray::TrayState {
            tray,
            status,
            toggle,
            bgsync,
        });

        // Intercept the MAIN window's close button. When "close to
        // tray" is on (default) and we're not in a real quit, hide the
        // window instead of closing it — hsd and the daemon keep
        // running, and the tray icon brings the window back. When the
        // setting is off, exit explicitly so `RunEvent::Exit` fires and
        // the hsd-reap path runs (on macOS, closing the last window
        // does NOT terminate the process on its own).
        if let Some(win) = app.get_webview_window("main") {
            let handle = app.clone();
            win.on_window_event(move |event| {
                if let WindowEvent::CloseRequested { api, .. } = event {
                    if commands::tray::REALLY_QUITTING.load(std::sync::atomic::Ordering::SeqCst) {
                        return; // Real quit in progress — let it close.
                    }
                    if commands::tray::read_close_to_tray_setting(&handle) {
                        api.prevent_close();
                        if let Some(w) = handle.get_webview_window("main") {
                            let _ = w.hide();

                            // macOS: hide from Dock when closing to tray.
                            #[cfg(target_os = "macos")]
                            let _ = handle.set_dock_visibility(false);

                            // Fire first-time tray notification (async, fire-and-forget).
                            tauri::async_runtime::spawn({
                                let handle = handle.clone();
                                async move {
                                    if let Err(e) =
                                        commands::tray::fire_tray_hint_notification(&handle).await
                                    {
                                        eprintln!("tray hint notification failed: {e}");
                                    }
                                }
                            });
                        }
                    } else {
                        handle.exit(0);
                    }
                }
            });
        }

        // Initial paint, then a light ticker. The ticker is the
        // reconciliation path for tray state that changes WITHOUT going
        // through a tray menu action: the frontend calling
        // `start_hsd`/`stop_hsd`/`set_background_sync_enabled` via
        // invoke, hsd autostart at launch, and passive sync-progress
        // transitions. Tray-initiated actions refresh eagerly in their
        // own handlers, so this only needs to be "reasonably fresh".
        let handle = app.clone();
        commands::tray::refresh_tray(&handle);
        tauri::async_runtime::spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(3));
            loop {
                interval.tick().await;
                commands::tray::refresh_tray(&handle);
            }
        });

        // Backend RPC probe loop: every ~5s, check if hsd is reachable
        // and update the `node_rpc_alive` flag. This keeps the tray
        // accurate even when the main window is closed to tray (the
        // frontend's polling pauses when unfocused). The first tick
        // fires immediately so the flag is fresh within a few hundred ms
        // of app launch. A silent probe also asks the stuck-node watchdog,
        // which restarts an own node that has answered nothing for longer
        // than its start grace (a node whose data disk dropped hung for two
        // days otherwise). The restart runs inside the loop, so two never
        // overlap.
        let handle = app.clone();
        tauri::async_runtime::spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(5));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                interval.tick().await;
                let state = handle.state::<AppState>();
                if !commands::node::probe_and_update(&state).await {
                    match commands::node::restart_stuck_own_node(handle.state::<AppState>()).await {
                        Ok(true) => {}
                        Ok(false) => {
                            if let Err(e) = commands::node::restart_exited_own_node(state).await {
                                eprintln!("hsd watchdog: {e}");
                            }
                        }
                        Err(e) => eprintln!("hsd watchdog: {e}"),
                    }
                }
            }
        });
    }

    // Deadline scanner (I1): on start + every ~10 minutes, look for
    // reveal windows / renewals closing soon, and Shakedex purchases
    // ready to finalize, and fire an OS
    // notification (gated + deduped inside `scan_deadline_notifications`
    // itself — this loop just decides WHEN to ask).
    //
    // Design choice: a single Tauri-managed background task beats a
    // frontend timer here — it runs independently of which page is
    // open (or whether any window is focused at all), and
    // `tokio::time::interval`'s first `tick()` resolves immediately,
    // so "on start" and "every 10 min" are the same loop, not two
    // mechanisms. It does not persist across a full app quit, but the
    // very next launch re-scans right away. The Shakedex finalize
    // reminders are the exception: while the background daemon's
    // heartbeat is fresh it sends them (also with the window closed)
    // and this loop skips them, so exactly one process sends each.
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(600));
        loop {
            interval.tick().await;
            let state = handle.state::<AppState>();
            if let Err(e) =
                commands::deadlines::scan_deadline_notifications(handle.clone(), state).await
            {
                eprintln!("deadline scan failed: {e}");
            }
        }
    });

    // Signer expiry sweep: once a second, drop the signer session
    // if its time box has elapsed, so the decrypted key leaves memory
    // when the session expires, not at the next command that looks
    // (the frontend's polling pauses when the window is hidden).
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(1));
        loop {
            interval.tick().await;
            commands::secure_wallet::sweep_expired_signer(&handle.state::<AppState>());
        }
    });

    // Update checker (I2): on start + every ~4 hours, check for a new
    // app version and fire an OS notification if one is found (gated by
    // `update_notify_enabled` setting). Deduped by comparing against
    // `last_notified_update_version` in settings — only fires if the
    // version has changed. Runs independently of window focus so users
    // in tray mode are alerted.
    #[cfg(desktop)]
    {
        let handle = app.clone();
        tauri::async_runtime::spawn(async move {
            use tauri_plugin_updater::UpdaterExt;
            // First check: 60s after launch (let networking settle).
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;

            // Then every 4 hours.
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(4 * 3600));
            loop {
                interval.tick().await;
                let state = handle.state::<AppState>();

                // Check if update notifications are enabled.
                let enabled = match state.db.lock() {
                    Ok(db) => match crate::db::queries::get_settings(&db) {
                        Ok(settings) => {
                            settings.get("update_notify_enabled").map(String::as_str)
                                == Some("true")
                        }
                        Err(_) => false,
                    },
                    Err(_) => false,
                };

                if !enabled {
                    continue;
                }

                // Check for updates.
                let update = match handle.updater() {
                    Ok(updater) => match updater.check().await {
                        Ok(u) => u,
                        Err(e) => {
                            eprintln!("update check failed: {e}");
                            None
                        }
                    },
                    Err(e) => {
                        eprintln!("updater unavailable: {e}");
                        None
                    }
                };

                if let Some(update) = update {
                    // Read last notified version from settings.
                    let last_notified = match state.db.lock() {
                        Ok(db) => match crate::db::queries::get_settings(&db) {
                            Ok(settings) => settings.get("last_notified_update_version").cloned(),
                            Err(_) => None,
                        },
                        Err(_) => None,
                    };

                    let version = update.version.clone();

                    // Stash the checked update so the frontend's
                    // `get_pending_update_metadata` can hydrate the
                    // banner without re-checking, and `install_update`
                    // can install without a second round-trip.
                    {
                        let pending =
                            handle.state::<commands::updates::app_updates::PendingUpdate>();
                        *pending.0.lock().unwrap() = Some(update);
                    }

                    // Only notify if version changed (dedup).
                    if last_notified.as_deref() != Some(version.as_str()) {
                        // Fire the notification.
                        use tauri_plugin_notification::NotificationExt;
                        let title = format!("Namehold v{version} is available");
                        let body = "Download and install the latest version.".to_string();
                        let _ = handle
                            .notification()
                            .builder()
                            .title(&title)
                            .body(&body)
                            .show();

                        // Persist the notified version.
                        if let Ok(db) = state.db.lock() {
                            let _ = crate::db::queries::set_setting(
                                &db,
                                "last_notified_update_version",
                                &version,
                            );
                        }
                    }
                }
            }
        });
    }

    // Local node per network (spec 2026-10-24 R4/R5): once a second,
    // look at the active wallet; when it changed (the first look, at
    // launch, counts), start its network's node if it is a local-node
    // wallet whose network starts on its own. Another network's node
    // keeps running. Acting on a change only means a node the user
    // stopped stays stopped. Fire-and-forget: a failed start (paths,
    // version gate, spawn error) is logged and left for Settings, and
    // `start_hsd` adopts a node that already answers instead of
    // spawning a duplicate.
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        let mut last = None;
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(1));
        loop {
            interval.tick().await;
            let start = {
                let state = handle.state::<AppState>();
                let Ok(db) = state.db.lock() else { continue };
                commands::node::autostart_on_profile_change(&db, &mut last)
            };
            if let Some(network) = start {
                let handle = handle.clone();
                tauri::async_runtime::spawn(async move {
                    let state = handle.state::<AppState>();
                    if let Err(e) = commands::node::autostart_network_node(state, network).await {
                        eprintln!("hsd autostart skipped: {e}");
                    }
                });
            }
        }
    });

    // Chain scanner (Feature 3, Stage 2): a background task that walks
    // blocks from the fully-synced local node and indexes BID/REVEAL
    // covenant outputs per name into `name_bid_outpoints`. This is what
    // lets `read_name_bids` show ALL bidders — not just the wallet's
    // own — without touching the HNSFans explorer once the node is
    // authoritative. The scanner idles (30s poll) when the node is
    // disconnected or still syncing, and sleeps (10s) when it's caught
    // up to the tip. Resumable via `chain_scan_cursor` — the cost of
    // an app restart is one `getblockchaininfo` + one cursor read, not
    // a re-scan.
    let db_path_str = db_path.to_string_lossy().to_string();
    tauri::async_runtime::spawn(async move {
        commands::chain_scan::run_chain_scanner(db_path_str).await;
    });

    // Background sync daemon: if the user has background sync enabled
    // (default ON), ensure the daemon process is alive. If it crashed
    // or the machine rebooted, respawn it.
    {
        let settings = match app.state::<AppState>().db.lock() {
            Ok(db) => crate::db::queries::get_settings(&db).unwrap_or_default(),
            Err(_) => Default::default(),
        };
        commands::daemon_ctl::ensure_daemon_if_enabled(&settings);
    }

    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
#[cfg_attr(coverage_nightly, coverage(off))]
pub fn run() {
    harden_process();
    // A node the app starts must not keep its standard handles (Windows).
    crate::commands::local_node::keep_std_handles_from_children();
    // macOS: claim the notification sender identity as Namehold BEFORE the
    // notification plugin initializes. `notify_rust::set_application` is
    // `Once`-guarded, so the first caller wins for the whole process. This
    // pre-empts `tauri-plugin-notification`'s dev-mode fallback, which
    // otherwise calls `set_application("com.apple.Terminal")` when
    // `tauri::is_dev()` is true (see the plugin's `desktop.rs`), making both
    // this app AND the standalone `notify-rust` calls show "Terminal".
    //
    // The sender NAME always resolves; the ICON resolves only when the
    // bundled `.app` is registered with Launch Services (i.e. a built `.app`
    // has been opened at least once). Release installs register on first
    // open, so end users always see the Namehold name + icon. Harmless
    // no-op otherwise — the notification text is always correct.
    #[cfg(target_os = "macos")]
    let _ = notify_rust::set_application(NOTIFY_BUNDLE_ID);

    // `mut` is only used in release builds (the autostart plugin is added
    // conditionally below); allow the unused-mut warning in debug builds.
    #[allow(unused_mut)]
    let mut builder = tauri::Builder::default()
        // Must be the first plugin. Two copies of the app would share
        // ~/.namehold/portfolio.db and run every background job twice. A
        // second launch (e.g. macOS reopening windows at login while the
        // "Launch at login" LaunchAgent starts the binary directly, which
        // bypasses Launch Services' own one-copy rule) hands over to the
        // running copy, which comes to the front, and then exits.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            show_main_window(app);
        }))
        .plugin(security::navigation_guard())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_notification::init())
        // Opens external URLs (explorer tx links, etc.) in the system
        // browser. Without this the Tauri webview silently blocks
        // `window.open` / anchor clicks to external hosts.
        .plugin(tauri_plugin_opener::init());

    // "Launch at login" toggle in Settings. Uses each OS's native
    // mechanism: LaunchAgent plist on macOS, HKCU\...\Run on Windows,
    // .desktop autostart entry on Linux. `None` = no extra args on
    // autostart (the app starts normally).
    //
    // Disabled in debug builds: dev binaries live under target/debug/ and
    // writing a LaunchAgent pointing there breaks login-launch when the
    // user also has a release .app installed.
    #[cfg(not(debug_assertions))]
    {
        builder = builder.plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            None,
        ));
    }

    builder
        .setup(|app| {
            // Auto-updater (desktop only). The plugin verifies Ed25519
            // signatures against `plugins.updater.pubkey` before installing;
            // `PendingUpdate` holds a checked update between the check and
            // install commands. `process` enables `relaunch()` post-install.
            #[cfg(desktop)]
            {
                use std::sync::Mutex as StdMutex;
                app.handle()
                    .plugin(tauri_plugin_updater::Builder::new().build())?;
                app.handle().plugin(tauri_plugin_process::init())?;
                app.manage(commands::updates::app_updates::PendingUpdate(
                    StdMutex::new(None),
                ));
            }

            let db_path = db_file_path(app.handle());
            db::connection::secure_data_dir(db_path.parent().unwrap())
                .expect("failed to create data dir");
            // The window must come up even when the database needs a long
            // migration (0.7.1's took minutes on a 9 GB file, with no window
            // and macOS reporting the app as not responding). With migrations
            // pending, setup returns at once, the window shows their progress
            // (`startup_status`), and the rest of setup runs after them.
            app.manage(commands::startup::StartupState::default());
            let conn = db::connection::open(&db_path).expect("failed to open database");
            if db::migrations::pending(&conn)
                .expect("failed to read the applied migrations")
                .is_empty()
            {
                finish_setup(app.handle(), conn, &db_path)?;
                app.state::<commands::startup::StartupState>().set_ready();
            } else {
                drop(conn);
                commands::startup::spawn_migrations(app.handle().clone(), db_path);
            }

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::startup::startup_status,
            commands::startup::retry_startup,
            commands::assets::list_assets,
            commands::assets::get_asset,
            commands::assets::update_asset,
            commands::assets::bulk_update_status,
            commands::assets::bulk_update_tags,
            commands::assets::delete_asset,
            commands::assets::get_dashboard_stats,
            commands::batches::list_batches,
            commands::batches::get_batch_with_assets,
            commands::batches::create_batch,
            commands::batches::update_batch,
            commands::batches::delete_batch,
            commands::batches::add_to_batch,
            commands::batches::remove_from_batch,
            commands::settings::get_settings,
            commands::settings::update_setting,
            commands::settings::update_protected_settings,
            commands::settings::get_audit_log,
            commands::settings::get_wallet_snapshots,
            commands::csv::import_csv,
            commands::csv::export_csv,
            commands::namebase::connect_namebase,
            commands::namebase::disconnect_namebase,
            commands::namebase::get_namebase_status,
            commands::namebase::fetch_namebase_domains,
            commands::namebase::fetch_namebase_staked,
            commands::namebase::fetch_namebase_renewals,
            commands::namebase::fetch_namebase_withdrawals,
            commands::namebase::import_from_namebase,
            commands::namebase::namebase_transfer_domain,
            commands::namebase::namebase_withdraw_hns,
            commands::namebase::fetch_namebase_domain_withdrawals,
            commands::namebase_history::import_namebase_history_from_file,
            commands::namebase_history::import_namebase_history_live,
            commands::namebase_history::get_namebase_history,
            commands::namebase_history::get_namebase_history_summary,
            commands::namebase_history::clear_namebase_history,
            commands::node::node_status,
            commands::node::resync_hsd_chain,
            commands::node::start_hsd,
            commands::hsd_bundle::install_bundled_hsd,
            commands::hsd_bundle::cancel_bundled_hsd_download,
            commands::hsd_bundle::remove_bundled_hsd,
            commands::node::stop_hsd,
            commands::node::check_node_connection,
            commands::read::read_balance,
            commands::read::read_names,
            commands::read::read_auction_position_names,
            commands::read::discover_owned_names,
            commands::read::read_name_info,
            commands::read::read_name_bids,
            commands::read::read_name_records,
            commands::read::get_resource,
            commands::read::read_block_info,
            commands::read::read_tx_info,
            commands::read::read_transactions,
            commands::read::read_renewals,
            commands::history::read_action_history,
            commands::read::repair_owned_names,
            commands::read::list_receive_addresses,
            commands::read::reveal_next_receive_address,
            commands::sync::start_full_sync,
            commands::sync::get_sync_status,
            commands::sync::cancel_full_sync,
            commands::daemon_ctl::is_background_sync_enabled,
            commands::daemon_ctl::set_background_sync_enabled,
            commands::daemon_ctl::is_daemon_alive,
            commands::tray::is_close_to_tray_enabled,
            commands::tray::set_close_to_tray_enabled,
            commands::secure_prompt::secure_prompt_fetch,
            commands::secure_prompt::secure_prompt_submit,
            commands::secure_prompt::secure_prompt_fit,
            commands::secure_wallet::secure_create_wallet,
            commands::secure_wallet::secure_import_wallet,
            commands::secure_wallet::import_ledger_profile,
            commands::secure_wallet::secure_reveal_backup_phrase,
            commands::secure_wallet::unlock_local_signer,
            commands::secure_wallet::lock_local_signer,
            commands::secure_wallet::get_signer_session,
            commands::secure_wallet::list_wallet_profiles,
            commands::secure_wallet::set_active_wallet_profile,
            commands::secure_wallet::rename_wallet_profile,
            commands::secure_wallet::delete_wallet_profile,
            commands::tx::sync_wallet_state,
            commands::tx::sync_tracked_names,
            commands::tx::build_send_hns_draft,
            commands::tx::estimate_tx_draft_fee,
            commands::rosen::rosen_bridge_quote,
            commands::rosen::rosen_markets,
            commands::rosen::build_bridge_hns_draft,
            commands::rosen::rosen_bridge_status,
            commands::tx::sign_tx_draft,
            commands::tx::sign_name_message,
            commands::tx::broadcast_tx_draft,
            commands::speed_up::speed_up_check,
            commands::speed_up::preview_speed_up,
            commands::speed_up::build_speed_up_draft,
            commands::tx::refresh_tx_confirmations,
            commands::tx::list_tx_drafts,
            commands::tx::delete_tx_draft,
            commands::tx::release_tx_draft_reservation,
            commands::tx::get_write_capability,
            commands::tx::get_wallet_balances,
            commands::names::build_open_draft,
            commands::names::build_bid_draft,
            commands::names::build_batch_bid_draft,
            commands::names::build_reveal_draft,
            commands::names::build_redeem_draft,
            commands::names::build_register_draft,
            commands::names::build_update_draft,
            commands::names::build_renew_draft,
            commands::names::build_transfer_draft,
            commands::names::build_finalize_draft,
            commands::names::build_cancel_draft,
            commands::names::build_revoke_draft,
            commands::names::build_batch_renew_draft,
            commands::names::build_batch_reveal_draft,
            commands::names::build_batch_redeem_draft,
            commands::names::build_batch_finalize_draft,
            commands::names::build_batch_transfer_draft,
            commands::exchange::exchange_overview,
            commands::exchange::exchange_enable,
            commands::exchange::exchange_update_settings,
            commands::exchange::exchange_btc_balance,
            commands::exchange::exchange_btc_withdraw,
            commands::exchange::exchange_list_offers,
            commands::exchange::exchange_create_offer,
            commands::exchange::exchange_withdraw_offer,
            commands::exchange::exchange_my_offers,
            commands::exchange::exchange_list_trades,
            commands::exchange::exchange_take_offer,
            commands::exchange::exchange_cancel_trade,
            commands::exchange::exchange_refresh,
            commands::exchange::exchange_commit,
            commands::shakedex::shakedex_list_market,
            commands::shakedex::shakedex_import_listing,
            commands::shakedex::shakedex_preview_purchase,
            commands::shakedex::shakedex_build_purchase_draft,
            commands::shakedex::shakedex_build_purchase_finalize_draft,
            commands::shakedex::shakedex_build_lock_draft,
            commands::shakedex::shakedex_finalize_and_sign,
            commands::shakedex::shakedex_export_listing_file,
            commands::shakedex::shakedex_restore_lock,
            commands::shakedex_discover::shakedex_find_locks,
            commands::shakedex_discover::shakedex_lock_search_status,
            commands::shakedex::shakedex_import_own_listing_file,
            commands::shakedex::shakedex_cancel_listing,
            commands::shakedex::shakedex_finalize_cancel,
            commands::shakedex::shakedex_lower_price,
            commands::shakedex::shakedex_renew_on_market,
            commands::shakedex::shakedex_manage_listing_here,
            commands::shakedex::shakedex_list_listings,
            commands::shakedex::shakedex_publish_listing,
            commands::shakedex::shakedex_save_listing_file,
            commands::shakedex::shakedex_import_own_listing_from_file,
            commands::names::get_name_action_capabilities,
            commands::names::get_names_action_capabilities,
            commands::bids::recover_bid_commitment,
            commands::bids::brute_force_recover_bid,
            commands::bids::save_bid_backup,
            commands::watchlist::add_to_watchlist,
            commands::watchlist::remove_from_watchlist,
            commands::watchlist::list_watchlist,
            commands::watchlist::is_watched,
            commands::watchlist::get_watchlist_status,
            commands::watchlist::update_watchlist_tags,
            commands::watchlist::export_watchlist_csv,
            commands::watchlist::import_watchlist_csv,
            commands::watched_states::get_watched_states,
            commands::paid_swaps::list_paid_swap_offers,
            commands::deadlines::scan_deadline_notifications,
            #[cfg(all(debug_assertions, not(test)))]
            commands::debug_notify::simulate_notification,
            #[cfg(all(debug_assertions, not(test)))]
            commands::debug_notify::simulate_update_notification,
            #[cfg(all(debug_assertions, not(test)))]
            commands::dev_updates::fetch_latest_release_meta,
            #[cfg(desktop)]
            commands::updates::app_updates::check_for_update,
            #[cfg(desktop)]
            commands::updates::app_updates::install_update,
            #[cfg(desktop)]
            commands::updates::app_updates::current_version,
            #[cfg(desktop)]
            commands::updates::app_updates::get_pending_update_metadata,
            #[cfg(desktop)]
            commands::update_notify::is_update_notify_enabled,
            #[cfg(desktop)]
            commands::update_notify::set_update_notify_enabled,
        ])
        .build(app_context())
        .expect("error while building tauri application")
        .run(|app_handle, event| {
            match event {
                // macOS: clicking the Dock icon of a running-but-hidden app
                // fires `Reopen`. Bring the (possibly tray-hidden) window back
                // and restore the Dock icon. Without this, a close-to-tray'd
                // window can't be reopened from the Dock.
                #[cfg(target_os = "macos")]
                tauri::RunEvent::Reopen { .. } => {
                    show_main_window(app_handle);
                }
                // `RunEvent::Exit` fires exactly once, right before the event
                // loop stops, regardless of how the app is closing (last window
                // closed, Cmd+Q, `AppHandle::exit`/`restart`, `ExitRequested`
                // left unprevented, …) — so hooking only this one event is
                // enough to reap the hsd child on every exit path.
                // `ExitRequested` fires earlier and can be cancelled by a
                // listener (`api.prevent_exit()`), so it's the wrong place to
                // kill anything: it may not represent an actual exit at all.
                tauri::RunEvent::Exit => {
                    // Quit during a startup migration: nothing was set up yet.
                    let Some(state) = app_handle.try_state::<AppState>() else {
                        return;
                    };

                    // If background sync is enabled, SKIP killing hsd — the daemon
                    // needs it alive to continue syncing after the app closes. The
                    // hsd process becomes orphaned but alive; its pid file tells
                    // the next launch it is the app's own (spec 2026-10-24 R6).
                    let background_sync_on = state
                        .db
                        .lock()
                        .ok()
                        .and_then(|db| crate::db::queries::get_settings(&db).ok())
                        .map(|s| {
                            s.get(commands::daemon_ctl::SETTING_BACKGROUND_SYNC)
                                .unwrap_or(
                                    &commands::daemon_ctl::BACKGROUND_SYNC_DEFAULT.to_string(),
                                )
                                == "1"
                        })
                        .unwrap_or(false);

                    // Every own node of every network, by one rule (spec
                    // 2026-10-24 R9): left for the daemon, or stopped, earlier
                    // sessions' included. Outside nodes are never touched.
                    if background_sync_on {
                        eprintln!(
                            "hsd shutdown: background sync enabled — leaving own nodes alive for daemon"
                        );
                    }
                    commands::node::release_own_nodes_on_quit(&state, background_sync_on);
                }
                _ => {}
            }
        });
}
