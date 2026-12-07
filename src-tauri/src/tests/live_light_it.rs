//! Light mode against real hsd nodes (spec 2026-12-07). **Skipped unless
//! `HNS_IT_LIGHT_URL` is set.** `scripts/regtest.sh start-light` starts the
//! pair: a regtest full node serving BIP37 and an SPV node, wallet plugin on,
//! that peers only with it. The test mines on the full node and drives the app
//! against the SPV node only: the first sync makes the watch-only wallet, the
//! node rescans, a second sync reads the coins, and a send goes out through
//! the SPV node and is confirmed from its wallet.

use tauri::Manager;

use crate::commands::sync::{run_sync_steps, SyncCaller, SyncStatus};
use crate::commands::tx::{
    broadcast_tx_draft, build_send_hns_draft, get_write_capability, refresh_tx_confirmations,
    sign_tx_draft_inner,
};
use crate::db;
use crate::noncustodial::rpc::{ChainSource, NodeRpcClient};
use crate::noncustodial::spv_wallet::{wallet_url_for_node, SpvWallet};
use crate::tests::live_node_it::{
    draft_status, file_backed_app, leaf00_at, unique_acct, unlock, PROFILE,
};
use crate::AppState;

fn light_env() -> Option<(String, String, String)> {
    let get = |k: &str| std::env::var(k).ok().filter(|s| !s.trim().is_empty());
    Some((
        get("HNS_IT_LIGHT_FULL_URL")?,
        get("HNS_IT_LIGHT_URL")?,
        get("HNS_IT_LIGHT_API_KEY").unwrap_or_default(),
    ))
}

/// Poll `cond` every half second for up to a minute.
async fn wait_for<F, Fut>(what: &str, mut cond: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    for _ in 0..120 {
        if cond().await {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
    panic!("timed out waiting for {what}");
}

async fn spv_caught_up(full: &NodeRpcClient, spv: &NodeRpcClient) -> bool {
    match (
        full.get_blockchain_info().await,
        spv.get_blockchain_info().await,
    ) {
        (Ok(f), Ok(s)) => s.blocks >= f.blocks,
        _ => false,
    }
}

async fn sync(db_path: &std::path::Path) -> SyncStatus {
    let status = std::sync::Arc::new(tokio::sync::Mutex::new(SyncStatus::default()));
    run_sync_steps(&status, db_path.to_str().unwrap(), PROFILE, SyncCaller::App).await;
    let s = status.lock().await.clone();
    s
}

#[tokio::test]
async fn live_light_mode_syncs_sends_and_confirms_through_the_spv_node() {
    let Some((full_url, spv_url, key)) = light_env() else {
        eprintln!("skip live_light_mode: set HNS_IT_LIGHT_URL (scripts/regtest.sh start-light)");
        return;
    };
    let full = NodeRpcClient::new(&full_url, &key, ChainSource::LocalNode);
    let spv = NodeRpcClient::new(&spv_url, &key, ChainSource::SpvNode);
    let acct = unique_acct();
    let (addr, _, _) = leaf00_at(acct);
    let (db_path, app) = file_backed_app(&spv_url, &key, acct);
    {
        let state = app.state::<AppState>();
        let conn = state.db.lock().unwrap();
        db::queries::set_setting(&conn, "node_mode", "spv").unwrap();
    }

    full.generate_to_address(101, &addr).await.expect("fund");
    wait_for("the SPV node to reach the tip", || {
        spv_caught_up(&full, &spv)
    })
    .await;

    // First sync: the watch-only wallet is made and the node rescans.
    let first = sync(&db_path).await;
    // The rescan resets the SPV chain, so the node is behind for the rest of
    // this run and regtest has no explorer to stand in: only those errors.
    assert!(
        first.errors.iter().all(|e| e.contains("not synced")),
        "first sync: {:?}",
        first.errors
    );
    let wallet = SpvWallet::new(&wallet_url_for_node(&spv_url).unwrap(), &key, PROFILE);
    assert!(
        wallet.exists().await.unwrap(),
        "the first sync makes the wallet"
    );
    wait_for("the rescan to find the coinbases", || async {
        wallet.coins().await.map(|c| !c.is_empty()).unwrap_or(false)
    })
    .await;
    wait_for("the SPV node to finish the rescan", || {
        spv_caught_up(&full, &spv)
    })
    .await;

    // Second sync: the coins come from the wallet, and the app may send.
    let second = sync(&db_path).await;
    assert!(second.errors.is_empty(), "second sync: {:?}", second.errors);
    unlock(&app);
    let cap = get_write_capability(app.state()).await.expect("cap");
    assert!(cap.can_write, "light mode sends: {:?}", cap.reason);

    let draft = build_send_hns_draft(app.state(), addr.clone(), 100_000, Some(1), None)
        .await
        .expect("build send");
    sign_tx_draft_inner(&app.state(), &draft.id)
        .await
        .expect("sign");
    let bc = broadcast_tx_draft(app.state(), draft.id.clone())
        .await
        .expect("broadcast through the SPV node");
    assert_eq!(bc.status, "broadcasted");
    let txid = draft_status(&app, &draft.id)
        .txid
        .expect("a broadcast draft has its txid");
    // The SPV node relayed it: the full node's mempool holds it.
    wait_for("the full node to receive the send", || async {
        full.get_raw_transaction(&txid).await.is_ok()
    })
    .await;

    full.generate_to_address(1, &addr).await.expect("mine 1");
    wait_for("the SPV wallet to see the send mined", || async {
        wallet
            .raw_transaction(&txid)
            .await
            .ok()
            .flatten()
            .is_some_and(|t| !t["blockhash"].is_null())
    })
    .await;
    let r = refresh_tx_confirmations(app.state(), None)
        .await
        .expect("refresh");
    assert_eq!(r["confirmed"], serde_json::json!(1), "{r}");
    assert_eq!(draft_status(&app, &draft.id).status, "confirmed");
    let _ = std::fs::remove_file(&db_path);
}
