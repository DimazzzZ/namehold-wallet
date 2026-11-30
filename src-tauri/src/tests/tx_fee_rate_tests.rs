//! Where the fee rate of a draft comes from when the caller gives none and
//! the settings set none: the global node with no wallet, and the built-in
//! rate for a wallet whose node config does not resolve (another chain's
//! estimate is worse than none).

use tauri::test::{mock_builder, mock_context, noop_assets};
use tauri::Manager;

use crate::commands::tx::resolve_fee_rate;
use crate::noncustodial::send::DEFAULT_FEE_RATE_PER_BYTE;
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

async fn node_estimating(expect: usize) -> (mockito::ServerGuard, mockito::Mock) {
    let mut server = mockito::Server::new_async().await;
    // 0.005 HNS/kvB = 5 doos per byte.
    let m = server
        .mock("POST", "/")
        .match_body(mockito::Matcher::Regex("estimatesmartfee".into()))
        .with_body(r#"{"result":{"fee":0.005,"blocks":6},"error":null,"id":1}"#)
        .expect(expect)
        .create_async()
        .await;
    (server, m)
}

/// The migrations seed a rate; these tests are about the case without one.
fn no_rate_setting(conn: &rusqlite::Connection) {
    conn.execute(
        "DELETE FROM settings WHERE key = 'fee_rate_doos_per_kvb'",
        [],
    )
    .unwrap();
}

#[tokio::test]
async fn with_no_wallet_the_global_node_estimates_the_rate() {
    let (server, m) = node_estimating(1).await;
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    db::migrations::run(&conn).unwrap();
    no_rate_setting(&conn);
    db::queries::set_setting(&conn, "node_rpc_url", &server.url()).unwrap();
    let app = app_with(conn);

    assert_eq!(resolve_fee_rate(&app.state(), None).await.unwrap(), 5);
    m.assert_async().await;
}

#[tokio::test]
async fn a_wallet_whose_node_does_not_resolve_gets_the_built_in_rate() {
    let (server, m) = node_estimating(0).await;
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    db::migrations::run(&conn).unwrap();
    no_rate_setting(&conn);
    db::queries::set_setting(&conn, "node_rpc_url", &server.url()).unwrap();
    // The active id names no profile: its node config cannot be resolved.
    db::queries::set_setting(&conn, "active_wallet_profile_id", "ghost").unwrap();
    let app = app_with(conn);

    assert_eq!(
        resolve_fee_rate(&app.state(), None).await.unwrap(),
        DEFAULT_FEE_RATE_PER_BYTE
    );
    m.assert_async().await;
}
